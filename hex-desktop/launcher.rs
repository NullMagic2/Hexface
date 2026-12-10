//! Source-compatible desktop-entry editor client. Editing and creation never activate entries.
//! The qualified external editor owns its UI/field semantics; Rust owns receipts and publication.
use super::{
    dnd,
    drop_io::{Fault, Stage},
    icon_metadata::Stamp,
};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const MAX: usize = 64 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Application,
    Link,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Application => "Application",
            Self::Link => "Link",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub url: String,
    pub title: String,
}
pub fn validate_url(s: &str) -> io::Result<()> {
    if s.len() > 8192 || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad("Invalid URL whitespace or size"));
    }
    let (scheme, rest) = s
        .split_once(':')
        .ok_or_else(|| bad("URL requires an absolute scheme"))?;
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c))
        || rest.is_empty()
    {
        return Err(bad("Malformed absolute URL"));
    }
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'%'
            && (i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit())
        {
            return Err(bad("Malformed URL escape"));
        }
    }
    if ["http", "https", "ftp"]
        .iter()
        .any(|x| scheme.eq_ignore_ascii_case(x))
    {
        let authority = rest
            .strip_prefix("//")
            .and_then(|s| s.split(['/', '?', '#']).next())
            .unwrap_or("");
        if authority.is_empty() {
            return Err(bad("URL requires a host"));
        }
    }
    Ok(())
}
pub fn decode_url(bytes: &[u8]) -> io::Result<Url> {
    if bytes.len() > 16 * 1024 {
        return Err(bad("URL drop size bound"));
    }
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    let (url, title) = text
        .split_once('\n')
        .ok_or_else(|| bad("URL drop requires URL and title"))?;
    let url = url.strip_suffix('\r').unwrap_or(url);
    let title = title.strip_suffix('\r').unwrap_or(title);
    validate_url(url)?;
    if title.len() > 4096 || title.chars().any(char::is_control) {
        return Err(bad("Invalid URL title"));
    }
    Ok(Url {
        url: url.into(),
        title: if title.is_empty() {
            "URL Link".into()
        } else {
            title.into()
        },
    })
}
#[derive(Clone, Debug)]
pub struct Directory {
    pub path: PathBuf,
    device: u64,
    inode: u64,
}
impl Directory {
    pub fn capture(path: PathBuf) -> io::Result<Self> {
        let m = fs::metadata(&path)?;
        if !path.is_absolute() || !m.is_dir() || !dnd::writable(&path) {
            return Err(bad("Launcher destination is not a writable directory"));
        }
        Ok(Self {
            path,
            device: m.dev(),
            inode: m.ino(),
        })
    }
    pub fn current(&self) -> io::Result<()> {
        let m = fs::metadata(&self.path)?;
        if m.dev() != self.device
            || m.ino() != self.inode
            || !m.is_dir()
            || !dnd::writable(&self.path)
        {
            return Err(bad("Launcher destination changed"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub enum Operation {
    Create {
        kind: Kind,
        name: String,
        value: String,
    },
    Edit {
        path: PathBuf,
        stamp: Stamp,
    },
}
#[derive(Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub program: PathBuf,
    pub directory: Directory,
    pub display: String,
    pub operation: Operation,
}
#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub backup: Option<PathBuf>,
    pub warning: Option<String>,
}
#[derive(Debug)]
pub enum Event {
    Started(u64),
    Finished(u64, Result<Option<Saved>, String>),
}
pub fn configured_program() -> PathBuf {
    std::env::var_os("HEX_DESKTOP_LAUNCHER_EDITOR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/usr/bin/exo-desktop-item-edit".into())
}
fn regular(path: &Path) -> io::Result<Vec<u8>> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(0x20000 | 0x800)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > MAX as u64 {
        return Err(bad("Desktop entry is not a bounded regular file"));
    }
    let mut data = vec![];
    std::io::Read::by_ref(&mut f)
        .take(MAX as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAX {
        return Err(bad("Desktop entry size bound"));
    }
    Ok(data)
}
pub fn document(bytes: &[u8]) -> io::Result<Kind> {
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    if bytes.len() > MAX || text.contains('\0') {
        return Err(bad("Desktop entry size/NUL bound"));
    }
    let mut group = false;
    let mut found = false;
    let mut fields = std::collections::BTreeMap::new();
    for line in text.lines() {
        let s = line.trim();
        if s.starts_with('#') || s.is_empty() {
            continue;
        }
        if s.starts_with('[') {
            group = s == "[Desktop Entry]";
            if group && found {
                return Err(bad("Duplicate Desktop Entry group"));
            }
            found |= group;
            continue;
        }
        if group {
            let (k, v) = s
                .split_once('=')
                .ok_or_else(|| bad("Malformed desktop entry field"))?;
            if fields.insert(k.trim(), v).is_some() {
                return Err(bad("Duplicate desktop entry key"));
            }
        }
    }
    let kind = match fields.get("Type").copied() {
        Some("Application") => Kind::Application,
        Some("Link") => Kind::Link,
        _ => return Err(bad("Editor must save an Application or Link")),
    };
    if fields.get("Name").is_none_or(|s| s.is_empty()) {
        return Err(bad("Entry needs a name"));
    }
    if kind == Kind::Link {
        validate_url(fields.get("URL").ok_or_else(|| bad("Link needs URL"))?)?;
    } else if fields.get("Exec").is_none_or(|s| s.is_empty()) {
        return Err(bad("Application needs Exec"));
    }
    Ok(kind)
}
struct Workspace {
    root: PathBuf,
    entries: PathBuf,
}
impl Workspace {
    fn new(parent: &Path) -> io::Result<Self> {
        for _ in 0..32 {
            let root = parent.join(format!(
                ".hex-desktop-editor-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    let entries = root.join("entries");
                    fs::create_dir(&entries)?;
                    return Ok(Self { root, entries });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(bad("Editor staging namespace exhausted"))
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        if let Ok(files) = fs::read_dir(&self.entries) {
            for p in files.flatten().take(32) {
                let _ = fs::remove_file(p.path());
            }
        }
        let _ = fs::remove_dir(&self.entries);
        for p in ["stdout", "stderr"] {
            let _ = fs::remove_file(self.root.join(p));
        }
        let _ = fs::remove_dir(&self.root);
    }
}
fn program(path: &Path) -> io::Result<Stamp> {
    let m = fs::metadata(path)?;
    if !path.is_absolute() || !m.is_file() || m.mode() & 0o111 == 0 || m.mode() & 0o022 != 0 {
        return Err(bad(
            "Editor must be an absolute executable without group/world write access",
        ));
    }
    Ok(Stamp::of(&m))
}
fn process(
    request: &Request,
    args: &[String],
    work: &Workspace,
    current: &dyn Fn() -> bool,
    timeout: Duration,
    started: impl FnOnce(),
) -> io::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>)> {
    if !current() {
        return Err(bad("Editor request cancelled"));
    }
    let output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(work.root.join("stdout"))?;
    let error = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(work.root.join("stderr"))?;
    let mut child = Command::new(&request.program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(output))
        .stderr(Stdio::from(error))
        .spawn()?;
    started();
    let start = Instant::now();
    loop {
        let over = ["stdout", "stderr"]
            .iter()
            .any(|p| fs::metadata(work.root.join(p)).is_ok_and(|m| m.len() > MAX as u64));
        if !current() || over || start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(bad(if over {
                "Editor output bound"
            } else {
                "Editor cancelled or timed out"
            }));
        }
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        if let Some(status) = status {
            let read = |p: &str| -> io::Result<Vec<u8>> {
                let mut b = vec![];
                File::open(work.root.join(p))?
                    .take(MAX as u64 + 1)
                    .read_to_end(&mut b)?;
                if b.len() > MAX {
                    return Err(bad("Editor output bound"));
                }
                Ok(b)
            };
            return Ok((status, read("stdout")?, read("stderr")?));
        }
        thread::sleep(Duration::from_millis(20));
    }
}
/// Saved entries remain unexecuted. The editor only receives a private staging path.
pub fn run(
    request: &Request,
    current: &dyn Fn() -> bool,
    started: impl FnOnce(),
) -> io::Result<Option<Saved>> {
    request.directory.current()?;
    let pin = program(&request.program)?;
    let parent = fs::canonicalize(&request.directory.path)?;
    let work = Workspace::new(&parent)?;
    let (status, help, _) = process(
        request,
        &["--help".into()],
        &work,
        current,
        Duration::from_secs(2),
        || {},
    )?;
    if !status.success() || !String::from_utf8_lossy(&help).contains("--print-saved-uri") {
        return Err(bad(
            "Editor lacks the required --print-saved-uri capability",
        ));
    }
    if program(&request.program)? != pin {
        return Err(bad("Editor executable changed"));
    }
    request.directory.current()?;
    let mut args = vec!["--display".into(), request.display.clone()];
    let editing = match &request.operation {
        Operation::Create { kind, name, value } => {
            if name.len() > 4096
                || name.chars().any(char::is_control)
                || value.len() > 8192
                || value.chars().any(char::is_control)
            {
                return Err(bad("Invalid literal editor fields"));
            }
            if *kind == Kind::Link && !value.is_empty() {
                validate_url(value)?;
            }
            args.extend([
                "--create-new".into(),
                "--type".into(),
                kind.name().into(),
                "--name".into(),
                name.clone(),
            ]);
            if !value.is_empty() {
                args.extend([
                    if *kind == Kind::Link {
                        "--url".into()
                    } else {
                        "--command".into()
                    },
                    value.clone(),
                ]);
            }
            args.extend([
                "--print-saved-uri".into(),
                super::policy::file_uri(&work.entries).map_err(bad)?,
            ]);
            None
        }
        Operation::Edit { path, stamp } => {
            if path.parent() != Some(request.directory.path.as_path())
                || Stamp::at(path).as_ref() != Some(stamp)
            {
                return Err(bad("Edited entry changed"));
            }
            let data = regular(path)?;
            document(&data)?;
            let private = work
                .entries
                .join(path.file_name().ok_or_else(|| bad("Entry basename"))?);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&private)?;
            f.write_all(&data)?;
            f.sync_all()?;
            args.push(super::policy::file_uri(&private).map_err(bad)?);
            Some((path.clone(), stamp.clone(), private, data))
        }
    };
    if program(&request.program)? != pin {
        return Err(bad("Editor executable changed before launch"));
    }
    request.directory.current()?;
    let (status, stdout, stderr) = process(
        request,
        &args,
        &work,
        current,
        Duration::from_secs(600),
        started,
    )?;
    if !status.success() {
        if status.code() == Some(1) && stderr.is_empty() {
            return Ok(None);
        }
        return Err(bad(format!(
            "Editor failed: {status}: {}",
            String::from_utf8_lossy(&stderr)
        )));
    }
    if !current() {
        return Err(bad("Editor request retired before publication"));
    }
    request.directory.current()?;
    if let Some((path, expected, private, original)) = editing {
        let bytes = regular(&private)?;
        document(&bytes)?;
        if bytes == original {
            return Ok(None);
        }
        if Stamp::at(&path).as_ref() != Some(&expected) {
            return Err(bad(
                "Original launcher changed while editing; no replacement was published",
            ));
        }
        let backup = parent.join(format!(
            ".{}.hex-desktop-backup-{}-{}",
            path.file_name().unwrap().to_string_lossy(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut original_backup = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&backup)?;
        original_backup.write_all(&original)?;
        original_backup.sync_all()?;
        if !current() || Stamp::at(&path).as_ref() != Some(&expected) {
            return Err(bad(format!(
                "Original launcher changed; retained backup {}",
                backup.display()
            )));
        }
        fs::set_permissions(&private, fs::Permissions::from_mode(expected.3 & 0o777))?;
        // POSIX rename is atomic, not compare-and-swap. A recoverable original backup
        // is retained; unrelated concurrent writers still need external coordination.
        fs::rename(&private, &path)?;
        let warning = File::open(&parent)
            .and_then(|f| f.sync_all())
            .err()
            .map(|e| format!("Entry committed; directory durability warning: {e}"));
        return Ok(Some(Saved {
            path,
            backup: Some(backup),
            warning,
        }));
    }
    let stdout = std::str::from_utf8(&stdout).map_err(bad)?;
    let uri = stdout.trim_end_matches(['\n', '\r']);
    if uri.is_empty() {
        return Ok(None);
    }
    if uri.contains(['\n', '\r']) {
        return Err(bad("Editor returned multiple saved URIs"));
    }
    let path = dnd::local_path(uri)?;
    if path.parent() != Some(work.entries.as_path())
        || path.extension().is_none_or(|s| s != "desktop")
    {
        return Err(bad(
            "Editor returned an entry outside its staging directory",
        ));
    }
    let bytes = regular(&path)?;
    let produced_kind = document(&bytes)?;
    if matches!(&request.operation, Operation::Create{kind,..} if *kind!=produced_kind) {
        return Err(bad("Editor changed the requested entry type"));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| bad("Editor filename encoding"))?;
    let mut stage = Stage::prepare(&parent, name)?;
    request.directory.current()?;
    let saved = stage.write(&bytes, current, Fault::None)?;
    Ok(Some(Saved {
        path: saved.path,
        backup: None,
        warning: saved.warning,
    }))
}
struct Work {
    epoch: u64,
    request: Request,
}
pub struct Worker {
    tx: Option<SyncSender<Work>>,
    events: Receiver<Event>,
    epoch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Work>(2);
        let (events_tx, events) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (e, s) = (epoch.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("hex-desktop-editor".into())
            .spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(w) => {
                            let current =
                                || !s.load(Ordering::SeqCst) && e.load(Ordering::SeqCst) == w.epoch;
                            let id = w.request.id;
                            let result = run(&w.request, &current, || {
                                let _ = events_tx.send(Event::Started(id));
                            })
                            .map_err(|e| e.to_string());
                            let _ = events_tx.send(Event::Finished(id, result));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(_) => break,
                    }
                }
            })
            .expect("launcher worker");
        Self {
            tx: Some(tx),
            events,
            epoch,
            stop,
            thread: Some(thread),
        }
    }
    pub fn submit(&self, request: Request) -> io::Result<()> {
        self.tx
            .as_ref()
            .ok_or_else(|| bad("Editor worker stopped"))?
            .try_send(Work {
                epoch: self.epoch.load(Ordering::SeqCst),
                request,
            })
            .map_err(bad)
    }
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }
    pub fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cancel();
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

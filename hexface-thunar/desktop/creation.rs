//! Bounded XDG template discovery, native filename prompts and create-only publication.
//! Source behavior is application policy over public installed HexTk widgets/file APIs.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::{dnd, icon_metadata::Stamp};
use std::{
    collections::BTreeSet,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
const NOFOLLOW: i32 = 0x20000;
const DIRECTORY: i32 = 0x10000;
const NONBLOCK: i32 = 0x800;
pub const MAX_TEMPLATE_BYTES: u64 = 64 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub home: PathBuf,
    pub config: PathBuf,
}
impl Source {
    pub fn environment() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let config = crate::uri_launcher::DesktopDirectories::from_environment()
            .config
            .first()
            .cloned()
            .unwrap_or_else(|| home.join(".config"));
        Self { home, config }
    }
    pub fn resolve(&self) -> io::Result<Option<PathBuf>> {
        if !self.home.is_absolute() || !self.config.is_absolute() {
            return Err(bad("Template discovery requires absolute HOME/config"));
        }
        let mut selected = None;
        match super::icon_metadata::read(&self.config.join("user-dirs.dirs"), 16 * 1024) {
            Ok(bytes) => {
                for line in std::str::from_utf8(&bytes)
                    .map_err(bad)?
                    .lines()
                    .map(str::trim)
                {
                    let Some(value) = line.strip_prefix("XDG_TEMPLATES_DIR=") else {
                        continue;
                    };
                    if selected.is_some() {
                        return Err(bad("Duplicate XDG templates directory"));
                    }
                    let value = value
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .ok_or_else(|| bad("XDG templates quoting"))?;
                    let mut decoded = String::new();
                    let mut chars = value.chars();
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            let c = chars.next().ok_or_else(|| bad("XDG templates escape"))?;
                            if !['\\', '"', '$', '`'].contains(&c) {
                                return Err(bad("Unsupported XDG templates escape"));
                            }
                            decoded.push(c);
                        } else {
                            decoded.push(c);
                        }
                    }
                    let path = if decoded == "$HOME" || decoded == "${HOME}" {
                        self.home.clone()
                    } else if let Some(rest) = decoded
                        .strip_prefix("$HOME/")
                        .or_else(|| decoded.strip_prefix("${HOME}/"))
                    {
                        self.home.join(rest)
                    } else {
                        PathBuf::from(decoded)
                    };
                    if !path.is_absolute()
                        || path.components().any(|c| {
                            matches!(
                                c,
                                std::path::Component::ParentDir | std::path::Component::CurDir
                            )
                        })
                        || path.to_string_lossy().chars().any(char::is_control)
                    {
                        return Err(bad("Templates directory must be a normalized literal path"));
                    }
                    selected = Some(path);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let path = selected.unwrap_or_else(|| self.home.join("Templates"));
        Ok((path != self.home).then_some(path))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_files: usize,
    pub max_depth: u8,
    pub max_entries: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: 256,
            max_depth: 8,
            max_entries: 2048,
        }
    }
}
impl Limits {
    pub fn configured(max_files: Option<i32>) -> io::Result<Self> {
        let mut l = Self::default();
        if let Some(n) = max_files {
            if n < 0 {
                return Err(bad("Template menu limit cannot be negative"));
            }
            if n > 0 {
                l.max_files = (n as usize).min(512);
            }
        }
        Ok(l)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub bytes: u64,
    pub mode: u32,
}
impl Template {
    pub fn capture(path: PathBuf) -> io::Result<Self> {
        let m = fs::symlink_metadata(&path)?;
        if !path.is_absolute() || !m.is_file() || m.len() > MAX_TEMPLATE_BYTES {
            return Err(bad("Template must be a bounded regular file"));
        }
        Ok(Self {
            path,
            stamp: Stamp::of(&m),
            bytes: m.len(),
            mode: m.mode() & 0o777,
        })
    }
    pub fn current(&self) -> io::Result<()> {
        if Stamp::at(&self.path).as_ref() != Some(&self.stamp) {
            return Err(bad("Template changed or disappeared"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub label: String,
    pub template: Option<Template>,
    pub children: Vec<Node>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub root: Option<PathBuf>,
    pub entries: Vec<Node>,
    pub truncated: bool,
    pub diagnostics: Vec<String>,
}
pub fn catalog(source: &Source, limits: Limits, current: impl Fn() -> bool) -> io::Result<Catalog> {
    if limits.max_files > 512 || limits.max_depth > 16 || limits.max_entries > 8192 {
        return Err(bad("Template catalog limits exceed safety bounds"));
    }
    let root = source.resolve()?;
    let mut out = Catalog {
        root: root.clone(),
        ..Default::default()
    };
    let Some(root) = root else {
        return Ok(out);
    };
    match fs::symlink_metadata(&root) {
        Ok(m) if m.is_dir() => (),
        Ok(_) => return Err(bad("Template root must be a real directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    }
    let mut state = Walk {
        limits,
        files: 0,
        entries: 0,
        seen: BTreeSet::new(),
        truncated: false,
        diagnostics: vec![],
        current: &current,
    };
    out.entries = state.walk(&root, 0)?;
    out.truncated = state.truncated;
    out.diagnostics = state.diagnostics;
    Ok(out)
}
struct Walk<'a> {
    limits: Limits,
    files: usize,
    entries: usize,
    seen: BTreeSet<(u64, u64)>,
    truncated: bool,
    diagnostics: Vec<String>,
    current: &'a dyn Fn() -> bool,
}
impl Walk<'_> {
    fn walk(&mut self, path: &Path, depth: u8) -> io::Result<Vec<Node>> {
        if !(self.current)() {
            return Err(bad("Template discovery cancelled"));
        }
        let m = fs::symlink_metadata(path)?;
        if !m.is_dir() || !self.seen.insert((m.dev(), m.ino())) {
            return Ok(vec![]);
        }
        let mut entries = vec![];
        for e in fs::read_dir(path)? {
            if !(self.current)() {
                return Err(bad("Template discovery cancelled"));
            }
            if self.entries >= self.limits.max_entries {
                self.truncated = true;
                break;
            }
            self.entries += 1;
            let e = e?;
            let Some(name) = e.file_name().to_str().map(str::to_owned) else {
                self.diagnostics
                    .push("Non-UTF-8 template name skipped".into());
                continue;
            };
            if name.starts_with('.') || name.ends_with('~') {
                continue;
            }
            let m = fs::symlink_metadata(e.path())?;
            if !m.is_dir() && !m.is_file() {
                continue;
            }
            entries.push((!m.is_dir(), name, e.path()));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut out = vec![];
        for (file, name, path) in entries {
            if self.files >= self.limits.max_files {
                self.truncated = true;
                break;
            }
            let label = if file {
                name.rsplit_once('.')
                    .map_or(name.as_str(), |(stem, _)| stem)
                    .to_string()
            } else {
                name.clone()
            };
            if file {
                match Template::capture(path) {
                    Ok(template) => {
                        self.files += 1;
                        out.push(Node {
                            label,
                            template: Some(template),
                            children: vec![],
                        });
                    }
                    Err(e) => self.diagnostics.push(e.to_string()),
                }
            } else if depth < self.limits.max_depth {
                let children = self.walk(&path, depth + 1)?;
                if !children.is_empty() {
                    out.push(Node {
                        label,
                        template: None,
                        children,
                    });
                }
            } else {
                self.truncated = true;
            }
        }
        Ok(out)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Empty,
    Template(Template),
}
impl Kind {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Folder => "Create New Folder",
            Self::Empty => "Create Empty File",
            Self::Template(_) => "Create Document from Template",
        }
    }
    pub fn default_name(&self) -> io::Result<String> {
        Ok(match self {
            Self::Folder => "New Folder".into(),
            Self::Empty => "New Empty File".into(),
            Self::Template(t) => t
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| bad("Template filename encoding"))?
                .into(),
        })
    }
}
pub fn validate_name(name: &str) -> io::Result<&str> {
    dnd::basename(name)?;
    if name.trim().is_empty() {
        return Err(bad("Filename cannot be blank"));
    }
    Ok(name)
}
/// Source collision prefill: preserve the final extension and append a numbered space suffix.
pub fn suggested_name(parent: &Path, base: &str) -> io::Result<String> {
    validate_name(base)?;
    for n in 0..10000 {
        let candidate = if n == 0 {
            base.into()
        } else {
            let split = base.rfind('.').filter(|i| *i > 0);
            let (stem, ext) = split.map_or((base, ""), |i| base.split_at(i));
            format!("{stem} {n}{ext}")
        };
        if fs::symlink_metadata(parent.join(&candidate))
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Ok(candidate);
        }
    }
    Err(bad("Filename collision bound"))
}
#[derive(Clone, Debug)]
pub struct Destination {
    pub path: PathBuf,
    device: u64,
    inode: u64,
    mode: u32,
}
impl Destination {
    pub fn capture(path: PathBuf) -> io::Result<Self> {
        let m = fs::symlink_metadata(&path)?;
        if !path.is_absolute() || !m.is_dir() || !dnd::writable(&path) {
            return Err(bad("Creation destination is not a writable directory"));
        }
        Ok(Self {
            path,
            device: m.dev(),
            inode: m.ino(),
            mode: m.mode(),
        })
    }
    pub fn current(&self) -> io::Result<()> {
        let m = fs::symlink_metadata(&self.path)?;
        if !m.is_dir()
            || m.dev() != self.device
            || m.ino() != self.inode
            || m.mode() != self.mode
            || !dnd::writable(&self.path)
        {
            return Err(bad("Creation destination replaced or no longer writable"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub destination: Destination,
    pub kind: Kind,
    pub name: String,
}
#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub warning: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    Write,
    Close,
    Publish,
}
struct Temporary {
    parent: File,
    name: String,
}
impl Temporary {
    fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.parent.as_raw_fd())).join(&self.name)
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path());
    }
}
pub fn create(request: &Request, current: impl Fn() -> bool, fault: Fault) -> io::Result<Saved> {
    validate_name(&request.name)?;
    request.destination.current()?;
    if !current() {
        return Err(bad("Creation cancelled"));
    }
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | DIRECTORY)
        .open(&request.destination.path)?;
    let m = parent.metadata()?;
    if (m.dev(), m.ino()) != (request.destination.device, request.destination.inode) {
        return Err(bad("Creation directory retired"));
    }
    let pinned = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
    let final_path = request.destination.path.join(&request.name);
    if request.kind == Kind::Folder {
        if !current() || fault != Fault::None {
            return Err(bad("Folder creation cancelled or failed"));
        }
        request.destination.current()?;
        DirBuilder::new()
            .mode(0o777)
            .create(pinned.join(&request.name))?;
        let warning = parent
            .sync_all()
            .err()
            .map(|e| format!("Folder committed; durability warning: {e}"));
        return Ok(Saved {
            path: final_path,
            warning,
        });
    }
    let temporary = Temporary {
        parent,
        name: format!(
            ".hex-desktop-create-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ),
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if request.kind == Kind::Empty {
            0o666
        } else {
            0o600
        })
        .custom_flags(NOFOLLOW)
        .open(temporary.path())?;
    let mode = match &request.kind {
        Kind::Template(t) => {
            t.current()?;
            let mut source = OpenOptions::new()
                .read(true)
                .custom_flags(NOFOLLOW | NONBLOCK)
                .open(&t.path)?;
            if Stamp::of(&source.metadata()?) != t.stamp {
                return Err(bad("Template receipt changed before copy"));
            }
            let mut copied = 0u64;
            let mut bytes = [0; 64 * 1024];
            loop {
                if !current() || fault == Fault::Write {
                    return Err(bad("Template copy cancelled or failed"));
                }
                let n = source.read(&mut bytes)?;
                if n == 0 {
                    break;
                }
                copied += n as u64;
                if copied > MAX_TEMPLATE_BYTES {
                    return Err(bad("Template copy size bound"));
                }
                file.write_all(&bytes[..n])?;
            }
            t.current()?;
            if Stamp::of(&source.metadata()?) != t.stamp {
                return Err(bad("Template changed during copy"));
            }
            Some(t.mode)
        }
        Kind::Empty => None,
        Kind::Folder => unreachable!(),
    };
    if fault == Fault::Write {
        return Err(bad("Creation write failure"));
    }
    if let Some(mode) = mode {
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    file.sync_all()?;
    let written_stamp = Stamp::of(&file.metadata()?);
    super::drop_unix::close_checked(file)?;
    if fault == Fault::Close {
        return Err(bad("Creation close failure"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK)
        .open(temporary.path())?;
    if !file.metadata()?.is_file() || Stamp::of(&file.metadata()?) != written_stamp {
        return Err(bad("Creation staging type changed"));
    }
    if !current() || fault == Fault::Publish {
        return Err(bad("Creation publication cancelled"));
    }
    request.destination.current()?;
    super::drop_unix::publish(&file, &temporary.parent, &request.name)?;
    let warning = super::drop_unix::close_checked(file)
        .and_then(|_| temporary.parent.sync_all())
        .err()
        .map(|e| format!("File committed; durability warning: {e}"));
    Ok(Saved {
        path: final_path,
        warning,
    })
}
#[derive(Debug)]
pub enum Event {
    Catalog(u64, Result<Catalog, String>),
    Created(u64, Result<Saved, String>),
}
enum Work {
    Catalog {
        epoch: u64,
        id: u64,
        source: Source,
        limits: Limits,
    },
    Create {
        epoch: u64,
        request: Request,
    },
}
pub struct Worker {
    tx: Option<SyncSender<Work>>,
    rx: Receiver<Event>,
    epoch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Work>(4);
        let (events_tx, events) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (e, s) = (epoch.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("hex-desktop-create".into())
            .spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(Work::Catalog {
                            epoch,
                            id,
                            source,
                            limits,
                        }) => {
                            let current =
                                || !s.load(Ordering::SeqCst) && e.load(Ordering::SeqCst) == epoch;
                            let result =
                                catalog(&source, limits, current).map_err(|e| e.to_string());
                            let _ = events_tx.send(Event::Catalog(id, result));
                        }
                        Ok(Work::Create { epoch, request }) => {
                            let current =
                                || !s.load(Ordering::SeqCst) && e.load(Ordering::SeqCst) == epoch;
                            let result =
                                create(&request, current, Fault::None).map_err(|e| e.to_string());
                            let _ = events_tx.send(Event::Created(request.id, result));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(_) => break,
                    }
                }
            })
            .expect("creation worker");
        Self {
            tx: Some(tx),
            rx: events,
            epoch,
            stop,
            thread: Some(thread),
        }
    }
    pub fn catalog(&self, id: u64, source: Source, limits: Limits) -> io::Result<()> {
        self.tx
            .as_ref()
            .ok_or_else(|| bad("Creation worker stopped"))?
            .try_send(Work::Catalog {
                epoch: self.epoch.load(Ordering::SeqCst),
                id,
                source,
                limits,
            })
            .map_err(bad)
    }
    pub fn submit(&self, request: Request) -> io::Result<()> {
        self.tx
            .as_ref()
            .ok_or_else(|| bad("Creation worker stopped"))?
            .try_send(Work::Create {
                epoch: self.epoch.load(Ordering::SeqCst),
                request,
            })
            .map_err(bad)
    }
    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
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
/// UI only: accepted names are queued; publication remains an independently qualified worker job.
pub struct Prompt {
    dialog: crate::dialog::DialogWindow,
    input: hexface_core::ui::filename::FilenameInput,
    answers: std::rc::Rc<std::cell::RefCell<Vec<Option<String>>>>,
    buttons: Vec<(i32, crate::widget::Button)>,
}
impl Prompt {
    pub fn new(
        runtime: &crate::application::ApplicationRuntime,
        parent: &crate::Window,
        kind: &Kind,
        prefill: &str,
    ) -> super::Result<Self> {
        use crate::{
            Label, OwnedWidget,
            dialog::{DialogWindow, ResponseId},
        };
        let dialog = DialogWindow::with_environment(
            Some(kind.title()),
            false,
            &runtime.window_environment(),
        )?;
        dialog.window().set_transient_for(Some(parent))?;
        dialog.window().set_modal(true)?;
        dialog.window().set_default_size(460, 160)?;
        let content = dialog.get_content_area();
        dialog.window().set_destroy_with_parent(true);
        let label = Label::new("Enter the name:");
        content.pack_start(OwnedWidget::new(label.clone()), false, true, 6)?;
        let cancel = dialog.add_button("Cancel", ResponseId::CANCEL)?;
        let accept = dialog.add_button("Create", ResponseId::ACCEPT)?;
        let input = hexface_core::ui::filename::FilenameInput::with_policy(
            &runtime.main_loop(),
            &label,
            &accept,
            Some(prefill),
            Some(200),
            |s| {
                validate_name(s)
                    .err()
                    .map(|_| "Choose a valid file or folder name")
            },
            |_| {},
        )?;
        let entry = input.entry().clone();
        entry.widget().set_name(Some("hex-desktop-create-name"))?;
        entry
            .widget()
            .desktop_accessible()?
            .set_name(Some("File or folder name"));
        content.pack_start(OwnedWidget::new(entry.clone()), false, true, 6)?;
        let error = input.hint().clone();
        content.pack_start(OwnedWidget::new(error.clone()), false, true, 6)?;
        dialog.set_default_response(ResponseId::ACCEPT)?;
        let answers = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let queue = answers.clone();
        let editor = entry.clone();
        dialog.connect_response(move |(dialog, response)| {
            if *response == ResponseId::ACCEPT {
                match editor
                    .get_text()
                    .map_err(bad)
                    .and_then(|text| validate_name(&text).map(str::to_owned))
                {
                    Ok(name) => queue.borrow_mut().push(Some(name)),
                    Err(e) => {
                        let _ = error.set_text(&e.to_string());
                        return;
                    }
                }
            } else {
                queue.borrow_mut().push(None);
            }
            dialog.window().widget().destroy();
        });
        dialog.window().widget().show_all()?;
        if let Some(display) = runtime.display_manager().get_default_display() {
            super::accessibility::dialog(runtime, &display, &dialog.window())?;
        }
        entry.widget().grab_focus()?;
        let selected = prefill
            .rfind('.')
            .filter(|i| *i > 0)
            .map(|i| prefill[..i].chars().count());
        entry.editable().select_region(0, selected);
        Ok(Self {
            dialog,
            input,
            answers,
            buttons: vec![
                (ResponseId::CANCEL.value(), cancel),
                (ResponseId::ACCEPT.value(), accept),
            ],
        })
    }
    pub fn poll(&self) -> Option<Option<String>> {
        let mut q = self.answers.borrow_mut();
        if !q.is_empty() {
            Some(q.remove(0))
        } else if self.dialog.window().widget().is_destroyed() {
            Some(None)
        } else {
            None
        }
    }
    pub fn cancel(&self) {
        self.dialog.window().widget().destroy();
    }
    pub fn status(&self) -> serde_json::Value {
        let widget = self.dialog.window().widget();
        serde_json::json!({"window":widget.get_window().map(|w|w.native_window().id()),"text":self.input.entry().get_text().ok(),"buttons":self.buttons.iter().map(|(id,b)|{let a=b.widget().allocation();let(x,y)=b.widget().translate_coordinates(&widget,0,0).ok().flatten().unwrap_or((a.x,a.y));serde_json::json!({"response":id,"bounds":[x,y,a.width,a.height]})}).collect::<Vec<_>>()})
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        self.cancel();
    }
}

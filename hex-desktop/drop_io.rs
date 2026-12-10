//! Joined drop jobs and create-only staged files. Atomic publication never overwrites a name.
use super::{
    dnd::{self, Action, Destination, Qualified},
    icon_metadata::Stamp,
};
use crate::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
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
static NEXT: AtomicU64 = AtomicU64::new(0);
use super::drop_unix::close_checked;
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
pub struct Stage {
    parent: File,
    directory: File,
    parent_path: PathBuf,
    directory_name: String,
    pub name: String,
    published: bool,
}
impl Stage {
    pub fn prepare(parent: &Path, name: &str) -> io::Result<Self> {
        dnd::basename(name)?;
        if !dnd::writable(parent) {
            return Err(bad("Drop directory is not writable"));
        }
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW | DIRECTORY)
            .open(parent)?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
        let mut selected = None;
        for n in 0..10000 {
            let candidate = if n == 0 {
                name.into()
            } else {
                let p = Path::new(name);
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| format!(".{e}"))
                    .unwrap_or_default();
                format!("{stem} ({n}){ext}")
            };
            if std::fs::symlink_metadata(pinned.join(&candidate))
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                selected = Some(candidate);
                break;
            }
        }
        let name = selected.ok_or_else(|| bad("Drop filename collision bound"))?;
        let directory_name = format!(
            ".hex-desktop-drop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        DirBuilder::new()
            .mode(0o700)
            .create(pinned.join(&directory_name))?;
        let directory = match OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW | DIRECTORY)
            .open(pinned.join(&directory_name))
        {
            Ok(directory) => directory,
            Err(error) => {
                let _ = std::fs::remove_dir(pinned.join(&directory_name));
                return Err(error);
            }
        };
        let stage = Self {
            parent: handle,
            directory,
            parent_path: parent.into(),
            directory_name,
            name,
            published: false,
        };
        stage.current()?;
        Ok(stage)
    }
    fn pinned(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
    }
    pub fn uri(&self) -> io::Result<String> {
        self.current()?;
        super::policy::file_uri(&self.parent_path.join(&self.directory_name).join(&self.name))
            .map_err(bad)
    }
    pub fn current(&self) -> io::Result<()> {
        let a = self.parent.metadata()?;
        let b = std::fs::metadata(&self.parent_path)?;
        if a.dev() != b.dev() || a.ino() != b.ino() || !dnd::writable(&self.parent_path) {
            return Err(bad("Drop destination directory was replaced"));
        }
        let a = self.directory.metadata()?;
        let b = std::fs::symlink_metadata(self.parent_path.join(&self.directory_name))?;
        if !b.is_dir() || a.dev() != b.dev() || a.ino() != b.ino() {
            return Err(bad("Drop staging directory was replaced"));
        }
        Ok(())
    }
    pub fn write(
        &mut self,
        bytes: &[u8],
        current: impl Fn() -> bool,
        fault: Fault,
    ) -> io::Result<Saved> {
        if bytes.len() > dnd::MAX_BYTES || !current() {
            return Err(bad("Stream drop is oversized or cancelled"));
        }
        self.current()?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(NOFOLLOW)
            .open(self.pinned().join(&self.name))?;
        for chunk in bytes.chunks(64 * 1024) {
            if !current() || fault == Fault::Write {
                return Err(bad("Stream write failed or was cancelled"));
            }
            file.write_all(chunk)?;
        }
        file.sync_all()?;
        close_checked(file)?;
        if fault == Fault::Close {
            return Err(bad("Stream close failure"));
        }
        self.publish(current, fault)
    }
    pub fn publish(&mut self, current: impl Fn() -> bool, fault: Fault) -> io::Result<Saved> {
        self.current()?;
        let path = self.pinned().join(&self.name);
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW | 0x800)
            .open(&path)?;
        let m = file.metadata()?;
        if !m.is_file() || m.len() > dnd::MAX_BYTES as u64 {
            return Err(bad("Direct-save result is not a bounded regular file"));
        }
        let stamp = Stamp::of(&m);
        file.sync_all()?;
        if !current() || fault == Fault::Publish {
            return Err(bad("Drop publication cancelled"));
        }
        self.current()?;
        if Stamp::at(&path).as_ref() != Some(&stamp) {
            return Err(bad("Direct-save result changed before publication"));
        }
        super::drop_unix::publish(&file, &self.parent, &self.name)?;
        self.published = true;
        let warning = close_checked(file)
            .and_then(|_| self.parent.sync_all())
            .err()
            .map(|e| format!("File committed; close/durability warning: {e}"));
        Ok(Saved {
            path: self.parent_path.join(&self.name),
            warning,
        })
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.pinned().join(&self.name));
        let _ = std::fs::remove_dir(
            PathBuf::from(format!("/proc/self/fd/{}", self.parent.as_raw_fd()))
                .join(&self.directory_name),
        );
    }
}
pub enum Reply {
    Qualified(Qualified),
    Stage(Stage),
    Saved(Saved),
    Transferred,
}
type Job = Box<dyn FnOnce(&dyn Fn() -> bool) -> io::Result<Reply> + Send>;
struct Work {
    epoch: u64,
    job: Job,
    reply: SyncSender<io::Result<Reply>>,
}
pub struct Worker {
    tx: Option<SyncSender<Work>>,
    epoch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Work>(4);
        let epoch = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (e, s) = (epoch.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("hex-desktop-drops".into())
            .spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(w) => {
                            let current =
                                || !s.load(Ordering::SeqCst) && e.load(Ordering::SeqCst) == w.epoch;
                            let result = if current() {
                                (w.job)(&current)
                            } else {
                                Err(bad("Drop generation retired"))
                            };
                            let _ = w.reply.send(result);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(_) => break,
                    }
                }
            })
            .expect("drop worker");
        Self {
            tx: Some(tx),
            epoch,
            stop,
            thread: Some(thread),
        }
    }
    pub fn submit(
        &self,
        job: impl FnOnce(&dyn Fn() -> bool) -> io::Result<Reply> + Send + 'static,
    ) -> io::Result<Receiver<io::Result<Reply>>> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .ok_or_else(|| bad("Drop worker stopped"))?
            .try_send(Work {
                epoch: self.epoch.load(Ordering::SeqCst),
                job: Box::new(job),
                reply: tx,
            })
            .map_err(bad)?;
        Ok(rx)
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
impl Default for Worker {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
/// The delegated file manager owns trust/conflict/progress policy. Never retry an issued call.
pub fn transfer(
    bus: &mut DesktopBusConnection,
    expected_owner: &str,
    plan: &Qualified,
    action: Action,
    display: &str,
    time: u32,
    current: impl Fn() -> bool,
) -> io::Result<()> {
    if !current() || !plan.allowed.contains(&action) || action == Action::Ask {
        return Err(bad("Drop receipt/action retired"));
    }
    plan.current()?;
    if action == Action::Move
        && !matches!(plan.destination, Destination::Executable(_))
        && plan
            .sources
            .iter()
            .any(|s| !s.path.parent().is_some_and(dnd::writable))
    {
        return Err(bad("Move source parent is no longer writable"));
    }
    let (_service, path, interface, method, body) = wire(plan, action, display, time)?;
    let owner =
        super::file_actions::owner(bus)?.ok_or_else(|| bad("Drop service owner disappeared"))?;
    if owner != expected_owner {
        return Err(bad("Drop service owner changed"));
    }
    if !current() {
        return Err(bad("Drop generation retired"));
    }
    let result = bus
        .call_timeout(
            &owner,
            path,
            interface,
            method,
            body,
            Duration::from_millis(750),
        )
        .map_err(|e| bad(format!("Drop request outcome uncertain; no retry: {e}")))?;
    if result.kind != K::MethodReturn || !result.body.is_empty() {
        return Err(bad(format!(
            "Drop backend rejected or returned malformed completion: {:?}",
            result.error_name
        )));
    }
    if super::file_actions::owner(bus)?.as_deref() != Some(owner.as_str()) {
        return Err(bad(
            "Drop admitted by retired owner; completion uncertain, no retry",
        ));
    }
    Ok(())
}
pub fn wire(
    plan: &Qualified,
    action: Action,
    display: &str,
    time: u32,
) -> io::Result<(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Vec<B>,
)> {
    if !plan.allowed.contains(&action) || action == Action::Ask {
        return Err(bad("Unqualified transfer action"));
    }
    let array = |v: Vec<String>| B::Array {
        element_signature: "s".into(),
        values: v.into_iter().map(B::String).collect(),
    };
    let sources = || array(plan.sources.iter().map(|s| s.uri.clone()).collect());
    let startup = B::String(format!("_TIME{time}"));
    let screen = B::String(display.into());
    let (method, body) = match &plan.destination {
        Destination::Directory(target) => {
            let uri = super::policy::file_uri(target).map_err(bad)?;
            let target = if action == Action::Copy {
                array(
                    plan.sources
                        .iter()
                        .map(|s| {
                            super::policy::file_uri(&target.join(s.path.file_name().unwrap()))
                                .map_err(bad)
                        })
                        .collect::<io::Result<_>>()?,
                )
            } else {
                B::String(uri)
            };
            (
                match action {
                    Action::Copy => "CopyTo",
                    Action::Move => "MoveInto",
                    Action::Link => "LinkInto",
                    _ => return Err(bad("Unsupported transfer action")),
                },
                vec![B::String("".into()), sources(), target, screen, startup],
            )
        }
        Destination::Executable(target) => (
            "Execute",
            vec![
                B::String(
                    target
                        .parent()
                        .and_then(Path::to_str)
                        .ok_or_else(|| bad("Executable parent encoding"))?
                        .into(),
                ),
                B::String(super::policy::file_uri(target).map_err(bad)?),
                sources(),
                screen,
                startup,
            ],
        ),
        Destination::Trash => {
            return Ok((
                "org.xfce.FileManager",
                "/org/xfce/FileManager",
                "org.xfce.Trash",
                "MoveToTrash",
                vec![sources(), screen, startup],
            ));
        }
    };
    Ok((
        "org.xfce.FileManager",
        "/org/xfce/FileManager",
        "org.xfce.FileManager",
        method,
        body,
    ))
}

//! Local folder snapshots and transactional navigation for hexface-thunar.
//! Paths retain their OS encoding. Display labels never become filesystem targets.
use std::sync::atomic::{AtomicBool, Ordering};
fn check_running(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Read cancelled"));
    }
    Ok(())
}
pub mod chrome;
pub mod navigation;
pub mod protocol;
pub mod view;
pub mod viewport;
pub mod workspace;
use hextk::file_chooser::FileLocation;
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use std::{os::unix::fs::MetadataExt, sync::Arc};

const HISTORY_LIMIT: usize = 100;
const ENTRY_LIMIT: usize = 100_000;

pub fn local_path(cwd: &Path, arg: &OsStr) -> io::Result<PathBuf> {
    if arg.is_empty() || !cwd.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a local path",
        ));
    }
    if let Some(s) = arg.to_str() {
        if s.starts_with("file:") {
            return FileLocation::from_uri(s)
                .map(|l| l.path().to_owned())
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "Invalid or remote file URI")
                });
        }
        if let Some((scheme, _)) = s.split_once(':') {
            if scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c))
            {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Only local files and file URIs are supported",
                ));
            }
        }
    }
    Ok(cwd.join(arg))
}

pub fn uri(path: &Path) -> io::Result<String> {
    FileLocation::from_path(path)
        .map(|l| l.uri().to_owned())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Cannot encode local file URI"))
}
pub fn display(name: &OsStr) -> String {
    name.to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub identity: Option<(u64, u64)>,
    pub name: OsString,
    pub directory: bool,
    pub link: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub skipped: usize,
}
impl Folder {
    pub fn read(path: &Path, show_hidden: bool) -> io::Result<Self> {
        Self::read_until(path, show_hidden, &AtomicBool::new(false))
    }
    fn read_until(path: &Path, show_hidden: bool, stop: &AtomicBool) -> io::Result<Self> {
        check_running(stop)?;
        let path = path.canonicalize()?;
        let mut skipped = 0;
        let mut rows = Vec::new();
        for item in fs::read_dir(&path)? {
            check_running(stop)?;
            let item = match item {
                Ok(i) => i,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let name = item.file_name();
            let bytes = name.as_encoded_bytes();
            let hidden = bytes.starts_with(b".") || bytes.ends_with(b"~");
            if hidden && !show_hidden {
                continue;
            }
            if rows.len() == ENTRY_LIMIT {
                return Err(io::Error::other("Folder exceeds 100,000 visible items"));
            }
            let own = item.metadata().ok();
            let identity = own.as_ref().map(|m| (m.dev(), m.ino()));
            let link = own.as_ref().is_some_and(|m| m.is_symlink());
            let meta = if link {
                fs::metadata(item.path()).ok()
            } else {
                own
            };
            let entry = Entry {
                identity,
                name,
                directory: meta.as_ref().is_some_and(fs::Metadata::is_dir),
                link,
                hidden,
                size: meta.as_ref().filter(|m| m.is_file()).map(fs::Metadata::len),
                modified: meta.and_then(|m| m.modified().ok()),
            };
            rows.push(entry)
        }
        rows.sort_by_cached_key(|e| {
            (
                !e.directory,
                e.name.to_string_lossy().to_lowercase(),
                e.name.clone(),
            )
        });
        Ok(Self {
            path,
            entries: rows,
            skipped,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Back,
    Forward,
    Up,
    Refresh,
    Hidden,
    Enter(usize),
}
#[derive(Debug, Clone)]
struct Place {
    remote: Option<String>,
    trash: Option<jobs::trash::Bin>,
    path: PathBuf,
    selected: Option<OsString>,
}
#[derive(Debug, Clone)]
pub struct TrashListing {
    pub bin: jobs::trash::Bin,
    pub items: Vec<jobs::trash::Trashed>,
    pub errors: Vec<String>,
}
#[derive(Debug, Clone)]
pub struct Browser {
    remote: Option<Arc<remote::Folder>>,
    trash: Option<Arc<TrashListing>>,
    folder: Arc<Folder>,
    selected: Option<usize>,
    hidden: bool,
    back: VecDeque<Place>,
    forward: VecDeque<Place>,
}
impl Browser {
    pub fn open(path: &Path, hidden: bool) -> io::Result<Self> {
        Self::open_until(path, hidden, false, &AtomicBool::new(false))
    }
    fn open_until(path: &Path, hidden: bool, reveal: bool, stop: &AtomicBool) -> io::Result<Self> {
        let (parent, focus) = if !reveal && path.is_dir() {
            (path, None)
        } else {
            fs::symlink_metadata(path)?;
            (
                path.parent()
                    .ok_or_else(|| io::Error::other("Missing parent"))?,
                path.file_name(),
            )
        };
        let hidden = hidden
            || focus.is_some_and(|n| {
                n.as_encoded_bytes().starts_with(b".") || n.as_encoded_bytes().ends_with(b"~")
            });
        let folder = Folder::read_until(parent, hidden, stop)?;
        let selected = focus.and_then(|name| folder.entries.iter().position(|e| e.name == name));
        if reveal && selected.is_none() {
            return Err(io::Error::other("Item disappeared"));
        }
        Ok(Self {
            remote: None,
            trash: None,
            folder: Arc::new(folder),
            hidden,
            selected,
            back: VecDeque::new(),
            forward: VecDeque::new(),
        })
    }
    pub fn folder(&self) -> &Folder {
        &self.folder
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn hidden(&self) -> bool {
        self.hidden
    }
    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
    pub fn select(&mut self, n: usize) {
        self.selected = (n < self.folder.entries.len()).then_some(n)
    }
    fn address(&self) -> Option<String> {
        self.remote.as_ref().map(|f| f.address.clone())
    }
    fn current(&self) -> Place {
        Place {
            remote: self.address(),
            trash: self.trash.as_ref().map(|list| list.bin.clone()),
            path: self.folder.path.clone(),
            selected: self
                .selected
                .and_then(|i| self.folder.entries.get(i))
                .map(|e| e.name.clone()),
        }
    }
    fn push_place(&mut self) {
        self.back.push_back(self.current());
        if self.back.len() > HISTORY_LIMIT {
            self.back.pop_front();
        }
        self.forward.clear();
    }
    fn network_rows(path: &Path, listing: &remote::Folder) -> Folder {
        Folder {
            path: path.into(),
            skipped: 0,
            entries: listing
                .entries
                .iter()
                .map(|e| Entry {
                    name: e.name.clone().into(),
                    identity: None,
                    directory: e.directory,
                    link: false,
                    size: e.regular.then_some(e.size),
                    modified: None,
                    hidden: e.name.starts_with('.'),
                })
                .collect(),
        }
    }
    fn network(&mut self, address: String, connect: bool, stop: &AtomicBool) -> io::Result<()> {
        let previous = self.address();
        let listing = remote::read(address.clone(), previous.clone(), connect, stop)?;
        if previous.as_ref() != Some(&address) {
            self.push_place()
        }
        self.folder = Arc::new(Self::network_rows(&self.folder.path, &listing));
        self.remote = Some(Arc::new(listing));
        self.trash = None;
        self.selected = None;
        Ok(())
    }
    /// Direct navigation participates in history, including URI reveals and bookmarks.
    fn visit(&mut self, path: &Path, reveal: bool, stop: &AtomicBool) -> io::Result<()> {
        let next = Self::open_until(path, self.hidden, reveal, stop)?;
        if self.remote.is_some() || self.trash.is_some() || self.folder.path != next.folder.path {
            self.push_place()
        }
        self.remote = None;
        self.selected = next.selected;
        self.hidden = next.hidden;
        self.folder = next.folder;
        self.trash = None;
        Ok(())
    }
    // Trash has its own history identity. The anchor selects the filesystem,
    // never a destination for ordinary file commands while Trash is open.
    fn read_trash(
        anchor: &Path,
        bin: jobs::trash::Bin,
        stop: &AtomicBool,
    ) -> io::Result<(Folder, Option<Arc<TrashListing>>)> {
        let (items, errors) = bin.list(stop)?;
        let folder = Folder {
            path: anchor.to_owned(),
            entries: vec![],
            skipped: errors.len(),
        };
        Ok((folder, Some(Arc::new(TrashListing { bin, items, errors }))))
    }
    fn open_trash(&mut self, stop: &AtomicBool) -> io::Result<()> {
        let (folder, trash) = Self::read_trash(
            &self.folder.path,
            jobs::trash::Bin::current(&self.folder.path)?,
            stop,
        )?;
        if self.trash.is_none() {
            self.push_place()
        }
        self.remote = None;
        self.folder = Arc::new(folder);
        self.trash = trash;
        self.selected = None;
        Ok(())
    }
    pub fn navigate(&mut self, action: Action) -> io::Result<()> {
        self.navigate_until(action, &AtomicBool::new(false))
    }
    fn navigate_until(&mut self, action: Action, stop: &AtomicBool) -> io::Result<()> {
        if self.trash.is_some()
            && !matches!(action, Action::Refresh | Action::Back | Action::Forward)
        {
            return Ok(());
        }
        let current = self.current();
        if let Some(f) = self.remote.as_ref() {
            match action {
                Action::Up => {
                    let paths = remote::ancestors(&f.address);
                    if paths.len() > 1 {
                        return self.network(paths[paths.len() - 2].clone(), false, stop);
                    }
                    return Ok(());
                }
                Action::Enter(i) => {
                    let entry = f
                        .entries
                        .get(i)
                        .ok_or_else(|| io::Error::other("Missing remote item"))?;
                    if remote::is_virtual(&f.address) && entry.uri.starts_with("file:") {
                        let path = local_path(Path::new("/"), entry.uri.as_ref())?;
                        return self.visit(&path, !entry.directory, stop);
                    }
                    if entry.directory {
                        return self.network(entry.uri.clone(), false, stop);
                    }
                    self.select(i);
                    return Ok(());
                }
                _ => (),
            }
        }
        let next = match action {
            Action::Back => self.back.back().cloned(),
            Action::Forward => self.forward.back().cloned(),
            Action::Up => current.path.parent().map(|p| Place {
                remote: None,
                trash: None,
                path: p.to_owned(),
                selected: current.path.file_name().map(OsStr::to_owned),
            }),
            Action::Refresh | Action::Hidden => Some(current.clone()),
            Action::Enter(i) => {
                let entry = self
                    .folder
                    .entries
                    .get(i)
                    .ok_or_else(|| io::Error::other("Item no longer available"))?;
                if !entry.directory {
                    self.select(i);
                    return Ok(());
                }
                Some(Place {
                    trash: None,
                    remote: None,
                    path: current.path.join(&entry.name),
                    selected: None,
                })
            }
        };
        let Some(target) = next else { return Ok(()) };
        let hidden = self.hidden ^ (action == Action::Hidden);
        // Read before committing. A failed traversal preserves the current list and both stacks.
        let listing = target
            .remote
            .map(|addr| remote::read(addr, None, false, stop))
            .transpose()?;
        let (folder, trash) = if let Some(ref f) = listing {
            (Self::network_rows(&target.path, f), None)
        } else if let Some(bin) = target.trash {
            Self::read_trash(&target.path, bin, stop)?
        } else {
            (Folder::read_until(&target.path, hidden, stop)?, None)
        };
        self.remote = listing.map(Arc::new);
        self.trash = trash;
        match action {
            Action::Back => {
                self.back.pop_back();
                self.forward.push_back(current)
            }
            Action::Forward => {
                self.forward.pop_back();
                self.back.push_back(current)
            }
            Action::Enter(_) | Action::Up if folder.path != current.path => {
                let selected = match action {
                    Action::Enter(i) => Some(self.folder.entries[i].name.clone()),
                    _ => current.selected,
                };
                self.back.push_back(Place {
                    trash: None,
                    remote: None,
                    path: current.path,
                    selected,
                });
                if self.back.len() > HISTORY_LIMIT {
                    self.back.pop_front();
                }
                self.forward.clear()
            }
            _ => (),
        }
        self.selected = target
            .selected
            .and_then(|name| folder.entries.iter().position(|e| e.name == name));
        self.folder = Arc::new(folder);
        self.hidden = hidden;
        Ok(())
    }
}

pub mod activation;
pub mod exchange;
pub mod jobs;
pub mod preview;

pub mod bulk;
pub mod extensions;
pub mod integration;
pub mod media;
pub mod remote;
pub mod service;
pub mod volumes;

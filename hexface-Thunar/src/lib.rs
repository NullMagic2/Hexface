//! Local folder snapshots and transactional navigation for hexface-Thunar.
//! Paths retain their OS encoding. Display labels never become filesystem targets.
use hextk::file_chooser::FileLocation;
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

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
#[derive(Debug)]
pub struct Entry {
    pub name: OsString,
    pub directory: bool,
    pub link: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
}
#[derive(Debug)]
pub struct Folder {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub skipped: usize,
}
impl Folder {
    pub fn read(path: &Path, show_hidden: bool) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let mut skipped = 0;
        let mut rows = Vec::new();
        for item in fs::read_dir(&path)? {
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
            let kind = item.file_type().ok();
            let link = kind.is_some_and(|t| t.is_symlink());
            let meta = fs::metadata(item.path()).ok();
            let entry = Entry {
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
    path: PathBuf,
    selected: Option<OsString>,
}
#[derive(Debug)]
pub struct Browser {
    folder: Folder,
    selected: Option<usize>,
    hidden: bool,
    back: VecDeque<Place>,
    forward: VecDeque<Place>,
}
impl Browser {
    pub fn open(path: &Path, hidden: bool) -> io::Result<Self> {
        let (parent, focus) = if path.is_dir() {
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
        let folder = Folder::read(parent, hidden)?;
        let selected = focus.and_then(|name| folder.entries.iter().position(|e| e.name == name));
        Ok(Self {
            folder,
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
    pub fn navigate(&mut self, action: Action) -> io::Result<()> {
        let current = Place {
            path: self.folder.path.clone(),
            selected: self.selected.map(|i| self.folder.entries[i].name.clone()),
        };
        let next = match action {
            Action::Back => self.back.back().cloned(),
            Action::Forward => self.forward.back().cloned(),
            Action::Up => current.path.parent().map(|p| Place {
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
                    path: current.path.join(&entry.name),
                    selected: None,
                })
            }
        };
        let Some(target) = next else { return Ok(()) };
        let hidden = self.hidden ^ (action == Action::Hidden);
        // Read before committing. A failed traversal preserves the current list and both stacks.
        let folder = Folder::read(&target.path, hidden)?;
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
        self.folder = folder;
        self.hidden = hidden;
        Ok(())
    }
}

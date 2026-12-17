//! Coalesce inotify events before rebuilding a cached desktop model.
//! Watch parents for atomic replacements, including paths which do not exist yet.
use rustix::fs::inotify::{self, CreateFlags, Reader, WatchFlags};
use std::{collections::HashMap, mem::MaybeUninit, os::fd::OwnedFd, path::Path};

pub(crate) struct FileWatch {
    fd: OwnedFd,
    // None means every child is relevant, otherwise only named entries are.
    names: HashMap<i32, Option<Vec<Vec<u8>>>>,
}

impl FileWatch {
    pub(crate) fn new() -> Option<Self> {
        Some(Self {
            fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?,
            names: HashMap::new(),
        })
    }

    pub(crate) fn add(&mut self, path: &Path, directory: bool) -> Option<()> {
        let mut parent = if directory { path } else { path.parent()? };
        let mut name = if directory {
            None
        } else {
            Some(path.file_name()?)
        };
        while !parent.is_dir() {
            name = Some(parent.file_name()?);
            parent = parent.parent()?;
        }
        let mask = WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::MOVED_FROM
            | WatchFlags::MOVED_TO
            | WatchFlags::MOVE_SELF
            | WatchFlags::DELETE_SELF
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::ATTRIB
            | WatchFlags::MODIFY;
        let wd = inotify::add_watch(&self.fd, parent, mask).ok()?;
        let names = self.names.entry(wd).or_insert_with(|| Some(Vec::new()));
        if let Some(name) = name {
            if let Some(names) = names {
                names.push(name.as_encoded_bytes().to_vec());
            }
        } else {
            *names = None;
        }
        Some(())
    }

    /// Rebuild watches after changes, overflow, deletion or a stale descriptor.
    pub(crate) fn changed(&self) -> bool {
        let mut buf = [MaybeUninit::uninit(); 4096];
        let mut reader = Reader::new(&self.fd, &mut buf);
        for _ in 0..512 {
            match reader.next() {
                Ok(event) => {
                    if let (Some(Some(names)), Some(name)) =
                        (self.names.get(&event.wd()), event.file_name())
                    {
                        if !names.iter().any(|needle| needle == name.to_bytes()) {
                            continue;
                        }
                    }
                    return true;
                }
                Err(rustix::io::Errno::AGAIN) => return false,
                Err(_) => return true,
            }
        }
        true
    }
}

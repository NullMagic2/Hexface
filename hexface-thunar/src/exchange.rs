//! Local file selections, independent of the current pane and native transport.
use super::*;
use crate::jobs::Target;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

pub const COPIED: &str = "x-special/gnome-copied-files";
pub const URIS: &str = "text/uri-list";
pub const KDE: &str = "application/x-kde-cutselection";
/// The formats in which programs without files ask for text.
const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
const LIMIT: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}
impl Files {
    pub fn encode(&self) -> io::Result<BTreeMap<String, Vec<u8>>> {
        let paths = self
            .paths
            .iter()
            .map(|p| uri(p))
            .collect::<io::Result<Vec<_>>>()?;
        let action = if self.cut { "cut" } else { "copy" };
        let data = format!("{action}\n{}", paths.join("\n"));
        if paths.is_empty() || data.len() + paths.len() > LIMIT {
            return Err(io::Error::other("Empty or oversized clipboard"));
        }
        let mut formats = BTreeMap::from([
            (COPIED.into(), data.into_bytes()),
            (
                URIS.into(),
                format!("{}\r\n", paths.join("\r\n")).into_bytes(),
            ),
            (KDE.into(), vec![if self.cut { b'1' } else { b'0' }]),
        ]);
        let names: Option<Vec<_>> = self.paths.iter().map(|p| p.to_str()).collect();
        if let Some(names) = names {
            let text = names.join("\n").into_bytes();
            formats.extend(TEXT.map(|format| (format.into(), text.clone())));
        }
        Ok(formats)
    }
    pub fn decode(mime: &str, data: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::other("Expected a local file selection");
        if data.len() > LIMIT || data.contains(&0) {
            return Err(invalid());
        }
        let mut lines = std::str::from_utf8(data).map_err(|_| invalid())?.lines();
        let cut = match mime {
            COPIED => match lines.next() {
                Some("cut") => true,
                Some("copy") => false,
                _ => return Err(invalid()),
            },
            URIS => false,
            _ => return Err(invalid()),
        };
        let mut seen = BTreeSet::new();
        let mut paths = vec![];
        for l in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if !l.starts_with("file:") {
                return Err(invalid());
            }
            let p = local_path(Path::new("/"), l.as_ref())?;
            if p.file_name().is_none() || !p.is_absolute() {
                return Err(invalid());
            }
            if seen.insert(p.clone()) {
                paths.push(p)
            }
        }
        if paths.is_empty() {
            return Err(invalid());
        }
        Ok(Self { paths, cut })
    }
}
#[derive(Clone, Debug)]
pub struct Destination {
    pub path: PathBuf,
    identity: (u64, u64),
}
impl Destination {
    pub fn new(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let m = path.metadata()?;
        if !m.is_dir() || m.mode() & 0o222 == 0 || m.permissions().readonly() {
            return Err(io::Error::other("Choose a writable folder"));
        }
        Ok(Self {
            path,
            identity: (m.dev(), m.ino()),
        })
    }
    pub fn check(&self, items: &[Target]) -> io::Result<()> {
        let now = Self::new(&self.path)?;
        if now.identity != self.identity || self.path != now.path {
            return Err(io::Error::other("Destination changed"));
        }
        if items.iter().any(|i| self.path.starts_with(&i.path)) {
            return Err(io::Error::other("Cannot drop a folder into itself"));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAction {
    Copy,
    Move,
    Link,
    Ask,
}
pub fn negotiate(mods: u32) -> DropAction {
    match mods & 5 {
        4 => DropAction::Copy,
        1 => DropAction::Move,
        5 => DropAction::Link,
        _ => DropAction::Ask,
    }
}
#[derive(Default)]
pub struct Hover(Option<(PathBuf, Instant)>);
impl Hover {
    pub fn enter(&mut self, path: Option<&Path>, now: Instant) {
        if self.0.as_ref().map(|p| p.0.as_path()) != path {
            self.0 = path.map(|p| (p.into(), now))
        }
    }
    pub fn ready(&mut self, now: Instant) -> Option<PathBuf> {
        if now.saturating_duration_since(self.0.as_ref()?.1) >= Duration::from_millis(800) {
            self.0.take().map(|v| v.0)
        } else {
            None
        }
    }
}

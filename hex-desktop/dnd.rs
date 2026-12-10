//! Qualified desktop drag policy. Protocol data is never a command or an instruction.
use super::{
    icon_grid::{Cell, Grid},
    icon_metadata::Stamp,
    policy::file_uri,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
pub const INTERNAL: &str = "application/x-hex-desktop-icons";
pub const URL: &str = "_NETSCAPE_URL";
pub const URI: &str = "text/uri-list";
pub const XDS: &str = "XdndDirectSave0";
pub const STREAM: &str = "application/octet-stream";
pub const MAX_BYTES: usize = 1024 * 1024;
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Move,
    Link,
    Ask,
    Private,
}
impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Link => "link",
            Self::Ask => "ask",
            Self::Private => "private",
        }
    }
    pub fn native(self) -> crate::gdk_drag::GdkDragAction {
        use crate::gdk_drag::GdkDragAction as A;
        match self {
            Self::Copy => A::Copy,
            Self::Move => A::Move,
            Self::Link => A::Link,
            Self::Ask => A::Ask,
            Self::Private => A::Private,
        }
    }
    pub fn from_native(a: crate::gdk_drag::GdkDragAction) -> Option<Self> {
        use crate::gdk_drag::GdkDragAction as A;
        Some(match a {
            A::Copy => Self::Copy,
            A::Move => Self::Move,
            A::Link => Self::Link,
            A::Ask => Self::Ask,
            A::Private => Self::Private,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReceipt {
    pub uri: String,
    pub path: PathBuf,
    pub stamp: Stamp,
    pub target_stamp: Stamp,
    pub device: u64,
    pub directory: bool,
    pub parent_writable: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Directory(PathBuf),
    Trash,
    Executable(PathBuf),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qualified {
    pub destination: Destination,
    pub target: Option<FileReceipt>,
    pub sources: Vec<FileReceipt>,
    pub allowed: Vec<Action>,
    pub selected: Action,
}
pub fn writable(path: &Path) -> bool {
    super::drop_unix::writable(path)
}
pub fn receipt(path: PathBuf) -> io::Result<FileReceipt> {
    if !path.is_absolute() {
        return Err(bad("Drop path must be absolute"));
    }
    let m = std::fs::metadata(&path)?;
    let stamp = Stamp::at(&path).ok_or_else(|| bad("Drop target disappeared"))?;
    Ok(FileReceipt {
        uri: file_uri(&path).map_err(bad)?,
        parent_writable: path.parent().is_some_and(writable),
        path,
        stamp,
        target_stamp: Stamp::of(&m),
        device: m.dev(),
        directory: m.is_dir(),
    })
}
impl FileReceipt {
    pub fn current(&self) -> io::Result<()> {
        let now = receipt(self.path.clone())?;
        if now.stamp != self.stamp
            || now.target_stamp != self.target_stamp
            || now.device != self.device
            || now.directory != self.directory
        {
            return Err(bad("Drop file changed"));
        }
        Ok(())
    }
}
pub fn decode_uris(bytes: &[u8]) -> io::Result<Vec<String>> {
    if bytes.len() > MAX_BYTES || bytes.contains(&0) {
        return Err(bad("URI-list byte bound"));
    }
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() > 16384 || line.chars().any(char::is_control) {
            return Err(bad("Invalid literal URI"));
        }
        let path = local_path(line)?;
        let identity = file_uri(&path).map_err(bad)?;
        if !seen.insert(identity) {
            return Err(bad("Duplicate drag URI"));
        }
        out.push(line.into());
        if out.len() > 512 {
            return Err(bad("URI-list item bound"));
        }
    }
    if out.is_empty() {
        return Err(bad("Empty URI list"));
    }
    Ok(out)
}
pub fn local_path(uri: &str) -> io::Result<PathBuf> {
    let tail = uri
        .strip_prefix("file://")
        .ok_or_else(|| bad("Only qualified local file URIs are admitted"))?;
    let tail = tail
        .strip_prefix("localhost/")
        .map(|s| format!("/{s}"))
        .unwrap_or_else(|| tail.into());
    if !tail.starts_with('/') || tail.contains(['?', '#']) {
        return Err(bad("Invalid local file URI"));
    }
    let mut b = vec![];
    let raw = tail.as_bytes();
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'%' {
            if at + 2 >= raw.len() {
                return Err(bad("Truncated URI escape"));
            }
            let hex = std::str::from_utf8(&raw[at + 1..at + 3]).map_err(bad)?;
            b.push(u8::from_str_radix(hex, 16).map_err(bad)?);
            at += 3;
        } else {
            b.push(raw[at]);
            at += 1;
        }
    }
    if b.contains(&0) {
        return Err(bad("NUL URI path"));
    }
    let s = String::from_utf8(b).map_err(bad)?;
    if s.chars().any(char::is_control) {
        return Err(bad("Control character in drop path"));
    }
    let path = PathBuf::from(s);
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err(bad("Noncanonical drop URI path"));
    }
    Ok(path.components().collect())
}
pub fn negotiate(
    destination: Destination,
    sources: Vec<FileReceipt>,
    offered: &[Action],
    suggested: Option<Action>,
) -> io::Result<Qualified> {
    if sources.is_empty() || sources.len() > 512 {
        return Err(bad("Drop source bound"));
    }
    let mut target = None;
    let mut allowed = offered.to_vec();
    allowed.sort_by_key(|a| a.name());
    allowed.dedup();
    let mut selected = if allowed.contains(&Action::Ask) {
        Some(Action::Ask)
    } else {
        suggested
    };
    match &destination {
        Destination::Directory(path) => {
            let t = receipt(path.clone())?;
            if !t.directory || !writable(path) {
                return Err(bad("Drop directory is not writable"));
            }
            let canonical = std::fs::canonicalize(path)?;
            for s in &sources {
                if std::fs::canonicalize(&s.path)? == canonical
                    || (s.directory && canonical.starts_with(std::fs::canonicalize(&s.path)?))
                {
                    return Err(bad("Cannot drop a source onto itself or its descendant"));
                }
                if s.path
                    .parent()
                    .is_some_and(|p| std::fs::canonicalize(p).ok().as_ref() == Some(&canonical))
                {
                    return Err(bad("Source is already in the destination directory"));
                }
            }
            allowed
                .retain(|a| matches!(a, Action::Copy | Action::Move | Action::Link | Action::Ask));
            if sources.iter().any(|s| !s.parent_writable) {
                allowed.retain(|a| *a != Action::Move);
            }
            if matches!(selected, Some(Action::Copy | Action::Move)) {
                selected = Some(
                    if sources
                        .iter()
                        .all(|s| s.device == t.device && s.parent_writable)
                    {
                        Action::Move
                    } else {
                        Action::Copy
                    },
                );
            }
            target = Some(t);
        }
        Destination::Trash => {
            allowed.retain(|a| matches!(a, Action::Move | Action::Ask));
            if sources.iter().any(|s| !s.parent_writable) {
                return Err(bad("Source cannot be moved to trash"));
            }
        }
        Destination::Executable(path) => {
            let t = receipt(path.clone())?;
            if t.directory
                || (std::fs::metadata(path)?.mode() & 0o111 == 0
                    && path.extension().is_none_or(|e| e != "desktop"))
            {
                return Err(bad("Destination is not executable"));
            }
            allowed.retain(|a| {
                matches!(
                    a,
                    Action::Copy | Action::Move | Action::Link | Action::Private
                )
            });
            target = Some(t);
        }
    }
    let selected = selected
        .filter(|a| allowed.contains(a))
        .or_else(|| {
            [
                Action::Ask,
                Action::Copy,
                Action::Link,
                Action::Move,
                Action::Private,
            ]
            .into_iter()
            .find(|a| allowed.contains(a))
        })
        .ok_or_else(|| bad("No supported drop action"))?;
    Ok(Qualified {
        destination,
        target,
        sources,
        allowed,
        selected,
    })
}
impl Qualified {
    pub fn current(&self) -> io::Result<()> {
        for s in &self.sources {
            s.current()?;
        }
        if let Some(t) = &self.target {
            t.current()?;
            if t.directory && !writable(&t.path) {
                return Err(bad("Drop destination is no longer writable"));
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    pub id: u64,
    pub key: String,
    pub uri: String,
    pub cell: Cell,
    pub page: u16,
}
pub fn cell_at(grid: &Grid, point: [f64; 2]) -> Option<(Cell, u16)> {
    if point.iter().any(|n| !n.is_finite() || *n < 0.0) {
        return None;
    }
    let page_height = grid.area.height.max(grid.slot[1]);
    let page = (point[1] / f64::from(page_height)).floor();
    if page > u16::MAX as f64 {
        return None;
    }
    let x = point[0] - f64::from(grid.margin[0]);
    let y = point[1] - page * f64::from(page_height) - f64::from(grid.margin[1]);
    if x < 0.0 || y < 0.0 {
        return None;
    }
    let col = (x / f64::from(grid.slot[0] + grid.gap[0])).floor() as u16;
    let row = (y / f64::from(grid.slot[1] + grid.gap[1])).floor() as u16;
    (row < grid.rows
        && col < grid.cols
        && x % f64::from(grid.slot[0] + grid.gap[0]) < f64::from(grid.slot[0])
        && y % f64::from(grid.slot[1] + grid.gap[1]) < f64::from(grid.slot[1]))
    .then_some((Cell { row, col }, page as u16))
}
pub fn placement(
    selected: &[Icon],
    anchor: u64,
    grid: &Grid,
    target: (Cell, u16),
    occupied: &[Icon],
) -> io::Result<BTreeMap<u64, Cell>> {
    if selected.is_empty()
        || selected.len() > 1024
        || target.1 != 0
        || selected.iter().any(|i| i.page != selected[0].page)
    {
        return Err(bad(
            "Drag requires admitted cells on the first position page",
        ));
    }
    let origin = selected
        .iter()
        .find(|i| i.id == anchor)
        .ok_or_else(|| bad("Drag anchor retired"))?;
    let mut out = BTreeMap::new();
    let mut used = BTreeSet::new();
    for icon in selected {
        let row = i32::from(target.0.row) + i32::from(icon.cell.row) - i32::from(origin.cell.row);
        let col = i32::from(target.0.col) + i32::from(icon.cell.col) - i32::from(origin.cell.col);
        if row < 0 || col < 0 || row >= i32::from(grid.rows) || col >= i32::from(grid.cols) {
            return Err(bad("Selected group does not fit the target grid"));
        }
        let cell = Cell {
            row: row as u16,
            col: col as u16,
        };
        if !used.insert(cell)
            || occupied
                .iter()
                .any(|o| o.page == 0 && o.cell == cell && !selected.iter().any(|s| s.id == o.id))
        {
            return Err(bad("Drop cell is occupied"));
        }
        if out.insert(icon.id, cell).is_some() {
            return Err(bad("Duplicate dragged identity"));
        }
    }
    Ok(out)
}
pub fn basename(name: &str) -> io::Result<&str> {
    if name.is_empty()
        || name.len() > 200
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        Err(bad("Invalid direct-save filename"))
    } else {
        Ok(name)
    }
}

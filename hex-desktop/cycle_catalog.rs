//! Module: hexface.hex_desktop.cycle_catalog
//! Purpose: Discover bounded, revision-qualified wallpaper directories off the UI thread.
//! Created: 2026-12-09
//! Architecture: One joined observer, one newest source set, one snapshot slot. MIME/signature
//! admission follows installed codec capabilities; complete decoding remains the XD11 boundary.
use super::{
    Result,
    backdrop_loader::Revision,
    cycling::{Identity, Item},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
pub const MAX_ENTRIES: usize = 8192;
pub const MAX_ITEMS: usize = 512;
const HEADER: usize = 4096;
const SCAN: Duration = Duration::from_millis(500);
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Directory(PathBuf),
    Explicit(Vec<PathBuf>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub key: String,
    pub items: std::result::Result<Vec<Item>, String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Directory {
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
fn directory(path: &Path) -> Result<Directory> {
    let m = std::fs::metadata(path)?;
    if !m.is_dir() {
        return Err("Wallpaper catalog is not a directory".into());
    }
    Ok(Directory {
        device: m.dev(),
        inode: m.ino(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}
fn item(path: PathBuf) -> Item {
    let revision = Revision::observe(&path);
    let identity = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.is_file())
        .map_or_else(
            || Identity::Unavailable(path.clone()),
            |m| Identity::File(m.dev(), m.ino()),
        );
    Item {
        path,
        identity,
        revision,
    }
}
#[derive(Clone, Debug)]
enum Token {
    Dot,
    Number(String, usize),
    Text(String),
}
fn tokens(name: &str) -> Vec<Token> {
    let mut out = vec![];
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.peek().copied() {
        if c == '.' {
            chars.next();
            out.push(Token::Dot);
        } else if c.is_ascii_digit() {
            let mut digits = String::new();
            while let Some(c) = chars.next_if(char::is_ascii_digit) {
                digits.push(c);
            }
            let stripped = digits.trim_start_matches('0');
            out.push(Token::Number(
                stripped.into(),
                digits.len() - stripped.len(),
            ));
        } else {
            let mut text = String::new();
            while let Some(c) = chars.next_if(|c| *c != '.' && !c.is_ascii_digit()) {
                text.push(c);
            }
            out.push(Token::Text(text));
        }
    }
    out
}
/// Filename dots and ASCII numeric runs are special; text chunks use the installed SDK's
/// captured locale collation. Equal locale keys receive a deterministic literal tie break.
pub fn sort_paths(paths: &mut [PathBuf]) -> Result<()> {
    use crate::column_store::{
        ColumnIter, ColumnListStore, ColumnSortColumn, ColumnType, ColumnValue,
    };
    let parsed = paths
        .iter()
        .map(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(tokens)
                .ok_or("Wallpaper filename is not UTF-8")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let chunks = parsed
        .iter()
        .flatten()
        .filter_map(|t| {
            if let Token::Text(s) = t {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect::<BTreeSet<_>>();
    if chunks.len() > 8192 || parsed.iter().map(Vec::len).sum::<usize>() > 32768 {
        return Err("Wallpaper collation exceeds its token budget".into());
    }
    let model = ColumnListStore::new(&[ColumnType::String])?;
    for chunk in chunks {
        model.insert_with_values(-1, &[(0, ColumnValue::String(Some(chunk)))])?;
    }
    model.set_sort_column_id(
        ColumnSortColumn::Column(0),
        crate::tree_model_sort::TreeSortOrder::Ascending,
    )?;
    let mut ranks = BTreeMap::new();
    let mut iter = ColumnIter::invalid();
    if model.get_iter_first(&mut iter)? {
        loop {
            if let ColumnValue::String(Some(s)) = model.get_value(&iter, 0)? {
                let n = ranks.len();
                ranks.insert(s, n);
            }
            if !model.iter_next(&mut iter)? {
                break;
            }
        }
    }
    let mut order = (0..paths.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| {
        let mut zeros = std::cmp::Ordering::Equal;
        for (x, y) in parsed[a].iter().zip(&parsed[b]) {
            let class = |t: &Token| match t {
                Token::Dot => 0,
                Token::Number(..) => 1,
                Token::Text(..) => 2,
            };
            let cmp = match (x, y) {
                (Token::Dot, Token::Dot) => std::cmp::Ordering::Equal,
                (Token::Number(x, zx), Token::Number(y, zy)) => {
                    if zeros.is_eq() {
                        zeros = zx.cmp(zy);
                    }
                    x.len().cmp(&y.len()).then(x.cmp(y))
                }
                (Token::Text(x), Token::Text(y)) => ranks[x].cmp(&ranks[y]),
                _ => class(x).cmp(&class(y)),
            };
            if !cmp.is_eq() {
                return cmp;
            }
        }
        parsed[a]
            .len()
            .cmp(&parsed[b].len())
            .then(zeros)
            .then(paths[a].cmp(&paths[b]))
    });
    let sorted = order
        .into_iter()
        .map(|n| paths[n].clone())
        .collect::<Vec<_>>();
    paths.clone_from_slice(&sorted);
    Ok(())
}
fn admitted(path: &Path, cancel: &impl Fn() -> bool) -> Result<bool> {
    if cancel() {
        return Err("Wallpaper catalog cancelled".into());
    }
    let m = std::fs::metadata(path)?;
    if !m.is_file() || m.len() == 0 || m.len() > super::backdrop_loader::MAX_BYTES as u64 {
        return Ok(false);
    }
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(path)?;
    let handle = f.metadata()?;
    if !handle.is_file() || handle.dev() != m.dev() || handle.ino() != m.ino() {
        return Err("Wallpaper candidate changed during admission".into());
    }
    let mut data = vec![0u8; HEADER];
    let mut length = 0;
    while length < HEADER {
        if cancel() {
            return Err("Wallpaper catalog cancelled".into());
        }
        let n = f.read(&mut data[length..])?;
        if n == 0 {
            break;
        }
        length += n;
    }
    data.truncate(length);
    let header = data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(&[0xff, 0xd8])
        || data.starts_with(b"GIF8")
        || data.starts_with(b"GdkP")
        || crate::xpm::is_xpm(&data)
        || crate::svg::is_svg(&data);
    // The source qualifies MIME types rather than decoding every directory member. Keep that
    // boundary: named malformed images are diagnosed by the full loader when selected.
    let named = path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        ["png", "jpg", "jpeg", "gif", "xpm", "svg", "pixdata"]
            .contains(&s.to_ascii_lowercase().as_str())
    });
    Ok(header || named)
}
pub fn scan(source: &Source, cancel: impl Fn() -> bool) -> Result<Vec<Item>> {
    match source {
        Source::Explicit(paths) => {
            if paths.iter().any(|p| !p.is_absolute()) {
                return Err("Wallpaper catalog paths must be absolute".into());
            }
            if paths.len() > MAX_ITEMS {
                return Err("Explicit wallpaper catalog exceeds its item limit".into());
            }
            if cancel() {
                return Err("Wallpaper catalog cancelled".into());
            }
            Ok(paths.iter().cloned().map(item).collect())
        }
        Source::Directory(path) => {
            if !path.is_absolute() {
                return Err("Wallpaper directory must be absolute".into());
            }
            let before = directory(path)?;
            let begin = Instant::now();
            let mut paths = vec![];
            let mut bytes = 0usize;
            for (n, entry) in std::fs::read_dir(path)?.enumerate() {
                if cancel() {
                    return Err("Wallpaper catalog cancelled".into());
                }
                if n >= MAX_ENTRIES || begin.elapsed() > Duration::from_secs(2) {
                    return Err("Wallpaper directory exceeds its entry/time budget".into());
                }
                let path = entry?.path();
                bytes += path.as_os_str().len();
                if bytes > 1024 * 1024 {
                    return Err("Wallpaper directory name budget exceeded".into());
                }
                if !path
                    .as_os_str()
                    .to_str()
                    .is_some_and(|s| !s.chars().any(char::is_control))
                {
                    continue;
                }
                match admitted(&path, &cancel) {
                    Ok(true) => {
                        paths.push(path);
                        if paths.len() > MAX_ITEMS {
                            return Err("Wallpaper directory exceeds its candidate limit".into());
                        }
                    }
                    Ok(false) => (),
                    Err(e) => {
                        if directory(match source {
                            Source::Directory(p) => p,
                            _ => unreachable!(),
                        })? != before
                        {
                            return Err("Wallpaper directory changed while enumerating".into());
                        }
                        if cancel() {
                            return Err(e);
                        } /* transient/unreadable entry remains ineligible */
                    }
                }
            }
            sort_paths(&mut paths)?;
            let items = paths.into_iter().map(item).collect::<Vec<_>>();
            if before != directory(path)? {
                return Err("Wallpaper directory replaced or changed while enumerating".into());
            }
            Ok(items)
        }
    }
}
struct State {
    sources: Vec<(String, Source)>,
    snapshot: Option<(u64, Vec<Catalog>)>,
    dirty: bool,
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    wanted: AtomicU64,
    stop: AtomicBool,
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                sources: vec![],
                snapshot: None,
                dirty: false,
            }),
            wake: Condvar::new(),
            wanted: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let actor = shared.clone();
        let thread = std::thread::Builder::new()
            .name("hex-desktop-catalog".into())
            .spawn(move || run(actor))
            .expect("wallpaper catalog worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn submit(&self, sources: Vec<(String, Source)>) -> Result<()> {
        if sources.len() > 64 {
            return Err("Too many wallpaper catalogs".into());
        }
        if self.shared.stop.load(Ordering::SeqCst) {
            return Err("Wallpaper catalog worker stopped".into());
        }
        let mut keys = BTreeSet::new();
        if sources
            .iter()
            .any(|(k, _)| k.is_empty() || k.len() > 1024 || !keys.insert(k))
        {
            return Err("Invalid or duplicate wallpaper catalog key".into());
        }
        let mut s = self
            .shared
            .state
            .lock()
            .map_err(|_| "Wallpaper catalog worker poisoned")?;
        if s.sources != sources {
            s.sources = sources;
            s.snapshot = None;
            s.dirty = true;
            self.shared.wanted.fetch_add(1, Ordering::SeqCst);
            self.shared.wake.notify_one();
        }
        Ok(())
    }
    pub fn poll(&self) -> Option<Vec<Catalog>> {
        let mut s = self.shared.state.lock().ok()?;
        s.snapshot
            .take()
            .filter(|(g, _)| *g == self.shared.wanted.load(Ordering::SeqCst))
            .map(|(_, c)| c)
    }
    pub fn cancel(&self) {
        if let Ok(mut s) = self.shared.state.lock() {
            s.sources.clear();
            s.snapshot = None;
            s.dirty = true;
            self.shared.wanted.fetch_add(1, Ordering::SeqCst);
            self.shared.wake.notify_one();
        }
    }
    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.cancel();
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
fn run(shared: Arc<Shared>) {
    let mut last: Option<(u64, Vec<Catalog>)> = None;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let mut s = shared.state.lock().unwrap();
        if !s.dirty {
            let (next, _) = shared.wake.wait_timeout(s, SCAN).unwrap();
            s = next;
        }
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let generation = shared.wanted.load(Ordering::SeqCst);
        let sources = s.sources.clone();
        s.dirty = false;
        drop(s);
        let cancelled = || {
            shared.stop.load(Ordering::SeqCst) || shared.wanted.load(Ordering::SeqCst) != generation
        };
        let catalogs = sources
            .into_iter()
            .map(|(key, source)| Catalog {
                key,
                items: scan(&source, &cancelled).map_err(|e| e.to_string()),
            })
            .collect::<Vec<_>>();
        if cancelled() {
            continue;
        }
        let mut s = shared.state.lock().unwrap();
        if cancelled() {
            continue;
        }
        if last.as_ref() != Some(&(generation, catalogs.clone())) {
            last = Some((generation, catalogs.clone()));
            s.snapshot = Some((generation, catalogs));
        }
    }
}

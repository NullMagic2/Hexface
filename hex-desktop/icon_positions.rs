//! Module: hexface.hex_desktop.icon_positions
//! Purpose: Own the source monitor/icon YAML model and transactional position persistence.
//! Created: 2026-12-09
//! Architecture: Bounded schema-only YAML, pinned no-follow parent handles, cooperative writer
//! lease, exact preimage comparison and atomic rename. A joined actor coalesces saves for one
//! second. Rename is the commit point: later directory-sync failure is an explicit warning.
use super::{
    icon_grid::Cell,
    icon_metadata::Stamp,
    position_yaml::{self, Node},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const MAX_BYTES: usize = 1024 * 1024;
const NOFOLLOW: i32 = 0x20000;
const DIRECTORY: i32 = 0x10000;
const NONBLOCK: i32 = 0x800;
/// Shapes count as equal within one part in this many, as scaling rounds sizes.
const SHAPE_TOLERANCE: i64 = 100;
/// A writer holds its lock for moments. One this old was left by a program that died.
const LOCK_LIFE: Duration = Duration::from_secs(60);
static NEXT: AtomicU64 = AtomicU64::new(0);
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub id: String,
    pub display_name: String,
    pub geometry: [i32; 4],
}
/// A connected monitor, in any unit of length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub id: String,
    pub size: [i32; 2],
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub cell: Cell,
    pub last_seen: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub level: u8,
    pub monitors: BTreeMap<String, Monitor>,
    pub icons: BTreeMap<String, Position>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    pub configs: Vec<Config>,
}
fn map(n: &Node) -> io::Result<&BTreeMap<String, Node>> {
    match n {
        Node::Map(m) => Ok(m),
        _ => Err(bad("Position mapping required")),
    }
}
fn seq(n: &Node) -> io::Result<&Vec<Node>> {
    match n {
        Node::Seq(v) => Ok(v),
        _ => Err(bad("Position sequence required")),
    }
}
fn fields(m: &BTreeMap<String, Node>, allowed: &[&str]) -> io::Result<()> {
    if m.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(bad("Unknown position schema key"));
    }
    Ok(())
}
fn get<'a>(m: &'a BTreeMap<String, Node>, k: &str) -> io::Result<&'a Node> {
    m.get(k)
        .ok_or_else(|| bad(format!("Missing position field {k}")))
}
fn string(n: &Node) -> io::Result<String> {
    match n {
        Node::Scalar(s, _)
            if !s.is_empty() && s.len() <= 4096 && !s.chars().any(|c| c == '\0' || c == '\r') =>
        {
            Ok(s.clone())
        }
        _ => Err(bad("Invalid position string")),
    }
}
fn number(n: &Node) -> io::Result<i128> {
    match n {
        Node::Scalar(s, false) => s.parse().map_err(bad),
        _ => Err(bad("Position number must be an unquoted decimal integer")),
    }
}
impl Document {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let root = position_yaml::parse(bytes)?;
        let root = map(&root)?;
        fields(root, &["configs"])?;
        let configs = seq(get(root, "configs")?)?;
        if configs.len() > 64 {
            return Err(bad("Position config bound"));
        }
        let mut out = vec![];
        let mut total = 0;
        for config in configs {
            let c = map(config)?;
            fields(c, &["level", "monitors", "icons"])?;
            let level = u8::try_from(number(get(c, "level")?)?).map_err(bad)?;
            if level > 1 {
                return Err(bad("Invalid source position level"));
            }
            let mut monitors = BTreeMap::new();
            let source_monitors = c.get("monitors").map(seq).transpose()?;
            if source_monitors.is_some_and(|m| m.len() > 64) {
                return Err(bad("Position monitor bound"));
            }
            for m in source_monitors.into_iter().flatten() {
                let m = map(m)?;
                fields(m, &["id", "display_name", "geometry"])?;
                let id = string(get(m, "id")?)?;
                let display_name = string(get(m, "display_name")?)?;
                let g = map(get(m, "geometry")?)?;
                fields(g, &["x", "y", "width", "height"])?;
                let mut geometry = [0; 4];
                for (i, k) in ["x", "y", "width", "height"].iter().enumerate() {
                    geometry[i] = i32::try_from(number(get(g, k)?)?).map_err(bad)?;
                }
                if geometry[0] == i32::MIN
                    || geometry[1] == i32::MIN
                    || geometry[2] <= 0
                    || geometry[3] <= 0
                {
                    return Err(bad("Non-positive monitor geometry"));
                }
                if monitors
                    .insert(
                        id.clone(),
                        Monitor {
                            id,
                            display_name,
                            geometry,
                        },
                    )
                    .is_some()
                {
                    return Err(bad("Duplicate monitor identity"));
                }
            }
            let mut icons = BTreeMap::new();
            if let Some(n) = c.get("icons") {
                for (id, p) in map(n)? {
                    if id.is_empty() || id.len() > 16384 || id.contains('\0') {
                        return Err(bad("Invalid icon identity"));
                    }
                    let p = map(p)?;
                    fields(p, &["row", "col", "last_seen"])?;
                    let row = u16::try_from(number(get(p, "row")?)?).map_err(bad)?;
                    let col = u16::try_from(number(get(p, "col")?)?).map_err(bad)?;
                    if row > 32766 || col > 32766 {
                        return Err(bad("Position coordinate bound"));
                    }
                    let last_seen = p.get("last_seen").map(number).transpose()?.unwrap_or(0);
                    let last_seen = u64::try_from(last_seen).map_err(bad)?;
                    icons.insert(
                        id.clone(),
                        Position {
                            cell: Cell { row, col },
                            last_seen,
                        },
                    );
                    total += 1;
                    if total > 4096 {
                        return Err(bad("Position icon count bound"));
                    }
                }
            }
            out.push(Config {
                level,
                monitors,
                icons,
            });
        }
        Ok(Self { configs: out })
    }
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut s = String::from("configs:");
        if self.configs.is_empty() {
            s.push_str(" []\n");
        } else {
            s.push('\n');
        }
        for c in &self.configs {
            s.push_str(&format!("- level: {}\n  monitors:", c.level));
            if c.monitors.is_empty() {
                s.push_str(" []\n");
            } else {
                s.push('\n');
            }
            for m in c.monitors.values() {
                s.push_str(&format!("  - id: {}\n    display_name: {}\n    geometry:\n      x: {}\n      y: {}\n      width: {}\n      height: {}\n",serde_json::to_string(&m.id)?,serde_json::to_string(&m.display_name)?,m.geometry[0],m.geometry[1],m.geometry[2],m.geometry[3]));
            }
            s.push_str("  icons:");
            if c.icons.is_empty() {
                s.push_str(" {}\n");
            } else {
                s.push('\n');
            }
            for (id, p) in &c.icons {
                s.push_str(&format!(
                    "    {}:\n      row: {}\n      col: {}\n",
                    serde_json::to_string(id)?,
                    p.cell.row,
                    p.cell.col
                ));
                if p.last_seen != 0 {
                    s.push_str(&format!("      last_seen: {}\n", p.last_seen));
                }
            }
        }
        if s.len() > MAX_BYTES {
            return Err(bad("Serialized position byte bound"));
        }
        let bytes = s.into_bytes();
        if Self::parse(&bytes)? != *self {
            return Err(bad("Position serialization round-trip mismatch"));
        }
        Ok(bytes)
    }
    pub fn config(&self, id: &str) -> io::Result<Option<usize>> {
        let matches = self
            .configs
            .iter()
            .enumerate()
            .filter(|(_, c)| c.monitors.contains_key(id))
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [] => Ok(None),
            [n] => Ok(Some(*n)),
            _ => Err(bad(
                "Ambiguous saved monitor identity; layout assignment requires XD23",
            )),
        }
    }
    pub fn ensure(&mut self, m: Monitor, primary: bool) -> io::Result<usize> {
        if let Some(i) = self.config(&m.id)? {
            self.configs[i].monitors.insert(m.id.clone(), m);
            return Ok(i);
        }
        if self.configs.len() >= 64 {
            return Err(bad("Position config capacity"));
        }
        self.configs.push(Config {
            level: u8::from(!primary),
            monitors: BTreeMap::from([(m.id.clone(), m)]),
            icons: BTreeMap::new(),
        });
        Ok(self.configs.len() - 1)
    }
    /// The connected screen a saved list belongs to, and whether it names that screen.
    /// One monitor has another name in each login, so a list whose monitors are all absent
    /// goes to a screen of its shape and role, or else to the primary one.
    fn screen<'a>(config: &Config, screens: &'a [Screen]) -> Option<(&'a Screen, bool)> {
        let named = |s: &&Screen| config.monitors.contains_key(&s.id);
        let alike = |s: &&Screen| {
            s.primary == (config.level == 0)
                && config.monitors.values().any(|m| {
                    let [a, b] = [
                        i64::from(m.geometry[2]) * i64::from(s.size[1]),
                        i64::from(m.geometry[3]) * i64::from(s.size[0]),
                    ];
                    (a - b).abs() * SHAPE_TOLERANCE <= a
                })
        };
        if let Some(screen) = screens.iter().find(named) {
            return Some((screen, true));
        }
        screens
            .iter()
            .find(alike)
            .or_else(|| screens.iter().find(|s| s.primary))
            .map(|s| (s, false))
    }

    /// Where an icon with one of these keys was left. A list naming a connected screen
    /// counts before the others.
    fn find<'a>(&self, keys: &[&str], screens: &'a [Screen]) -> Option<(&'a Screen, bool, Cell)> {
        self.configs
            .iter()
            .filter_map(|c| {
                let position = keys.iter().find_map(|k| c.icons.get(*k))?;
                let (screen, named) = Self::screen(c, screens)?;
                Some((screen, named, position.cell))
            })
            .min_by_key(|(_, named, _)| !named)
    }

    /// The connected screen that shows an icon with one of these keys.
    pub fn owner<'a>(&self, keys: &[&str], screens: &'a [Screen]) -> Option<&'a str> {
        self.find(keys, screens).map(|(s, _, _)| s.id.as_str())
    }

    /// The saved cells of these icons on one screen. Where two want the same cell, the one
    /// saved for this very screen has it.
    pub fn cells<'k>(
        &self,
        screen: &str,
        screens: &[Screen],
        icons: impl IntoIterator<Item = (&'k str, Vec<&'k str>)>,
    ) -> BTreeMap<String, Cell> {
        let (named, others): (Vec<_>, Vec<_>) = icons
            .into_iter()
            .filter_map(|(id, keys)| {
                let (s, named, cell) = self.find(&keys, screens)?;
                (s.id == screen).then_some((id, named, cell))
            })
            .partition(|(_, named, _)| *named);
        let mut taken = BTreeSet::new();
        named
            .into_iter()
            .chain(others)
            .filter(|(_, _, cell)| taken.insert(*cell))
            .map(|(id, _, cell)| (id.to_owned(), cell))
            .collect()
    }

    /// Forget where these icons were, in every list: positions of other screens are used too.
    pub fn forget(&mut self, keys: &BTreeSet<String>) {
        for config in &mut self.configs {
            config.icons.retain(|key, _| !keys.contains(key));
        }
    }

    /// Remember an icon in one list and forget where any other had it.
    pub fn keep(&mut self, index: usize, key: &str, uri: &str, cell: Cell) {
        for config in &mut self.configs {
            config.icons.remove(key);
            config.icons.remove(uri);
        }
        if let Some(config) = self.configs.get_mut(index) {
            config
                .icons
                .insert(key.into(), Position { cell, last_seen: 0 });
        }
    }
}
fn directory(path: &Path, create: bool) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(bad("Position directory must be absolute"));
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | DIRECTORY)
        .open("/")?;
    for part in path.components() {
        let name = match part {
            std::path::Component::RootDir => continue,
            std::path::Component::Normal(n) => n,
            _ => return Err(bad("Position directory must be normalized")),
        };
        let p = anchored(&dir, name);
        match OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW | DIRECTORY)
            .open(&p)
        {
            Ok(n) => dir = n,
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let mut b = std::fs::DirBuilder::new();
                b.mode(0o700);
                b.create(&p)?;
                dir = OpenOptions::new()
                    .read(true)
                    .custom_flags(NOFOLLOW | DIRECTORY)
                    .open(p)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(dir)
}
fn anchored(dir: &File, name: impl AsRef<Path>) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    stamp: Stamp,
    bytes: Vec<u8>,
}
fn read(dir: &File, name: &std::ffi::OsStr) -> io::Result<Option<Version>> {
    let path = anchored(dir, Path::new(name));
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let m = file.metadata()?;
    if !m.is_file()
        || m.len() > MAX_BYTES as u64
        || m.nlink() != 1
        || m.uid() != std::fs::metadata("/proc/self")?.uid()
    {
        return Err(bad("Position target type/owner/link/size refused"));
    }
    let mut bytes = vec![];
    (&mut file)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES || Stamp::of(&file.metadata()?) != Stamp::of(&m) {
        return Err(bad("Position target changed during read"));
    }
    Ok(Some(Version {
        stamp: Stamp::of(&m),
        bytes,
    }))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    Open,
    Write,
    Sync,
    Rename,
    DirectorySync,
    CommittedMetadata,
}
#[derive(Clone, Debug)]
pub struct Outcome {
    pub version: Version,
    pub durable: bool,
    pub warning: Option<String>,
}
pub struct Store {
    path: PathBuf,
    pub version: Option<Version>,
}
/// Read the bounded owned file without interpreting its schema (legacy import/recovery only).
pub fn owned_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let parent = path.parent().ok_or_else(|| bad("Position parent"))?;
    match directory(parent, false) {
        Ok(d) => Ok(read(
            &d,
            path.file_name().ok_or_else(|| bad("Position filename"))?,
        )?
        .map(|v| v.bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
impl Store {
    pub fn open(path: PathBuf) -> io::Result<(Self, Document)> {
        let parent = path.parent().ok_or_else(|| bad("Position parent"))?;
        let name = path.file_name().ok_or_else(|| bad("Position filename"))?;
        let version = match directory(parent, false) {
            Ok(d) => read(&d, name)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let doc = version
            .as_ref()
            .map(|v| Document::parse(&v.bytes))
            .transpose()?
            .unwrap_or_default();
        Ok((Self { path, version }, doc))
    }
    /// Preserve invalid bytes in a private, synced source-style backup. The original remains
    /// untouched and read-only until a native recovery action explicitly replaces this preimage.
    pub fn backup_invalid(path: PathBuf) -> io::Result<(Self, PathBuf)> {
        let parent = path.parent().ok_or_else(|| bad("Position parent"))?;
        let dir = directory(parent, false)?;
        let name = path.file_name().ok_or_else(|| bad("Position filename"))?;
        let version = read(&dir, name)?.ok_or_else(|| bad("Invalid position file vanished"))?;
        if Document::parse(&version.bytes).is_ok() {
            return Err(bad("Position input is valid; reload required"));
        }
        let stem = Path::new(name)
            .file_stem()
            .and_then(|v| v.to_str())
            .ok_or_else(|| bad("Position recovery filename"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(bad)?
            .as_nanos();
        let backup_name = format!(
            "{stem}.invalid-{now}-{}.yaml",
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let anchored_backup = anchored(&dir, &backup_name);
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(NOFOLLOW)
            .open(&anchored_backup)?;
        let result = (|| -> io::Result<()> {
            out.write_all(&version.bytes)?;
            out.sync_all()?;
            let current = directory(parent, false)?;
            if current.metadata()?.dev() != dir.metadata()?.dev()
                || current.metadata()?.ino() != dir.metadata()?.ino()
                || read(&dir, name)?.as_ref() != Some(&version)
            {
                return Err(bad("Invalid position preimage changed during backup"));
            }
            dir.sync_all()?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(anchored_backup);
            return Err(e);
        }
        Ok((
            Self {
                path: path.clone(),
                version: Some(version),
            },
            parent.join(backup_name),
        ))
    }
    pub fn save(&mut self, doc: &Document, fault: Fault) -> io::Result<Outcome> {
        let bytes = doc.encode()?;
        if fault == Fault::Open {
            return Err(bad("Injected position open failure"));
        }
        let parent = self.path.parent().ok_or_else(|| bad("Position parent"))?;
        let name = self
            .path
            .file_name()
            .ok_or_else(|| bad("Position filename"))?;
        let dir = directory(parent, true)?;
        let lock_name = format!(".{}.hexface-lock", name.to_string_lossy());
        let lock_path = anchored(&dir, &lock_name);
        let abandoned = std::fs::symlink_metadata(&lock_path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > LOCK_LIFE));
        if abandoned {
            std::fs::remove_file(&lock_path)?;
        }
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(NOFOLLOW)
            .open(&lock_path)?;
        let lock_stamp = Stamp::of(&lock.metadata()?);
        let token = format!(
            ".hexface-positions-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(bad)?
                .as_nanos()
        );
        let temp = anchored(&dir, &token);
        let mut own_temp = None;
        let result = (|| -> io::Result<Outcome> {
            if read(&dir, name)? != self.version {
                return Err(bad("Position target changed; reload required"));
            }
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(NOFOLLOW)
                .open(&temp)?;
            own_temp = Some(Stamp::of(&out.metadata()?));
            if fault == Fault::Write {
                return Err(bad("Injected position write failure"));
            }
            out.write_all(&bytes)?;
            if fault == Fault::Sync {
                return Err(bad("Injected position sync failure"));
            }
            out.sync_all()?;
            let current = directory(parent, false)?;
            let a = dir.metadata()?;
            let b = current.metadata()?;
            if a.dev() != b.dev() || a.ino() != b.ino() {
                return Err(bad("Position parent redirected"));
            }
            if read(&dir, name)? != self.version {
                return Err(bad("Position target changed before commit"));
            }
            if fault == Fault::Rename {
                return Err(bad("Injected position rename failure"));
            }
            let before_commit = Stamp::of(&out.metadata()?);
            std::fs::rename(&temp, anchored(&dir, Path::new(name)))?;
            own_temp = None;
            // A committed write is not returned as a rolled-back error if directory durability fails.
            let durability = if fault == Fault::DirectorySync {
                Err(bad("Injected directory sync failure"))
            } else {
                dir.sync_all()
            };
            let receipt = if fault == Fault::CommittedMetadata {
                Err(bad("Injected committed-file metadata failure"))
            } else {
                out.metadata()
            };
            let mut warnings = vec![];
            if let Err(error) = &durability {
                warnings.push(format!("directory durability unconfirmed: {error}"));
            }
            let stamp = match receipt {
                Ok(metadata) => Stamp::of(&metadata),
                Err(error) => {
                    warnings.push(format!(
                        "receipt metadata unavailable; reload before saving again: {error}"
                    ));
                    before_commit
                }
            };
            let version = Version {
                stamp,
                bytes: bytes.clone(),
            };
            self.version = Some(version.clone());
            Ok(Outcome {
                version,
                durable: durability.is_ok(),
                warning: (!warnings.is_empty())
                    .then(|| format!("Position file committed; {}", warnings.join("; "))),
            })
        })();
        if own_temp.is_some()
            && std::fs::symlink_metadata(&temp).ok().is_some_and(|m| {
                own_temp
                    .as_ref()
                    .is_some_and(|s| s.0 == m.dev() && s.1 == m.ino())
            })
        {
            let _ = std::fs::remove_file(&temp);
        }
        if Stamp::at(&lock_path) == Some(lock_stamp) {
            let _ = std::fs::remove_file(&lock_path);
        }
        drop(lock);
        result
    }
}
#[derive(Clone, Debug)]
pub struct Update {
    pub document: Document,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub saved: bool,
    pub read_only: bool,
    pub backup: Option<PathBuf>,
}
struct State {
    pending: Option<Document>,
    update: Option<Update>,
    reload: bool,
    recover: bool,
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new(path: PathBuf) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: None,
                update: None,
                reload: true,
                recover: false,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let state = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-positions".into())
            .spawn(move || run(path, state))
            .expect("position worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn submit(&self, doc: Document) -> io::Result<()> {
        doc.encode()?;
        let mut state = self.shared.state.lock().map_err(bad)?;
        if self.shared.stop.load(Ordering::SeqCst) {
            return Err(bad("Position writer stopped"));
        }
        state.pending = Some(doc);
        self.shared.wake.notify_one();
        Ok(())
    }
    pub fn recover(&self) {
        let mut s = self.shared.state.lock().unwrap();
        if self.shared.stop.load(Ordering::SeqCst) {
            return;
        }
        s.pending = None;
        s.recover = true;
        self.shared.wake.notify_one();
    }
    pub fn reload(&self) {
        let mut s = self.shared.state.lock().unwrap();
        if self.shared.stop.load(Ordering::SeqCst) {
            return;
        }
        s.pending = None;
        s.reload = true;
        self.shared.wake.notify_one();
    }
    pub fn poll(&self) -> Option<Update> {
        self.shared.state.lock().ok()?.update.take()
    }
    pub fn shutdown(&mut self) {
        {
            // Submission and retirement share one admission lock, including the final flush.
            let _state = self.shared.state.lock().unwrap();
            self.shared.stop.store(true, Ordering::SeqCst);
        }
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
            super::shared_positions::finish();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn run(path: PathBuf, shared: Arc<Shared>) {
    let mut store = None;
    let mut document = Document::default();
    let mut due = None;
    let mut dirty = None;
    let mut recovery: Option<Store> = None;
    let mut backup = None;
    loop {
        let mut state = shared.state.lock().unwrap();
        if state.reload {
            state.reload = false;
            dirty = None;
            due = None;
            recovery = None;
            backup = None;
            match Store::open(path.clone()) {
                Ok((s, d)) => {
                    store = Some(s);
                    document = d;
                    state.update = Some(Update {
                        document: document.clone(),
                        error: None,
                        warning: None,
                        saved: false,
                        read_only: false,
                        backup: backup.clone(),
                    });
                }
                Err(e) => {
                    store = None;
                    if let Ok((raw, copy)) = Store::backup_invalid(path.clone()) {
                        recovery = Some(raw);
                        backup = Some(copy);
                    }
                    state.update = Some(Update {
                        document: document.clone(),
                        error: Some(e.to_string()),
                        warning: None,
                        saved: false,
                        read_only: true,
                        backup: backup.clone(),
                    });
                }
            }
        }
        if state.recover {
            state.recover = false;
            state.pending = None;
            dirty = None;
            due = None;
            drop(state);
            let result = recovery
                .as_mut()
                .ok_or_else(|| bad("No unchanged invalid-file recovery receipt"))
                .and_then(|raw| raw.save(&Document::default(), Fault::None));
            let mut state = shared.state.lock().unwrap();
            match result {
                Ok(out) => {
                    store = recovery.take();
                    document = Document::default();
                    state.update = Some(Update {
                        document: document.clone(),
                        error: None,
                        warning: out.warning,
                        saved: true,
                        read_only: false,
                        backup: backup.clone(),
                    });
                }
                Err(e) => {
                    state.update = Some(Update {
                        document: document.clone(),
                        error: Some(e.to_string()),
                        warning: None,
                        saved: false,
                        read_only: true,
                        backup: backup.clone(),
                    })
                }
            }
            drop(state);
            continue;
        }
        if let Some(d) = state.pending.take() {
            dirty = Some(d);
            if due.is_none() {
                due = Some(Instant::now() + Duration::from_secs(1));
            }
        }
        let stop = shared.stop.load(Ordering::SeqCst);
        if dirty.is_some() && (stop || due.is_some_and(|t| Instant::now() >= t)) {
            let d = dirty.take().unwrap();
            due = None;
            drop(state);
            let result = store
                .as_mut()
                .ok_or_else(|| bad("Position file is read-only until a valid reload"))
                .and_then(|s| s.save(&d, Fault::None));
            let mut state = shared.state.lock().unwrap();
            match result {
                Ok(out) => {
                    document = d;
                    state.update = Some(Update {
                        document: document.clone(),
                        error: None,
                        warning: out.warning,
                        saved: true,
                        read_only: false,
                        backup: backup.clone(),
                    });
                }
                Err(e) => {
                    state.update = Some(Update {
                        document: document.clone(),
                        error: Some(e.to_string()),
                        warning: None,
                        saved: false,
                        read_only: true,
                        backup: backup.clone(),
                    })
                }
            }
            drop(state);
            if stop {
                break;
            }
            continue;
        }
        if stop {
            break;
        }
        let wait = due
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(60))
            .min(Duration::from_secs(1));
        let _ = shared.wake.wait_timeout(state, wait).unwrap();
    }
}

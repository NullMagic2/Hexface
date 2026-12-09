//! Module: hexface.hex_desktop.file_model
//! Purpose: Discover XDG desktop files asynchronously and reconcile a bounded live icon model.
//! Created: 2026-12-09
//! Architecture: One joined polling observer, newest configuration and completion slots, typed
//! change batches and revisioned metadata cache. No filesystem enumeration runs on the UI thread.
//! The installed SDK has no public arbitrary-directory event watcher; observations coalesce
//! intermediate events into a complete current snapshot, without claiming inotify delivery.
use super::{
    icon_metadata::{self as metadata, Hint, Item, Stamp},
    icon_policy::Kind,
};
use crate::uri_launcher::DesktopDirectories;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub const MAX_FILES: usize = 512;
pub const MAX_NAMES: usize = 1024 * 1024;
pub const MAX_ART: usize = 128 * 1024 * 1024;
const WATCH: Duration = Duration::from_millis(200);
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: Vec<PathBuf>,
    pub override_directory: Option<PathBuf>,
    pub hints: PathBuf,
    pub languages: Vec<String>,
    pub thumbnails: bool,
    pub places: bool,
}
impl Source {
    pub fn environment(
        scales: &Path,
        override_directory: Option<PathBuf>,
        thumbnails: bool,
    ) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let dirs = DesktopDirectories::from_environment();
        Self {
            config: dirs
                .config
                .first()
                .cloned()
                .unwrap_or_else(|| home.join(".config")),
            data: dirs.data,
            home,
            override_directory,
            hints: scales.with_extension("hex-desktop-metadata.json"),
            languages: metadata::languages(
                &std::env::var("LANGUAGE")
                    .or_else(|_| std::env::var("LC_MESSAGES"))
                    .or_else(|_| std::env::var("LANG"))
                    .unwrap_or_else(|_| "C".into()),
            ),
            thumbnails,
            places: true,
        }
    }
    pub fn resolve(&self) -> io::Result<PathBuf> {
        if !self.home.is_absolute() || !self.config.is_absolute() {
            return Err(bad("Desktop discovery requires absolute HOME/config"));
        }
        let path = if let Some(path) = &self.override_directory {
            path.clone()
        } else {
            let bytes = match metadata::read(&self.config.join("user-dirs.dirs"), 16 * 1024) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let mut selected = None;
            if let Some(bytes) = bytes {
                let text =
                    std::str::from_utf8(&bytes).map_err(|_| bad("XDG user directory UTF-8"))?;
                for line in text.lines().map(str::trim) {
                    let Some(value) = line.strip_prefix("XDG_DESKTOP_DIR=") else {
                        continue;
                    };
                    let value = value
                        .trim()
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .ok_or_else(|| bad("XDG desktop directory quoting"))?;
                    let mut decoded = String::new();
                    let mut chars = value.chars();
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            let c = chars.next().ok_or_else(|| bad("XDG directory escape"))?;
                            if !['\\', '"', '$', '`'].contains(&c) {
                                return Err(bad("Unsupported XDG directory escape"));
                            }
                            decoded.push(c);
                        } else {
                            decoded.push(c);
                        }
                    }
                    let path = if decoded == "$HOME" || decoded == "${HOME}" {
                        self.home.clone()
                    } else if let Some(s) = decoded
                        .strip_prefix("$HOME/")
                        .or_else(|| decoded.strip_prefix("${HOME}/"))
                    {
                        self.home.join(s)
                    } else {
                        PathBuf::from(&decoded)
                    };
                    if decoded.contains(['`', '\0'])
                        || decoded.contains("$(")
                        || path.as_os_str().len() > 4096
                        || !path.is_absolute()
                    {
                        return Err(bad("Invalid XDG desktop directory"));
                    }
                    selected = Some(path);
                }
            }
            selected.unwrap_or_else(|| self.home.join("Desktop"))
        };
        if !path.is_absolute() || path.as_os_str().len() > 4096 {
            return Err(bad("Invalid desktop directory override"));
        }
        Ok(path)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: &'static str,
    pub id: u64,
    pub old_uri: Option<String>,
    pub uri: String,
}
#[derive(Default)]
pub struct Model {
    items: BTreeMap<String, Item>,
    next: u64,
}
impl Model {
    pub fn reconcile(&mut self, mut input: Vec<Item>) -> (Vec<Item>, Vec<Event>) {
        input.sort_by(|a, b| a.uri.cmp(&b.uri));
        input.dedup_by(|a, b| a.uri == b.uri);
        let incoming = input.iter().map(|i| i.uri.clone()).collect::<BTreeSet<_>>();
        let mut claimed = BTreeSet::new();
        let mut next = BTreeMap::new();
        let mut events = vec![];
        for mut item in input {
            let old = self.items.get(&item.uri).or_else(|| {
                let stamp = item.stamp.as_ref()?;
                let mut candidates = self.items.values().filter(|old| {
                    !incoming.contains(&old.uri)
                        && !claimed.contains(&old.id)
                        && old
                            .stamp
                            .as_ref()
                            .is_some_and(|s| s.0 == stamp.0 && s.1 == stamp.1)
                });
                let first = candidates.next()?;
                candidates.next().is_none().then_some(first)
            });
            if let Some(old) = old {
                item.id = old.id;
                claimed.insert(old.id);
                if old.uri != item.uri {
                    events.push(Event {
                        kind: "renamed",
                        id: item.id,
                        old_uri: Some(old.uri.clone()),
                        uri: item.uri.clone(),
                    });
                } else if !item.same(old) {
                    events.push(Event {
                        kind: "changed",
                        id: item.id,
                        old_uri: None,
                        uri: item.uri.clone(),
                    });
                }
            } else {
                self.next = self
                    .next
                    .checked_add(1)
                    .expect("Desktop model identity exhausted");
                item.id = self.next;
                events.push(Event {
                    kind: "created",
                    id: item.id,
                    old_uri: None,
                    uri: item.uri.clone(),
                });
            }
            next.insert(item.uri.clone(), item);
        }
        for old in self.items.values() {
            if !claimed.contains(&old.id) {
                events.push(Event {
                    kind: "deleted",
                    id: old.id,
                    old_uri: None,
                    uri: old.uri.clone(),
                });
            }
        }
        self.items = next;
        (self.items.values().cloned().collect(), events)
    }
}
#[derive(Default)]
pub struct Cache {
    items: BTreeMap<PathBuf, Item>,
    hint_values: BTreeMap<String, Hint>,
    hint_stamp: Option<Stamp>,
    hint_initialized: bool,
    hidden: BTreeSet<Vec<u8>>,
    hidden_stamp: Option<Stamp>,
    mime_stamp: Vec<(PathBuf, Option<Stamp>)>,
    places: Vec<Item>,
    places_at: Option<Instant>,
    thumbnailer: Option<super::thumbnails::Client>,
}
pub struct Scan {
    pub directory: PathBuf,
    pub items: Vec<Item>,
    pub diagnostics: Vec<String>,
}
fn dir_stamp(path: &Path) -> io::Result<Stamp> {
    let m = std::fs::metadata(path)?;
    if !m.is_dir() {
        return Err(bad(
            "Desktop path is not a directory; existing data was preserved",
        ));
    }
    Ok(Stamp::of(&m))
}
impl Cache {
    pub fn scan(
        &mut self,
        source: &Source,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<Scan> {
        check()?;
        let directory = source.resolve()?;
        let mut recreated = false;
        match std::fs::metadata(&directory) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&directory)?;
                recreated = true;
            }
            Err(e) => return Err(e),
            _ => (),
        }
        let before = dir_stamp(&directory)?;
        let start = Instant::now();
        let mut diagnostics = if recreated {
            vec!["Missing desktop directory was recreated".into()]
        } else {
            vec![]
        };
        let hint_path = super::names::read_path(&source.hints);
        let hs = Stamp::at(&hint_path);
        if !self.hint_initialized || self.hint_stamp != hs {
            match metadata::hints(&hint_path) {
                Ok(hints) => {
                    self.hint_values = hints;
                    self.hint_stamp = hs;
                    self.hint_initialized = true;
                }
                Err(e) => diagnostics.push(format!("Decorative metadata retained: {e}")),
            }
        }
        let hidden_path = directory.join(".hidden");
        let hs = Stamp::at(&hidden_path);
        if hs != self.hidden_stamp {
            self.hidden = match metadata::read(&hidden_path, 64 * 1024) {
                Ok(b) => b
                    .split(|c| *c == b'\n')
                    .filter(|line| !line.is_empty() && !line.contains(&b'/'))
                    .map(Vec::from)
                    .collect(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
                Err(e) => {
                    diagnostics.push(format!("Hidden-name metadata: {e}"));
                    BTreeSet::new()
                }
            };
            self.hidden_stamp = hs;
            self.items.clear();
        }
        let dirs = DesktopDirectories {
            config: vec![source.config.clone()],
            data: source.data.clone(),
            desktops: vec!["XFCE".into()],
        };
        let mime_stamp = source
            .data
            .iter()
            .flat_map(|root| {
                ["globs2", "magic", "aliases", "subclasses"].map(|name| {
                    let path = root.join("mime").join(name);
                    let stamp = Stamp::at(&path);
                    (path, stamp)
                })
            })
            .collect::<Vec<_>>();
        if self.mime_stamp != mime_stamp {
            self.items.clear();
            self.mime_stamp = mime_stamp;
        }
        let mut items = vec![];
        let mut active_art = 0usize;
        let mut paths = BTreeSet::new();
        let mut names = 0usize;
        for (n, entry) in std::fs::read_dir(&directory)?.enumerate() {
            check()?;
            if n >= MAX_FILES || start.elapsed() > Duration::from_secs(3) {
                return Err(bad(
                    "Desktop enumeration exceeds its entry/time budget; no partial model published",
                ));
            }
            let entry = entry?;
            let path = entry.path();
            names = names
                .checked_add(path.as_os_str().len())
                .ok_or_else(|| bad("Desktop name overflow"))?;
            if names > MAX_NAMES {
                return Err(bad("Desktop filename budget"));
            }
            let cached = self.items.get(&path).filter(|i| {
                i.stamp == Stamp::at(&path)
                    && i.target_stamp == std::fs::metadata(&path).ok().map(|m| Stamp::of(&m))
                    && i.dependencies.iter().all(|(p, s, target)| {
                        Stamp::at(p) == *s
                            && std::fs::metadata(p).ok().map(|m| Stamp::of(&m)) == *target
                    })
            });
            let mut item = if let Some(item) = cached {
                item.clone()
            } else {
                metadata::observe(
                    &path,
                    &dirs,
                    &source.languages,
                    &self.hidden,
                    source.thumbnails,
                )?
            };
            // Hints are applied to a clone; removing a hint cannot leave a cached decoration.
            let cost = |i: &Item| {
                i.custom
                    .as_ref()
                    .map_or(0, |p| p.surface().pixels().len() * 4)
            };
            active_art = active_art
                .checked_add(cost(&item))
                .ok_or_else(|| bad("Desktop art byte overflow"))?;
            if active_art > MAX_ART {
                return Err(bad(
                    "Desktop custom art exceeds the complete-model byte budget",
                ));
            }
            self.items.insert(path.clone(), item.clone());
            while self.items.values().map(cost).sum::<usize>() > MAX_ART {
                let key = self.items.keys().find(|key| **key != path).cloned();
                if let Some(key) = key {
                    self.items.remove(&key);
                } else {
                    break;
                }
            }
            paths.insert(path);
            if let Some(h) = self.hint_values.get(&item.uri) {
                for name in &h.emblems {
                    if !item.emblems.contains(name) {
                        item.emblems.push(name.clone());
                    }
                }
                item.assigned = h.monitor.clone();
            }
            items.push(item);
        }
        check()?;
        if dir_stamp(&directory)? != before {
            return Err(bad(
                "Desktop directory replaced or changed during enumeration",
            ));
        }
        self.items.retain(|p, _| paths.contains(p));
        if source.places {
            if self
                .places_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
            {
                self.places = places(source)?;
                self.places_at = Some(Instant::now());
            }
            items.extend(self.places.clone());
        }
        if source.thumbnails && source.places {
            let cache_root = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| source.home.join(".cache"));
            let client = self.thumbnailer.get_or_insert_with(|| {
                super::thumbnails::Client::new(source.home.clone(), cache_root)
            });
            let requested = items
                .iter()
                .filter_map(super::thumbnails::Input::from_item)
                .collect();
            if let Err(e) = client.update(requested, || check().is_ok()) {
                diagnostics.push(format!("Optional thumbnails: {e}"));
            }
            let mut art = 0usize;
            for item in &mut items {
                let base = item.clone();
                client.apply(item);
                let cost = item
                    .custom
                    .as_ref()
                    .map_or(0, |p| p.surface().pixels().len() * 4);
                if art + cost > MAX_ART {
                    *item = base;
                }
                art += item
                    .custom
                    .as_ref()
                    .map_or(0, |p| p.surface().pixels().len() * 4);
            }
            if let Some(error) = &client.error {
                diagnostics.push(format!("Optional thumbnails: {error}"));
            }
        }
        Ok(Scan {
            directory,
            items,
            diagnostics,
        })
    }
}
fn places(source: &Source) -> io::Result<Vec<Item>> {
    use crate::places_sidebar::{DesktopPlaces, DesktopVolumeMount};
    let mut out = vec![];
    if source.home.is_dir() {
        if let Ok(uri) = super::policy::file_uri(&source.home) {
            out.push(metadata::special(
                uri,
                "Home",
                Kind::Home,
                "user-home",
                Some(source.home.clone()),
            ));
        }
    }
    out.push(metadata::special(
        "file:///".into(),
        "File System",
        Kind::Filesystem,
        "drive-harddisk",
        Some(PathBuf::from("/")),
    ));
    out.push(metadata::special(
        "trash:///".into(),
        "Trash",
        Kind::Trash,
        "user-trash",
        None,
    ));
    // SDK discovery supplies user-visible mounts and unmounted volume identities. It owns
    // UDisks/fstab discovery; no mount/eject/launch operation is requested here.
    let places = DesktopPlaces::discover();
    if places.mounts.len() + places.volumes.len() > 128 {
        return Err(bad(
            "Desktop place inventory exceeds its complete-model bound",
        ));
    }
    for mount in places.mounts {
        if let Ok(uri) = super::policy::file_uri(&mount.path) {
            let (local, removable) = mount_kind(&mount.path);
            out.push(metadata::special(
                uri,
                &mount.name,
                Kind::Mount {
                    scheme: "file".into(),
                    removable,
                    local,
                },
                mount.icon_name,
                Some(mount.path),
            ));
        }
    }
    for volume in places.volumes {
        let (key, class, removable) = match volume.mount {
            DesktopVolumeMount::Fstab(path) => (
                format!("volume:fstab:{}", path.to_string_lossy()),
                None,
                false,
            ),
            DesktopVolumeMount::UDisks2(path) => {
                let block = path.rsplit('/').next().unwrap_or("");
                let removable = std::fs::read_to_string(
                    PathBuf::from("/sys/class/block")
                        .join(block)
                        .join("removable"),
                )
                .ok()
                .map(|s| s.trim() == "1");
                (
                    format!("volume:udisks:{path}"),
                    removable.map(|_| "device".into()),
                    removable.unwrap_or(false),
                )
            }
        };
        out.push(metadata::special(
            key,
            &volume.name,
            Kind::Volume { class, removable },
            &volume.icon_name,
            None,
        ));
    }
    Ok(out)
}
fn mount_kind(path: &Path) -> (bool, bool) {
    // Missing device attributes remain non-removable. A mount with no local device is a
    // source mount-only network/unknown observation, independent of authorization to act.
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    for line in table.lines() {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        if parts.len() > 6 && parts[4].replace("\\040", " ") == path.to_string_lossy() {
            let sys = PathBuf::from("/sys/dev/block").join(parts[2]);
            let local = sys.exists();
            let removable = [sys.join("removable"), sys.join("../removable")]
                .iter()
                .any(|p| std::fs::read_to_string(p).is_ok_and(|s| s.trim() == "1"));
            return (local, removable);
        }
    }
    (false, false)
}
#[derive(Clone)]
pub struct Snapshot {
    pub generation: u64,
    pub directory: Option<PathBuf>,
    pub items: Vec<Item>,
    pub events: Vec<Event>,
    pub diagnostics: Vec<String>,
    pub error: Option<String>,
}
#[derive(Default)]
struct State {
    source: Option<Source>,
    completion: Option<Snapshot>,
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    epoch: AtomicU64,
    stop: AtomicBool,
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            epoch: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let actor = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-files".into())
            .spawn(move || run(actor))
            .expect("desktop file observer");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn submit(&self, source: Source) -> io::Result<u64> {
        if self.shared.stop.load(Ordering::SeqCst) {
            return Err(bad("Desktop file observer stopped"));
        }
        let mut s = self.shared.state.lock().map_err(bad)?;
        if s.source.as_ref() != Some(&source) {
            s.source = Some(source);
            s.completion = None;
            self.shared.epoch.fetch_add(1, Ordering::SeqCst);
            self.shared.wake.notify_one();
        }
        Ok(self.shared.epoch.load(Ordering::SeqCst))
    }
    pub fn pause(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.source = None;
        state.completion = None;
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }
    pub fn poll(&self) -> Option<Snapshot> {
        let mut s = self.shared.state.lock().ok()?;
        s.completion.take().filter(|s| {
            s.generation == self.shared.epoch.load(Ordering::SeqCst)
                && !self.shared.stop.load(Ordering::SeqCst)
        })
    }
    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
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
    let mut config = None;
    let mut cache = Cache::default();
    let mut model = Model::default();
    let mut last_error = None;
    let mut last_diagnostics = vec![];
    let mut published_epoch = 0;
    while !shared.stop.load(Ordering::SeqCst) {
        let mut state = shared.state.lock().unwrap();
        if state.source.is_none() {
            state = shared.wake.wait(state).unwrap();
        }
        let source = state.source.clone();
        let epoch = shared.epoch.load(Ordering::SeqCst);
        drop(state);
        let Some(source) = source else { continue };
        if config.as_ref() != Some(&source) {
            let keep_hints = config
                .as_ref()
                .is_some_and(|old: &Source| old.hints == source.hints);
            let mut next = Cache::default();
            if keep_hints {
                next.hint_values = std::mem::take(&mut cache.hint_values);
                next.hint_stamp = cache.hint_stamp.take();
                next.hint_initialized = cache.hint_initialized;
            }
            cache = next;
            config = Some(source.clone());
        }
        let check = || {
            if shared.stop.load(Ordering::SeqCst) || shared.epoch.load(Ordering::SeqCst) != epoch {
                Err(bad("Desktop enumeration cancelled"))
            } else {
                Ok(())
            }
        };
        let result = cache.scan(&source, check);
        if check().is_ok() {
            let (directory, items, diagnostics, error) = match result {
                Ok(s) => (Some(s.directory), s.items, s.diagnostics, None),
                Err(e) => (source.resolve().ok(), vec![], vec![], Some(e.to_string())),
            };
            let (items, events) = model.reconcile(items);
            if published_epoch != epoch
                || !events.is_empty()
                || error != last_error
                || diagnostics != last_diagnostics
            {
                last_error = error.clone();
                last_diagnostics = diagnostics.clone();
                let mut state = shared.state.lock().unwrap();
                if check().is_ok() {
                    published_epoch = epoch;
                    state.completion = Some(Snapshot {
                        generation: epoch,
                        directory,
                        items,
                        events,
                        diagnostics,
                        error,
                    });
                }
            }
        }
        let state = shared.state.lock().unwrap();
        if !shared.stop.load(Ordering::SeqCst) && shared.epoch.load(Ordering::SeqCst) == epoch {
            let _ = shared.wake.wait_timeout(state, WATCH).unwrap();
        }
    }
}

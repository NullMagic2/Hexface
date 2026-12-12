//! Module: hexface.hex_appfinder.catalog
//! Purpose: Shared, cancellable XDG menu collection and category preferences.
//! Architecture: One worker publishes immutable snapshots. HexTk stays on its owner thread.
use super::search::{Index, Usage, now};
use crate::panel_applications::{
    ApplicationEntry, MAX_ENTRIES, MenuInventory, MenuNode, read_bounded,
};
use crate::uri_launcher::DesktopDirectories;
use crate::xfconf::{XfconfChannel, XfconfValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub const ALL: &str = "All Applications";
pub const MARKS: &str = "Bookmarks";
pub const HISTORY: &str = "Commands History";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub grid: bool,
    pub beside: bool,
    pub generic: bool,
    pub single: bool,
    pub close_on_blur: bool,
    pub undecorated: bool,
    pub center: bool,
    pub item_size: usize,
    pub category_size: usize,
    pub rank: bool,
    pub disable_completion: bool,
    pub hidden: bool,
    pub remember: bool,
    pub last: Option<String>,
}
impl Preferences {
    pub(crate) fn read() -> Self {
        let mut prefs = Self {
            hidden: true,
            center: true,
            item_size: 2,
            category_size: 1,
            ..Default::default()
        };
        if let Ok(mut channel) = XfconfChannel::connect_session("xfce4-appfinder") {
            if channel.refresh().is_ok() {
                let flag = |key: &str| matches!(channel.cached(key), Some(XfconfValue::Bool(true)));
                let size = |key: &str, fallback: usize| match channel.cached(key) {
                    Some(XfconfValue::U32(n)) if *n <= 6 => *n as usize,
                    Some(XfconfValue::I32(n)) if (0..=6).contains(n) => *n as usize,
                    _ => fallback,
                };
                prefs.grid = flag("/icon-view");
                prefs.generic = flag("/generic-names");
                prefs.single = flag("/single-click-execute");
                prefs.beside = flag("/text-beside-icons");
                prefs.close_on_blur = flag("/close-on-focus-lost");
                prefs.undecorated = flag("/hide-window-decorations");
                prefs.center = !matches!(
                    channel.cached("/always-center"),
                    Some(XfconfValue::Bool(false))
                );
                prefs.item_size = size("/item-icon-size", 2);
                prefs.category_size = size("/category-icon-size", 1);
                prefs.rank = matches!(
                    channel.cached("/sort-by-frecency"),
                    Some(XfconfValue::Bool(true))
                );
                prefs.disable_completion = matches!(
                    channel.cached("/disable-completion"),
                    Some(XfconfValue::Bool(true))
                );
                prefs.hidden = !matches!(
                    channel.cached("/hide-category-pane"),
                    Some(XfconfValue::Bool(false))
                );
                prefs.remember = matches!(
                    channel.cached("/remember-category"),
                    Some(XfconfValue::Bool(true))
                );
                if let Some(XfconfValue::String(name)) = channel.cached("/last/category") {
                    prefs.last = Some(name.clone());
                }
            }
        }
        prefs
    }
    pub fn store(&self, name: &str) -> super::Result<()> {
        if self.remember && !self.hidden {
            let mut channel = XfconfChannel::connect_session("xfce4-appfinder")?;
            if matches!(
                channel.get("/remember-category")?,
                Some(XfconfValue::Bool(true))
            ) {
                channel.set("/last/category", XfconfValue::String(name.into()))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub index: Index,
    pub score: u64,
    pub entry: ApplicationEntry,
    pub categories: BTreeSet<String>,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub items: BTreeMap<String, Item>,
    pub order: Vec<String>,
    pub categories: Vec<(String, usize)>,
    pub suggestions: Vec<String>,
    pub commands: Vec<String>,
    pub prefs: Preferences,
    pub error: Option<String>,
}

fn lines(path: Option<PathBuf>) -> Vec<String> {
    path.filter(|p| p.is_file())
        .and_then(|path| read_bounded(&path, 1024 * 1024).ok())
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter(|line| {
                    !line.is_empty() && line.len() <= 4096 && !line.contains(['\0', '\u{fffd}'])
                })
                .take(MAX_ENTRIES)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
struct Source {
    directories: DesktopDirectories,
    languages: Vec<String>,
    bookmarks: Option<PathBuf>,
    history: Option<PathBuf>,
}
impl Source {
    fn new(mut directories: DesktopDirectories) -> Self {
        // SDK directory names are lowercased. Desktop files use XFCE and other
        // case-sensitive spellings. Hexface inherits the Xfce menu environment.
        if directories.desktops.is_empty()
            || directories
                .desktops
                .iter()
                .any(|d| d.eq_ignore_ascii_case("hexface"))
        {
            directories.desktops.push("XFCE".into());
        }
        directories.desktops.extend(
            std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
        directories.desktops.extend(
            directories
                .desktops
                .clone()
                .iter()
                .map(|s| s.to_ascii_uppercase()),
        );
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        let root = |name: &str, fallback: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home().map(|p| p.join(fallback)))
        };
        Self {
            directories,
            languages: crate::localization::MessageLanguages::from_environment()
                .map(|l| l.names().to_vec())
                .unwrap_or_default(),
            bookmarks: root("XDG_CONFIG_HOME", ".config")
                .map(|p| p.join("xfce4/appfinder/bookmarks")),
            history: root("XDG_CACHE_HOME", ".cache").map(|p| p.join("xfce4/appfinder/history")),
        }
    }
    fn collect(&self, stop: &AtomicBool) -> io::Result<Catalog> {
        let inventory = MenuInventory::finder(&self.directories, &self.languages, stop)?;
        let mut result = Catalog::from_menu(
            inventory,
            lines(self.bookmarks.clone()),
            lines(self.history.clone()),
        );
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        result.prefs = Preferences::read();
        let mut usage = BTreeMap::new();
        if result.prefs.rank {
            for line in lines(self.history.as_ref().map(|p| p.with_file_name("frecency"))) {
                if let Some((id, record)) = Usage::parse(&line) {
                    usage.insert(id.to_owned(), record);
                }
            }
        }
        result.rank(&usage, now());
        Ok(result)
    }
}
impl Catalog {
    fn from_menu(
        mut inventory: MenuInventory,
        bookmarks: Vec<String>,
        history: Vec<String>,
    ) -> Self {
        // Nested menus contribute to their outer category. A root-level item
        // has no ordinary category unless another pool also contains its ID.
        fn visit(
            nodes: &[MenuNode],
            outer: Option<&str>,
            members: &mut BTreeMap<String, BTreeSet<String>>,
        ) {
            for node in nodes {
                match node {
                    MenuNode::Application(id) => {
                        let groups = members.entry(id.clone()).or_default();
                        if let Some(name) = outer {
                            groups.insert(name.to_owned());
                        }
                    }
                    MenuNode::Menu { name, children, .. } => visit(
                        children,
                        outer.or(Some(name.as_str()).filter(|s| !s.is_empty())),
                        members,
                    ),
                    MenuNode::Separator => (),
                }
            }
        }
        let mut members = BTreeMap::new();
        visit(&inventory.model.entries, None, &mut members);
        let mut result = Self::default();
        let bookmarks: BTreeSet<_> = bookmarks.into_iter().collect();
        let mut seen = BTreeSet::new();
        let mut counts = BTreeMap::new();
        let mut marked = 0;

        for (id, mut categories) in members {
            let Some(entry) = inventory.catalog.entries.remove(&id).filter(|e| e.visible) else {
                continue;
            };
            let index = Index::new(&entry);
            seen.insert(index.command.clone());
            categories.retain(|s| !matches!(s.as_str(), ALL | MARKS | HISTORY));
            for name in &categories {
                *counts.entry(name.clone()).or_insert(0) += 1;
            }
            if bookmarks.contains(&id) {
                categories.insert(MARKS.into());
                marked += 1;
            }
            result.order.push(id.clone());
            result.items.insert(
                id,
                Item {
                    entry,
                    categories,
                    index,
                    score: 0,
                },
            );
        }

        result.commands = history
            .into_iter()
            .filter(|cmd| seen.insert(cmd.clone()))
            .collect();
        result.categories = vec![
            (ALL.into(), result.items.len()),
            (MARKS.into(), marked),
            (HISTORY.into(), result.commands.len()),
        ];
        let mut groups: Vec<_> = counts.into_iter().collect();
        groups.sort_by_cached_key(|(name, _)| name.to_lowercase());
        result.categories.extend(groups);
        result
    }
    pub fn restore(&self, current: Option<&str>) -> String {
        let wanted = current.or_else(|| self.prefs.last.as_deref().filter(|_| self.prefs.remember));
        if !self.prefs.hidden {
            if let Some(name) = wanted.filter(|s| self.categories.iter().any(|(n, _)| n == s)) {
                return name.into();
            }
        }
        ALL.into()
    }
}

type Reply = mpsc::SyncSender<Arc<Catalog>>;
pub struct Worker {
    stop: Arc<AtomicBool>,
    tasks: mpsc::SyncSender<Reply>,
    latest: Arc<Mutex<Option<Arc<Catalog>>>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Worker {
    pub fn start(directories: DesktopDirectories) -> io::Result<Self> {
        let source = Source::new(directories);
        Self::spawn(move |stop| source.collect(stop))
    }
    fn spawn(
        mut load: impl FnMut(&AtomicBool) -> io::Result<Catalog> + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None::<Arc<Catalog>>));
        let (tasks, rx) = mpsc::sync_channel::<Reply>(32);
        let (cancel, out) = (stop.clone(), latest.clone());
        let thread = thread::Builder::new()
            .name("finder-catalog".into())
            .spawn(move || {
                let mut requests: Vec<Reply> = Vec::new();
                let mut previous: Option<Arc<Catalog>> = None;
                while !cancel.load(Ordering::Relaxed) {
                    let sample = load(&cancel).unwrap_or_else(|e| Catalog {
                        error: Some(e.to_string()),
                        ..Default::default()
                    });
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if previous.as_deref() != Some(&sample) {
                        previous = Some(Arc::new(sample));
                        if let Ok(mut slot) = out.lock() {
                            *slot = previous.clone();
                        }
                    }
                    if let Some(current) = &previous {
                        for reply in requests.drain(..) {
                            let _ = reply.try_send(current.clone());
                        }
                    }
                    // Periodic sampling coalesces edits and also catches PATH, menu
                    // merges and XDG directories that did not exist at startup.
                    match rx.recv_timeout(Duration::from_millis(900)) {
                        Ok(reply) => {
                            requests.push(reply);
                            requests.extend(rx.try_iter().take(31));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            stop,
            tasks,
            latest,
            thread: Some(thread),
        })
    }
    pub fn snapshot(&self) -> Option<Arc<Catalog>> {
        self.latest.lock().ok()?.clone()
    }
    // Never execute from a cached row. A new scan starts after the click.
    pub fn validate(&self) -> io::Result<mpsc::Receiver<Arc<Catalog>>> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tasks
            .try_send(tx)
            .map_err(|_| io::Error::other("Finder catalog is busy"))?;
        Ok(rx)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tasks.try_send(mpsc::sync_channel(1).0);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_collection_does_not_block_readers_or_replay_obsolete_results() {
        let (started, ready) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let mut number = 0;
        let worker = Worker::spawn(move |stop| {
            number += 1;
            if number == 1 {
                started.send(()).unwrap();
                while !stop.load(Ordering::Relaxed) {
                    if gate.recv_timeout(Duration::from_millis(10)).is_ok() {
                        break;
                    }
                }
            }
            Ok(Catalog {
                commands: vec![number.to_string()],
                ..Default::default()
            })
        })
        .unwrap();
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let abandoned = worker.validate().unwrap();
        let live = worker.validate().unwrap();
        assert!(worker.snapshot().is_none());
        drop(abandoned);
        release.send(()).unwrap();
        let checked = live.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(checked.commands, ["2"]);
        assert_eq!(worker.snapshot().unwrap().commands, ["2"]);
    }

    #[test]
    fn retirement_cancels_and_joins_the_collector() {
        let (tx, rx) = mpsc::channel();
        let worker = Worker::spawn(move |stop| {
            tx.send(false).unwrap();
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            tx.send(true).unwrap();
            Ok(Catalog::default())
        })
        .unwrap();
        assert!(!rx.recv_timeout(Duration::from_secs(3)).unwrap());
        drop(worker);
        assert!(rx.try_recv().unwrap());
    }
}

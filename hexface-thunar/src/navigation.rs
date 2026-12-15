//! Local places, lazy tree nodes and cancellable directory work.
use super::*;
use crate::view::{read_json, write_json};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
};

pub struct Task<T> {
    pub rx: Receiver<io::Result<T>>,
    cancel: Arc<AtomicBool>,
}
impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
impl<T: Send + 'static> Task<T> {
    pub fn start(
        job: impl FnOnce(&SyncSender<io::Result<T>>, &AtomicBool) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::Builder::new()
            .name("thunar-reader".into())
            .spawn(move || {
                if let Err(e) = job(&tx, &flag) {
                    let _ = tx.send(Err(e));
                }
            })?;
        Ok(Self { rx, cancel })
    }
    pub fn once(
        job: impl FnOnce(&AtomicBool) -> io::Result<T> + Send + 'static,
    ) -> io::Result<Self> {
        Self::start(move |tx, stop| {
            let _ = tx.send(job(stop));
            Ok(())
        })
    }
}
pub fn search(root: PathBuf, query: String, hidden: bool) -> io::Result<Task<Vec<Entry>>> {
    Task::start(move |tx, stop| {
        let needle = query.to_lowercase();
        let mut queue = VecDeque::from([root.clone()]);
        let mut seen = HashSet::new();
        let mut count = 0;
        while let Some(dir) = queue.pop_front() {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let Ok(m) = dir.symlink_metadata() else {
                continue;
            };
            if !m.is_dir() || !seen.insert((m.dev(), m.ino())) {
                continue;
            }
            let f = match Folder::read_until(&dir, hidden, stop) {
                Ok(f) => f,
                Err(e) if dir != root && e.kind() == io::ErrorKind::PermissionDenied => continue,
                Err(e) => return Err(e),
            };
            let mut batch = vec![];
            for mut item in f.entries {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let path = dir.join(&item.name);
                if item.directory && !item.link && m.dev() == item.identity.map_or(m.dev(), |x| x.0)
                {
                    queue.push_back(path.clone());
                }
                if item.name.to_string_lossy().to_lowercase().contains(&needle) {
                    if count == ENTRY_LIMIT {
                        return Err(io::Error::other("Search reached 100,000 matches"));
                    }
                    count += 1;
                    item.name = path
                        .strip_prefix(&root)
                        .map_err(io::Error::other)?
                        .as_os_str()
                        .to_owned();
                    batch.push(item);
                    if batch.len() == 128 && tx.send(Ok(std::mem::take(&mut batch))).is_err() {
                        return Ok(());
                    }
                }
            }
            if !batch.is_empty() && tx.send(Ok(batch)).is_err() {
                break;
            }
        }
        Ok(())
    })
}
pub fn complete(cwd: &Path, text: &str, stop: &AtomicBool) -> io::Result<Vec<String>> {
    let path = local_path(cwd, OsStr::new(if text.is_empty() { "./" } else { text }))?;
    let (base, prefix) = if text.is_empty() || text.ends_with('/') {
        (path.as_path(), "")
    } else {
        (
            path.parent().unwrap_or(cwd),
            path.file_name().and_then(OsStr::to_str).unwrap_or(""),
        )
    };
    let mut choices = vec![];
    for entry in Folder::read_until(base, prefix.starts_with('.'), stop)?.entries {
        if !entry.name.to_string_lossy().starts_with(prefix) {
            continue;
        }
        let p = base.join(entry.name);
        let mut value = if text.starts_with("file:") || p.to_str().is_none() {
            uri(&p)?
        } else {
            display(p.as_os_str())
        };
        if entry.directory {
            value.push('/')
        }
        choices.push(value);
        if choices.len() == 64 {
            break;
        }
    }
    Ok(choices)
}
pub fn crumbs(path: &Path) -> Vec<PathBuf> {
    let mut c: Vec<_> = path.ancestors().map(Path::to_owned).collect();
    c.reverse();
    c
}
pub fn caption(path: &Path) -> String {
    display(path.file_name().unwrap_or(path.as_os_str()))
}
#[derive(Default)]
pub struct Tree {
    pub expanded: BTreeSet<PathBuf>,
    pub children: BTreeMap<PathBuf, Vec<PathBuf>>,
    pending: BTreeMap<PathBuf, Task<Vec<PathBuf>>>,
    checked: Option<std::time::Instant>,
    refresh: Option<Task<BTreeMap<PathBuf, Vec<PathBuf>>>>,
}
fn child_folders(base: &Path, stop: &AtomicBool) -> io::Result<Vec<PathBuf>> {
    let mut children = vec![];
    for item in fs::read_dir(base)? {
        check_running(stop)?;
        let Ok(item) = item else { continue };
        if item.file_type().is_ok_and(|t| t.is_dir()) {
            children.push(item.path())
        }
    }
    children.sort();
    Ok(children)
}
impl Tree {
    pub fn expand(&mut self, p: PathBuf) -> io::Result<()> {
        if self.expanded.contains(&p) {
            return Ok(());
        }
        let base = p.clone();
        let task = Task::once(move |stop| child_folders(&base, stop))?;
        self.refresh = None;
        self.expanded.insert(p.clone());
        self.pending.insert(p, task);
        Ok(())
    }
    pub fn collapse(&mut self, p: &Path) {
        self.refresh = None;
        self.expanded.retain(|q| !q.starts_with(p));
        self.children.retain(|q, _| !q.starts_with(p));
        self.pending.retain(|q, _| !q.starts_with(p));
    }
    pub fn follow(&mut self, path: &Path) -> io::Result<()> {
        for p in crumbs(path) {
            self.expand(p)?
        }
        Ok(())
    }
    pub fn poll(&mut self) -> io::Result<bool> {
        let mut dirty = false;
        let mut failure = None;
        if let Some(result) = self
            .refresh
            .as_ref()
            .and_then(|task| task.rx.try_recv().ok())
        {
            self.refresh = None;
            let mut gone = vec![];
            for (path, new) in result? {
                if !self.expanded.contains(&path) {
                    continue;
                }
                if let Some(old) = self.children.get(&path) {
                    if *old == new {
                        continue;
                    }
                    gone.extend(
                        old.iter()
                            .filter(|child| new.binary_search(child).is_err())
                            .cloned(),
                    );
                }
                self.children.insert(path, new);
                dirty = true;
            }
            for path in gone {
                self.collapse(&path)
            }
        }
        if !self.expanded.is_empty()
            && self.pending.is_empty()
            && self.refresh.is_none()
            && self
                .checked
                .is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(1500))
        {
            let paths = self.expanded.clone();
            self.checked = Some(std::time::Instant::now());
            self.refresh = Some(Task::once(move |stop| {
                let mut result = BTreeMap::new();
                for path in paths {
                    check_running(stop)?;
                    if let Ok(children) = child_folders(&path, stop) {
                        result.insert(path, children);
                    }
                }
                Ok(result)
            })?);
        }
        self.pending.retain(|p, task| match task.rx.try_recv() {
            Ok(Ok(v)) => {
                self.children.insert(p.clone(), v);
                dirty = true;
                false
            }
            Ok(Err(e)) => {
                self.expanded.remove(p);
                failure = Some(e);
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => false,
            _ => true,
        });
        failure.map_or(Ok(dirty), Err)
    }
    pub fn rows(&self) -> Vec<(PathBuf, usize)> {
        let mut out = vec![];
        let mut stack = vec![(PathBuf::from("/"), 0)];
        while let Some((p, depth)) = stack.pop() {
            if let Some(children) = self.children.get(&p) {
                stack.extend(children.iter().rev().map(|q| (q.clone(), depth + 1)))
            }
            out.push((p, depth))
        }
        out
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub path: PathBuf,
    pub label: String,
}
pub fn bookmarks(dir: &Path) -> Vec<Bookmark> {
    let file = dir.join("bookmarks.json");
    if !file.exists()
        && let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
    {
        let config = config_home(&home);
        if dir == config.join("hexface/thunar") {
            return read_config(&config.join("gtk-3.0/bookmarks"))
                .or_else(|| read_config(&home.join(".gtk-bookmarks")))
                .map(|text| import_bookmarks(&text))
                .unwrap_or_default();
        }
    }
    let data = read_json(&file);
    data.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let path = local_path(Path::new("/"), v[0].as_str()?.as_ref()).ok()?;
            Some(Bookmark {
                path,
                label: v[1].as_str()?.to_string(),
            })
        })
        .collect()
}
pub fn save_bookmarks(dir: &Path, items: &[Bookmark]) -> io::Result<()> {
    let list = items
        .iter()
        .map(|b| Ok(json!([uri(&b.path)?, b.label])))
        .collect::<io::Result<Vec<_>>>()?;
    write_json(&dir.join("bookmarks.json"), &json!(list))
}
/// A location's group and icon are independent of the translated caption.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum PlaceKind {
    Home,
    FileSystem,
    User(&'static str),
    Bookmark,
    Device,
    Network,
}
#[derive(PartialEq, Eq, Clone, Debug)]
pub struct PlaceRow {
    pub kind: PlaceKind,
    pub path: PathBuf,
    pub label: String,
    pub online: bool,
    pub bookmark: Option<usize>,
}
fn config_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute() && std::env::var_os("HOME").as_deref() == Some(home.as_os_str())
        })
        .unwrap_or_else(|| home.join(".config"))
}
fn read_config(p: &Path) -> Option<String> {
    let meta = p.metadata().ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    fs::read_to_string(p).ok()
}
pub fn import_bookmarks(text: &str) -> Vec<Bookmark> {
    let mut seen = HashSet::new();
    text.lines()
        .filter_map(|line| {
            let (address, label) = line.split_once(' ').unwrap_or((line, ""));
            if !address.starts_with("file:") {
                return None;
            }
            let path = local_path(Path::new("/"), address.as_ref()).ok()?;
            if !seen.insert(path.clone()) {
                return None;
            }
            let label = if label.trim().is_empty() {
                caption(&path)
            } else {
                display(label.trim().as_ref())
            };
            Some(Bookmark { path, label })
        })
        .collect()
}
fn user_dirs(home: &Path, text: &str) -> Vec<(&'static str, PathBuf)> {
    // Read the quoted XDG assignments as data. Do not run a shell.
    let mut result = vec![];
    for (key, default) in [
        ("DESKTOP", "Desktop"),
        ("DOCUMENTS", "Documents"),
        ("MUSIC", "Music"),
        ("PICTURES", "Pictures"),
        ("VIDEOS", "Videos"),
        ("DOWNLOAD", "Downloads"),
    ] {
        let prefix = format!("XDG_{key}_DIR=");
        let declared = text
            .lines()
            .rev()
            .find_map(|l| l.trim().strip_prefix(&prefix));
        let path = match declared {
            None => home.join(default),
            Some(raw) => {
                let Some(value) = raw
                    .trim()
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                else {
                    continue;
                };
                let value = value.replace("\\\\", "\\").replace("\\\"", "\"");
                if let Some(rest) = value
                    .strip_prefix("$HOME/")
                    .or_else(|| value.strip_prefix("${HOME}/"))
                {
                    home.join(rest.trim_start_matches('/'))
                } else if Path::new(&value).is_absolute() {
                    PathBuf::from(value)
                } else {
                    continue;
                }
            }
        };
        if path != home
            && path != Path::new("/")
            && path.is_dir()
            && !result.iter().any(|(_, p)| p == &path)
        {
            result.push((default, path))
        }
    }
    result
}
pub fn places(home: &Path, bookmarks: &[Bookmark], mounts: &str) -> Vec<PlaceRow> {
    let dirs = read_config(&config_home(home).join("user-dirs.dirs")).unwrap_or_default();
    places_with_dirs(home, bookmarks, mounts, &dirs)
}
pub fn places_with_dirs(
    home: &Path,
    bookmarks: &[Bookmark],
    mounts: &str,
    dirs: &str,
) -> Vec<PlaceRow> {
    let mut rows = vec![
        PlaceRow {
            kind: PlaceKind::Home,
            path: home.into(),
            label: caption(home),
            online: home.is_dir(),
            bookmark: None,
        },
        PlaceRow {
            kind: PlaceKind::FileSystem,
            path: "/".into(),
            label: "File system".into(),
            online: true,
            bookmark: None,
        },
    ];
    let special = user_dirs(home, dirs);
    if let Some((name, path)) = special.iter().find(|(name, _)| *name == "Desktop") {
        rows.push(PlaceRow {
            kind: PlaceKind::User(name),
            path: path.clone(),
            label: caption(path),
            online: true,
            bookmark: None,
        });
    }
    for (i, b) in bookmarks.iter().enumerate() {
        if rows.iter().any(|r| r.path == b.path) {
            continue;
        }
        let kind = special
            .iter()
            .find(|(_, p)| p == &b.path)
            .map_or(PlaceKind::Bookmark, |(name, _)| PlaceKind::User(name));
        rows.push(PlaceRow {
            kind,
            path: b.path.clone(),
            label: b.label.clone(),
            online: b.path.is_dir(),
            bookmark: Some(i),
        });
    }
    for (name, path) in special {
        if !rows.iter().any(|r| r.path == path) {
            rows.push(PlaceRow {
                kind: PlaceKind::User(name),
                label: caption(&path),
                path,
                online: true,
                bookmark: None,
            });
        }
    }
    let mut sources = HashSet::new();
    for line in mounts.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let mut info = head.split_whitespace();
        let Some(id) = info.nth(2) else { continue };
        let Some(root) = info.next() else { continue };
        let Some(raw) = info.next() else { continue };
        let p = PathBuf::from(
            raw.replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\134", "\\"),
        );
        let mut details = tail.split_whitespace();
        let Some(fs) = details.next() else { continue };
        let Some(source) = details.next() else {
            continue;
        };
        // GVfs exposes a FUSE container for all its mounts. It is not a drive or a share.
        if fs == "fuse.gvfsd-fuse" || p == Path::new("/") || rows.iter().any(|r| r.path == p) {
            continue;
        }
        let network = matches!(
            fs,
            "cifs" | "nfs" | "nfs4" | "smb3" | "fuse.sshfs" | "davfs" | "fuse.davfs"
        );
        let device = source.starts_with("/dev/")
            && !source.starts_with("/dev/loop")
            && !source.starts_with("/dev/ram")
            && !p.starts_with("/boot")
            && !p.starts_with("/snap");
        let removable = ["/media", "/run/media", "/mnt"]
            .iter()
            .any(|d| p.starts_with(d));
        if (network || ((device || removable) && p.is_dir())) && sources.insert((id, root, source))
        {
            rows.push(PlaceRow {
                kind: if network {
                    PlaceKind::Network
                } else {
                    PlaceKind::Device
                },
                label: caption(&p),
                path: p,
                online: true,
                bookmark: None,
            });
        }
    }
    rows
}
/// Section IDs are independent of translated labels and device enumeration.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct SidebarPrefs {
    pub width: Option<u32>,
    pub collapsed: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
}
impl SidebarPrefs {
    pub fn load(dir: &Path) -> Self {
        let data = read_json(&dir.join("sidebar.json"));
        let strings = |key: &str| {
            data[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        Self {
            width: data["width"].as_u64().map(|v| v.clamp(95, 640) as u32),
            collapsed: strings("collapsed"),
            hidden: strings("hidden"),
        }
    }
    pub fn toggle(dir: &Path, section: bool, id: &str) -> io::Result<Self> {
        let mut state = Self::load(dir);
        let set = if section {
            &mut state.collapsed
        } else {
            &mut state.hidden
        };
        if !set.remove(id) {
            set.insert(id.into());
        }
        state.save(dir)?;
        Ok(state)
    }
    fn save(&self, dir: &Path) -> io::Result<()> {
        write_json(
            &dir.join("sidebar.json"),
            &json!({"collapsed":self.collapsed,"hidden":self.hidden,"width":self.width}),
        )
    }
    pub fn resize(dir: &Path, width: Option<u32>) -> io::Result<()> {
        let mut prefs = Self::load(dir);
        prefs.width = width.map(|v| v.clamp(95, 640));
        prefs.save(dir)
    }
}
pub fn move_bookmark(dir: &Path, expected: &[Bookmark], from: &Path, to: &Path) -> io::Result<()> {
    let mut latest = bookmarks(dir);
    if expected != latest {
        return Err(io::Error::other("Bookmarks changed during drag"));
    }
    let index = |p: &Path| {
        expected
            .iter()
            .position(|v| v.path == p)
            .ok_or_else(|| io::Error::other("Bookmark no longer available"))
    };
    let (i, j) = (index(from)?, index(to)?);
    if i != j {
        let item = latest.remove(i);
        latest.insert(j, item);
        save_bookmarks(dir, &latest)?
    }
    Ok(())
}

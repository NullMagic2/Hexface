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
    let data = read_json(&dir.join("bookmarks.json"));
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
#[derive(PartialEq, Eq, Clone, Debug)]
pub struct PlaceRow {
    pub path: PathBuf,
    pub label: String,
    pub online: bool,
    pub bookmark: Option<usize>,
}
pub fn places(home: &Path, bookmarks: &[Bookmark], mounts: &str) -> Vec<PlaceRow> {
    let mut rows = vec![
        PlaceRow {
            path: home.into(),
            label: "Home".into(),
            online: home.is_dir(),
            bookmark: None,
        },
        PlaceRow {
            path: "/".into(),
            label: "File system".into(),
            online: true,
            bookmark: None,
        },
    ];
    for name in ["Desktop", "Documents", "Downloads", "Pictures"] {
        let p = home.join(name);
        if p.is_dir() {
            rows.push(PlaceRow {
                path: p,
                label: name.into(),
                online: true,
                bookmark: None,
            })
        }
    }
    for (i, b) in bookmarks.iter().enumerate() {
        rows.push(PlaceRow {
            path: b.path.clone(),
            label: b.label.clone(),
            online: b.path.is_dir(),
            bookmark: Some(i),
        })
    }
    for line in mounts.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let Some(raw) = head.split_whitespace().nth(4) else {
            continue;
        };
        let p = PathBuf::from(
            raw.replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\134", "\\"),
        );
        let device = tail.split_whitespace().nth(1).is_some_and(|s| {
            s.starts_with("/dev/")
                && !s.starts_with("/dev/loop")
                && !s.starts_with("/dev/ram")
                && !p.starts_with("/boot")
                && !p.starts_with("/snap")
        });
        let network = matches!(
            tail.split_whitespace().next(),
            Some(
                "cifs"
                    | "nfs"
                    | "nfs4"
                    | "smb3"
                    | "fuse.sshfs"
                    | "fuse.gvfsd-fuse"
                    | "davfs"
                    | "fuse.davfs"
            )
        );
        if (device
            || network
            || ["/media", "/run/media", "/mnt"]
                .iter()
                .any(|d| p.starts_with(d)))
            && (network || p.is_dir())
            && !rows.iter().any(|r| r.path == p)
        {
            rows.push(PlaceRow {
                label: format!(
                    "{} · {}",
                    if network { "Network" } else { "Drive" },
                    caption(&p)
                ),
                path: p,
                online: true,
                bookmark: None,
            })
        }
    }
    rows
}

/// Section IDs are independent of translated labels and device enumeration.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct SidebarPrefs {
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
        write_json(
            &dir.join("sidebar.json"),
            &json!({"collapsed":state.collapsed,"hidden":state.hidden}),
        )?;
        Ok(state)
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

//! Bounded source rc migration. Legacy originals are read-only; YAML is committed separately.
use super::{
    icon_grid::{Area, Cell},
    icon_metadata::Stamp,
    icon_positions::{Config, Monitor, Position},
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
fn bad(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}
pub fn parse(bytes: &[u8]) -> io::Result<BTreeMap<String, Cell>> {
    if bytes.len() > 1024 * 1024 {
        return Err(bad("Legacy layout size bound"));
    }
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    let mut groups = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut group = None;
    for line in text.lines() {
        if line.len() > 32768 || line.contains('\0') {
            return Err(bad("Legacy layout line bound"));
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(id) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if id.is_empty() || groups.contains_key(id) || groups.len() >= 4096 {
                return Err(bad("Duplicate/oversized legacy identity"));
            }
            groups.insert(id.into(), BTreeMap::new());
            group = Some(id.to_string());
        } else if let Some((key, value)) = line.split_once('=') {
            let g = group
                .as_ref()
                .ok_or_else(|| bad("Legacy key outside group"))?;
            let entries = groups.get_mut(g).unwrap();
            if entries.len() >= 32
                || entries
                    .insert(key.trim().into(), value.trim().into())
                    .is_some()
            {
                return Err(bad("Duplicate/oversized legacy fields"));
            }
        } else {
            return Err(bad("Malformed legacy layout"));
        }
    }
    let mut out = BTreeMap::new();
    for (id, values) in groups {
        if let (Some(row), Some(col)) = (values.get("row"), values.get("col")) {
            let row = row.parse::<i32>().map_err(bad)?;
            let col = col.parse::<i32>().map_err(bad)?;
            if row >= 0 && col >= 0 && row <= 32766 && col <= 32766 {
                out.insert(
                    id,
                    Cell {
                        row: row as u16,
                        col: col as u16,
                    },
                );
            }
        }
    }
    Ok(out)
}
/// Source's migration-only metrics use the floating text-width slot rather than the new
/// larger-font extension. Subtract the union origin before mapping negative/staggered outputs.
pub fn range(total: Area, monitor: Area, icon: u32) -> io::Result<[u16; 4]> {
    if icon == 0 || icon > 512 || total.width > 32768 || total.height > 32768 {
        return Err(bad("Migration metrics bound"));
    }
    let slot = f64::from(icon) * 1.9 + 12.0;
    let axis = |origin: i32, length: u32, start: i32, size: u32| -> io::Result<(u16, u16)> {
        let n = ((f64::from(length) - 16.0) / slot).floor() as i32;
        if n <= 0 || n > 32767 {
            return Err(bad("No legacy grid slots"));
        }
        let rest = (f64::from(length) - f64::from(n) * slot) as i32;
        let gap = if n > 1 { (rest - 16) / (n - 1) } else { 1 };
        let margin = (rest - (n - 1) * gap) / 2;
        let left = i64::from(start) - i64::from(origin);
        let right = left + i64::from(size);
        if left < 0 || right > i64::from(length) {
            return Err(bad("Legacy monitor outside union"));
        }
        let offset = if left == 0 { margin } else { 0 };
        let end = if right == i64::from(length) {
            margin
        } else {
            0
        };
        let coord = |value: f64| -> i32 {
            ((value - f64::from(margin)) / (slot + f64::from(gap))).trunc() as i32
        };
        let first = coord(left as f64 + f64::from(offset));
        let last = coord(right as f64 - f64::from(end) - slot + 1.0);
        if first < 0 || last < first || last >= n {
            return Err(bad("Invalid legacy monitor cell range"));
        }
        Ok((first as u16, last as u16))
    };
    let (fc, lc) = axis(total.x, total.width, monitor.x, monitor.width)?;
    let (fr, lr) = axis(total.y, total.height, monitor.y, monitor.height)?;
    Ok([fr, fc, lr, lc])
}
pub fn import(
    positions: &BTreeMap<String, Cell>,
    bounds: [u16; 4],
    monitor: Monitor,
    level: u8,
) -> Config {
    let icons = positions
        .iter()
        .filter(|(_, c)| {
            c.row >= bounds[0] && c.row <= bounds[2] && c.col >= bounds[1] && c.col <= bounds[3]
        })
        .map(|(id, c)| {
            (
                id.clone(),
                Position {
                    cell: Cell {
                        row: c.row - bounds[0],
                        col: c.col - bounds[1],
                    },
                    last_seen: 0,
                },
            )
        })
        .collect();
    Config {
        level,
        monitors: BTreeMap::from([(monitor.id.clone(), monitor)]),
        icons,
    }
}
pub fn load(
    directory: &Path,
    screen: u32,
    total: Area,
) -> io::Result<Option<(PathBuf, BTreeMap<String, Cell>)>> {
    let names = [
        format!("icons.screen{screen}-{}x{}.rc", total.width, total.height),
        format!(
            "icons.screen{screen}-{}x{}.rc",
            total.width.saturating_sub(16),
            total.height.saturating_sub(16)
        ),
    ];
    let mut dimensional = vec![];
    for name in names {
        let path = directory.join(name);
        match super::icon_positions::owned_bytes(&path) {
            Ok(Some(bytes)) => {
                let stamp = Stamp::at(&path).ok_or_else(|| bad("Legacy file vanished"))?;
                dimensional.push((stamp.4, stamp.5, path, bytes));
            }
            Ok(None) => (),
            Err(e) => return Err(e),
        }
    }
    dimensional.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    if let Some((_, _, path, bytes)) = dimensional.into_iter().next() {
        return Ok(Some((path, parse(&bytes)?)));
    }
    for name in [
        format!("icons.screen{screen}.rc"),
        "icons.screen.latest.rc".into(),
    ] {
        let mut path = directory.join(name);
        // The upstream latest alias may be a single relative filename in this same owned directory.
        if std::fs::symlink_metadata(&path)
            .ok()
            .is_some_and(|m| m.file_type().is_symlink())
        {
            if path.file_name().and_then(|s| s.to_str()) != Some("icons.screen.latest.rc") {
                return Err(bad("Redirected legacy layout"));
            }
            let target = std::fs::read_link(&path)?;
            if target.components().count() != 1
                || !matches!(
                    target.components().next(),
                    Some(std::path::Component::Normal(_))
                )
            {
                return Err(bad("Legacy latest alias escapes directory"));
            }
            path = directory.join(target);
        }
        if let Some(bytes) = super::icon_positions::owned_bytes(&path)? {
            return Ok(Some((path, parse(&bytes)?)));
        }
    }
    Ok(None)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub generation: u64,
    pub directory: PathBuf,
    pub screen: u32,
    pub areas: Vec<Area>,
}
#[derive(Clone)]
pub struct Update {
    pub request: Request,
    pub source: Option<PathBuf>,
    pub positions: BTreeMap<String, Cell>,
    pub error: Option<String>,
}
struct Shared {
    pending: Mutex<Option<Request>>,
    update: Mutex<Option<Update>>,
    wake: Condvar,
    stop: AtomicBool,
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(None),
            update: Mutex::new(None),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-layout-import".into())
            .spawn(move || {
                loop {
                    let mut pending = s.pending.lock().unwrap();
                    while pending.is_none() && !s.stop.load(Ordering::SeqCst) {
                        pending = s.wake.wait(pending).unwrap();
                    }
                    if s.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let request = pending.take().unwrap();
                    drop(pending);
                    let result = union(&request.areas)
                        .and_then(|total| load(&request.directory, request.screen, total));
                    let (source, positions, error) = match result {
                        Ok(Some((p, v))) => (Some(p), v, None),
                        Ok(None) => (None, BTreeMap::new(), None),
                        Err(e) => (None, BTreeMap::new(), Some(e.to_string())),
                    };
                    if !s.stop.load(Ordering::SeqCst) {
                        *s.update.lock().unwrap() = Some(Update {
                            request,
                            source,
                            positions,
                            error,
                        });
                    }
                }
            })
            .expect("layout import worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn submit(&self, r: Request) {
        *self.shared.pending.lock().unwrap() = Some(r);
        self.shared.wake.notify_one();
    }
    pub fn poll(&self) -> Option<Update> {
        self.shared.update.lock().ok()?.take()
    }
    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
pub fn union(areas: &[Area]) -> io::Result<Area> {
    if areas.is_empty() || areas.len() > 64 {
        return Err(bad("No migration workareas"));
    }
    let x = areas.iter().map(|a| a.x).min().unwrap();
    let y = areas.iter().map(|a| a.y).min().unwrap();
    let right = areas
        .iter()
        .map(|a| i64::from(a.x) + i64::from(a.width))
        .max()
        .unwrap();
    let bottom = areas
        .iter()
        .map(|a| i64::from(a.y) + i64::from(a.height))
        .max()
        .unwrap();
    let width = u32::try_from(right - i64::from(x)).map_err(bad)?;
    let height = u32::try_from(bottom - i64::from(y)).map_err(bad)?;
    if width > 32768 || height > 32768 {
        return Err(bad("Migration workarea union bound"));
    }
    Ok(Area {
        x,
        y,
        width,
        height,
    })
}

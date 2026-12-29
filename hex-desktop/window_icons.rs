//! Minimized-window inventory and authority receipts, separate from file positions and trust.
use super::{icon_metadata::Item, icon_policy::Kind};
use crate::{geometry::PixelRect, image::ImagePixels, x11::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Enough for every size of an icon up to 1024 pixels.
const MAX_CARRIED_WORDS: u32 = 1 << 21;

fn bad(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: u32,
    pub title: String,
    pub class: String,
    pub pid: Option<u32>,
    pub workspace: Option<u32>,
    pub minimized: bool,
    pub skip: bool,
    pub bounds: PixelRect,
    pub icon: Vec<u32>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub identity: u64,
    pub window: Window,
}
#[derive(Default)]
pub struct Model {
    pub records: BTreeMap<u32, Receipt>,
    overrides: BTreeMap<u32, String>,
    next: u64,
    images: BTreeMap<u32, Arc<ImagePixels>>,
}
impl Model {
    pub fn reconcile(&mut self, windows: Vec<Window>) -> io::Result<()> {
        if windows.len() > 1024
            || windows.iter().any(|w| w.id == 0)
            || windows.iter().map(|w| w.id).collect::<BTreeSet<_>>().len() != windows.len()
        {
            return Err(bad("Window inventory bound/identity"));
        }
        let live = windows.iter().map(|w| w.id).collect::<BTreeSet<_>>();
        self.records.retain(|id, _| live.contains(id));
        self.overrides.retain(|id, _| live.contains(id));
        self.images.retain(|id, _| live.contains(id));
        for window in windows {
            let identity = if let Some(old) = self
                .records
                .get(&window.id)
                .filter(|old| old.window.pid == window.pid && old.window.class == window.class)
            {
                old.identity
            } else {
                self.overrides.remove(&window.id);
                self.next = self
                    .next
                    .checked_add(1)
                    .ok_or_else(|| bad("Window identity exhausted"))?;
                (1 << 63) | self.next
            };
            self.records.insert(window.id, Receipt { identity, window });
        }
        Ok(())
    }
    pub fn monitor_override(
        &mut self,
        id: u32,
        output: Option<&str>,
        outputs: &BTreeSet<String>,
    ) -> io::Result<()> {
        if !self.records.contains_key(&id) || output.is_some_and(|s| !outputs.contains(s)) {
            return Err(bad("Retired window/output override"));
        }
        if let Some(output) = output {
            self.overrides.insert(id, output.into());
        } else {
            self.overrides.remove(&id);
        }
        Ok(())
    }
    pub fn outputs_changed(&mut self, outputs: &BTreeSet<String>) {
        self.overrides.retain(|_, v| outputs.contains(v));
    }
    pub fn visible(
        &self,
        r: &Receipt,
        output: &str,
        bounds: PixelRect,
        active: Option<u32>,
    ) -> bool {
        let w = &r.window;
        w.minimized
            && !w.skip
            && active.is_some()
            && w.workspace.is_none_or(|n| Some(n) == active)
            && self.overrides.get(&w.id).map_or_else(
                || w.bounds.intersection(bounds).is_some(),
                |owner| owner == output,
            )
    }
    pub fn qualify(
        &self,
        expected: &Receipt,
        output: &str,
        bounds: PixelRect,
        active: Option<u32>,
    ) -> bool {
        self.records.get(&expected.window.id) == Some(expected)
            && self.visible(expected, output, bounds, active)
    }
    pub fn set_images(&mut self, images: BTreeMap<u32, Arc<ImagePixels>>) {
        self.images = images;
    }
    pub fn item(&self, r: &Receipt) -> Item {
        let w = &r.window;
        let custom = self.images.get(&w.id).cloned();
        Item {
            identity: None,
            device: None,
            trash: None,
            id: r.identity,
            uri: format!("window://{}/{}", w.id, r.identity),
            path: None,
            name: w.title.clone(),
            label: super::icon_metadata::text(&w.title),
            kind: Kind::Window,
            directory: false,
            available: true,
            mime: "application/x-hex-desktop-window".into(),
            icons: vec![
                format!("window-content-{}", hash_icon(&w.icon)),
                w.class.to_lowercase(),
                "application-x-executable".into(),
            ],
            emblems: vec![],
            tooltip: super::icon_metadata::text(&w.title),
            assigned: None,
            stamp: None,
            target_stamp: None,
            link: None,
            dependencies: vec![],
            custom,
            error: None,
        }
    }
}
fn hash_icon(v: &[u32]) -> u64 {
    v.iter().fold(0xcbf29ce484222325u64, |h, v| {
        (h ^ u64::from(*v)).wrapping_mul(0x100000001b3)
    })
}
pub fn icon_pixels(words: &[u32]) -> io::Result<Arc<ImagePixels>> {
    if words.len() < 2 {
        return Err(bad("No window icon"));
    }
    let mut at = 0;
    let mut best = None;
    let mut count = 0;
    while at < words.len() {
        if at + 2 > words.len() {
            return Err(bad("Truncated window icon"));
        }
        let w = words[at];
        let h = words[at + 1];
        let len = w
            .checked_mul(h)
            .ok_or_else(|| bad("Window icon dimensions"))? as usize;
        if w == 0 || h == 0 || w > 1024 || h > 1024 || at + 2 + len > words.len() || count >= 64 {
            return Err(bad("Window icon bound"));
        }
        let score = w.abs_diff(64) + h.abs_diff(64);
        if best.is_none_or(|(_, _, _, s)| score < s) {
            best = Some((at + 2, w, h, score));
        }
        at += 2 + len;
        count += 1;
    }
    let (at, w, h, _) = best.ok_or_else(|| bad("No window icon"))?;
    let mut surface = crate::surface::CpuSurface::new(
        crate::geometry::PixelDimensions::new(w, h).map_err(bad)?,
        crate::surface::RgbaPixel::TRANSPARENT,
    )
    .map_err(bad)?;
    for y in 0..h {
        for x in 0..w {
            let p = words[at + (y * w + x) as usize];
            surface
                .set_pixel(
                    x,
                    y,
                    crate::surface::RgbaPixel::new(
                        (p >> 16) as u8,
                        (p >> 8) as u8,
                        p as u8,
                        (p >> 24) as u8,
                    ),
                )
                .map_err(bad)?;
        }
    }
    Ok(Arc::new(ImagePixels::new(
        surface,
        crate::color::RgbProfile::Srgb,
    )))
}

/// The icon that an X11 window carries, read on a connection of its own. Without a display the
/// one of the environment is meant.
pub fn carried(display: Option<&str>, window: u32) -> Option<Arc<ImagePixels>> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let (connection, _) = x11rb::connect(display).ok()?;
    let atom = connection.intern_atom(true, b"_NET_WM_ICON").ok()?;
    let atom = atom.reply().ok()?.atom;
    let kind = AtomEnum::CARDINAL;
    let read = connection.get_property(false, window, atom, kind, 0, MAX_CARRIED_WORDS);
    let words: Vec<u32> = read.ok()?.reply().ok()?.value32()?.collect();
    icon_pixels(&words).ok()
}

pub(super) fn atom(c: &mut X11Connection, name: &str) -> io::Result<X11Atom> {
    c.intern_atom(
        &X11AtomName::new(name.as_bytes().to_vec()).map_err(bad)?,
        false,
    )
    .map_err(bad)?
    .ok_or_else(|| bad("Window atom missing"))
}
pub(super) fn property(
    c: &mut X11Connection,
    id: u32,
    name: &str,
    kind: u32,
    format: u8,
    limit: u32,
) -> io::Result<Vec<u8>> {
    let a = atom(c, name)?;
    let peer = c.peer_window(id).map_err(bad)?;
    let p = c
        .get_property(peer, a, None, 0, limit, false)
        .map_err(bad)?;
    if p.property_type.is_none() {
        return Ok(vec![]);
    }
    if p.property_type.map(|a| a.id()) != Some(kind) || p.format != format || p.bytes_after != 0 {
        return Err(bad(format!("Invalid window {name} property")));
    }
    Ok(p.data.map(|d| d.encoded().to_vec()).unwrap_or_default())
}
pub(super) fn words(
    c: &mut X11Connection,
    id: u32,
    name: &str,
    kind: u32,
    limit: u32,
) -> io::Result<Vec<u32>> {
    Ok(property(c, id, name, kind, 32, limit)?
        .chunks_exact(4)
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .collect())
}
fn icon_words(c: &mut X11Connection, id: u32) -> io::Result<Vec<u32>> {
    let property = atom(c, "_NET_WM_ICON")?;
    let peer = c.peer_window(id).map_err(bad)?;
    let mut out = vec![];
    let mut offset = 0;
    loop {
        let p = c
            .get_property(
                peer,
                property,
                None,
                offset,
                (MAX_X11_PROPERTY_BYTES / 4) as u32,
                false,
            )
            .map_err(bad)?;
        if p.property_type.is_none() {
            return Ok(vec![]);
        }
        if p.property_type.map(|a| a.id()) != Some(6) || p.format != 32 {
            return Err(bad("Window icon property type"));
        }
        let bytes = p.data.map(|d| d.encoded().to_vec()).unwrap_or_default();
        if bytes.len() % 4 != 0
            || out.len() + bytes.len() / 4 + (p.bytes_after as usize).div_ceil(4) > 512 * 512 + 2
        {
            return Err(bad("Window icon property bound"));
        }
        out.extend(
            bytes
                .chunks_exact(4)
                .map(|v| u32::from_le_bytes(v.try_into().unwrap())),
        );
        if p.bytes_after == 0 {
            return Ok(out);
        }
        if bytes.is_empty() {
            return Err(bad("Empty window icon property page"));
        }
        offset = out.len() as u32;
    }
}
pub fn observe(c: &mut X11Connection, cancel: impl Fn() -> bool) -> io::Result<Vec<Window>> {
    let root = c.screen().root;
    let ids = words(c, root, "_NET_CLIENT_LIST", 33, 1024)?;
    if ids.len() > 1024 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(bad("Window client list bound/duplicates"));
    }
    let hidden = atom(c, "_NET_WM_STATE_HIDDEN")?.id();
    let skip = atom(c, "_NET_WM_STATE_SKIP_TASKBAR")?.id();
    let sticky = atom(c, "_NET_WM_STATE_STICKY")?.id();
    let dock = atom(c, "_NET_WM_WINDOW_TYPE_DOCK")?.id();
    let desktop = atom(c, "_NET_WM_WINDOW_TYPE_DESKTOP")?.id();
    let utf8 = atom(c, "UTF8_STRING")?.id();
    let mut out = vec![];
    let mut icon_bytes = 0usize;
    for id in &ids {
        if cancel() {
            return Err(bad("Window observation cancelled"));
        }
        let result = (|| -> io::Result<Window> {
            let state = words(c, *id, "_NET_WM_STATE", 4, 128)?;
            let kinds = words(c, *id, "_NET_WM_WINDOW_TYPE", 4, 32)?;
            let workspace = words(c, *id, "_NET_WM_DESKTOP", 6, 1)?;
            let pid = words(c, *id, "_NET_WM_PID", 6, 1)?.first().copied();
            let title = property(c, *id, "_NET_WM_NAME", utf8, 8, 1024)?
                .into_iter()
                .take(4096)
                .collect::<Vec<_>>();
            let title = if title.is_empty() {
                property(c, *id, "WM_NAME", 31, 8, 1024)?
            } else {
                title
            };
            let title = String::from_utf8_lossy(&title).replace('\0', "");
            let class = property(c, *id, "WM_CLASS", 31, 8, 1024)?;
            let class = class
                .split(|v| *v == 0)
                .filter(|v| !v.is_empty())
                .next_back()
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            let peer = c.peer_window(*id).map_err(bad)?;
            let geometry = c.query_window_geometry(peer).map_err(bad)?.geometry;
            let target = c.peer_window(root).map_err(bad)?;
            let origin = c
                .translate_window_coordinates(peer, target, 0, 0)
                .map_err(bad)?;
            if !origin.same_screen {
                return Err(bad("Window changed X screen"));
            }
            let mut icon = icon_words(c, *id).unwrap_or_default();
            if icon.len() * 4 > 32 * 1024 * 1024 - icon_bytes {
                icon.clear();
            } else {
                icon_bytes += icon.len() * 4;
            }
            Ok(Window {
                id: *id,
                title: if title.is_empty() {
                    format!("Window {id}")
                } else {
                    title
                },
                class,
                pid,
                workspace: if state.contains(&sticky) {
                    None
                } else {
                    workspace.first().copied().filter(|n| *n != u32::MAX)
                },
                minimized: state.contains(&hidden),
                skip: state.contains(&skip) || kinds.contains(&dock) || kinds.contains(&desktop),
                bounds: PixelRect::new(
                    i64::from(origin.x),
                    i64::from(origin.y),
                    u32::from(geometry.width),
                    u32::from(geometry.height),
                )
                .map_err(bad)?,
                icon,
            })
        })();
        // A destroyed/malformed client is omitted; it never preserves an older actionable record.
        if let Ok(window) = result {
            out.push(window);
        }
    }
    if words(c, root, "_NET_CLIENT_LIST", 33, 1024)? != ids {
        return Err(bad("Client list changed during observation"));
    }
    Ok(out)
}
#[derive(Clone)]
pub struct Update {
    pub windows: Vec<Window>,
    pub images: BTreeMap<u32, Arc<ImagePixels>>,
    pub error: Option<String>,
}
struct State {
    enabled: bool,
    epoch: u64,
    update: Option<Update>,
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
    pub fn new(display: String) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                enabled: false,
                epoch: 0,
                update: None,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-window-icons".into())
            .spawn(move || {
                let mut connection = None;
                let mut last = None;
                let mut last_epoch = None;
                loop {
                    let state = s.state.lock().unwrap();
                    if s.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let epoch = state.epoch;
                    if !state.enabled {
                        connection = None;
                        last = None;
                        drop(
                            s.wake
                                .wait_timeout(state, Duration::from_millis(250))
                                .unwrap(),
                        );
                        continue;
                    }
                    drop(state);
                    if last_epoch != Some(epoch) {
                        connection = None;
                        last = None;
                        last_epoch = Some(epoch);
                    }
                    let result = (|| -> io::Result<Vec<Window>> {
                        if connection.is_none() {
                            connection = Some(
                                X11Connection::connect(
                                    X11Display::parse(&display).map_err(bad)?,
                                    crate::toolkit_init::xauthority_cookie(&display).as_ref(),
                                    Duration::from_millis(500),
                                )
                                .map_err(bad)?,
                            );
                        }
                        observe(connection.as_mut().unwrap(), || {
                            s.stop.load(Ordering::SeqCst) || s.state.lock().unwrap().epoch != epoch
                        })
                    })();
                    let (windows, error) = match result {
                        Ok(windows) => (windows, None),
                        Err(e) => {
                            connection = None;
                            (vec![], Some(e.to_string()))
                        }
                    };
                    let changed = last
                        .as_ref()
                        .is_none_or(|(w, e)| w != &windows || e != &error);
                    let images = if changed {
                        windows
                            .iter()
                            .filter_map(|w| icon_pixels(&w.icon).ok().map(|pixels| (w.id, pixels)))
                            .collect()
                    } else {
                        BTreeMap::new()
                    };
                    let mut state = s.state.lock().unwrap();
                    if changed && state.epoch == epoch && state.enabled {
                        last = Some((windows.clone(), error.clone()));
                        state.update = Some(Update {
                            windows,
                            images,
                            error,
                        });
                    }
                    drop(
                        s.wake
                            .wait_timeout(state, Duration::from_millis(250))
                            .unwrap(),
                    );
                }
            })
            .expect("window icon worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn enable(&self, enabled: bool) {
        let mut s = self.shared.state.lock().unwrap();
        if s.enabled != enabled {
            s.enabled = enabled;
            s.epoch = s.epoch.wrapping_add(1);
            s.update = None;
            self.shared.wake.notify_one();
        }
    }
    pub fn poll(&self) -> Option<Update> {
        self.shared.state.lock().ok()?.update.take()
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

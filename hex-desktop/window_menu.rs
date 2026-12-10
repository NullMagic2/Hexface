//! Module: hexface.hex_desktop.window_menu
//! Purpose: Implement source-defined workspace/window menus with native authority receipts.
//! Created: 2026-12-10
//! Architecture: The installed SDK supplies X11 transport. A joined worker observes immutable
//! scenes and rechecks WM, topology and selected-client receipts before each EWMH request.
//! Provenance: libxfce4windowing 4.20.7 xfw-window-list-menu.c, LGPL-2.1-or-later.
use super::window_icons::{self, atom, property, words};
use crate::x11::*;
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};
const REFRESH: Duration = Duration::from_millis(500);
const IO_WAIT: Duration = Duration::from_millis(500);
const MAX_CLIENTS: u32 = 1024;
const MAX_PENDING: usize = 16;
const MAX_MENU_ITEMS: usize = 4096;
const CARDINAL: u32 = 6;
const WINDOW: u32 = 33;
const ATOM: u32 = 4;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub icons: bool,
    pub names: bool,
    pub submenus: bool,
    pub sticky_once: bool,
    pub urgent: bool,
    pub actions: bool,
    pub all: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            icons: true,
            names: true,
            submenus: false,
            sticky_once: false,
            urgent: false,
            actions: true,
            all: true,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority {
    pub selection: u32,
    pub check: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub client: window_icons::Window,
    pub urgent: bool,
    pub shaded: bool,
    pub skip_pager: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scene {
    pub authority: Option<Authority>,
    pub count: u32,
    pub current: u32,
    pub names: Vec<String>,
    pub active: Option<u32>,
    pub windows: Vec<Window>,
    pub activate: bool,
    pub switch: bool,
    pub resize: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Activate(Window),
    Switch(u32),
    Add,
    Remove,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Separator,
    Header(String),
    Item {
        caption: String,
        icon: Option<String>,
        operation: Operation,
        enabled: bool,
        active: bool,
        urgent: bool,
    },
    Submenu {
        caption: String,
        active: bool,
        children: Vec<Node>,
    },
}
fn bad(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}
fn name(scene: &Scene, n: u32) -> String {
    scene
        .names
        .get(n as usize)
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("Workspace {}", n + 1))
}
// Icons are presentation data, not action authority. Do not replicate large ARGB arrays
// for each workspace occurrence or captured callback.
fn receipt(w: &Window) -> Window {
    Window {
        client: window_icons::Window {
            id: w.client.id,
            title: w.client.title.clone(),
            class: w.client.class.clone(),
            pid: w.client.pid,
            workspace: w.client.workspace,
            minimized: w.client.minimized,
            skip: w.client.skip,
            bounds: w.client.bounds,
            icon: vec![],
        },
        urgent: w.urgent,
        shaded: w.shaded,
        skip_pager: w.skip_pager,
    }
}
fn window_node(scene: &Scene, w: &Window) -> Node {
    let title = super::icon_metadata::text(&w.client.title);
    let caption = if w.client.minimized {
        format!("[{title}]")
    } else if w.shaded {
        format!("={title}=")
    } else {
        title
    };
    Node::Item {
        caption,
        icon: Some(w.client.class.to_lowercase()),
        operation: Operation::Activate(receipt(w)),
        enabled: scene.authority.is_some()
            && scene.activate
            && (w.client.workspace.is_none_or(|n| n == scene.current) || scene.switch),
        active: scene.active == Some(w.client.id),
        urgent: w.urgent,
    }
}
pub fn nodes(scene: &Scene, s: &Settings) -> Vec<Node> {
    if !(1..=crate::workspaces::MAX_WORKSPACES).contains(&scene.count)
        || scene.current >= scene.count
    {
        return vec![Node::Header("Invalid workspace topology".into())];
    }

    let groups = if s.all { scene.count as usize } else { 1 };
    let mut count = groups.saturating_mul(2).saturating_add(4);
    for w in scene
        .windows
        .iter()
        .filter(|w| !w.client.skip && !w.skip_pager)
    {
        count = count.saturating_add(if w.client.workspace.is_none() {
            if s.sticky_once { 1 } else { groups }
        } else {
            usize::from(s.all || w.client.workspace == Some(scene.current))
        });
        if s.urgent && w.urgent && w.client.workspace.is_some_and(|n| n != scene.current) {
            count = count.saturating_add(1);
        }
    }
    if count > MAX_MENU_ITEMS {
        return vec![Node::Header("Window list exceeds menu item limit".into())];
    }
    let mut out = vec![];
    for n in 0..scene.count {
        if !s.all && n != scene.current {
            continue;
        }
        let entries = scene
            .windows
            .iter()
            .filter(|w| {
                !w.client.skip
                    && !w.skip_pager
                    && (w.client.workspace == Some(n)
                        || (w.client.workspace.is_none() && (!s.sticky_once || n == scene.current)))
            })
            .map(|w| window_node(scene, w))
            .collect::<Vec<_>>();
        if s.submenus {
            out.push(Node::Submenu {
                caption: name(scene, n),
                active: n == scene.current,
                children: entries,
            });
        } else {
            if !out.is_empty() && (s.names || !entries.is_empty()) {
                out.push(Node::Separator);
            }
            if s.names {
                out.push(Node::Item {
                    caption: name(scene, n),
                    icon: None,
                    operation: Operation::Switch(n),
                    enabled: scene.authority.is_some() && scene.switch,
                    active: n == scene.current,
                    urgent: false,
                });
            }
            out.extend(entries);
        }
    }
    let urgent = scene
        .windows
        .iter()
        .filter(|w| {
            s.urgent
                && w.urgent
                && !w.client.skip
                && !w.skip_pager
                && w.client
                    .workspace
                    .is_some_and(|n| n < scene.count && n != scene.current)
        })
        .map(|w| window_node(scene, w))
        .collect::<Vec<_>>();
    if !urgent.is_empty() {
        out.push(Node::Separator);
        out.push(Node::Header("Urgent Windows".into()));
        out.extend(urgent);
    }
    if s.actions && scene.authority.is_some() && scene.resize {
        if !out.is_empty() {
            out.push(Node::Separator);
        }
        out.push(Node::Item {
            caption: "Add Workspace".into(),
            icon: Some("list-add".into()),
            operation: Operation::Add,
            enabled: scene.count < crate::workspaces::MAX_WORKSPACES,
            active: false,
            urgent: false,
        });
        out.push(Node::Item {
            caption: format!("Remove Workspace \"{}\"", name(scene, scene.count - 1)),
            icon: Some("list-remove".into()),
            operation: Operation::Remove,
            enabled: scene.count > 1,
            active: false,
            urgent: false,
        });
    }
    if out.is_empty() {
        out.push(Node::Header("No windows".into()));
    }
    out
}
fn authority(c: &mut X11Connection, screen: u16) -> io::Result<Option<Authority>> {
    let selection = atom(c, &format!("WM_S{screen}"))?;
    let Some(owner) = c.get_selection_owner(selection).map_err(bad)?.window else {
        return Ok(None);
    };
    let root = c.screen().root;
    let check = words(c, root, "_NET_SUPPORTING_WM_CHECK", WINDOW, 1)?;
    let Some(&check) = check.first() else {
        return Ok(None);
    };
    if words(c, check, "_NET_SUPPORTING_WM_CHECK", WINDOW, 1)? != vec![check] {
        return Ok(None);
    }
    Ok(Some(Authority {
        selection: owner.id(),
        check,
    }))
}
pub fn observe(c: &mut X11Connection, screen: u16) -> io::Result<Scene> {
    let before = authority(c, screen)?;
    let root = c.screen().root;
    let count = words(c, root, "_NET_NUMBER_OF_DESKTOPS", CARDINAL, 1)?
        .first()
        .copied()
        .unwrap_or(1);
    let current = words(c, root, "_NET_CURRENT_DESKTOP", CARDINAL, 1)?
        .first()
        .copied()
        .unwrap_or(0);
    if !(1..=crate::workspaces::MAX_WORKSPACES).contains(&count) || current >= count {
        return Err(bad("Invalid workspace topology"));
    }
    let utf8 = atom(c, "UTF8_STRING")?.id();
    let raw = property(
        c,
        root,
        "_NET_DESKTOP_NAMES",
        utf8,
        8,
        (MAX_X11_PROPERTY_BYTES / 4) as u32,
    )?;
    let mut names = String::from_utf8(raw)
        .map_err(bad)?
        .split_terminator('\0')
        .map(super::icon_metadata::text)
        .collect::<Vec<_>>();
    names.truncate(count as usize);
    let active = words(c, root, "_NET_ACTIVE_WINDOW", WINDOW, 1)?
        .first()
        .copied()
        .filter(|n| *n != 0);
    let supported = words(c, root, "_NET_SUPPORTED", ATOM, MAX_CLIENTS)?;
    let activate = supported.contains(&atom(c, "_NET_ACTIVE_WINDOW")?.id());
    let switch = supported.contains(&atom(c, "_NET_CURRENT_DESKTOP")?.id());
    let resize = supported.contains(&atom(c, "_NET_NUMBER_OF_DESKTOPS")?.id());
    let stacking = words(c, root, "_NET_CLIENT_LIST_STACKING", WINDOW, MAX_CLIENTS)?;
    let clients = window_icons::observe(c, || false)?;
    let pager = atom(c, "_NET_WM_STATE_SKIP_PAGER")?.id();
    let urgent = atom(c, "_NET_WM_STATE_DEMANDS_ATTENTION")?.id();
    let shaded = atom(c, "_NET_WM_STATE_SHADED")?.id();
    let hints = atom(c, "WM_HINTS")?.id();
    let sticky = atom(c, "_NET_WM_STATE_STICKY")?.id();
    let mut windows = vec![];
    for mut client in clients {
        if client.workspace.is_some_and(|n| n >= count) {
            continue;
        }
        // A vanished or malformed client loses authority rather than retaining an old row.
        let result = (|| -> io::Result<Window> {
            let state = words(c, client.id, "_NET_WM_STATE", ATOM, 128)?;
            let wm_hints = words(c, client.id, "WM_HINTS", hints, 9)?;
            if client.workspace.is_none()
                && !state.contains(&sticky)
                && words(c, client.id, "_NET_WM_DESKTOP", CARDINAL, 1)?.first() != Some(&u32::MAX)
            {
                client.workspace = Some(current);
            }

            Ok(Window {
                urgent: state.contains(&urgent)
                    || wm_hints.first().is_some_and(|n| n & (1 << 8) != 0),
                shaded: state.contains(&shaded),
                skip_pager: state.contains(&pager),
                client,
            })
        })();
        if let Ok(w) = result {
            windows.push(w);
        }
    }
    if !stacking.is_empty() {
        if stacking
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != stacking.len()
        {
            return Err(bad("Duplicate stacking client"));
        }
        windows.sort_by_key(|w| {
            stacking
                .iter()
                .position(|id| *id == w.client.id)
                .unwrap_or(usize::MAX)
        });
        if words(c, root, "_NET_CLIENT_LIST_STACKING", WINDOW, MAX_CLIENTS)? != stacking {
            return Err(bad("Stacking changed during menu observation"));
        }
    }
    if authority(c, screen)? != before
        || words(c, root, "_NET_NUMBER_OF_DESKTOPS", CARDINAL, 1)?
            .first()
            .copied()
            .unwrap_or(1)
            != count
        || words(c, root, "_NET_CURRENT_DESKTOP", CARDINAL, 1)?
            .first()
            .copied()
            .unwrap_or(0)
            != current
    {
        return Err(bad("Window manager/topology changed during observation"));
    }
    Ok(Scene {
        authority: before,
        count,
        current,
        names,
        active,
        windows,
        activate,
        switch,
        resize,
    })
}
pub fn qualify(expected: &Scene, current: &Scene, op: &Operation) -> io::Result<()> {
    if expected.authority.is_none() || expected.authority != current.authority {
        return Err(bad("Window manager owner changed"));
    }
    if expected.count != current.count || expected.names != current.names {
        return Err(bad("Workspace topology changed"));
    }
    match op {
        Operation::Activate(w) => {
            if !current.activate
                || w.client.skip
                || w.skip_pager
                || !current.windows.iter().any(|v| receipt(v) == receipt(w))
                || w.client
                    .workspace
                    .is_some_and(|n| n != current.current && !current.switch)
            {
                return Err(bad("Selected window changed or activation unsupported"));
            }
        }
        Operation::Switch(n) => {
            if !current.switch || *n >= current.count {
                return Err(bad("Workspace activation unsupported"));
            }
        }
        Operation::Add => {
            if !current.resize || current.count >= crate::workspaces::MAX_WORKSPACES {
                return Err(bad("Workspace creation unsupported"));
            }
        }
        Operation::Remove => {
            if !current.resize || current.count <= 1 {
                return Err(bad("Workspace removal unsupported"));
            }
        }
    }
    Ok(())
}
fn message(c: &mut X11Connection, id: u32, name: &str, payload: [u32; 5]) -> io::Result<()> {
    let destination = c.peer_window(c.screen().root).map_err(bad)?;
    let window = c.peer_window(id).map_err(bad)?;
    let message_type = atom(c, name)?;
    c.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination,
        window,
        message_type,
        payload,
        event_mask: X11EventMask::from_bits(
            X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
        )
        .map_err(bad)?,
    })
    .map_err(bad)?;
    Ok(())
}
pub fn execute(
    c: &mut X11Connection,
    screen: u16,
    expected: &Scene,
    op: &Operation,
    time: u32,
    cancel: impl Fn() -> bool,
) -> io::Result<()> {
    let current = observe(c, screen)?;
    qualify(expected, &current, op)?;
    if cancel() {
        return Err(bad("Window menu request retired"));
    }
    let root = c.screen().root;
    match op {
        Operation::Activate(w) => {
            if let Some(n) = w.client.workspace.filter(|n| *n != current.current) {
                message(c, root, "_NET_CURRENT_DESKTOP", [n, time, 0, 0, 0])?;
                // Admission of the first request is not a guarantee that the WM switched.
                let fresh = observe(c, screen)?;
                qualify(expected, &fresh, op)?;
                if cancel() {
                    return Err(bad("Window activation retired after workspace request"));
                }
            }
            message(c, w.client.id, "_NET_ACTIVE_WINDOW", [2, time, 0, 0, 0])
        }
        Operation::Switch(n) => message(c, root, "_NET_CURRENT_DESKTOP", [*n, time, 0, 0, 0]),
        Operation::Add => message(
            c,
            root,
            "_NET_NUMBER_OF_DESKTOPS",
            [current.count + 1, time, 0, 0, 0],
        ),
        Operation::Remove => message(
            c,
            root,
            "_NET_NUMBER_OF_DESKTOPS",
            [current.count - 1, time, 0, 0, 0],
        ),
    }
}
#[derive(Clone)]
pub struct Snapshot {
    pub scene: Option<Arc<Scene>>,
    pub error: Option<String>,
}
struct Pending {
    epoch: u64,
    scene: Scene,
    op: Operation,
    time: u32,
}
struct State {
    stop: bool,
    epoch: u64,
    snapshot: Snapshot,
    pending: VecDeque<Pending>,
    outcomes: VecDeque<std::result::Result<(), String>>,
}
pub struct Worker {
    shared: Arc<(Mutex<State>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new(display: String) -> Self {
        let shared = Arc::new((
            Mutex::new(State {
                stop: false,
                epoch: 0,
                snapshot: Snapshot {
                    scene: None,
                    error: Some("Window list loading".into()),
                },
                pending: VecDeque::new(),
                outcomes: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-window-menu".into())
            .spawn(move || {
                let mut connection = None;
                loop {
                    let mut state = s.0.lock().unwrap();
                    if state.stop {
                        break;
                    }
                    let pending = state.pending.pop_front();
                    drop(state);
                    let mut awaiting_outcome = pending.is_some();
                    let result = (|| -> io::Result<Scene> {
                        let parsed = X11Display::parse(&display).map_err(bad)?;
                        let screen = parsed.screen;
                        if connection.is_none() {
                            connection = Some(
                                X11Connection::connect(
                                    parsed,
                                    crate::toolkit_init::xauthority_cookie(&display).as_ref(),
                                    IO_WAIT,
                                )
                                .map_err(bad)?,
                            );
                        }
                        let c = connection.as_mut().unwrap();
                        if let Some(p) = pending {
                            let outcome = execute(c, screen, &p.scene, &p.op, p.time, || {
                                let state = s.0.lock().unwrap();
                                state.stop || state.epoch != p.epoch
                            })
                            .map_err(|e| e.to_string());
                            let mut state = s.0.lock().unwrap();
                            if state.outcomes.len() == MAX_PENDING {
                                state.outcomes.pop_front();
                            }
                            state.outcomes.push_back(outcome);
                            awaiting_outcome = false;
                        }
                        observe(c, screen)
                    })();
                    let snapshot = match result {
                        Ok(scene) => Snapshot {
                            scene: Some(Arc::new(scene)),
                            error: None,
                        },
                        Err(e) => {
                            connection = None;
                            if awaiting_outcome {
                                let mut state = s.0.lock().unwrap();
                                if state.outcomes.len() == MAX_PENDING {
                                    state.outcomes.pop_front();
                                }
                                state.outcomes.push_back(Err(e.to_string()));
                            }
                            Snapshot {
                                scene: None,
                                error: Some(e.to_string()),
                            }
                        }
                    };
                    let mut state = s.0.lock().unwrap();
                    let mut snapshot = snapshot;
                    if let (Some(old), Some(new)) = (&state.snapshot.scene, &snapshot.scene) {
                        if old == new {
                            snapshot.scene = Some(old.clone());
                        }
                    }
                    state.snapshot = snapshot;
                    if state.stop {
                        break;
                    }
                    if state.pending.is_empty() {
                        drop(s.1.wait_timeout(state, REFRESH).unwrap());
                    }
                }
            })
            .expect("window menu worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.shared.0.lock().unwrap().snapshot.clone()
    }
    pub fn submit(&self, scene: Scene, op: Operation, time: u32) -> io::Result<()> {
        let mut s = self.shared.0.lock().unwrap();
        if s.stop || s.pending.len() >= MAX_PENDING {
            return Err(bad("Window menu worker unavailable"));
        }
        let epoch = s.epoch;
        s.pending.push_back(Pending {
            epoch,
            scene,
            op,
            time,
        });
        self.shared.1.notify_one();
        Ok(())
    }
    pub fn outcomes(&self) -> Vec<std::result::Result<(), String>> {
        self.shared.0.lock().unwrap().outcomes.drain(..).collect()
    }
    pub fn cancel(&self) {
        let mut s = self.shared.0.lock().unwrap();
        s.epoch = s.epoch.wrapping_add(1);
        s.pending.clear();
    }
    pub fn shutdown(&mut self) {
        let mut s = self.shared.0.lock().unwrap();
        s.stop = true;
        s.pending.clear();
        drop(s);
        self.shared.1.notify_one();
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

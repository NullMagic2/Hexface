//! X11 ownership and event dispatch. HexTk supplies monitor discovery, exact scale
//! and physical geometry. Only this connection owns redirect and frame resources.
use crate::{
    desktop_snap::{
        DesktopSnapLayout as Layout, DesktopSnapPoint as Point,
        DesktopSnapPreviewGeometry as Preview, DesktopSnapRequest as Request,
        DesktopSnapRestoreGeometry as Restore, DesktopSnapState as State,
    },
    workarea::*,
};
use hextk::{
    PixelRect as Rect, ScaleFactor,
    x11::{X11Connection, X11Display, outputs::X11OutputOptions},
};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event,
        randr::{ConnectionExt as _, Notify, NotifyMask},
        xproto::*,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};
/// Shared with the application shortcut dispatcher during XKB map changes.
pub fn key_modifiers(symbol: u32) -> Vec<ModMask> {
    match symbol {
        0xff09 => vec![ModMask::M1, ModMask::M1 | ModMask::SHIFT],
        0xffc1 | 0xffc7 => vec![ModMask::M1],
        0xff51..=0xff54 => vec![
            ModMask::M4,
            ModMask::M4 | ModMask::SHIFT,
            ModMask::CONTROL | ModMask::M1,
        ],
        0xff50 | 0xff55..=0xff57 => vec![ModMask::M4],
        0x31..=0x33 => vec![ModMask::M4],
        _ => Vec::new(),
    }
}

mod preview;
mod session;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
x11rb::atom_manager! {Atoms: AtomCookies{
    _HEXFACE_WORKSPACE_EDIT, _HEXFACE_WM_SESSION, _HEXFACE_WM_SESSION_BRIDGE, _HEXFACE_WM_SESSION_RECEIPT,
    _MOTIF_WM_HINTS, _GTK_FRAME_EXTENTS,
    SM_CLIENT_ID, WM_WINDOW_ROLE, WM_CLIENT_LEADER,
    UTF8_STRING, WM_PROTOCOLS, WM_DELETE_WINDOW, WM_STATE, WM_CHANGE_STATE,
    _NET_SUPPORTING_WM_CHECK,_NET_SUPPORTED,_NET_WM_NAME,_NET_CLIENT_LIST,_NET_ACTIVE_WINDOW,
    _NET_WM_WINDOW_TYPE,_NET_WM_WINDOW_TYPE_DOCK,_NET_WM_WINDOW_TYPE_DESKTOP,
    _NET_WM_STRUT,_NET_WM_STRUT_PARTIAL,_NET_WORKAREA,_NET_FRAME_EXTENTS,_NET_CLOSE_WINDOW,
    _NET_WM_STATE,_NET_WM_STATE_MAXIMIZED_VERT,_NET_WM_STATE_MAXIMIZED_HORZ,_NET_WM_STATE_HIDDEN,
    _NET_NUMBER_OF_DESKTOPS,_NET_CURRENT_DESKTOP,_NET_WM_DESKTOP,
    _HEXTK_OUTPUT_WORKAREAS,_HEXFACE_PANEL_RESERVATION,_HEXFACE_PANEL_RESERVATION_VERSION,
    _HEXTK_PANEL_RESERVATION,_HEXTK_WM_SNAP,_HEXTK_WM_SNAP_STATE,_HEXTK_WM_SNAP_PREVIEW,MANAGER,
    EDID, NON_DESKTOP: b"non-desktop",
}}
#[derive(Clone, Copy, PartialEq)]
struct Output {
    bounds: Rect,
    area: Rect,
    scale: ScaleFactor,
}
impl Output {
    fn height(self) -> u32 {
        self.scale.snap_edge(30).unwrap_or(30).clamp(16, 180) as u32
    }
}
#[derive(Clone, Copy)]
struct Client {
    frame: Window,
    decorated: bool,
    cursor: Cursor,
    bounds: Rect,
    normal: Option<Restore>,
    layout: Option<Layout>,
    desktop: u32,
    hidden: bool,
    parent: Window,
}
// EWMH _NET_WM_DESKTOP uses this value for windows on every workspace.
const ALL_DESKTOPS: u32 = u32::MAX;

impl Client {
    fn on_desktop(self, desktop: u32) -> bool {
        self.desktop == ALL_DESKTOPS || self.desktop == desktop
    }

    fn title_height(self, output: Output) -> u32 {
        if self.decorated { output.height() } else { 0 }
    }
}
#[derive(Clone, Copy)]
struct Drag {
    id: Window,
    start: Point,
    original: Client,
    preview: Option<(Rect, Layout)>,
    moved: bool,
}
struct Manager {
    session: session::Checkpoint,
    support: Window,
    fonts: hextk::font_chooser::FontMap,
    conn: RustConnection,
    displays: Option<X11Connection>,
    frame_cursors: HashMap<u32, Cursor>,
    a: Atoms,
    root: Window,
    gc: Gcontext,
    clients: HashMap<Window, Client>,
    order: Vec<Window>,
    docks: HashSet<Window>,
    outputs: Vec<Output>,
    colors: Vec<(Rect, hexface_display::color::Target)>,
    active: Window,
    count: u32,
    desktop: u32,
    drag: Option<Drag>,
    overlay: preview::Overlay,
    keys: HashMap<u8, u32>,
}
fn center(b: Rect) -> Point {
    Point {
        x: b.x() + i64::from(b.width() / 2),
        y: b.y() + i64::from(b.height() / 2),
    }
}
fn fit(b: Rect, a: Rect) -> Rect {
    let w = b.width().min(a.width()).max(1);
    let h = b.height().min(a.height()).max(1);
    rect(
        b.x().clamp(a.x(), a.right() - i64::from(w)),
        b.y().clamp(a.y(), a.bottom() - i64::from(h)),
        w,
        h,
    )
}
fn point(x: i16, y: i16) -> Point {
    Point {
        x: x.into(),
        y: y.into(),
    }
}
fn configure(b: Rect) -> ConfigureWindowAux {
    ConfigureWindowAux::new()
        .x(b.x() as i32)
        .y(b.y() as i32)
        .width(b.width())
        .height(b.height())
}
pub fn run() -> Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--help")) {
        println!("hexface-wm — manage windows on the current X11 display");
        return Ok(());
    }
    run_on(std::env::var("DISPLAY")?, None)
}
pub fn run_on(name: String, duration: Option<Duration>) -> Result<()> {
    run_managed(name, duration, None)
}
pub fn run_managed(
    name: String,
    duration: Option<Duration>,
    path: Option<std::path::PathBuf>,
) -> Result<()> {
    run_with_services(name, duration, path, 3, |_, _| Ok(()))
}

/// Start session services only after publishing and flushing the WM owner.
pub fn run_with_services<T>(
    name: String,
    duration: Option<Duration>,
    path: Option<std::path::PathBuf>,
    count: u32,
    start: impl FnOnce(&str, Window) -> Result<T>,
) -> Result<()> {
    let started = std::time::Instant::now();
    let (conn, screen) = x11rb::connect(Some(&name))?;
    let root = conn.setup().roots[screen].root;
    let a = Atoms::new(&conn)?.reply()?;
    let selection = conn
        .intern_atom(false, format!("WM_S{screen}").as_bytes())?
        .reply()?
        .atom;
    if conn.get_selection_owner(selection)?.reply()?.owner != NONE {
        return Err("Another window manager owns this screen".into());
    }
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(
            EventMask::SUBSTRUCTURE_REDIRECT
                | EventMask::SUBSTRUCTURE_NOTIFY
                | EventMask::STRUCTURE_NOTIFY,
        ),
    )?
    .check()?;
    let support = conn.generate_id()?;
    conn.create_window(
        0,
        support,
        root,
        -1,
        -1,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().override_redirect(1),
    )?
    .check()?;
    conn.set_selection_owner(support, selection, CURRENT_TIME)?
        .check()?;
    if conn.get_selection_owner(selection)?.reply()?.owner != support {
        return Err("Lost WM selection".into());
    }
    conn.send_event(
        false,
        root,
        EventMask::STRUCTURE_NOTIFY,
        ClientMessageEvent::new(
            32,
            root,
            a.MANAGER,
            [CURRENT_TIME, selection, support, 0, 0],
        ),
    )?;
    for w in [root, support] {
        conn.change_property32(
            PropMode::REPLACE,
            w,
            a._NET_SUPPORTING_WM_CHECK,
            AtomEnum::WINDOW,
            &[support],
        )?;
    }
    conn.change_property8(
        PropMode::REPLACE,
        support,
        a._NET_WM_NAME,
        a.UTF8_STRING,
        b"Hexface Window Manager",
    )?;
    let gc = conn.generate_id()?;
    let font = conn.generate_id()?;
    conn.open_font(font, b"fixed")?.check()?;
    conn.create_gc(
        gc,
        root,
        &CreateGCAux::new()
            .foreground(0xffffff)
            .background(0x294564)
            .font(font),
    )?;
    conn.close_font(font)?;
    if let Ok(cookie) = conn.randr_select_input(
        root,
        NotifyMask::SCREEN_CHANGE
            | NotifyMask::CRTC_CHANGE
            | NotifyMask::OUTPUT_CHANGE
            | NotifyMask::OUTPUT_PROPERTY
            | NotifyMask::RESOURCE_CHANGE,
    ) {
        let _ = cookie.check();
    }
    let displays = X11Display::parse(&name).ok().and_then(|display| {
        X11Connection::connect(
            display,
            hextk::toolkit_init::xauthority_cookie(&name).as_ref(),
            Duration::from_secs(2),
        )
        .ok()
    });
    let mut wm = Manager {
        session: session::Checkpoint::new(path),
        support,
        fonts: hextk::system_fonts::default_font_map(),
        overlay: preview::Overlay::new(&conn, screen)?,
        conn,
        root,
        a,
        gc,
        displays,
        frame_cursors: HashMap::new(),
        clients: HashMap::new(),
        order: Vec::new(),
        outputs: Vec::new(),
        colors: Vec::new(),
        docks: HashSet::new(),
        active: NONE,
        count: count.clamp(1, 3),
        desktop: 0,
        keys: HashMap::new(),
        drag: None,
    };
    let a = &wm.a;
    wm.conn.change_property32(
        PropMode::REPLACE,
        root,
        a._NET_SUPPORTED,
        AtomEnum::ATOM,
        &[
            a._NET_SUPPORTING_WM_CHECK,
            a._NET_WM_NAME,
            a._HEXFACE_WORKSPACE_EDIT,
            a._HEXFACE_WM_SESSION,
            a._HEXFACE_WM_SESSION_BRIDGE,
            a._NET_CLIENT_LIST,
            a._NET_ACTIVE_WINDOW,
            a._NET_WM_WINDOW_TYPE,
            a._NET_WM_WINDOW_TYPE_DOCK,
            a._NET_WM_WINDOW_TYPE_DESKTOP,
            a._NET_WM_STRUT,
            a._NET_WM_STRUT_PARTIAL,
            a._NET_WORKAREA,
            a._NET_FRAME_EXTENTS,
            a._NET_CLOSE_WINDOW,
            a._NET_WM_STATE,
            a._NET_WM_STATE_MAXIMIZED_HORZ,
            a._NET_WM_STATE_MAXIMIZED_VERT,
            a._NET_WM_STATE_HIDDEN,
            a._NET_NUMBER_OF_DESKTOPS,
            a._NET_CURRENT_DESKTOP,
            a._NET_WM_DESKTOP,
            a._HEXTK_OUTPUT_WORKAREAS,
            a._HEXFACE_PANEL_RESERVATION_VERSION,
            a._HEXTK_WM_SNAP,
        ],
    )?;
    wm.card(root, a._NET_NUMBER_OF_DESKTOPS, &[wm.count])?;
    wm.card(root, a._NET_CURRENT_DESKTOP, &[0])?;
    wm.card(root, a._HEXFACE_PANEL_RESERVATION_VERSION, &[1])?;
    wm.refresh()?;
    wm.bind()?;
    wm.workspace(wm.session.book.current.min(wm.count - 1))?;
    wm.conn.get_input_focus()?.reply()?;
    let _services = start(&name, support)?;
    let existing = wm.conn.query_tree(root)?.reply()?.children;
    for id in existing {
        if wm
            .conn
            .get_window_attributes(id)?
            .reply()
            .is_ok_and(|r| r.map_state == MapState::VIEWABLE && !r.override_redirect)
        {
            let _ = wm.manage(id, true);
        }
    }
    let mut queued = None;
    loop {
        wm.conn.flush()?;
        let mut event = if let Some(event) = queued.take() {
            event
        } else if let Some(limit) = duration {
            if started.elapsed() >= limit {
                return Ok(());
            }
            let Some(event) = wm.conn.poll_for_event()? else {
                std::thread::sleep(Duration::from_millis(if wm.drag.is_some() { 1 } else { 5 }));
                continue;
            };
            event
        } else {
            wm.conn.wait_for_event()?
        };
        // Skip stale positions, stopping at the first non-motion event. Never
        // reorder a release, Escape or output change across a move.
        if wm.drag.is_some() && matches!(event, Event::MotionNotify(_)) {
            for _ in 0..256 {
                match wm.conn.poll_for_event()? {
                    Some(next @ Event::MotionNotify(_)) => event = next,
                    next => {
                        queued = next;
                        break;
                    }
                }
            }
        }
        if matches!(event,Event::SelectionClear(e) if e.selection==selection) {
            return Ok(());
        }
        if let Err(err) = wm.event(event) {
            eprintln!("hexface-wm: {err}");
        }
    }
}
impl Manager {
    fn card(&self, w: Window, p: Atom, v: &[u32]) -> Result<()> {
        self.conn
            .change_property32(PropMode::REPLACE, w, p, AtomEnum::CARDINAL, v)?;
        Ok(())
    }
    /// `Xcursor.size` from the root window's X resources, in device pixels.
    fn published_cursor_size(&self) -> Option<u32> {
        let reply = self
            .conn
            .get_property(false, self.root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 16384)
            .ok()?
            .reply()
            .ok()?;
        std::str::from_utf8(&reply.value)
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("Xcursor.size:"))?
            .trim()
            .parse()
            .ok()
            .filter(|size| *size > 0)
    }
    fn words(&self, w: Window, p: Atom) -> Vec<u32> {
        self.conn
            .get_property(false, w, p, AtomEnum::ANY, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }
    fn output(&self, p: Point) -> Output {
        self.outputs
            .iter()
            .copied()
            .find(|o| p.is_inside(o.bounds))
            .unwrap_or(self.outputs[0])
    }
    fn refresh(&mut self) -> Result<()> {
        let g = self.conn.get_geometry(self.root)?.reply()?;
        let root = rect(0, 0, g.width.into(), g.height.into());
        let mut reservations = Vec::new();
        for &w in &self.docks {
            let custom = self.words(w, self.a._HEXFACE_PANEL_RESERVATION);
            if !custom.is_empty() {
                if let [1, edge, x, y, width, height] = custom[..] {
                    let edge = match edge {
                        1 => DesktopReservationEdge::Left,
                        2 => DesktopReservationEdge::Right,
                        3 => DesktopReservationEdge::Top,
                        4 => DesktopReservationEdge::Bottom,
                        _ => continue,
                    };
                    if let Some(bounds) = wire_rect(&[x, y, width, height]) {
                        reservations.push(DesktopReservation { bounds, edge });
                    }
                }
                continue;
            }
            if let Some(bounds) = wire_rect(&self.words(w, self.a._HEXTK_PANEL_RESERVATION)) {
                reservations.push(DesktopReservation {
                    bounds,
                    edge: DesktopReservationEdge::Top,
                });
                continue;
            }
            let mut words = self.words(w, self.a._NET_WM_STRUT_PARTIAL);
            if words.len() != 12 {
                words = self.words(w, self.a._NET_WM_STRUT)
            }
            reservations.extend(strut_reservations(root, &words));
        }
        let mut outputs = Vec::new();
        let mut colors = Vec::new();
        if let Some(display) = self.displays.as_mut() {
            if let Ok(snapshot) = display.discover_outputs(&X11OutputOptions::default()) {
                if !snapshot.stable_topology && !self.outputs.is_empty() {
                    return Ok(());
                }
                for o in snapshot.outputs {
                    if let Some(bounds) = o.bounds.intersection(root).filter(|b| !b.is_empty()) {
                        match o.binding(hextk::RgbProfile::Srgb) {
                            Ok(binding) => colors.push((
                                bounds,
                                hexface_display::color::Target::from_profile(binding.profile),
                            )),
                            Err(e) => eprintln!("Skipping invalid profile for {}: {e}", o.name),
                        }
                        outputs.push(Output {
                            bounds,
                            area: desktop_workarea(bounds, &reservations),
                            scale: o.scale,
                        });
                    }
                }
            }
        }
        let global = desktop_workarea(root, &reservations);
        if outputs.is_empty() {
            outputs.push(Output {
                bounds: root,
                area: global,
                scale: ScaleFactor::new(1, 1)?,
            })
        }
        // A logical RandR monitor can split a single scanout into independent
        // workareas. Prefer explicit non-overlapping partitions over the automatic
        // monitor that some servers keep covering the same pixels.
        if let Ok(cookie) = self.conn.randr_get_monitors(self.root, true) {
            if let Ok(reply) = cookie.reply() {
                let mut monitors = Vec::new();
                for m in reply.monitors.iter().filter(|m| !m.automatic) {
                    let b = rect(m.x.into(), m.y.into(), m.width.into(), m.height.into());
                    let Some(bounds) = b.intersection(root).filter(|b| !b.is_empty()) else {
                        continue;
                    };
                    let Some(physical) =
                        outputs.iter().find(|o| center(bounds).is_inside(o.bounds))
                    else {
                        continue;
                    };
                    monitors.push(Output {
                        bounds,
                        area: desktop_workarea(bounds, &reservations),
                        scale: physical.scale,
                    });
                }
                if !monitors.is_empty() {
                    let physical = outputs.iter().copied().filter(|o| {
                        monitors
                            .iter()
                            .all(|m| o.bounds.intersection(m.bounds).is_none())
                    });
                    let logical: Vec<_> = monitors.iter().copied().chain(physical).collect();
                    let pixels =
                        |o: &Output| u64::from(o.bounds.width()) * u64::from(o.bounds.height());
                    let disjoint = logical.iter().enumerate().all(|(i, o)| {
                        logical[..i]
                            .iter()
                            .all(|p| o.bounds.intersection(p.bounds).is_none())
                    });
                    if disjoint
                        && logical.iter().map(pixels).sum::<u64>()
                            == outputs.iter().map(pixels).sum::<u64>()
                    {
                        outputs = logical;
                    }
                }
            }
        }
        let mut words = vec![1];
        for output in &outputs {
            words.extend(rectangle_words(output.bounds));
            words.extend(rectangle_words(output.area));
        }
        // Every root property notification can trigger display discovery
        // in all open clients. A single dock publishes several strut hints.
        let workareas = rectangle_words(global).repeat(self.count as usize);
        for (atom, value) in [
            (self.a._HEXTK_OUTPUT_WORKAREAS, words),
            (self.a._NET_WORKAREA, workareas),
        ] {
            if self.words(self.root, atom) != value {
                self.card(self.root, atom, &value)?;
            }
        }
        self.colors = colors;
        if self.outputs == outputs {
            for id in &self.order {
                self.paint(*id)?;
            }
        } else {
            self.finish(false)?;
            let old = std::mem::replace(&mut self.outputs, outputs);
            for id in self.order.clone() {
                let c = self.clients[&id];
                let before = old
                    .iter()
                    .find(|o| center(c.bounds).is_inside(o.bounds))
                    .copied();
                let output = self.output(center(c.bounds));
                let next = if let Some(layout) = c.layout {
                    layout.region(output.area)?
                } else if let Some(from) = before {
                    Restore {
                        client: c.bounds,
                        scale: from.scale,
                        output: from.bounds,
                    }
                    .on_output(output.bounds, output.scale)?
                } else {
                    c.bounds
                };
                self.place(id, fit(next, output.area))?;
            }
        }
        Ok(())
    }
    fn needs_title(&self, id: Window) -> bool {
        // GTK can publish zero shadow margins on a maximized CSD window.
        if self.conn.get_property(false, id, self.a._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL, 0, 4)
            .ok().and_then(|c| c.reply().ok())
            .is_some_and(|r| r.format == 32 && r.value_len == 4 && r.bytes_after == 0) {
            return false;
        }
        let hints = self.words(id, self.a._MOTIF_WM_HINTS);
        // MWM_HINTS_DECORATIONS. With MWM_DECOR_ALL the other bits are exclusions.
        hints.len() < 3 || hints[0] & 2 == 0 || (hints[2] & 1 != 0) ^ (hints[2] & 8 != 0)
    }
    fn update_title(&mut self, id: Window) -> Result<()> {
        let old = self.clients[&id];
        let decorated = self.needs_title(id);
        if old.decorated == decorated {
            return Ok(());
        }
        let output = self.output(center(old.bounds));
        let c = self.clients.get_mut(&id).unwrap();
        c.decorated = decorated;
        // Keep the content rectangle stable, including the floating restore
        // rectangle when a client changes decorations while snapped.
        let adjust = |b: Rect, scale: ScaleFactor| {
            let title = Output { scale, ..output }.height();
            let delta = if decorated { i64::from(title) } else { -i64::from(title.min(b.height()-1)) };
            rect(b.x(), b.y() - delta, b.width(), (i64::from(b.height()) + delta) as u32)
        };
        let next = if let Some(normal) = &mut c.normal {
            normal.client = adjust(normal.client, normal.scale);
            c.bounds
        } else {
            fit(adjust(c.bounds, output.scale), output.area)
        };
        self.place(id, next)
    }
    fn manage(&mut self, id: Window, existing: bool) -> Result<()> {
        if self.clients.contains_key(&id) {
            return self.focus(id);
        }
        let kind = self.words(id, self.a._NET_WM_WINDOW_TYPE);
        if kind.contains(&self.a._NET_WM_WINDOW_TYPE_DOCK)
            || kind.contains(&self.a._NET_WM_WINDOW_TYPE_DESKTOP)
        {
            self.conn.change_window_attributes(
                id,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?;
            self.conn.map_window(id)?;
            if kind.contains(&self.a._NET_WM_WINDOW_TYPE_DESKTOP) {
                self.conn.configure_window(
                    id,
                    &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
                )?;
            } else {
                self.conn.configure_window(
                    id,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                )?;
                self.docks.insert(id);
                self.refresh()?;
            }
            return Ok(());
        }
        let g = self.conn.get_geometry(id)?.reply()?;
        if g.depth == 0 {
            self.conn.map_window(id)?;
            return Ok(());
        }
        let parent = self
            .words(id, AtomEnum::WM_TRANSIENT_FOR.into())
            .first()
            .copied()
            .unwrap_or(NONE);
        let owner = self.clients.get(&parent);
        let desktop = owner
            .map(|p| p.desktop)
            .or_else(|| {
                self.words(id, self.a._NET_WM_DESKTOP)
                    .first()
                    .copied()
                    .filter(|d| *d < self.count || *d == ALL_DESKTOPS)
            })
            .unwrap_or(self.desktop);
        // Keep a position the user or program asked for (USPosition, or a
        // PPosition away from the origin toolkits send by default) and windows
        // already on screen; open everything else centered.
        let flags = self
            .words(id, AtomEnum::WM_NORMAL_HINTS.into())
            .first()
            .copied()
            .unwrap_or(0);
        let positioned = flags & 1 != 0
            || ((flags & 4 != 0 || existing) && (g.x, g.y) != (0, 0));
        let anchor = match owner {
            Some(p) => center(p.bounds),
            None if positioned => point(g.x, g.y),
            None => {
                let p = self.conn.query_pointer(self.root)?.reply()?;
                point(p.root_x, p.root_y)
            }
        };
        let out = self.output(anchor);
        let w = u32::from(g.width);
        let decorated = self.needs_title(id);
        let title = if decorated { out.height() } else { 0 };
        let h = u32::from(g.height) + title;
        let centered = |area: Rect| {
            let mid = center(area);
            rect(mid.x - i64::from(w / 2), mid.y - i64::from(h / 2), w, h)
        };
        let bounds = fit(
            if let Some(p) = owner {
                centered(p.bounds)
            } else if positioned {
                rect(g.x.into(), i64::from(g.y) - i64::from(title), w, h)
            } else {
                // Step down-right past a window already opened at that exact
                // spot, so a second window of an app does not hide the first.
                let mut b = centered(out.area);
                for _ in 0..16 {
                    if !self.clients.values().any(|c| (c.bounds.x(), c.bounds.y()) == (b.x(), b.y())) {
                        break;
                    }
                    b = rect(b.x() + 48, b.y() + 48, w, h);
                }
                b
            },
            out.area,
        );
        let frame = self.conn.generate_id()?;
        let mask = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::BUTTON_MOTION
            | EventMask::SUBSTRUCTURE_REDIRECT
            | EventMask::SUBSTRUCTURE_NOTIFY;
        self.conn
            .create_window(
                0,
                frame,
                self.root,
                bounds.x() as i16,
                bounds.y() as i16,
                bounds.width() as u16,
                bounds.height() as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new()
                    .background_pixel(0x294564)
                    .event_mask(mask),
            )?
            .check()?;
        self.conn.change_save_set(SetMode::INSERT, id)?;
        self.conn.change_window_attributes(
            id,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        self.conn
            .configure_window(id, &ConfigureWindowAux::new().border_width(0))?;
        self.conn
            .reparent_window(id, frame, 0, title as i16)?;
        self.conn.grab_button(
            false,
            id,
            EventMask::BUTTON_PRESS,
            GrabMode::SYNC,
            GrabMode::ASYNC,
            NONE,
            NONE,
            ButtonIndex::M1,
            ModMask::ANY,
        )?;
        self.clients.insert(
            id,
            Client {
                frame,
                decorated,
                cursor: NONE,
                bounds,
                layout: None,
                normal: None,
                desktop,
                hidden: false,
                parent,
            },
        );
        self.order.push(id);
        self.publish_list()?;
        self.conn.map_window(id)?;
        self.place(id, bounds)?;
        self.restore_client(id)?;
        if self.clients[&id].on_desktop(self.desktop) && !self.clients[&id].hidden {
            self.conn.map_window(frame)?;
            if !existing || self.active == NONE {
                self.focus(id)?;
            }
        }
        Ok(())
    }
    fn publish_list(&self) -> Result<()> {
        self.conn.change_property32(
            PropMode::REPLACE,
            self.root,
            self.a._NET_CLIENT_LIST,
            AtomEnum::WINDOW,
            &self.order,
        )?;
        Ok(())
    }
    fn state(&self, id: Window) -> Result<()> {
        let c = self.clients[&id];
        let mut flags = self.words(id, self.a._NET_WM_STATE);
        flags.retain(|v| {
            ![
                self.a._NET_WM_STATE_HIDDEN,
                self.a._NET_WM_STATE_MAXIMIZED_VERT,
                self.a._NET_WM_STATE_MAXIMIZED_HORZ,
            ]
            .contains(v)
        });
        if c.hidden {
            flags.push(self.a._NET_WM_STATE_HIDDEN);
        }
        if c.layout == Some(Layout::Maximize) {
            flags.extend([
                self.a._NET_WM_STATE_MAXIMIZED_VERT,
                self.a._NET_WM_STATE_MAXIMIZED_HORZ,
            ]);
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            id,
            self.a._NET_WM_STATE,
            AtomEnum::ATOM,
            &flags,
        )?;
        self.conn.change_property32(
            PropMode::REPLACE,
            id,
            self.a.WM_STATE,
            self.a.WM_STATE,
            &[if c.hidden { 3 } else { 1 }, 0],
        )?;
        self.card(id, self.a._NET_WM_DESKTOP, &[c.desktop])?;
        let state = if c.normal.is_some() {
            State::Placed(c.bounds)
        } else {
            State::Free
        };
        self.card(id, self.a._HEXTK_WM_SNAP_STATE, &state.words())
    }
    // The root of a nested X server normally has the X-shaped cursor.
    // Own one arrow per physical size for the lifetime of the WM connections.
    fn frame_cursor(&mut self, scale: ScaleFactor) -> Result<Cursor> {
        use hextk::gdk_desktop::{GdkCursorThemeSearch, GdkCursorThemeSource};
        use hextk::x11::{MAX_X11_CURSOR_EDGE, X11CursorImage};
        // Match applications: use the device-pixel size the settings daemon publishes.
        let size = match self.published_cursor_size() {
            Some(size) => i64::from(size),
            None => scale.snap_edge(i64::from(hexface_display::pointer::cursor_size(None)))?,
        }
        .clamp(1, i64::from(MAX_X11_CURSOR_EDGE)) as u32;
        if let Some(&cursor) = self.frame_cursors.get(&size) {
            return Ok(cursor);
        }
        let themed = self.displays.as_mut().and_then(|display| {
            let search = GdkCursorThemeSearch::from_environment().ok()?;
            let lookup = search.lookup_physical("left_ptr", size, scale).ok()?;
            let GdkCursorThemeSource::File { file, .. } = lookup.source else {
                return None;
            };
            let file = file.resized_physical(size).ok()?;
            let frame = file.frames.first()?;
            let [width, height] = frame.surface.dimensions();
            let [x, y] = frame.pixel_hotspot;
            let image = X11CursorImage::new(
                width.try_into().ok()?,
                height.try_into().ok()?,
                [x.try_into().ok()?, y.try_into().ok()?],
                frame.surface.pixels(),
            )
            .ok()?;
            display.create_native_cursor(image).ok().map(|c| c.id())
        });
        let cursor = if let Some(id) = themed {
            id
        } else {
            // X11 cursorfont.h defines XC_left_ptr and its adjacent mask.
            const LEFT_PTR: u16 = 68;
            let font = self.conn.generate_id()?;
            let id = self.conn.generate_id()?;
            self.conn.open_font(font, b"cursor")?.check()?;
            let request = self.conn.create_glyph_cursor(
                id,
                font,
                font,
                LEFT_PTR,
                LEFT_PTR + 1,
                0,
                0,
                0,
                65535,
                65535,
                65535,
            )?;
            self.conn.close_font(font)?;
            request.check()?;
            id
        };
        self.frame_cursors.insert(size, cursor);
        Ok(cursor)
    }
    fn place(&mut self, id: Window, b: Rect) -> Result<()> {
        let output = self.output(center(b));
        let cursor = self.frame_cursor(output.scale).unwrap_or(NONE);
        let c = self.clients.get_mut(&id).ok_or("client withdrawn")?;
        let height = c.title_height(output).min(b.height().saturating_sub(1));
        c.bounds = b;
        if cursor != NONE && cursor != c.cursor {
            self.conn.change_window_attributes(
                c.frame,
                &ChangeWindowAttributesAux::new().cursor(cursor),
            )?;
            c.cursor = cursor;
        }
        self.conn.configure_window(c.frame, &configure(b))?;
        self.conn.configure_window(
            id,
            &ConfigureWindowAux::new()
                .x(0)
                .y(height as i32)
                .width(b.width())
                .height(b.height() - height),
        )?;
        self.notify_position(id, b, height)?;
        self.card(id, self.a._NET_FRAME_EXTENTS, &[0, 0, height, 0])?;
        self.state(id)?;
        self.paint(id)
    }
    // Clients still receive root-relative coordinates (ICCCM 4.1.5).
    fn notify_position(&self, id: Window, b: Rect, height: u32) -> Result<()> {
        self.conn.send_event(
            false,
            id,
            EventMask::STRUCTURE_NOTIFY,
            ConfigureNotifyEvent {
                response_type: CONFIGURE_NOTIFY_EVENT,
                sequence: 0,
                event: id,
                window: id,
                above_sibling: NONE,
                x: b.x() as i16,
                y: (b.y() + i64::from(height)) as i16,
                width: b.width() as u16,
                height: (b.height() - height) as u16,
                border_width: 0,
                override_redirect: false,
            },
        )?;
        Ok(())
    }

    fn move_frame(&mut self, id: Window, b: Rect) -> Result<()> {
        let c = self.clients[&id];
        let output = self.output(center(b));
        if c.normal.is_some()
            || c.bounds.width() != b.width()
            || c.bounds.height() != b.height()
            || output != self.output(center(c.bounds))
        {
            let client = self.clients.get_mut(&id).unwrap();
            client.layout = None;
            client.normal = None;
            return self.place(id, b);
        }
        if b != c.bounds {
            self.conn.configure_window(
                c.frame,
                &ConfigureWindowAux::new().x(b.x() as i32).y(b.y() as i32),
            )?;
            self.clients.get_mut(&id).unwrap().bounds = b;
            self.notify_position(id, b, c.title_height(output).min(b.height() - 1))?;
        }
        Ok(())
    }
    fn paint(&self, id: Window) -> Result<()> {
        let c = self.clients[&id];
        if !c.decorated { return Ok(()); }
        let h = self
            .output(center(c.bounds))
            .height()
            .min(c.bounds.height());
        let w = c.bounds.width();
        let cell = h.min(w / 3);
        let active = self.active == id;
        let target = self
            .colors
            .iter()
            .find(|(b, _)| center(c.bounds).is_inside(*b))
            .map(|(_, t)| t);
        let encode = |bgr: &mut [u8]| {
            if let Some(t) = target {
                if let Ok(p) = t.pixel(hextk::surface::RgbaPixel::new(bgr[2], bgr[1], bgr[0], 255))
                {
                    bgr[..3].copy_from_slice(&[p.blue, p.green, p.red]);
                }
            }
        };
        let mut background = if active {
            [100, 69, 41, 0]
        } else {
            [98, 90, 86, 0]
        };
        encode(&mut background);
        let bg = u32::from_le_bytes(background);
        let mut title = Vec::new();
        for atom in [self.a._NET_WM_NAME, AtomEnum::WM_NAME.into()] {
            title = self
                .conn
                .get_property(false, id, atom, AtomEnum::ANY, 0, 256)?
                .reply()?
                .value;
            if !title.is_empty() {
                break;
            }
        }
        let scale = self.output(center(c.bounds)).scale;
        let setup = self.conn.setup();
        let depth = setup
            .roots
            .iter()
            .find(|s| s.root == self.root)
            .unwrap()
            .root_depth;
        let standard = depth == 24
            && setup.image_byte_order == ImageOrder::LSB_FIRST
            && setup
                .pixmap_formats
                .iter()
                .any(|f| f.depth == 24 && f.bits_per_pixel == 32);
        // Finish the entire title and controls offscreen before exposing a
        // single pixel. The server retains the background across occlusion.
        let bar = self.conn.generate_id()?;
        self.conn
            .create_pixmap(depth, bar, c.frame, w as u16, h as u16)?;
        self.conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(bg).background(bg))?;
        self.conn.poly_fill_rectangle(
            bar,
            self.gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: w as u16,
                height: h as u16,
            }],
        )?;
        self.conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(0xffffff))?;
        if let (true, Ok(Some(mut t))) = (
            standard,
            crate::title::render(
                &self.fonts,
                &String::from_utf8_lossy(&title),
                w,
                h,
                cell,
                scale,
                active,
            ),
        ) {
            for pixel in t.data.chunks_exact_mut(4) {
                encode(pixel);
            }
            let row = usize::from(t.width) * 4;
            debug_assert_eq!(t.data.len(), row * usize::from(t.height));
            let chunk_rows = (128 * 1024 / row).max(1);
            for (i, chunk) in t.data.chunks(chunk_rows * row).enumerate() {
                self.conn.put_image(
                    ImageFormat::Z_PIXMAP,
                    bar,
                    self.gc,
                    t.width,
                    (chunk.len() / row) as u16,
                    t.x,
                    t.y + (i * chunk_rows) as i16,
                    0,
                    depth,
                    chunk,
                )?;
            }
        } else {
            let text: Vec<u8> = String::from_utf8_lossy(&title)
                .chars()
                .take((w.saturating_sub(6 * cell + 8) / 6).min(254) as usize)
                .map(|c| {
                    if c.is_ascii_graphic() || c == ' ' {
                        c as u8
                    } else {
                        b'?'
                    }
                })
                .collect();
            let x = (w - 6 * text.len() as u32) / 2;
            if !text.is_empty() {
                self.conn
                    .image_text8(bar, self.gc, x as i16, (h / 2 + 4) as i16, &text)?;
            }
        }
        if cell >= 6 {
            let mut lines = Vec::new();
            for i in 0..3 {
                let x = (w - cell * i - cell / 2) as i16;
                let y = (h / 2) as i16;
                let r = (cell / 6) as i16;
                let mut line = |x1, y1, x2, y2| lines.push(Segment { x1, y1, x2, y2 });
                match i {
                    0 => {
                        line(x - r, y - r, x + r, y + r);
                        line(x - r, y + r, x + r, y - r);
                    }
                    1 => {
                        line(x - r, y - r, x + r, y - r);
                        line(x + r, y - r, x + r, y + r);
                        line(x + r, y + r, x - r, y + r);
                        line(x - r, y + r, x - r, y - r);
                    }
                    _ => line(x - r, y + r, x + r, y + r),
                }
            }
            self.conn.poly_segment(bar, self.gc, &lines)?;
        }
        self.conn.change_window_attributes(
            c.frame,
            &ChangeWindowAttributesAux::new().background_pixmap(bar),
        )?;
        self.conn.free_pixmap(bar)?;
        self.conn
            .clear_area(false, c.frame, 0, 0, w as u16, h as u16)?;
        Ok(())
    }
    fn focus(&mut self, id: Window) -> Result<()> {
        if let Some(c) = self.clients.get(&id).copied() {
            if !c.on_desktop(self.desktop) {
                self.workspace(c.desktop)?;
            }
            if c.hidden {
                self.clients.get_mut(&id).unwrap().hidden = false;
                self.state(id)?;
            }
            self.conn.map_window(c.frame)?;
            self.conn.configure_window(
                c.frame,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            for &dock in &self.docks {
                let _ = self.conn.configure_window(
                    dock,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                );
            }
            self.conn
                .set_input_focus(InputFocus::POINTER_ROOT, id, CURRENT_TIME)?;
        } else if id == NONE {
            self.conn
                .set_input_focus(InputFocus::POINTER_ROOT, self.root, CURRENT_TIME)?;
        } else {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.active, id);
        if old != id {
            if self.clients.contains_key(&old) {
                let _ = self.paint(old);
            }
            if self.clients.contains_key(&id) {
                let _ = self.paint(id);
            }
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            self.root,
            self.a._NET_ACTIVE_WINDOW,
            AtomEnum::WINDOW,
            &[id],
        )?;
        Ok(())
    }
    fn fallback(&mut self, parent: Window) -> Result<()> {
        let visible = |id: &Window| {
            self.clients
                .get(id)
                .is_some_and(|c| !c.hidden && c.on_desktop(self.desktop))
        };
        let next = if visible(&parent) {
            parent
        } else {
            self.order
                .iter()
                .rev()
                .copied()
                .find(visible)
                .unwrap_or(NONE)
        };
        self.focus(next)
    }
    fn workspace(&mut self, desktop: u32) -> Result<()> {
        if desktop >= self.count || desktop == self.desktop {
            return Ok(());
        }
        self.finish(false)?;
        self.desktop = desktop;
        self.card(self.root, self.a._NET_CURRENT_DESKTOP, &[desktop])?;
        for c in self.clients.values() {
            if c.on_desktop(desktop) && !c.hidden {
                self.conn.map_window(c.frame)?;
            } else {
                self.conn.unmap_window(c.frame)?;
            }
        }
        self.fallback(NONE)
    }
    fn minimize(&mut self, id: Window) -> Result<()> {
        if let Some(c) = self.clients.get_mut(&id) {
            c.hidden = true;
            let parent = c.parent;
            self.conn.unmap_window(c.frame)?;
            self.state(id)?;
            if id == self.active {
                self.fallback(parent)?;
            }
        }
        Ok(())
    }
    fn close(&self, id: Window) -> Result<()> {
        if self
            .words(id, self.a.WM_PROTOCOLS)
            .contains(&self.a.WM_DELETE_WINDOW)
        {
            self.conn.send_event(
                false,
                id,
                EventMask::NO_EVENT,
                ClientMessageEvent::new(
                    32,
                    id,
                    self.a.WM_PROTOCOLS,
                    [self.a.WM_DELETE_WINDOW, CURRENT_TIME, 0, 0, 0],
                ),
            )?;
        } else {
            self.conn.kill_client(id)?;
        }
        Ok(())
    }
    fn withdraw(&mut self, id: Window, destroyed: bool) -> Result<()> {
        if self.docks.remove(&id) {
            return self.refresh();
        }
        let Some(c) = self.clients.remove(&id) else {
            return Ok(());
        };
        if self.drag.is_some_and(|d| d.id == id) {
            self.finish(false)?
        }
        self.order.retain(|v| *v != id);
        if !destroyed {
            self.conn.ungrab_button(ButtonIndex::M1, id, ModMask::ANY)?;
            self.conn
                .reparent_window(id, self.root, c.bounds.x() as i16, c.bounds.y() as i16)?;
            self.conn.change_save_set(SetMode::DELETE, id)?;
            self.conn.delete_property(id, self.a.WM_STATE)?;
        }
        self.conn.destroy_window(c.frame)?;
        self.publish_list()?;
        if self.active == id {
            self.fallback(c.parent)?;
        }
        Ok(())
    }
    fn snap(&mut self, id: Window, layout: Option<Layout>, bounds: Rect) -> Result<()> {
        let original = self.clients[&id];
        let o = self.output(center(original.bounds));
        let c = self.clients.get_mut(&id).unwrap();
        c.normal.get_or_insert(Restore {
            client: original.bounds,
            scale: o.scale,
            output: o.bounds,
        });
        c.layout = layout;
        self.place(id, bounds)
    }
    fn request(&mut self, id: Window, r: Request) -> Result<()> {
        let Some(c) = self.clients.get(&id).copied() else {
            return Ok(());
        };
        let o = self.output(center(c.bounds));
        match r {
            Request::ToggleMaximize if c.layout != Some(Layout::Maximize) => {
                self.snap(id, Some(Layout::Maximize), o.area)
            }
            Request::ToggleMaximize | Request::Restore | Request::Clear => {
                let Some(normal) = c.normal else {
                    return Ok(());
                };
                let b = if r == Request::Clear {
                    c.bounds
                } else {
                    fit(normal.on_output(o.bounds, o.scale)?, o.area)
                };
                let client = self.clients.get_mut(&id).unwrap();
                client.normal = None;
                client.layout = None;
                self.place(id, b)
            }
            Request::Place(b) => self.snap(id, None, fit(b, self.output(center(b)).area)),
            Request::Layout {
                layout,
                root_x,
                root_y,
            } => {
                let o = self.output(point(root_x, root_y));
                self.snap(id, Some(layout), layout.region(o.area)?)
            }
        }
    }
    fn preview(&mut self, next: Option<(Rect, Layout)>) -> Result<()> {
        let target = next.map(|(frame, _)| Preview {
            frame,
            scale: self.output(center(frame)).scale,
        });
        self.overlay.update(&self.conn, self.root, target)?;
        let property = self.a._HEXTK_WM_SNAP_PREVIEW;
        if let Some(preview) = target {
            self.card(self.root, property, &rectangle_words(preview.frame))?;
        } else {
            self.conn.delete_property(self.root, property)?;
        }
        Ok(())
    }
    fn motion(&mut self, p: Point) -> Result<()> {
        let Some(mut d) = self.drag else {
            return Ok(());
        };
        let o = self.output(p);
        let dx = p.x - d.start.x;
        let dy = p.y - d.start.y;
        if !d.moved && dx.abs().max(dy.abs()) < o.scale.snap_edge(4)? {
            return Ok(());
        }
        d.moved = true;
        let next = Layout::at_pointer(o.bounds, o.scale, p)
            .and_then(|l| Some((l.region(o.area).ok()?, l)));
        if next != d.preview {
            self.preview(next)?;
            d.preview = next;
        }
        self.drag = Some(d);
        if next.is_none() {
            let b = d.original.bounds;
            let before = self.output(center(b));
            let normal = d.original.normal.unwrap_or(Restore {
                client: b,
                scale: before.scale,
                output: before.bounds,
            });
            let float = normal.on_output(o.bounds, o.scale)?;
            let x = p.x - (d.start.x - b.x()) * i64::from(float.width()) / i64::from(b.width());
            let y = p.y - (d.start.y - b.y()).min(i64::from(d.original.title_height(o)));
            self.move_frame(d.id, rect(x, y, float.width(), float.height()))?;
        }
        Ok(())
    }
    fn finish(&mut self, commit: bool) -> Result<()> {
        let Some(d) = self.drag.take() else {
            return Ok(());
        };
        self.preview(None)?;
        self.conn.ungrab_keyboard(CURRENT_TIME)?;
        self.conn.ungrab_pointer(CURRENT_TIME)?;
        if self.clients.contains_key(&d.id) && d.moved {
            if !commit || d.preview.is_some() {
                self.clients.insert(d.id, d.original);
                if let Some((frame, layout)) = d.preview.filter(|_| commit) {
                    self.snap(d.id, Some(layout), frame)?;
                } else {
                    self.place(d.id, d.original.bounds)?;
                }
            }
        }
        Ok(())
    }
    fn button(&mut self, e: ButtonPressEvent) -> Result<()> {
        if self.clients.contains_key(&e.event) {
            self.conn.allow_events(Allow::REPLAY_POINTER, e.time)?;
            return self.focus(e.event);
        }
        let Some((&id, &c)) = self.clients.iter().find(|(_, c)| c.frame == e.event) else {
            return Ok(());
        };
        self.focus(id)?;
        if e.detail != 1 || !c.decorated {
            return Ok(());
        }
        let cell = self
            .output(center(c.bounds))
            .height()
            .min(c.bounds.width() / 3);
        let offset = c.bounds.width().saturating_sub(e.event_x.max(0) as u32 + 1);
        match offset / cell.max(1) {
            0 => self.close(id),
            1 => self.request(id, Request::ToggleMaximize),
            2 => self.minimize(id),
            _ => {
                if self
                    .conn
                    .grab_keyboard(false, self.root, e.time, GrabMode::ASYNC, GrabMode::ASYNC)?
                    .reply()?
                    .status
                    == GrabStatus::SUCCESS
                {
                    self.drag = Some(Drag {
                        id,
                        original: c,
                        start: point(e.root_x, e.root_y),
                        preview: None,
                        moved: false,
                    });
                }
                Ok(())
            }
        }
    }
    fn bind(&mut self) -> Result<()> {
        let setup = self.conn.setup();
        let first = setup.min_keycode;
        let map = self
            .conn
            .get_keyboard_mapping(first, setup.max_keycode - first + 1)?
            .reply()?;
        for (i, syms) in map
            .keysyms
            .chunks(map.keysyms_per_keycode as usize)
            .enumerate()
        {
            let code = first + i as u8;
            // A layout change normally leaves navigation keys untouched.
            // Keep their grabs continuously owned while the settings daemon
            // also refreshes application shortcuts against the new map.
            if let Some(previous) = self.keys.insert(code, syms[0]) {
                if previous == syms[0] {
                    continue;
                }
                self.conn.ungrab_key(code, self.root, ModMask::ANY)?;
            }
            let mods = key_modifiers(syms[0]);
            for modifier in mods {
                for locks in [
                    ModMask::default(),
                    ModMask::LOCK,
                    ModMask::M2,
                    ModMask::LOCK | ModMask::M2,
                ] {
                    self.conn.grab_key(
                        false,
                        self.root,
                        modifier | locks,
                        code,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    )?;
                }
            }
        }
        Ok(())
    }
    fn key(&mut self, e: KeyPressEvent) -> Result<()> {
        let sym = self.keys.get(&e.detail).copied().unwrap_or(0);
        if self.drag.is_some() {
            if sym == 0xff1b {
                self.finish(false)?;
            }
            return Ok(());
        }
        let id = self.active;
        match sym {
            0xff09 if !self.order.is_empty() => {
                let count = self.order.len();
                let step = if e.state.contains(KeyButMask::SHIFT) {
                    count - 1
                } else {
                    1
                };
                let next = self
                    .order
                    .iter()
                    .position(|w| *w == id)
                    .map_or(0, |i| (i + step) % count);
                self.focus(self.order[next])
            }
            0x31..=0x33 => self.workspace(sym - 0x31),
            0xff51 | 0xff53 if e.state.contains(KeyButMask::CONTROL) => self.workspace(
                (self.desktop + if sym == 0xff51 { self.count - 1 } else { 1 }) % self.count,
            ),
            _ if id == NONE => Ok(()),
            0xffc1 => self.close(id),
            0xffc7 => self.request(id, Request::ToggleMaximize),
            0xff50..=0xff57 => {
                let c = self.clients[&id];
                let shift = e.state.contains(KeyButMask::SHIFT);
                let layout = match sym {
                    // Home, Page Up, End and Page Down mirror the four corners.
                    0xff50 => Layout::TopLeft,
                    0xff55 => Layout::TopRight,
                    0xff57 => Layout::BottomLeft,
                    0xff56 => Layout::BottomRight,
                    0xff54 if !shift => {
                        return if c.normal.is_some() || e.state.contains(KeyButMask::CONTROL) {
                            self.request(id, Request::Restore)
                        } else {
                            self.minimize(id)
                        };
                    }
                    0xff52 if !shift => Layout::Maximize,
                    0xff51 if !shift => Layout::LeftHalf,
                    0xff53 if !shift => Layout::RightHalf,
                    _ => shifted_layout(c.layout, sym),
                };
                let o = self.output(center(self.clients[&id].bounds));
                self.snap(id, Some(layout), layout.region(o.area)?)
            }
            _ => Ok(()),
        }
    }
    fn message(&mut self, e: ClientMessageEvent) -> Result<()> {
        let id = e.window;
        if e.type_ == self.a._HEXFACE_WM_SESSION && e.format == 32 && id == self.root {
            return self.session_message(e.data.as_data32());
        }
        if e.type_ == self.a._HEXFACE_WORKSPACE_EDIT && id == self.root && e.format == 32 {
            // WorkspaceService sends [version, previous count, insert, index, serial].
            let words = e.data.as_data32();
            let [1, before, insert, index, serial] = words else { return Ok(()) };
            if before != self.count || serial == 0 {
                return Ok(());
            }
            let count = match insert {
                1 if before < 3 && index <= before => before + 1,
                0 if before > 1 && index < before => before - 1,
                _ => return Ok(()),
            };
            let relocate = |old: u32| match insert {
                _ if old == ALL_DESKTOPS => ALL_DESKTOPS,
                1 => old + u32::from(old >= index),
                _ => (old - u32::from(old > index)).min(count - 1),
            };
            self.finish(false)?;
            self.count = count;
            self.desktop = relocate(self.desktop);
            self.card(self.root, self.a._NET_CURRENT_DESKTOP, &[self.desktop])?;
            for id in self.order.clone() {
                let c = self.clients.get_mut(&id).unwrap();
                c.desktop = relocate(c.desktop);
                if c.on_desktop(self.desktop) && !c.hidden {
                    self.conn.map_window(c.frame)?;
                } else {
                    self.conn.unmap_window(c.frame)?;
                }
                self.state(id)?;
            }
            self.refresh()?;
            // Publish the count last, after all windows have been relocated.
            self.card(self.root, self.a._HEXFACE_WORKSPACE_EDIT, &words)?;
            return self.card(self.root, self.a._NET_NUMBER_OF_DESKTOPS, &[count]);
        }
        let [action, p, q, _, _] = e.data.as_data32();
        if e.type_ == self.a._NET_NUMBER_OF_DESKTOPS
            && (1..=3).contains(&action)
            && action != self.count
        {
            self.count = action;
            self.card(self.root, self.a._NET_NUMBER_OF_DESKTOPS, &[action])?;
            for id in self.order.clone() {
                let c = self.clients.get_mut(&id).unwrap();
                if c.desktop != ALL_DESKTOPS && c.desktop >= action {
                    c.desktop = action - 1;
                    if !c.hidden && c.on_desktop(self.desktop) {
                        self.conn.map_window(c.frame)?;
                    }
                    self.state(id)?;
                }
            }
            self.workspace(self.desktop.min(action - 1))?;
            return self.refresh();
        }
        if e.type_ == self.a._NET_CURRENT_DESKTOP {
            return self.workspace(action);
        }
        let Some(c) = self.clients.get(&id).copied() else {
            return Ok(());
        };
        if e.type_ == self.a._NET_ACTIVE_WINDOW {
            return self.focus(id);
        }
        if e.type_ == self.a._NET_CLOSE_WINDOW {
            return self.close(id);
        }
        if e.type_ == self.a.WM_CHANGE_STATE && action == 3 {
            return self.minimize(id);
        }
        if e.type_ == self.a._HEXTK_WM_SNAP {
            return self.request(id, Request::from_words(e.data.as_data32())?);
        }
        if e.type_ == self.a._NET_WM_DESKTOP && (action < self.count || action == ALL_DESKTOPS) {
            self.clients.get_mut(&id).unwrap().desktop = action;
            self.state(id)?;
            if self.clients[&id].on_desktop(self.desktop) && !c.hidden {
                self.conn.map_window(c.frame)?;
            } else {
                self.conn.unmap_window(c.frame)?;
                if self.active == id {
                    self.fallback(c.parent)?;
                }
            }
        }
        if e.type_ == self.a._NET_WM_STATE
            && [p, q].iter().any(|v| {
                *v == self.a._NET_WM_STATE_MAXIMIZED_HORZ
                    || *v == self.a._NET_WM_STATE_MAXIMIZED_VERT
            })
        {
            let max = c.layout == Some(Layout::Maximize);
            if action == 2 || action == u32::from(!max) {
                self.request(id, Request::ToggleMaximize)?;
            }
        }
        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::MapRequest(e) => self.manage(e.window, false)?,
            Event::ConfigureRequest(e) => {
                if let Some(c) = self.clients.get(&e.window).copied() {
                    let h = c.title_height(self.output(center(c.bounds)));
                    let b = c.bounds;
                    let has = |v| e.value_mask.contains(v);
                    let next = if c.normal.is_some() {
                        b
                    } else {
                        rect(
                            if has(ConfigWindow::X) {
                                e.x.into()
                            } else {
                                b.x()
                            },
                            if has(ConfigWindow::Y) {
                                i64::from(e.y) - i64::from(h)
                            } else {
                                b.y()
                            },
                            if has(ConfigWindow::WIDTH) {
                                u32::from(e.width.max(1))
                            } else {
                                b.width()
                            },
                            if has(ConfigWindow::HEIGHT) {
                                u32::from(e.height.max(1)) + h
                            } else {
                                b.height()
                            },
                        )
                    };
                    self.place(e.window, fit(next, self.output(center(next)).area))?;
                } else {
                    self.conn.configure_window(
                        e.window,
                        &ConfigureWindowAux::from_configure_request(&e),
                    )?;
                }
            }
            Event::DestroyNotify(e) => self.withdraw(e.window, true)?,
            Event::UnmapNotify(e)
                if self.docks.contains(&e.window)
                    || self
                        .clients
                        .get(&e.window)
                        .is_some_and(|c| c.frame == e.event) =>
            {
                self.withdraw(e.window, false)?
            }
            Event::ConfigureNotify(e) if e.window == self.root => self.refresh()?,
            // Xorg rewrites these whenever a client probes the outputs.
            Event::RandrNotify(e)
                if e.sub_code == Notify::OUTPUT_PROPERTY
                    && [self.a.EDID, self.a.NON_DESKTOP].contains(&e.u.as_op().atom) => {}
            Event::RandrNotify(_) | Event::RandrScreenChangeNotify(_) => self.refresh()?,
            Event::PropertyNotify(e)
                if self.docks.contains(&e.window)
                    && [
                        self.a._NET_WM_STRUT,
                        self.a._NET_WM_STRUT_PARTIAL,
                        self.a._HEXTK_PANEL_RESERVATION,
                        self.a._HEXFACE_PANEL_RESERVATION,
                    ]
                    .contains(&e.atom) =>
            {
                self.refresh()?
            }
            Event::PropertyNotify(e)
                if self.clients.contains_key(&e.window)
                    && [self.a._GTK_FRAME_EXTENTS, self.a._MOTIF_WM_HINTS].contains(&e.atom) =>
            {
                self.update_title(e.window)?
            }
            Event::PropertyNotify(e)
                if self.clients.contains_key(&e.window)
                    && [self.a._NET_WM_NAME, AtomEnum::WM_NAME.into()].contains(&e.atom) =>
            {
                self.paint(e.window)?
            }
            Event::ButtonPress(e) => self.button(e)?,
            Event::ButtonRelease(e) if self.drag.is_some() => {
                self.motion(point(e.root_x, e.root_y))?;
                self.finish(true)?;
            }
            Event::MotionNotify(e) if self.drag.is_some() => {
                self.motion(point(e.root_x, e.root_y))?
            }
            Event::KeyPress(e) => self.key(e)?,
            Event::MappingNotify(_) => self.bind()?,
            Event::ClientMessage(e) if e.format == 32 => self.message(e)?,
            _ => (),
        }
        Ok(())
    }
}

// Shift preserves the other axis so either order can reach a quarter.
fn shifted_layout(current: Option<Layout>, sym: u32) -> Layout {
    use Layout::*;
    match (sym, current) {
        (0xff51, Some(TopHalf | TopLeft | TopRight)) => TopLeft,
        (0xff51, Some(BottomHalf | BottomLeft | BottomRight)) => BottomLeft,
        (0xff51, _) => LeftHalf,
        (0xff53, Some(TopHalf | TopLeft | TopRight)) => TopRight,
        (0xff53, Some(BottomHalf | BottomLeft | BottomRight)) => BottomRight,
        (0xff53, _) => RightHalf,
        (0xff52, Some(LeftHalf | TopLeft | BottomLeft)) => TopLeft,
        (0xff52, Some(RightHalf | TopRight | BottomRight)) => TopRight,
        (0xff52, _) => TopHalf,
        (_, Some(LeftHalf | TopLeft | BottomLeft)) => BottomLeft,
        (_, Some(RightHalf | TopRight | BottomRight)) => BottomRight,
        _ => BottomHalf,
    }
}

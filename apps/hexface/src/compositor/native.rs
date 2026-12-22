//! Module: hexface.compositor.native
//! Purpose: Own redirected desktop drawables, damage, shapes, effects and presentation resources.
//! Created: 2026-12-08
//! Architecture: Installed SDK setup authenticates an exclusive Rust X11 stream. Layouts follow
//! installed X.Org Composite0.4, Damage1.1, Render0.11, XFixes5, Shape1.1 and Present1 headers.
//! Connection teardown is the failure transaction: it releases selections, redirection and IDs.
use super::*;
use crate::native_wire::{NativeWire, Reply, WireRequestError, put16, put32, u16_at, u32_at};
use crate::x11::*;
use std::collections::{BTreeMap, BTreeSet};

mod corner;
mod shadow;

const QUERY_EXTENSION: u8 = 98;
const GET_FOCUS: u8 = 43;
const QUERY_TREE: u8 = 15;
const GET_GEOMETRY: u8 = 14;
const GET_ATTRIBUTES: u8 = 3;
const CHANGE_ATTRIBUTES: u8 = 2;
const CREATE_WINDOW: u8 = 1;
const INTERN_ATOM: u8 = 16;
const GET_PROPERTY: u8 = 20;
const CHANGE_PROPERTY: u8 = 18;
const DELETE_PROPERTY: u8 = 19;
const GET_SELECTION: u8 = 23;
const SET_SELECTION: u8 = 22;
const SEND_EVENT: u8 = 25;
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const CREATE_PIXMAP: u8 = 53;
const FREE_PIXMAP: u8 = 54;
const GRAB_BUTTON: u8 = 28;
const UNGRAB_BUTTON: u8 = 29;
const QUERY_POINTER: u8 = 38;
const COMPOSITE_REDIRECT_SUBWINDOWS: u8 = 2;
const COMPOSITE_UNREDIRECT_SUBWINDOWS: u8 = 4;
const COMPOSITE_REDIRECT_WINDOW: u8 = 1;
const COMPOSITE_UNREDIRECT_WINDOW: u8 = 3;
const COMPOSITE_NAME_PIXMAP: u8 = 6;
const COMPOSITE_GET_OVERLAY: u8 = 7;
const DAMAGE_CREATE: u8 = 1;
const DAMAGE_DESTROY: u8 = 2;
const DAMAGE_SUBTRACT: u8 = 3;
const RENDER_FORMATS: u8 = 1;
const RENDER_CREATE: u8 = 4;
const RENDER_CHANGE: u8 = 5;
const RENDER_CLIP: u8 = 6;
const RENDER_FREE: u8 = 7;
const RENDER_COMPOSITE: u8 = 8;
const RENDER_FILL: u8 = 26;
const RENDER_TRANSFORM: u8 = 28;
const RENDER_SOLID: u8 = 33;
const FIXES_CREATE_REGION: u8 = 5;
const FIXES_DESTROY_REGION: u8 = 10;
const FIXES_SET_WINDOW_SHAPE: u8 = 21;
const SHAPE_SELECT: u8 = 6;
const SHAPE_RECTS: u8 = 8;
const PRESENT_SELECT: u8 = 3;
const PRESENT_PIXMAP: u8 = 1;
const PRESENT_COPY: u32 = 2;
const SUBSTRUCTURE_NOTIFY: u32 = 1 << 19;
const PROPERTY_CHANGE: u32 = 1 << 22;
const STRUCTURE_NOTIFY: u32 = 1 << 17;
const CW_OVERRIDE: u32 = 1 << 9;
const CW_EVENTS: u32 = 1 << 11;
const EVENT_SELECTION_CLEAR: u8 = 29;
const EVENT_PROPERTY: u8 = 28;
const EVENT_GENERIC: u8 = 35;
const EVENT_MAP: u8 = 19;
const EVENT_UNMAP: u8 = 18;
const EVENT_DESTROY: u8 = 17;
const EVENT_CONFIGURE: u8 = 22;
const EVENT_REPARENT: u8 = 21;
const EVENT_CREATE: u8 = 16;
const EVENT_CIRCULATE: u8 = 26;
const EVENT_BUTTON: u8 = 4;
const EVENT_MAPPING: u8 = 34;
const PROP_ITEMS: usize = 16;
const PROP_AFTER: usize = 12;
const REPLY_VALUE: usize = 8;
const DATA: usize = 32;
const FORMAT_BYTES: usize = 28;
const SCREEN_FORMAT_BYTES: usize = 8;
const VISUAL_FORMAT_BYTES: usize = 8;
const RECT_BYTES: usize = 8;
const MAX_PROPERTY_WORDS: u32 = 4096;
/// The properties of a client that decide how its window is drawn.
const CLIENT_POLICY: [&[u8]; 8] = [
    b"_NET_WM_WINDOW_OPACITY",
    b"_NET_WM_WINDOW_OPACITY_LOCKED",
    b"_NET_WM_STATE",
    b"_NET_WM_WINDOW_TYPE",
    b"_NET_WM_BYPASS_COMPOSITOR",
    b"_GTK_FRAME_EXTENTS",
    b"_COMPTON_SHADOW",
    b"WM_STATE",
];
const PICT_CLIP_MASK: u32 = 1 << 6;
const PICT_SUBWINDOW: u32 = 1 << 8;
const PICT_INCLUDE_INFERIORS: u32 = 1;
const PICT_REPEAT: u32 = 1;
const OP_SRC: u8 = 1;
const OP_OVER: u8 = 3;
const BAD_WINDOW: u8 = 3;
const BAD_DRAWABLE: u8 = 9;
const BAD_ACCESS: u8 = 10;
const MANUAL: u8 = 1;
const VIEWABLE: u8 = 2;
const INPUT_OUTPUT: u16 = 1;
const INPUT_ONLY: u16 = 2;
/// Report the bounds of the damage whenever they grow, so a frame can repaint only those.
const DAMAGE_BOUNDS: u8 = 2;
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const PRESENT_TIMEOUT: Duration = Duration::from_millis(750);
const FORMAT_VERSION: u32 = 1;
const STATE_COMPOSITING: u32 = 1;
const STATE_DIRECT: u32 = 2;

fn body(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn rect_bytes(out: &mut Vec<u8>, r: SceneRect) {
    put16(out, r.x as i16 as u16);
    put16(out, r.y as i16 as u16);
    put16(out, r.width);
    put16(out, r.height);
}

fn gone(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|e| e.downcast_ref::<WireRequestError>())
        .is_some_and(|e| matches!(e.code, BAD_WINDOW | BAD_DRAWABLE))
}

fn has_input(stream: &std::os::unix::net::UnixStream) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    Ok(poll(&mut [PollFd::new(stream, PollFlags::IN)], Some(&now))? > 0)
}

#[derive(Clone, Copy, Debug)]
struct Extension {
    opcode: u8,
    event: u8,
    error: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Drawable {
    window: u32,
    rect: SceneRect,
    visual: u32,
    depth: u8,
    border: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WindowSpec {
    frame: Drawable,
    content: Option<Drawable>,
    client: u32,
    shape: Vec<SceneRect>,
    content_shape: Vec<SceneRect>,
    opacity: u32,
    locked: bool,
    override_redirect: bool,
    dock: bool,
    desktop: bool,
    fullscreen: bool,
    bypass: u32,
    active: bool,
    shadow: bool,
}
struct Image {
    window: u32,
    pixmap: u32,
    picture: u32,
    damage: u32,
    redirected: bool,
}
struct SceneWindow {
    spec: WindowSpec,
    frame: Image,
    content: Option<Image>,
    shadow: Option<shadow::Shadow>,
}
struct Buffer {
    pixmap: u32,
    picture: u32,
}

/// One server-qualified compositor lease. Drop closes its exclusive resource connection;
/// callers must retire it on tick errors before retrying. Public IDs are observations for diagnostics.
pub struct DesktopCompositor {
    color_token: Option<crate::color_policy::PolicyToken>,
    color_required: bool,
    final_color: Option<super::color::NativeFinal>,
    wire: NativeWire,
    metadata: X11Connection,
    composite: Extension,
    damage: Extension,
    fixes: Extension,
    render: Extension,
    shape: Extension,
    present: Option<Extension>,
    formats: BTreeMap<u32, u32>,
    next: u32,
    free: Vec<u32>,
    atoms: BTreeMap<Vec<u8>, u32>,
    owner: u32,
    selection: u32,
    overlay: u32,
    output: u32,
    root_format: u32,
    /// Format of a picture with 32 bits and transparency.
    alpha_format: u32,
    root_rect: SceneRect,
    scene: Option<Buffer>,
    buffer: Option<Buffer>,
    windows: Vec<SceneWindow>,
    discs: BTreeMap<corner::Key, Buffer>,
    /// The window list or its policy may have changed; read it again.
    dirty: bool,
    /// Only window pixels changed; the known window list is still right.
    damaged: bool,
    /// A client changed a property that may alter how it is drawn.
    restyled: bool,
    /// Bounds of the damage since the last frame, in root coordinates.
    damage_area: Option<SceneRect>,
    /// What the current frame repaints; the buffers keep everything outside it.
    area: SceneRect,
    /// Window being moved or resized, from the window manager.
    interaction: (u32, bool),
    scanned: Instant,
    verified: Instant,
    status: Vec<u32>,
    published: Instant,
    last_frame: Instant,
    frames: u32,
    damages: u32,
    serial: u32,
    present_event: u32,
    busy: Option<Instant>,
    present_mode: bool,
    present_completions: u32,
    direct: bool,
    zoom: u32,
    anchor: (i32, i32),
    config: Option<CompositorPreferences>,
    zoom_grabs: Vec<(u8, u16)>,
    output_watch: crate::display_modes::OutputWatch,
    grab_refresh: Instant,
    outputs: Vec<(crate::PixelRect, crate::ScaleFactor)>,
    wm: u32,
    fallback: u32,
    forced_off: bool,
}

impl DesktopCompositor {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        wire.captured_events = Some(Vec::new());
        wire.batch = Some(Vec::new());
        let metadata = X11Connection::connect(
            X11Display::parse(display).map_err(io::Error::other)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            crate::native_wire::IO_TIMEOUT,
        )
        .map_err(io::Error::other)?;
        let none = Extension {
            opcode: 0,
            event: 0,
            error: 0,
        };
        let mut c = Self {
            color_token: None,
            color_required: false,
            final_color: Some(super::color::NativeFinal::new(display, &metadata)?),
            wire,
            metadata,
            composite: none,
            damage: none,
            fixes: none,
            render: none,
            shape: none,
            present: None,
            formats: BTreeMap::new(),
            next: 0,
            free: Vec::new(),
            atoms: BTreeMap::new(),
            owner: 0,
            selection: 0,
            overlay: 0,
            output: 0,
            root_format: 0,
            alpha_format: 0,
            root_rect: SceneRect::default(),
            scene: None,
            buffer: None,
            windows: Vec::new(),
            discs: BTreeMap::new(),
            dirty: true,
            damaged: false,
            restyled: false,
            damage_area: None,
            area: SceneRect::default(),
            interaction: (0, false),
            scanned: Instant::now(),
            verified: Instant::now() - REFRESH,
            status: Vec::new(),
            published: Instant::now(),
            last_frame: Instant::now() - FRAME_INTERVAL,
            frames: 0,
            damages: 0,
            serial: 0,
            present_event: 0,
            busy: None,
            present_mode: false,
            present_completions: 0,
            direct: false,
            zoom: 100,
            anchor: (0, 0),
            config: None,
            zoom_grabs: Vec::new(),
            grab_refresh: Instant::now() - REFRESH,
            output_watch: crate::display_modes::OutputWatch::new(display),
            outputs: Vec::new(),
            wm: 0,
            fallback: 0,
            forced_off: false,
        };
        for name in [
            b"Composite".as_slice(),
            b"DAMAGE",
            b"XFIXES",
            b"RENDER",
            b"SHAPE",
        ] {
            if c.find_extension(name)?.is_none() {
                return Err(io::Error::other(format!(
                    "{} unavailable",
                    String::from_utf8_lossy(name)
                )));
            }
        }
        c.composite = c.extension(b"Composite", (0, 4))?;
        c.damage = c.extension(b"DAMAGE", (1, 1))?;
        c.fixes = c.extension(b"XFIXES", (5, 0))?;
        c.render = c.extension(b"RENDER", (0, 11))?;
        c.shape = c
            .find_extension(b"SHAPE")?
            .ok_or_else(|| io::Error::other("Shape extension unavailable"))?;
        let shape_version = c.req(c.shape.opcode, 0, vec![])?;
        if (shape_version.u16(8)?, shape_version.u16(10)?) < (1, 1) {
            return Err(io::Error::other(
                "Shape 1.1 is required for input-safe overlays",
            ));
        }
        c.present = c.extension(b"Present", (1, 0)).ok();
        c.read_formats()?;
        c.root_format = *c
            .formats
            .get(&c.wire.visual)
            .ok_or_else(|| io::Error::other("Root Render visual unavailable"))?;
        let root = c
            .drawable(c.wire.root)?
            .ok_or_else(|| io::Error::other("Root geometry unavailable"))?;
        c.root_rect = root.rect;
        c.check_dimensions()?;
        c.selection = c.atom(format!("_NET_WM_CM_S{}", c.wire.screen).as_bytes())?;
        c.wire.send(GRAB_SERVER, 0, vec![])?;
        if c.req(GET_SELECTION, 0, body(&[c.selection]))?
            .u32(REPLY_VALUE)?
            != 0
        {
            return Err(io::Error::other("Compositor selection already owned"));
        }
        c.owner = c.id()?;
        let mut b = body(&[c.owner, c.wire.root]);
        for v in [0, 0, 1, 1, 0, INPUT_ONLY] {
            put16(&mut b, v);
        }
        put32(&mut b, 0);
        put32(&mut b, CW_OVERRIDE | CW_EVENTS);
        put32(&mut b, 1);
        put32(&mut b, PROPERTY_CHANGE);
        c.wire.send(CREATE_WINDOW, 0, b)?;
        let timestamp_atom = c.atom(b"_HEXFACE_COMPOSITOR_TIME")?;
        c.property(c.owner, timestamp_atom, &[0])?;
        c.barrier()?;
        let time = c
            .take_events()
            .iter()
            .find(|e| e[0] == EVENT_PROPERTY && u32_at(e, 8).ok() == Some(timestamp_atom))
            .and_then(|e| u32_at(e, 12).ok())
            .unwrap_or(0);
        c.wire
            .send(SET_SELECTION, 0, body(&[c.owner, c.selection, time]))?;
        if c.req(GET_SELECTION, 0, body(&[c.selection]))?
            .u32(REPLY_VALUE)?
            != c.owner
        {
            return Err(io::Error::other("Compositor ownership refused"));
        }
        c.final_color.as_mut().unwrap().set_owner(c.owner);
        let name = c.atom(b"_NET_WM_NAME")?;
        let utf8 = c.atom(b"UTF8_STRING")?;
        let mut b = body(&[c.owner, name, utf8]);
        b.extend([8, 0, 0, 0]);
        put32(&mut b, 7);
        b.extend(b"Hexface");
        c.wire.send(CHANGE_PROPERTY, 0, b)?;
        c.select(c.wire.root, SUBSTRUCTURE_NOTIFY | PROPERTY_CHANGE)?;
        c.redirect(true)?;
        c.overlay = c
            .req(
                c.composite.opcode,
                COMPOSITE_GET_OVERLAY,
                body(&[c.wire.root]),
            )?
            .u32(REPLY_VALUE)?;
        c.overlay_shape(2, false)?;
        c.overlay_shape(0, true)?;
        c.output = c.picture(
            c.overlay,
            c.root_format,
            PICT_SUBWINDOW,
            &[PICT_INCLUDE_INFERIORS],
        )?;
        c.make_buffers()?;
        if let Some(p) = c.present {
            c.present_event = c.id()?;
            c.wire.send(
                p.opcode,
                PRESENT_SELECT,
                body(&[c.present_event, c.overlay, 6]),
            )?;
        }
        c.barrier()?;
        let manager = c.atom(b"MANAGER")?;
        let mut b = body(&[c.wire.root, STRUCTURE_NOTIFY]);
        let mut event = vec![33, 32, 0, 0];
        put32(&mut event, c.wire.root);
        put32(&mut event, manager);
        for n in [time, c.selection, c.owner, 0, 0] {
            put32(&mut event, n);
        }
        b.extend(event);
        c.wire.send(SEND_EVENT, 0, b)?;
        c.wire.send(UNGRAB_SERVER, 0, vec![])?;
        c.barrier()?;
        c.refresh_outputs();
        Ok(c)
    }

    pub fn owner_window(&self) -> u32 {
        self.owner
    }

    pub fn output_window(&self) -> u32 {
        self.overlay
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn frame_count(&self) -> u32 {
        self.frames
    }

    pub fn present_completions(&self) -> u32 {
        self.present_completions
    }

    pub(crate) fn set_wm_owner(&mut self, wm: u32) {
        self.wm = wm;
    }

    pub(crate) fn set_presentation_fallback(&mut self, forced: bool) {
        self.forced_off = forced;
    }

    fn req(&mut self, major: u8, minor: u8, b: Vec<u8>) -> io::Result<Reply> {
        let serial = self.wire.send(major, minor, b.clone())?;
        match self.wire.reply(serial) {
            Err(e)
                if e.get_ref()
                    .and_then(|e| e.downcast_ref::<WireRequestError>())
                    .is_some_and(|e| {
                        e.major == self.damage.opcode
                            && e.code == self.damage.error
                            && [DAMAGE_SUBTRACT, DAMAGE_DESTROY].contains(&(e.minor as u8))
                    }) =>
            {
                let serial = self.wire.send(major, minor, b)?;
                self.wire.reply(serial)
            }
            result => result,
        }
    }

    fn barrier(&mut self) -> io::Result<()> {
        self.req(GET_FOCUS, 0, vec![]).map(drop)
    }

    /// A round trip in which a window that vanished meanwhile only asks for a new list.
    fn settle(&mut self) -> io::Result<()> {
        match self.barrier() {
            Err(e)
                if gone(&e)
                    || e.get_ref()
                        .and_then(|e| e.downcast_ref::<WireRequestError>())
                        .is_some_and(|e| e.code == self.damage.error) =>
            {
                self.dirty = true;
                Ok(())
            }
            result => result,
        }
    }

    fn id(&mut self) -> io::Result<u32> {
        if let Some(id) = self.free.pop() {
            return Ok(id);
        }
        self.next = self
            .next
            .checked_add(1)
            .filter(|n| *n <= self.wire.resource_mask)
            .ok_or_else(|| io::Error::other("Compositor resource IDs exhausted"))?;
        Ok(self.wire.resource_base | self.next)
    }

    fn release_id(&mut self, id: u32) {
        if id != 0 {
            self.free.push(id);
        }
    }

    fn atom(&mut self, name: &[u8]) -> io::Result<u32> {
        if let Some(a) = self.atoms.get(name) {
            return Ok(*a);
        }
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name);
        let a = self.req(INTERN_ATOM, 0, b)?.u32(REPLY_VALUE)?;
        self.atoms.insert(name.to_vec(), a);
        Ok(a)
    }

    fn find_extension(&mut self, name: &[u8]) -> io::Result<Option<Extension>> {
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name);
        let r = self.req(QUERY_EXTENSION, 0, b)?;
        Ok((r.0[8] != 0).then(|| Extension {
            opcode: r.0[9],
            event: r.0[10],
            error: r.0[11],
        }))
    }

    fn extension(&mut self, name: &[u8], version: (u32, u32)) -> io::Result<Extension> {
        let e = self.find_extension(name)?.ok_or_else(|| {
            io::Error::other(format!("{} unavailable", String::from_utf8_lossy(name)))
        })?;
        let r = self.req(e.opcode, 0, body(&[version.0, version.1]))?;
        if (r.u32(8)?, r.u32(12)?) < version {
            return Err(io::Error::other(
                "Required compositor extension version unavailable",
            ));
        }
        Ok(e)
    }

    fn select(&mut self, window: u32, mask: u32) -> io::Result<()> {
        self.wire
            .send(CHANGE_ATTRIBUTES, 0, body(&[window, CW_EVENTS, mask]))
            .map(drop)
    }

    fn property(&mut self, window: u32, atom: u32, values: &[u32]) -> io::Result<()> {
        let cardinal = self.atom(b"CARDINAL")?;
        let mut b = body(&[window, atom, cardinal]);
        b.extend([32, 0, 0, 0]);
        put32(&mut b, values.len() as u32);
        b.extend(body(values));
        self.wire.send(CHANGE_PROPERTY, 0, b).map(drop)
    }

    fn words(&mut self, window: u32, name: &[u8]) -> io::Result<Vec<u32>> {
        let a = self.atom(name)?;
        let kind: &[u8] = match name {
            b"WM_STATE" => b"WM_STATE",
            b"_NET_ACTIVE_WINDOW" | b"_NET_SUPPORTING_WM_CHECK" => b"WINDOW",
            b"_NET_WM_STATE" | b"_NET_WM_WINDOW_TYPE" => b"ATOM",
            b"_XROOTPMAP_ID" | b"_XSETROOT_ID" => b"PIXMAP",
            _ => b"CARDINAL",
        };
        let expected = self.atom(kind)?;
        let r = self.req(
            GET_PROPERTY,
            0,
            body(&[window, a, expected, 0, MAX_PROPERTY_WORDS]),
        )?;
        if r.u32(REPLY_VALUE)? != expected || r.0[1] != 32 || r.u32(PROP_AFTER)? != 0 {
            return Ok(vec![]);
        }
        let n = r.u32(PROP_ITEMS)? as usize;
        if n > MAX_PROPERTY_WORDS as usize || r.0.len() < DATA + n * 4 {
            return Err(io::Error::other("Compositor property bound"));
        }
        (0..n).map(|i| r.u32(DATA + i * 4)).collect()
    }

    fn tree(&mut self, window: u32) -> io::Result<Vec<u32>> {
        let r = self.req(QUERY_TREE, 0, body(&[window]))?;
        let n = r.u16(16)? as usize;
        if n > MAX_WINDOWS || r.0.len() < DATA + n * 4 {
            return Err(io::Error::other("Compositor window inventory bound"));
        }
        (0..n).map(|i| r.u32(DATA + i * 4)).collect()
    }

    fn drawable(&mut self, window: u32) -> io::Result<Option<Drawable>> {
        let a = match self.req(GET_ATTRIBUTES, 0, body(&[window])) {
            Ok(r) => r,
            Err(e) if gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        if a.u16(12)? != INPUT_OUTPUT || (window != self.wire.root && a.0[26] != VIEWABLE) {
            return Ok(None);
        }
        let g = match self.req(GET_GEOMETRY, 0, body(&[window])) {
            Ok(r) => r,
            Err(e) if gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let border = g.u16(20)?;
        let width = g
            .u16(16)?
            .checked_add(border.saturating_mul(2))
            .ok_or_else(|| io::Error::other("Drawable width overflow"))?;
        let height = g
            .u16(18)?
            .checked_add(border.saturating_mul(2))
            .ok_or_else(|| io::Error::other("Drawable height overflow"))?;
        Ok(Some(Drawable {
            window,
            rect: SceneRect {
                x: i32::from(g.u16(12)? as i16) - i32::from(border),
                y: i32::from(g.u16(14)? as i16) - i32::from(border),
                width,
                height,
            },
            visual: a.u32(8)?,
            depth: g.0[1],
            border,
        }))
    }

    fn check_dimensions(&self) -> io::Result<()> {
        if self.root_rect.width > MAX_DIMENSION
            || self.root_rect.height > MAX_DIMENSION
            || u64::from(self.root_rect.width) * u64::from(self.root_rect.height) > MAX_PIXELS
        {
            return Err(io::Error::other("Compositor screen size bound"));
        }
        Ok(())
    }

    fn read_formats(&mut self) -> io::Result<()> {
        let r = self.req(self.render.opcode, RENDER_FORMATS, vec![])?;
        let formats = r.u32(8)? as usize;
        let screens = r.u32(12)? as usize;
        let mut at = DATA + formats * FORMAT_BYTES;
        if at > r.0.len() || screens > 64 {
            return Err(io::Error::other("Render format inventory"));
        }
        // Depth, then the places and widths of red and alpha in a pixel.
        const ALPHA: (u8, [u16; 4]) = (32, [16, 0xff, 24, 0xff]);
        for at in (DATA..at).step_by(FORMAT_BYTES) {
            let layout = [r.u16(at + 8)?, r.u16(at + 10)?, r.u16(at + 20)?, r.u16(at + 22)?];
            if (r.0[at + 5], layout) == ALPHA {
                self.alpha_format = r.u32(at)?;
            }
        }
        for screen in 0..screens {
            let depths = r.u32(at)? as usize;
            at += SCREEN_FORMAT_BYTES;
            if depths > 256 {
                return Err(io::Error::other("Render depth inventory"));
            }
            for _ in 0..depths {
                let count = r.u16(at + 2)? as usize;
                at += SCREEN_FORMAT_BYTES;
                for _ in 0..count {
                    let visual = r.u32(at)?;
                    let format = r.u32(at + 4)?;
                    if screen == usize::from(self.wire.screen) {
                        self.formats.insert(visual, format);
                    }
                    at += VISUAL_FORMAT_BYTES;
                }
            }
        }
        Ok(())
    }

    fn picture(
        &mut self,
        drawable: u32,
        format: u32,
        mask: u32,
        values: &[u32],
    ) -> io::Result<u32> {
        let id = self.id()?;
        let mut b = body(&[id, drawable, format, mask]);
        b.extend(body(values));
        self.wire.send(self.render.opcode, RENDER_CREATE, b)?;
        Ok(id)
    }

    fn free_picture(&mut self, picture: u32) -> io::Result<()> {
        self.wire
            .send(self.render.opcode, RENDER_FREE, body(&[picture]))?;
        self.release_id(picture);
        Ok(())
    }

    fn new_buffer(&mut self) -> io::Result<Buffer> {
        let pixmap = self.id()?;
        let mut b = body(&[pixmap, self.wire.root]);
        put16(&mut b, self.root_rect.width);
        put16(&mut b, self.root_rect.height);
        self.wire.send(CREATE_PIXMAP, self.wire.depth, b)?;
        let picture = self.picture(pixmap, self.root_format, 0, &[])?;
        Ok(Buffer { pixmap, picture })
    }

    fn free_buffer(&mut self, b: Buffer) -> io::Result<()> {
        self.free_picture(b.picture)?;
        self.wire.send(FREE_PIXMAP, 0, body(&[b.pixmap]))?;
        self.release_id(b.pixmap);
        Ok(())
    }

    fn make_buffers(&mut self) -> io::Result<()> {
        if let Some(b) = self.scene.take() {
            self.free_buffer(b)?;
        }
        if let Some(b) = self.buffer.take() {
            self.free_buffer(b)?;
        }
        self.scene = Some(self.new_buffer()?);
        self.buffer = Some(self.new_buffer()?);
        Ok(())
    }

    fn redirect(&mut self, enabled: bool) -> io::Result<()> {
        let mut b = body(&[self.wire.root]);
        b.extend([MANUAL, 0, 0, 0]);
        self.wire
            .send(
                self.composite.opcode,
                if enabled {
                    COMPOSITE_REDIRECT_SUBWINDOWS
                } else {
                    COMPOSITE_UNREDIRECT_SUBWINDOWS
                },
                b,
            )
            .map(drop)
    }

    fn overlay_shape(&mut self, kind: u8, full: bool) -> io::Result<()> {
        let region = if full {
            0
        } else {
            let id = self.id()?;
            self.wire
                .send(self.fixes.opcode, FIXES_CREATE_REGION, body(&[id]))?;
            id
        };
        let mut b = body(&[self.overlay]);
        b.extend([kind, 0, 0, 0]);
        put16(&mut b, 0);
        put16(&mut b, 0);
        put32(&mut b, region);
        self.wire
            .send(self.fixes.opcode, FIXES_SET_WINDOW_SHAPE, b)?;
        if region != 0 {
            self.wire
                .send(self.fixes.opcode, FIXES_DESTROY_REGION, body(&[region]))?;
            self.release_id(region);
        }
        Ok(())
    }

    fn shape_rects(&mut self, window: u32) -> io::Result<Vec<SceneRect>> {
        let mut b = body(&[window]);
        b.extend([0, 0, 0, 0]);
        let r = self.req(self.shape.opcode, SHAPE_RECTS, b)?;
        let n = r.u32(REPLY_VALUE)? as usize;
        if n > MAX_RECTS || r.0.len() < DATA + n * RECT_BYTES {
            return Err(io::Error::other("Window shape rectangle bound"));
        }
        (0..n)
            .map(|i| {
                let at = DATA + i * RECT_BYTES;
                Ok(SceneRect {
                    x: i32::from(r.u16(at)? as i16),
                    y: i32::from(r.u16(at + 2)? as i16),
                    width: r.u16(at + 4)?,
                    height: r.u16(at + 6)?,
                })
            })
            .collect()
    }

    fn shape_interest(&mut self, window: u32) -> io::Result<()> {
        let mut b = body(&[window]);
        b.extend([1, 0, 0, 0]);
        self.wire.send(self.shape.opcode, SHAPE_SELECT, b).map(drop)
    }

    fn new_image(&mut self, d: Drawable, redirected: bool) -> io::Result<Image> {
        if redirected {
            let mut b = body(&[d.window]);
            b.extend([MANUAL, 0, 0, 0]);
            self.wire
                .send(self.composite.opcode, COMPOSITE_REDIRECT_WINDOW, b)?;
        }
        let pixmap = self.id()?;
        let picture_format = *self
            .formats
            .get(&d.visual)
            .ok_or_else(|| io::Error::other("Window visual lacks Render format"))?;
        self.wire.send(
            self.composite.opcode,
            COMPOSITE_NAME_PIXMAP,
            body(&[d.window, pixmap]),
        )?;
        let picture = self.picture(
            pixmap,
            picture_format,
            PICT_SUBWINDOW,
            &[PICT_INCLUDE_INFERIORS],
        )?;
        let damage = self.id()?;
        let mut b = body(&[damage, d.window]);
        b.extend([DAMAGE_BOUNDS, 0, 0, 0]);
        self.wire.send(self.damage.opcode, DAMAGE_CREATE, b)?;
        self.select(d.window, PROPERTY_CHANGE | SUBSTRUCTURE_NOTIFY)?;
        self.shape_interest(d.window)?;
        Ok(Image {
            window: d.window,
            pixmap,
            picture,
            damage,
            redirected,
        })
    }

    fn free_image(&mut self, i: Image) -> io::Result<()> {
        self.free_picture(i.picture)?;
        self.wire.send(FREE_PIXMAP, 0, body(&[i.pixmap]))?;
        self.release_id(i.pixmap);
        self.wire
            .send(self.damage.opcode, DAMAGE_DESTROY, body(&[i.damage]))?;
        self.release_id(i.damage);
        if i.redirected {
            let mut b = body(&[i.window]);
            b.extend([MANUAL, 0, 0, 0]);
            self.wire
                .send(self.composite.opcode, COMPOSITE_UNREDIRECT_WINDOW, b)?;
        }
        Ok(())
    }

    fn free_window(&mut self, n: SceneWindow) -> io::Result<()> {
        if let Some(shadow) = n.shadow {
            self.free_shadow(shadow)?;
        }
        if let Some(c) = n.content {
            self.free_image(c)?;
        }
        self.free_image(n.frame)
    }

    fn clear_windows(&mut self) -> io::Result<()> {
        for n in std::mem::take(&mut self.windows) {
            self.free_window(n)?;
        }
        Ok(())
    }

    fn snapshot_window(&mut self, window: u32, active: u32) -> io::Result<Option<WindowSpec>> {
        let Some(frame) = self.drawable(window)? else {
            return Ok(None);
        };
        let a = self.req(GET_ATTRIBUTES, 0, body(&[window]))?;
        let override_redirect = a.0[27] != 0;
        let mut content = None;
        if self.words(window, b"WM_STATE")?.is_empty() {
            for child in self.tree(window)? {
                if !self.words(child, b"WM_STATE")?.is_empty() {
                    content = self.drawable(child)?;
                    break;
                }
            }
        }
        let client = content.map_or(window, |d| d.window);
        let opacity = self
            .words(client, b"_NET_WM_WINDOW_OPACITY")?
            .first()
            .copied()
            .or(self
                .words(window, b"_NET_WM_WINDOW_OPACITY")?
                .first()
                .copied())
            .unwrap_or(u32::MAX);
        let locked = self
            .words(client, b"_NET_WM_WINDOW_OPACITY_LOCKED")?
            .first()
            == Some(&1);
        let states = self.words(client, b"_NET_WM_STATE")?;
        let types = self.words(client, b"_NET_WM_WINDOW_TYPE")?;
        let fullscreen_atom = self.atom(b"_NET_WM_STATE_FULLSCREEN")?;
        let dock_atom = self.atom(b"_NET_WM_WINDOW_TYPE_DOCK")?;
        let desktop_atom = self.atom(b"_NET_WM_WINDOW_TYPE_DESKTOP")?;
        let shape = self.shape_rects(window)?;
        let mut maximized = true;
        for name in [
            b"_NET_WM_STATE_MAXIMIZED_VERT".as_slice(),
            b"_NET_WM_STATE_MAXIMIZED_HORZ",
        ] {
            maximized &= states.contains(&self.atom(name)?);
        }
        let content_shape = match content {
            Some(d) => self.shape_rects(d.window)?,
            None => vec![],
        };
        let csd_shadow = self
            .words(client, b"_GTK_FRAME_EXTENTS")?
            .iter()
            .any(|&v| v > 0);
        Ok(Some(WindowSpec {
            frame,
            content,
            client,
            shape,
            content_shape,
            opacity,
            locked,
            override_redirect: override_redirect && content.is_none(),
            dock: types.contains(&dock_atom),
            desktop: types.contains(&desktop_atom),
            fullscreen: states.contains(&fullscreen_atom),
            bypass: self
                .words(client, b"_NET_WM_BYPASS_COMPOSITOR")?
                .first()
                .copied()
                .unwrap_or(0),
            active: client == active,
            shadow: !csd_shadow
                && !maximized
                && self.words(client, b"_COMPTON_SHADOW")?.first() != Some(&0),
        }))
    }

    fn snapshot(&mut self) -> io::Result<Vec<WindowSpec>> {
        let active = self
            .words(self.wire.root, b"_NET_ACTIVE_WINDOW")?
            .first()
            .copied()
            .unwrap_or(0);
        let mut result = Vec::new();
        for window in self.tree(self.wire.root)? {
            if [self.owner, self.overlay].contains(&window) {
                continue;
            }
            match self.snapshot_window(window, active) {
                Ok(Some(spec)) => result.push(spec),
                Ok(None) => (),
                Err(e) if gone(&e) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(result)
    }

    fn reconcile(&mut self, specs: Vec<WindowSpec>) -> io::Result<()> {
        let mut old = std::mem::take(&mut self.windows);
        for spec in specs {
            let previous = old
                .iter()
                .position(|n| n.spec.frame.window == spec.frame.window)
                .map(|i| old.remove(i));
            if let Some(mut node) = previous {
                if node.spec.frame == spec.frame && node.spec.content == spec.content {
                    node.spec = spec;
                    self.windows.push(node);
                    continue;
                }
                self.free_window(node)?;
            }
            let frame = self.new_image(spec.frame, false)?;
            let content = match spec.content {
                Some(d) if d.depth == 32 => Some(self.new_image(d, true)?),
                Some(d) => {
                    self.select(d.window, PROPERTY_CHANGE)?;
                    None
                }
                None => None,
            };
            // A change before the selection above sent no event.
            self.restyled = true;
            self.windows.push(SceneWindow {
                spec,
                frame,
                content,
                shadow: None,
            });
        }
        for n in old {
            self.free_window(n)?;
        }
        // Destroy/unmap races retire their resources without dropping another client's state.
        self.settle()
    }

    fn take_events(&mut self) -> Vec<Vec<u8>> {
        self.wire
            .captured_events
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    fn events(&mut self) -> io::Result<()> {
        // Events are read along with a reply, so make one round trip once some have arrived.
        if has_input(&self.wire.stream)? {
            self.settle()?;
        }
        let events = self.take_events();
        if events.is_empty() {
            return Ok(());
        }
        let status = self.atom(STATUS)?;
        let time_atom = self.atom(b"_HEXFACE_COMPOSITOR_TIME")?;
        let mut reported = BTreeSet::new();
        for e in events {
            if e[0] & 0x80 != 0 {
                continue;
            }
            let kind = e[0];
            if kind == EVENT_SELECTION_CLEAR && u32_at(&e, 12)? == self.selection {
                return Err(io::Error::other("Compositor selection replaced"));
            }
            if kind == self.damage.event {
                let damage = u32_at(&e, 8)?;
                let origin = self.windows.iter().find_map(|n| {
                    let inside = |d: Drawable| {
                        (
                            d.rect.x + i32::from(d.border),
                            d.rect.y + i32::from(d.border),
                        )
                    };
                    let frame = inside(n.spec.frame);
                    if n.frame.damage == damage {
                        return Some(frame);
                    }
                    n.content.as_ref().filter(|c| c.damage == damage)?;
                    let content = inside(n.spec.content?);
                    Some((frame.0 + content.0, frame.1 + content.1))
                });
                if let Some(origin) = origin {
                    self.damages = self.damages.wrapping_add(1);
                    let area = SceneRect {
                        x: origin.0 + i32::from(u16_at(&e, 16)? as i16),
                        y: origin.1 + i32::from(u16_at(&e, 18)? as i16),
                        width: u16_at(&e, 20)?,
                        height: u16_at(&e, 22)?,
                    };
                    if let Some(area) = area.intersection(self.root_rect) {
                        self.damaged = true;
                        self.damage_area =
                            Some(self.damage_area.map_or(area, |old| old.union(area)));
                    }
                    reported.insert(damage);
                }
            } else if kind == EVENT_GENERIC
                && self.present.is_some_and(|p| e[1] == p.opcode)
                && u32_at(&e, 12)? == self.present_event
                && u32_at(&e, 16)? == self.overlay
            {
                match u16_at(&e, 8)? {
                    1 => {
                        self.present_completions = self.present_completions.wrapping_add(1);
                    }
                    2 => {
                        if self
                            .buffer
                            .as_ref()
                            .is_some_and(|b| u32_at(&e, 24).ok() == Some(b.pixmap))
                        {
                            self.busy = None;
                        }
                    }
                    _ => (),
                }
            } else if kind == EVENT_BUTTON {
                if self.config.as_ref().is_some_and(|c| c.zoom_desktop) && [4, 5].contains(&e[1]) {
                    self.zoom = if e[1] == 4 {
                        (self.zoom + ZOOM_STEP).min(MAX_ZOOM)
                    } else {
                        self.zoom.saturating_sub(ZOOM_STEP).max(100)
                    };
                    self.anchor = (
                        i32::from(u16_at(&e, 20)? as i16),
                        i32::from(u16_at(&e, 22)? as i16),
                    );
                    self.dirty = true;
                }
            } else if kind == EVENT_MAPPING {
                self.grab_refresh = Instant::now() - REFRESH;
                self.dirty = true;
            } else if kind == EVENT_PROPERTY {
                let window = u32_at(&e, 4)?;
                let atom = u32_at(&e, 8)?;
                let client = |n: &SceneWindow| {
                    n.spec.client == window && n.spec.frame.window != window
                };
                if self.windows.iter().any(client) {
                    for name in CLIENT_POLICY {
                        self.restyled |= atom == self.atom(name)?;
                    }
                } else if atom != status && atom != time_atom {
                    self.dirty = true;
                }
            } else if [
                EVENT_MAP,
                EVENT_UNMAP,
                EVENT_DESTROY,
                EVENT_CONFIGURE,
                EVENT_REPARENT,
                EVENT_CREATE,
                EVENT_CIRCULATE,
                self.shape.event,
            ]
            .contains(&kind)
            {
                self.dirty = true;
            }
        }
        for damage in reported {
            self.wire
                .send(self.damage.opcode, DAMAGE_SUBTRACT, body(&[damage, 0, 0]))?;
        }
        Ok(())
    }

    fn clip(&mut self, picture: u32, rects: &[SceneRect]) -> io::Result<()> {
        if rects.len() > MAX_RECTS {
            return Err(io::Error::other("Scene clipping bound"));
        }
        let mut b = body(&[picture]);
        put16(&mut b, 0);
        put16(&mut b, 0);
        for r in rects {
            rect_bytes(&mut b, *r);
        }
        self.wire.send(self.render.opcode, RENDER_CLIP, b).map(drop)
    }

    fn unclip(&mut self, picture: u32) -> io::Result<()> {
        self.wire
            .send(
                self.render.opcode,
                RENDER_CHANGE,
                body(&[picture, PICT_CLIP_MASK, 0]),
            )
            .map(drop)
    }

    fn fill_rect(
        &mut self,
        picture: u32,
        rect: SceneRect,
        color: [u16; 4],
        op: u8,
    ) -> io::Result<()> {
        if rect.width == 0 || rect.height == 0 {
            return Ok(());
        }
        let mut b = vec![op, 0, 0, 0];
        put32(&mut b, picture);
        for v in color {
            put16(&mut b, v);
        }
        rect_bytes(&mut b, rect);
        self.wire.send(self.render.opcode, RENDER_FILL, b).map(drop)
    }

    fn composite_image(
        &mut self,
        src: u32,
        mask: u32,
        dst: u32,
        source: (i32, i32),
        rect: SceneRect,
        op: u8,
    ) -> io::Result<()> {
        if rect.width == 0 || rect.height == 0 {
            return Ok(());
        }
        let mut b = vec![op, 0, 0, 0];
        b.extend(body(&[src, mask, dst]));
        for v in [source.0, source.1, 0, 0, rect.x, rect.y] {
            put16(&mut b, v as i16 as u16);
        }
        put16(&mut b, rect.width);
        put16(&mut b, rect.height);
        self.wire
            .send(self.render.opcode, RENDER_COMPOSITE, b)
            .map(drop)
    }

    fn solid_alpha(&mut self, alpha: u16) -> io::Result<u32> {
        if alpha == u16::MAX {
            return Ok(0);
        }
        let id = self.id()?;
        let mut b = body(&[id]);
        for value in [0, 0, 0, alpha] {
            put16(&mut b, value);
        }
        self.wire.send(self.render.opcode, RENDER_SOLID, b)?;
        Ok(id)
    }

    fn transform(&mut self, picture: u32, matrix: [i32; 9]) -> io::Result<()> {
        let mut b = body(&[picture]);
        for n in matrix {
            put32(&mut b, n as u32);
        }
        self.wire
            .send(self.render.opcode, RENDER_TRANSFORM, b)
            .map(drop)
    }

    fn positioned_shape(d: Drawable, shape: &[SceneRect], offset: (i32, i32)) -> Vec<SceneRect> {
        let origin = (
            offset.0 + d.rect.x + i32::from(d.border),
            offset.1 + d.rect.y + i32::from(d.border),
        );
        shape
            .iter()
            .map(|r| SceneRect {
                x: r.x + origin.0,
                y: r.y + origin.1,
                ..*r
            })
            .collect()
    }

    fn draw_image(
        &mut self,
        picture: u32,
        d: Drawable,
        shape: &[SceneRect],
        offset: (i32, i32),
        alpha: u16,
        parts: Option<&[SceneRect]>,
    ) -> io::Result<()> {
        if alpha == 0 {
            return Ok(());
        }
        let destination = self.scene.as_ref().unwrap().picture;
        let positioned = Self::positioned_shape(d, shape, offset);
        let mut clips = Vec::new();
        for rect in positioned {
            if let Some(rect) = rect.intersection(self.area) {
                if let Some(parts) = parts {
                    for part in parts {
                        if let Some(hit) = rect.intersection(*part) {
                            clips.push(hit);
                        }
                    }
                } else {
                    clips.push(rect);
                }
            }
        }
        if clips.is_empty() {
            return Ok(());
        }
        self.clip(destination, &clips)?;
        let mask = self.solid_alpha(alpha)?;
        self.composite_image(
            picture,
            mask,
            destination,
            (0, 0),
            SceneRect {
                x: d.rect.x + offset.0,
                y: d.rect.y + offset.1,
                ..d.rect
            },
            OP_OVER,
        )?;
        if mask != 0 {
            self.free_picture(mask)?;
        }
        self.unclip(destination)
    }

    fn border_parts(frame: SceneRect, content: SceneRect) -> Vec<SceneRect> {
        let Some(c) = frame.intersection(content) else {
            return vec![frame];
        };
        [
            SceneRect {
                x: frame.x,
                y: frame.y,
                width: frame.width,
                height: (c.y - frame.y) as u16,
            },
            SceneRect {
                x: frame.x,
                y: c.y + i32::from(c.height),
                width: frame.width,
                height: (frame.y + i32::from(frame.height) - c.y - i32::from(c.height)) as u16,
            },
            SceneRect {
                x: frame.x,
                y: c.y,
                width: (c.x - frame.x) as u16,
                height: c.height,
            },
            SceneRect {
                x: c.x + i32::from(c.width),
                y: c.y,
                width: (frame.x + i32::from(frame.width) - c.x - i32::from(c.width)) as u16,
                height: c.height,
            },
        ]
        .into_iter()
        .filter(|r| r.width > 0 && r.height > 0)
        .collect()
    }

    fn refresh_outputs(&mut self) {
        if let Ok(snapshot) = self
            .metadata
            .discover_outputs(&crate::x11::outputs::X11OutputOptions::default())
        {
            let outputs = snapshot
                .outputs
                .into_iter()
                .map(|o| (o.bounds, o.scale))
                .collect::<Vec<_>>();
            if self.outputs != outputs {
                self.dirty = true;
                self.outputs = outputs;
            }
        }
    }

    fn shadow_scale(&self, r: SceneRect) -> crate::ScaleFactor {
        self.outputs
            .iter()
            .max_by_key(|(bounds, _)| {
                let b = SceneRect {
                    x: bounds.x() as i32,
                    y: bounds.y() as i32,
                    width: bounds.width().min(u32::from(u16::MAX)) as u16,
                    height: bounds.height().min(u32::from(u16::MAX)) as u16,
                };
                r.intersection(b)
                    .map_or(0, |r| u64::from(r.width) * u64::from(r.height))
            })
            .map(|(_, scale)| *scale)
            .unwrap_or_default()
    }

    fn draw_background(&mut self) -> io::Result<()> {
        let destination = self.scene.as_ref().unwrap().picture;
        self.unclip(destination)?;
        self.transform(destination, zoom_transform(100, (0, 0))?)?;
        self.fill_rect(destination, self.area, [0, 0, 0, u16::MAX], OP_SRC)?;
        let pixmap = self
            .words(self.wire.root, b"_XROOTPMAP_ID")?
            .first()
            .copied()
            .or(self
                .words(self.wire.root, b"_XSETROOT_ID")?
                .first()
                .copied());
        if let Some(pixmap) = pixmap.filter(|p| *p != 0) {
            match self.req(GET_ATTRIBUTES, 0, body(&[pixmap])) {
                Ok(_) => return Ok(()),
                Err(e) if gone(&e) => (),
                Err(e) => return Err(e),
            }
            match self.req(GET_GEOMETRY, 0, body(&[pixmap])) {
                Ok(g) if g.0[1] == self.wire.depth => {
                    let p = self.picture(pixmap, self.root_format, PICT_REPEAT, &[1])?;
                    let area = self.area;
                    self.composite_image(p, 0, destination, (area.x, area.y), area, OP_SRC)?;
                    self.free_picture(p)?;
                }
                Ok(_) => (),
                Err(e) if gone(&e) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn window_alpha(&self, s: &WindowSpec, c: &CompositorPreferences) -> u16 {
        let mut percent = if s.dock || s.desktop {
            100
        } else if s.override_redirect {
            c.popup_opacity
        } else if !s.active {
            c.inactive_opacity
        } else {
            100
        };
        let (moving, resizing) = self.interaction;
        if s.client == moving {
            percent = percent
                * (if resizing {
                    c.resize_opacity
                } else {
                    c.move_opacity
                })
                / 100;
        }
        if s.locked {
            percent = 100;
        }
        opacity(s.opacity, percent)
    }

    /// Whether a window hides everything below it in the area being painted.
    fn covers_area(&self, s: &WindowSpec, c: &CompositorPreferences) -> bool {
        s.frame.depth != 32
            && s.content.is_none_or(|d| d.depth != 32)
            && (s.content.is_none() || s.locked || c.frame_opacity == 100)
            && self.window_alpha(s, c) == u16::MAX
            && s.content.is_none_or(|_| s.content_shape.len() == 1)
            && s.shape.len() == 1
            && Self::positioned_shape(s.frame, &s.shape, (0, 0))[0].intersection(self.area)
                == Some(self.area)
            && s.content.is_none_or(|d| {
                // A shaped client leaves holes in its frame.
                s.content_shape[0].width >= d.rect.width
                    && s.content_shape[0].height >= d.rect.height
            })
    }

    /// Paint everything, or only what was damaged since the last frame.
    fn paint(&mut self, c: &CompositorPreferences, full: bool) -> io::Result<()> {
        let damage = self.damage_area.take();
        // The color pass and the zoom work on the whole screen.
        let partial = damage.filter(|_| !full && !self.color_required && self.zoom == 100);
        self.area = partial.unwrap_or(self.root_rect);
        let area = self.area;
        if partial.is_none() {
            let words = self.words(self.wire.root, CONTEXT)?;
            self.interaction = (
                words.first().copied().unwrap_or(0),
                words.get(1) == Some(&1),
            );
        }
        let hidden = self
            .windows
            .iter()
            .rposition(|n| self.covers_area(&n.spec, c));
        if hidden.is_none() {
            self.draw_background()?;
        }
        for index in hidden.unwrap_or(0)..self.windows.len() {
            let n = &self.windows[index];
            let s = n.spec.clone();
            let picture = n.frame.picture;
            let content = n.content.as_ref().map(|i| i.picture);
            let alpha = self.window_alpha(&s, c);
            self.draw_shadow(index, c, alpha)?;
            if let Some(d) = s.content {
                let offset = (
                    s.frame.rect.x + i32::from(s.frame.border),
                    s.frame.rect.y + i32::from(s.frame.border),
                );
                let content_bounds = SceneRect {
                    x: d.rect.x + offset.0,
                    y: d.rect.y + offset.1,
                    ..d.rect
                };
                let mut parts = Self::border_parts(s.frame.rect, content_bounds);
                let frame_alpha = if s.locked {
                    alpha
                } else {
                    (u32::from(alpha) * c.frame_opacity / 100) as u16
                };
                if let Some(radius) = corner::radius(&s, self.shadow_scale(s.frame.rect)) {
                    let kept = corner::middle(s.frame.rect, radius);
                    let inside = |part: &SceneRect| kept.map(|kept| part.intersection(kept));
                    parts = parts.iter().flat_map(inside).flatten().collect();
                    let target = self.scene.as_ref().unwrap().picture;
                    self.clip(target, &[self.area])?;
                    self.draw_corners(Some(picture), s.frame.rect, radius, frame_alpha)?;
                    self.unclip(target)?;
                }
                self.draw_image(
                    picture,
                    s.frame,
                    &s.shape,
                    (0, 0),
                    frame_alpha,
                    Some(&parts),
                )?;
                if let Some(p) = content {
                    let parent_shape = Self::positioned_shape(s.frame, &s.shape, (0, 0));
                    self.draw_image(p, d, &s.content_shape, offset, alpha, Some(&parent_shape))?;
                } else {
                    let content_parts = Self::positioned_shape(d, &s.content_shape, offset);
                    self.draw_image(
                        picture,
                        s.frame,
                        &s.shape,
                        (0, 0),
                        alpha,
                        Some(&content_parts),
                    )?;
                }
            } else {
                self.draw_image(picture, s.frame, &s.shape, (0, 0), alpha, None)?;
            }
        }
        let scene = self.scene.as_ref().unwrap().picture;
        let destination = self.buffer.as_ref().unwrap().picture;
        let transform = zoom_transform(self.zoom, self.anchor)?;
        self.transform(scene, transform)?;
        self.composite_image(scene, 0, destination, (area.x, area.y), area, OP_SRC)?;
        self.transform(scene, zoom_transform(100, (0, 0))?)?;
        // A partial frame follows a full one under the same color policy.
        if partial.is_none() {
            let pixmap = self.buffer.as_ref().unwrap().pixmap;
            let gc = self.id()?;
            let mut final_color = self.final_color.take().unwrap();
            let ready = final_color.apply(
                &mut self.wire,
                &mut self.metadata,
                pixmap,
                self.root_rect.width,
                self.root_rect.height,
                || Ok(gc),
            );
            if !final_color.owns_gc(gc) {
                self.free.push(gc);
            }
            self.final_color = Some(final_color);

            if !ready? {
                self.last_frame = Instant::now();
                return Ok(());
            }
        }
        if self.present_mode {
            let p = self.present.unwrap();
            let pixmap = self.buffer.as_ref().unwrap().pixmap;
            self.serial = self.serial.wrapping_add(1);
            let update = self.id()?;
            let mut b = body(&[update]);
            rect_bytes(&mut b, area);
            self.wire.send(self.fixes.opcode, FIXES_CREATE_REGION, b)?;
            let mut b = body(&[
                self.overlay,
                pixmap,
                self.serial,
                0,
                update,
                0,
                0,
                0,
                0,
                PRESENT_COPY,
                0,
            ]);
            b.extend([0; 24]);
            self.wire.send(p.opcode, PRESENT_PIXMAP, b)?;
            self.wire
                .send(self.fixes.opcode, FIXES_DESTROY_REGION, body(&[update]))?;
            self.release_id(update);
            self.busy = Some(Instant::now());
        } else {
            self.composite_image(destination, 0, self.output, (area.x, area.y), area, OP_SRC)?;
        }
        self.barrier()?;
        self.frames = self.frames.wrapping_add(1);
        self.last_frame = Instant::now();
        self.dirty = false;
        self.damaged = false;
        Ok(())
    }

    fn can_bypass(&self, specs: &[WindowSpec], c: &CompositorPreferences) -> bool {
        let Some(s) = specs.last() else {
            return false;
        };
        !self.color_required
            && c.unredirect
            && self.zoom == 100
            && (s.fullscreen || s.bypass == 1)
            && s.bypass != 2
            && s.opacity == u32::MAX
            && s.frame.depth != 32
            && s.content.is_none_or(|d| d.depth != 32)
            && s.frame.rect == self.root_rect
            && s.shape.len() == 1
            && s.shape[0].x == 0
            && s.shape[0].y == 0
            && s.content.is_none_or(|d| {
                s.content_shape
                    == vec![SceneRect {
                        x: 0,
                        y: 0,
                        width: d.rect.width,
                        height: d.rect.height,
                    }]
            })
            && s.shape[0].width == s.frame.rect.width
            && s.shape[0].height == s.frame.rect.height
            && (s.active || c.inactive_opacity == 100)
            && (!s.override_redirect || c.popup_opacity == 100)
            && c.frame_opacity == 100
    }

    fn switch_direct(&mut self, direct: bool) -> io::Result<()> {
        if self.direct == direct {
            return Ok(());
        }
        self.wire.send(GRAB_SERVER, 0, vec![])?;
        if direct {
            self.clear_windows()?;
            self.redirect(false)?;
            self.overlay_shape(0, false)?;
        } else {
            self.redirect(true)?;
            self.overlay_shape(0, true)?;
        }
        self.barrier()?;
        self.wire.send(UNGRAB_SERVER, 0, vec![])?;
        self.barrier()?;
        self.direct = direct;
        self.dirty = true;
        Ok(())
    }

    fn zoom_bindings(&mut self, c: &CompositorPreferences) -> io::Result<()> {
        if self.grab_refresh.elapsed() < REFRESH {
            return Ok(());
        }
        self.grab_refresh = Instant::now();
        self.fallback &= !FALLBACK_ZOOM_GRAB;
        if self.output_watch.due() {
            self.refresh_outputs();
        }
        let mut wanted = BTreeSet::new();
        if c.zoom_desktop && c.easy_click != "none" {
            let map = self.metadata.keyboard_mapping().map_err(io::Error::other)?;
            let modifiers = self.metadata.modifier_mapping().map_err(io::Error::other)?;
            if let Ok(resolved) = crate::shortcut_bindings::resolve(
                &format!("<{}>F1", c.easy_click),
                &map,
                &modifiers,
            ) {
                for key in resolved.keys {
                    for button in [4, 5] {
                        wanted.insert((button, key.modifiers));
                    }
                }
            }
        }
        let mut fresh = Vec::new();
        let mut refused = false;
        for (button, modifiers) in &wanted {
            if self.zoom_grabs.contains(&(*button, *modifiers)) {
                continue;
            }
            let mut b = body(&[self.wire.root]);
            put16(&mut b, 1 << 2);
            b.extend([1, 1]);
            put32(&mut b, 0);
            put32(&mut b, 0);
            b.extend([*button, 0]);
            put16(&mut b, *modifiers);
            self.wire.send(GRAB_BUTTON, 0, b)?;
            match self.barrier() {
                Ok(()) => fresh.push((*button, *modifiers)),
                Err(e)
                    if e.get_ref()
                        .and_then(|e| e.downcast_ref::<WireRequestError>())
                        .is_some_and(|e| e.code == BAD_ACCESS) =>
                {
                    refused = true;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        if refused {
            wanted.clear();
            self.fallback |= FALLBACK_ZOOM_GRAB;
        }
        for (button, modifiers) in self.zoom_grabs.clone().into_iter().chain(fresh) {
            if !wanted.contains(&(button, modifiers)) {
                let mut b = body(&[self.wire.root]);
                put16(&mut b, modifiers);
                put16(&mut b, 0);
                self.wire.send(UNGRAB_BUTTON, button, b)?;
            }
        }
        self.zoom_grabs = wanted.into_iter().collect();
        self.barrier()
    }

    /// Reconcile native damage and settings without replacing any foreign selection or grab.
    /// Off mode copies a completed offscreen scene; Present waits for Idle before buffer reuse.
    /// Losing a lease arrives as an event; ask the server only then, and now and then.
    fn verify(&mut self) -> io::Result<()> {
        let (token, required) = self.final_color.as_mut().unwrap().requirement();
        if token != self.color_token || required != self.color_required {
            self.color_token = token;
            self.color_required = required;
            self.dirty = true;
        }
        if self
            .req(GET_SELECTION, 0, body(&[self.selection]))?
            .u32(REPLY_VALUE)?
            != self.owner
        {
            return Err(io::Error::other("Compositor selection replaced"));
        }
        if self.wm != 0
            && self
                .words(self.wire.root, b"_NET_SUPPORTING_WM_CHECK")?
                .first()
                != Some(&self.wm)
        {
            return Err(io::Error::other("WM compositor lifetime ended"));
        }
        self.verified = Instant::now();
        Ok(())
    }

    pub fn tick(&mut self, c: &CompositorPreferences) -> io::Result<()> {
        self.step(c)?;
        self.wire.flush()
    }

    fn step(&mut self, c: &CompositorPreferences) -> io::Result<()> {
        self.events()?;
        if self.dirty || self.verified.elapsed() >= REFRESH {
            self.verify()?;
        }
        if self.config.as_ref() != Some(c) {
            if self.config.as_ref().is_none_or(|old| {
                old.zoom_percent != c.zoom_percent || old.zoom_desktop != c.zoom_desktop
            }) {
                self.zoom = if c.zoom_desktop { c.zoom_percent } else { 100 };
            }
            let plan = PresentationPlan::resolve(c.vblank, self.present.is_some());
            self.present_mode = plan.use_present;
            self.fallback = plan.fallback
                | if self.forced_off {
                    FALLBACK_PRESENT_TIMEOUT
                } else {
                    0
                };
            self.config = Some(c.clone());
            self.dirty = true;
            self.grab_refresh = Instant::now() - REFRESH;
            self.refresh_outputs();
        }
        self.zoom_bindings(c)?;
        if self.zoom > 100 && c.zoom_pointer {
            let p = self.req(QUERY_POINTER, 0, body(&[self.wire.root]))?;
            let anchor = (i32::from(p.u16(16)? as i16), i32::from(p.u16(18)? as i16));
            if anchor != self.anchor {
                self.anchor = anchor;
                self.dirty = true;
            }
        }
        if self.busy.is_some_and(|at| at.elapsed() > PRESENT_TIMEOUT) {
            return Err(io::Error::other(PresentationTimeout));
        }
        self.publish_status()?;
        if self.busy.is_some() || self.last_frame.elapsed() < FRAME_INTERVAL {
            return Ok(());
        }
        // Reading the window list takes hundreds of round trips. An animation
        // only damages pixels, so it repeats this only now and then.
        if self.dirty
            || self.restyled
            || self.damaged && self.scanned.elapsed() >= REFRESH
        {
            self.restyled = false;
            let Some(root) = self.drawable(self.wire.root)? else {
                return Err(io::Error::other("Root disappeared"));
            };
            let mut changed = self.dirty;
            if self.root_rect != root.rect {
                changed = true;
                self.root_rect = root.rect;
                self.check_dimensions()?;
                self.make_buffers()?;
                self.refresh_outputs();
            }
            let specs = self.snapshot()?;
            self.scanned = Instant::now();
            changed |= !self.windows.iter().map(|n| &n.spec).eq(&specs);
            let direct = self.can_bypass(&specs, c);
            self.switch_direct(direct)?;
            if direct {
                self.dirty = false;
                self.damaged = false;
            } else {
                if changed {
                    self.reconcile(specs)?;
                }
                if changed || self.damaged {
                    self.paint(c, changed)?;
                }
            }
        } else if self.damaged {
            self.paint(c, false)?;
        }
        Ok(())
    }

    /// Every program watching the root window wakes for this property, so
    /// state changes are published at once and frame counters only now and then.
    fn publish_status(&mut self) -> io::Result<()> {
        let status = vec![
            FORMAT_VERSION,
            if self.direct {
                STATE_DIRECT
            } else {
                STATE_COMPOSITING
            },
            self.owner,
            self.overlay,
            self.windows.len() as u32,
            self.frames,
            self.damages,
            u32::from(self.present_mode),
            u32::from(self.direct),
            self.next - self.free.len() as u32,
            self.zoom,
            self.fallback,
            self.present_completions,
        ];
        const STATE: [usize; 8] = [0, 1, 2, 3, 7, 8, 10, 11];
        let changed = |i: usize| self.status.get(i) != status.get(i);
        if self.status == status
            || !STATE.into_iter().any(changed) && self.published.elapsed() < REFRESH
        {
            return Ok(());
        }
        let atom = self.atom(STATUS)?;
        self.property(self.wire.root, atom, &status)?;
        self.status = status;
        self.published = Instant::now();
        self.barrier()
    }
}

impl Drop for DesktopCompositor {
    fn drop(&mut self) {
        if let Some(final_color) = &mut self.final_color {
            final_color.retire(&mut self.wire);
        }
        if self.owner == 0 {
            return;
        }
        let result = (|| -> io::Result<()> {
            self.wire.send(GRAB_SERVER, 0, vec![])?;
            if self.words(self.wire.root, STATUS)?.get(2) == Some(&self.owner) {
                let atom = self.atom(STATUS)?;
                self.wire
                    .send(DELETE_PROPERTY, 0, body(&[self.wire.root, atom]))?;
            }
            let atom = self.atom(b"_HEXFACE_COLOR_PRESENTATION")?;
            let kind = self.atom(b"UTF8_STRING")?;
            let reply = self.req(
                GET_PROPERTY,
                0,
                body(&[self.wire.root, atom, kind, 0, MAX_PROPERTY_WORDS]),
            )?;
            let size = reply.u32(PROP_ITEMS)? as usize;
            if reply.0[1] == 8
                && reply.u32(PROP_AFTER)? == 0
                && size <= MAX_PROPERTY_WORDS as usize * 4
            {
                if let Some(bytes) = reply.0.get(DATA..DATA + size) {
                    if serde_json::from_slice::<serde_json::Value>(bytes)
                        .is_ok_and(|v| v["owner"] == self.owner)
                    {
                        self.wire
                            .send(DELETE_PROPERTY, 0, body(&[self.wire.root, atom]))?;
                    }
                }
            }
            Ok(())
        })();
        let _ = self.wire.send(UNGRAB_SERVER, 0, vec![]);
        let _ = self.barrier();
        if let Err(e) = result {
            eprintln!("Hexface compositor cleanup: {e}");
        }
    }
}

//! Module: desktop.wayland.frames
//! Purpose: Give windows without a frame of their own the title bar and shadow of the others.
//! Created: 2026-12-22
//! Architecture: A part of window_hook.rs, for X11 windows and for Wayland programs that leave
//! the bar to the desktop. Sway's own bar has no buttons, so its colours are transparent and
//! pictures cover it. wayland_windows.rs draws the bar with the widgets of the X11 window manager;
//! the shadow is drawn here. Both are cut into pieces that follow a new size at once. They are
//! children of the program's own contents, so Sway moves, hides, stacks and destroys them with
//! those. A press on the bar starts a drag in Sway, which is how a press on a button is noticed.
use super::{NEXT, dlsym, name_of, report, set_aside, x11_fullscreen};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{c_int, c_void},
    ptr::null_mut,
};

/// Logical sizes: the reach of the shadow, the round corners, and the parts of the bar.
const REACH: i32 = 16;
const RADIUS: i32 = 8;
const BUTTON: i32 = 34;
const BAR_EDGE: i32 = 4;
const BUTTONS: i32 = 3 * BUTTON + 2 * BAR_EDGE;
/// The requests of the buttons, from the right.
const REQUESTS: [&str; 3] = ["kill", "toggle", "minimize"];
/// GTK's shadow: offset, spread, blur and opacity, then the opacity of the line around it.
const ACTIVE: [f64; 5] = [3.0, 1.0, 9.0, 0.5, 0.23];
const BACKDROP: [f64; 5] = [2.0, 2.0, 6.0, 0.2, 0.18];
/// The window for which the shadow is drawn, and how far its corners reach into it.
const MODEL: i32 = 64;
const CORNER: i32 = 24;
/// DRM_FORMAT_ARGB8888, whose bytes are blue, green, red and alpha.
const ARGB: u32 = 0x3432_5241;
const PIXEL: usize = 4;
/// More than the size of a wlr_buffer.
const BUFFER_WORDS: usize = 64;

/// Where a wlr_xdg_surface has its wl_surface, in pointers.
const SURFACE: usize = 2;
/// Where a node has the list of those who want to know that it is destroyed.
const DESTROYED: usize = 48;

type Node = *mut c_void;
type SetState = unsafe extern "C" fn(Node, bool) -> u32;

/// A wl_listener, with the scene that it is about.
#[repr(C)]
struct Listener {
    link: [*mut c_void; 2],
    notify: unsafe extern "C" fn(*mut Listener, *mut c_void),
    parent: usize,
}

/// A picture for the compositor, which owns it once it is dropped here.
#[repr(C)]
struct Picture {
    base: [u64; BUFFER_WORDS],
    bytes: Vec<u8>,
    stride: usize,
}

#[repr(C)]
struct PictureCalls {
    destroy: unsafe extern "C" fn(*mut Picture),
    dmabuf: Option<unsafe extern "C" fn()>,
    shm: Option<unsafe extern "C" fn()>,
    begin: unsafe extern "C" fn(*mut Picture, u32, *mut *mut u8, *mut u32, *mut usize) -> bool,
    end: unsafe extern "C" fn(*mut Picture),
}

static CALLS: PictureCalls = PictureCalls {
    destroy,
    dmabuf: None,
    shm: None,
    begin,
    end,
};

unsafe extern "C" fn destroy(picture: *mut Picture) {
    if let Some(finish) = next!(c"wlr_buffer_finish" as unsafe extern "C" fn(*mut Picture)) {
        unsafe { finish(picture) };
    }
    // SAFETY: Picture::new made it from a box, and nothing uses it any more.
    drop(unsafe { Box::from_raw(picture) });
}

unsafe extern "C" fn begin(
    picture: *mut Picture,
    _flags: u32,
    data: *mut *mut u8,
    format: *mut u32,
    stride: *mut usize,
) -> bool {
    unsafe {
        *data = (*picture).bytes.as_mut_ptr();
        *format = ARGB;
        *stride = (*picture).stride;
    }
    true
}

unsafe extern "C" fn end(_picture: *mut Picture) {}

impl Picture {
    fn new(bytes: Vec<u8>, [width, height]: [i32; 2]) -> Option<*mut Self> {
        type Init = unsafe extern "C" fn(*mut Picture, *const PictureCalls, c_int, c_int);
        let stride = usize::try_from(width).ok()? * PIXEL;
        if width < 1 || height < 1 || bytes.len() != stride * height as usize {
            return None;
        }
        let init = next!(c"wlr_buffer_init" as Init)?;
        let picture = Box::into_raw(Box::new(Self {
            base: [0; BUFFER_WORDS],
            bytes,
            stride,
        }));
        unsafe { init(picture, &CALLS, width, height) };
        Some(picture)
    }
}

/// A part of a picture and where it belongs, both as left, top, width and height.
#[derive(Clone, Copy)]
struct Piece {
    from: [f64; 4],
    to: [i32; 4],
}

/// The places of the pieces of the bar among its nodes, which show from the last to the first.
const BAR_PIECES: usize = 4;
const BAR_BUTTONS: usize = 2;
const SHADOW_PIECES: usize = 8;

/// The bar's picture: its size in pixels and in logical units, its scale, and whether it has no
/// round corners.
#[derive(Clone, Copy)]
struct Drawn {
    pixels: [i32; 2],
    size: [i32; 2],
    scale: f64,
    square: bool,
}

/// The window of a frame: the number of an X11 one or the address of a Wayland toplevel.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Owner {
    X11(u32),
    Wayland(usize),
}

impl Owner {
    /// Tells its frame from the others.
    fn id(self) -> String {
        match self {
            Self::X11(window) => format!("x{window}"),
            Self::Wayland(toplevel) => format!("w{toplevel}"),
        }
    }

    /// How the desktop finds it, if it can.
    fn name(self) -> Option<Vec<String>> {
        match self {
            Self::X11(window) => Some(vec!["x11".into(), window.to_string()]),
            Self::Wayland(toplevel) => name_of(toplevel).map(Vec::from),
        }
    }
}

struct Frame {
    window: Owner,
    /// The scene of the program's contents, which holds the pieces.
    contents: usize,
    /// The size of the contents, and where Sway puts them in the window.
    size: [i32; 2],
    offset: [i32; 2],
    fullscreen: bool,
    hovered: Option<usize>,
    /// What the last request asked for, and whether its answer is still to come.
    asked: Option<([i32; 2], bool, Option<usize>)>,
    waiting: bool,
    bar: Vec<Node>,
    shadow: Vec<Node>,
    drawn: Option<Drawn>,
    /// The state for which the shadow was drawn.
    shaded: Option<(bool, u64)>,
}

thread_local! {
    /// The frames by the scene in which Sway places the contents.
    static FRAMES: RefCell<HashMap<usize, Frame>> = RefCell::default();
    /// The window that has the focus.
    static FOCUS: Cell<Option<Owner>> = const { Cell::new(None) };
    static SCENE: Cell<Node> = const { Cell::new(null_mut()) };
    /// The window and button that a press began on.
    static PRESSED: Cell<Option<(Owner, usize)>> = const { Cell::new(None) };
}

fn with<T>(change: impl FnOnce(&mut HashMap<usize, Frame>) -> T) -> Option<T> {
    // Sway must go on whatever calls this from within another change.
    FRAMES.with(|frames| {
        frames
            .try_borrow_mut()
            .ok()
            .map(|mut frames| change(&mut frames))
    })
}

fn change(window: Owner, change: impl FnOnce(&mut Frame)) {
    with(|frames| {
        if let Some(frame) = frames.values_mut().find(|frame| frame.window == window) {
            change(frame);
            frame.arrange();
        }
    });
}

/// How much of a blurred edge has passed at this distance behind it, as for other windows.
fn edge(distance: f64, blur: f64) -> f64 {
    1.0 / (1.0 + (-1.702 * distance / (blur / 2.0)).exp())
}

/// The distance from the outside of the model window, whose top corners are round.
fn distance(x: f64, y: f64) -> f64 {
    let (radius, size) = (f64::from(RADIUS), f64::from(MODEL));
    let side = (radius - x).max(x - (size - radius));
    if y < radius && side > 0.0 {
        return side.hypot(radius - y) - radius;
    }
    (-x).max(x - size).max(-y).max(y - size)
}

/// The pixels along each side of the shadow's picture.
fn edges(scale: f64) -> i32 {
    (f64::from(MODEL + 2 * REACH) * scale).round() as i32
}

/// The shadow around the model window, in black with this alpha for every pixel.
fn shadow(active: bool, scale: f64) -> (Vec<u8>, i32) {
    let [offset, spread, blur, shade, line] = if active { ACTIVE } else { BACKDROP };
    let size = f64::from(MODEL);
    let edges = edges(scale);
    let at = |step: i32| (f64::from(step) + 0.5) / scale - f64::from(REACH);
    let shaded = |point: f64, offset: f64| {
        let point = point - offset;
        edge(point + spread, blur) - edge(point - size - spread, blur)
    };
    let mut bytes = Vec::with_capacity((edges * edges) as usize * PIXEL);
    for (y, x) in (0..edges).flat_map(|y| (0..edges).map(move |x| (at(y), at(x)))) {
        let away = distance(x, y);
        let around = ((1.0 - away) * scale + 0.5).clamp(0.0, 1.0);
        let outside = (away * scale + 0.5).clamp(0.0, 1.0);
        let dark = shade * shaded(x, 0.0) * shaded(y, offset);
        let alpha = (1.0 - (1.0 - dark) * (1.0 - line * around)) * outside;
        bytes.extend([0, 0, 0, (alpha * 255.0).round() as u8]);
    }
    (bytes, edges)
}

/// The shadow in pieces around a window, of which only the sides between corners stretch.
fn shadow_pieces([width, height]: [i32; 2], scale: f64) -> Vec<Piece> {
    let corner = REACH + CORNER;
    let parts = |size: i32| {
        let middle = (size - 2 * CORNER).max(0);
        let model = MODEL - 2 * CORNER;
        [
            [0, corner, -REACH, corner],
            [corner, model, CORNER, middle],
            [corner + model, corner, CORNER + middle, corner],
        ]
    };
    let mut pieces = Vec::with_capacity(SHADOW_PIECES);
    for (row, [top, tall, y, h]) in parts(height).into_iter().enumerate() {
        for (column, [left, wide, x, w]) in parts(width).into_iter().enumerate() {
            if (row, column) != (1, 1) {
                pieces.push(Piece {
                    from: [left, top, wide, tall].map(|part| f64::from(part) * scale),
                    to: [x, y, w, h],
                });
            }
        }
    }
    pieces
}

/// The bar in pieces for a window of this width: its ground, left corner, buttons and title.
fn bar_pieces(width: i32, [drawn, height]: [i32; 2], scale: f64) -> [Piece; BAR_PIECES] {
    let piece = |from: i32, wide: i32, to: i32, w: i32| Piece {
        from: [from, 0, wide, height].map(|part| f64::from(part) * scale),
        to: [to, 0, w.max(0), height],
    };
    let room = |width: i32| (width - RADIUS - BUTTONS).max(0);
    let buttons = BUTTONS.min(width).min(drawn);
    let title = room(width).min(room(drawn));
    let aside = |width: i32| RADIUS + (room(width) - title) / 2;
    [
        piece(RADIUS, 1, RADIUS, room(width)),
        piece(0, RADIUS, 0, RADIUS.min(width)),
        piece(drawn - buttons, buttons, width - buttons, buttons),
        piece(aside(drawn), title, aside(width), title),
    ]
}

fn enable(node: Node, shown: bool) {
    type Enable = unsafe extern "C" fn(Node, bool);
    if let Some(enable) = next!(c"wlr_scene_node_set_enabled" as Enable) {
        unsafe { enable(node, shown) };
    }
}

/// Shows a piece of a picture of `size` pixels. Sway would end if it reached beyond that.
fn put(node: Node, piece: Piece, size: [i32; 2], [left, top]: [i32; 2]) {
    type Place = unsafe extern "C" fn(Node, c_int, c_int);
    type Size = unsafe extern "C" fn(Node, c_int, c_int);
    type Source = unsafe extern "C" fn(Node, *const [f64; 4]);
    let [x, y, width, height] = piece.to;
    let mut from = piece.from;
    for axis in 0..2 {
        let edge = f64::from(size[axis]);
        let end = (from[axis] + from[axis + 2]).min(edge);
        from[axis] = from[axis].clamp(0.0, edge);
        from[axis + 2] = end - from[axis];
    }
    if width < 1 || height < 1 || from[2] <= 0.0 || from[3] <= 0.0 {
        return enable(node, false);
    }
    if let (Some(place), Some(size), Some(source)) = (
        next!(c"wlr_scene_node_set_position" as Place),
        next!(c"wlr_scene_buffer_set_dest_size" as Size),
        next!(c"wlr_scene_buffer_set_source_box" as Source),
    ) {
        unsafe {
            source(node, &from);
            size(node, width, height);
            place(node, left + x, top + y);
        }
    }
    enable(node, true);
}

/// Gives a picture to these nodes, which are made first if there are none.
fn paint(nodes: &mut Vec<Node>, count: usize, contents: usize, picture: *mut Picture) {
    type Create = unsafe extern "C" fn(Node, *mut Picture) -> Node;
    type Set = unsafe extern "C" fn(Node, *mut Picture);
    let (Some(create), Some(set), Some(drop)) = (
        next!(c"wlr_scene_buffer_create" as Create),
        next!(c"wlr_scene_buffer_set_buffer" as Set),
        next!(c"wlr_buffer_drop" as unsafe extern "C" fn(*mut Picture)),
    ) else {
        return;
    };
    unsafe {
        if nodes.is_empty() {
            let made = (0..count).map(|_| create(contents as Node, picture));
            nodes.extend(made.filter(|node| !node.is_null()));
        } else {
            nodes.iter().for_each(|node| set(*node, picture));
        }
        drop(picture);
    }
}

impl Frame {
    fn new(window: Owner, contents: Node, fullscreen: bool) -> Self {
        Self {
            window,
            contents: contents as usize,
            size: [0; 2],
            offset: [0; 2],
            fullscreen,
            hovered: None,
            asked: None,
            waiting: false,
            bar: Vec::new(),
            shadow: Vec::new(),
            drawn: None,
            shaded: None,
        }
    }

    /// Whether Sway leaves room for a title bar.
    fn framed(&self) -> bool {
        !self.fullscreen && self.size.iter().all(|edge| *edge > 0)
    }

    /// Brings the pieces to the window's present size and asks for a picture of its state.
    fn arrange(&mut self) {
        if !self.framed() {
            self.bar
                .iter()
                .chain(&self.shadow)
                .for_each(|node| enable(*node, false));
            return;
        }
        let active = FOCUS.get() == Some(self.window);
        let state = (self.size, active, self.hovered);
        if !self.waiting
            && self.asked != Some(state)
            && let Some(name) = self.window.name()
        {
            self.asked = Some(state);
            self.waiting = true;
            let hovered = self.hovered.map(|button| button.to_string());
            let (id, width) = (self.window.id(), self.size[0].to_string());
            let mut fields = vec![
                "frame",
                &id,
                &width,
                if active { "active" } else { "" },
                hovered.as_deref().unwrap_or_default(),
            ];
            fields.extend(name.iter().map(String::as_str));
            report(&fields);
        }
        let Some(Drawn {
            pixels,
            size: drawn,
            scale,
            square,
        }) = self.drawn
        else {
            return;
        };
        let [width, height] = [self.size[0], self.size[1] + drawn[1]];
        let corner = [-self.offset[0], -self.offset[1] - drawn[1]];
        for (node, piece) in self.bar.iter().zip(bar_pieces(width, drawn, scale)) {
            put(*node, piece, pixels, corner);
        }
        if square {
            self.shadow.iter().for_each(|node| enable(*node, false));
            return;
        }
        let shade = Some((active, scale.to_bits()));
        if self.shaded != shade {
            let (bytes, edges) = shadow(active, scale);
            let Some(picture) = Picture::new(bytes, [edges; 2]) else {
                return;
            };
            paint(&mut self.shadow, SHADOW_PIECES, self.contents, picture);
            self.shaded = shade;
            // The corners reach below the window, where they must not take its clicks.
            if let Some(lower) =
                next!(c"wlr_scene_node_lower_to_bottom" as unsafe extern "C" fn(Node))
            {
                self.shadow.iter().for_each(|node| unsafe { lower(*node) });
            }
        }
        for (node, piece) in self
            .shadow
            .iter()
            .zip(shadow_pieces([width, height], scale))
        {
            put(*node, piece, [edges(scale); 2], corner);
        }
    }
}

/// Sway shows a fullscreen window without a title bar.
pub fn covers(window: Owner, fullscreen: bool) {
    change(window, |frame| frame.fullscreen = fullscreen);
}

/// The bar of a Wayland window shows another title.
pub fn renamed(toplevel: usize) {
    change(Owner::Wayland(toplevel), |frame| {
        frame.asked = None;
        frame.waiting = false;
    });
}

/// The desktop drew a bar, or could not: the window, then the file, its size in pixels, the
/// logical size and whether the window fills a part of the screen.
pub fn drawn(fields: &[String]) {
    let Some(id) = fields.first() else {
        return;
    };
    let picture = fields.get(1).and_then(|path| {
        let bytes = std::fs::read(path);
        let _ = std::fs::remove_file(path);
        let number = |index: usize| fields.get(index)?.parse::<i32>().ok();
        let pixels = [number(2)?, number(3)?];
        let size = [number(4)?, number(5)?];
        let square = fields.get(6).is_some_and(|square| !square.is_empty());
        let scale = f64::from(pixels[0]) / f64::from(size[0].max(1));
        let picture = Picture::new(bytes.ok()?, pixels)?;
        let drawn = Drawn {
            pixels,
            size,
            scale,
            square,
        };
        Some((picture, drawn))
    });
    with(|frames| {
        let found = frames.values_mut().find(|frame| frame.window.id() == *id);
        let Some(frame) = found else {
            return;
        };
        frame.waiting = false;
        if let Some((picture, drawn)) = picture {
            paint(&mut frame.bar, BAR_PIECES, frame.contents, picture);
            frame.drawn = Some(drawn);
            frame.arrange();
        }
    });
}

/// Follows the pointer over the buttons.
pub fn pointed([x, y]: [f64; 2]) {
    type At = unsafe extern "C" fn(Node, f64, f64, *mut f64, *mut f64) -> Node;
    let scene = SCENE.get();
    let Some(at) = next!(c"wlr_scene_node_at" as At).filter(|_| !scene.is_null()) else {
        return;
    };
    with(|frames| {
        if frames.values().all(|frame| frame.bar.is_empty()) {
            return;
        }
        let (mut left, mut top) = (0.0, 0.0);
        let node = unsafe { at(scene, x, y, &mut left, &mut top) };
        for frame in frames.values_mut() {
            let over = !node.is_null() && frame.bar.get(BAR_BUTTONS) == Some(&node);
            let drawn = frame.drawn.map_or(0, |drawn| drawn.size[0]);
            let buttons = BUTTONS.min(frame.size[0]).min(drawn);
            let place = (f64::from(buttons - BAR_EDGE) - left) / f64::from(BUTTON);
            let button = (over && place >= 0.0).then_some(place as usize);
            let button = button.filter(|button| *button < REQUESTS.len());
            if frame.hovered != button {
                frame.hovered = button;
                frame.arrange();
            }
        }
    });
}

fn hovered() -> Option<(Owner, usize)> {
    with(|frames| {
        let mut frames = frames.values();
        frames.find_map(|frame| Some((frame.window, frame.hovered?)))
    })
    .flatten()
}

/// Whether the press that began a drag is on a button.
pub fn pressed() -> bool {
    PRESSED.set(hovered());
    PRESSED.get().is_some()
}

/// The button of the mouse is up again. It counts when it still is on the same one.
pub fn released() {
    let pressed = PRESSED.take();
    if let Some((window, button)) = pressed
        && hovered() == pressed
    {
        let name = window.name().unwrap_or_default();
        let mut fields = vec![REQUESTS[button]];
        fields.extend(name.iter().map(String::as_str));
        report(&fields);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_scene_create() -> Node {
    let create = next!(c"wlr_scene_create" as unsafe extern "C" fn() -> Node);
    let scene = create.map_or(null_mut(), |create| unsafe { create() });
    // The scene begins with the node that holds all others.
    SCENE.set(scene);
    scene
}

/// Sway shows the contents of an X11 window below `parent`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_scene_subsurface_tree_create(
    parent: Node,
    surface: *mut c_void,
) -> *mut c_void {
    type Create = unsafe extern "C" fn(Node, *mut c_void) -> *mut c_void;
    type Known = unsafe extern "C" fn(*mut c_void) -> *mut u32;
    let contents = next!(c"wlr_scene_subsurface_tree_create" as Create)
        .map_or(null_mut(), |create| unsafe { create(parent, surface) });
    let known = next!(c"wlr_xwayland_surface_try_from_wlr_surface" as Known);
    let window = known.map_or(null_mut(), |known| unsafe { known(surface) });
    if !contents.is_null() && !window.is_null() && unsafe { follow(contents, parent) } {
        // SAFETY: the window's number is the first field of this public structure.
        let window = unsafe { *window };
        let fullscreen = x11_fullscreen::is(window);
        let frame = Frame::new(Owner::X11(window), contents, fullscreen);
        with(|frames| frames.insert(parent as usize, frame));
    }
    contents
}

/// Sway shows the contents of a Wayland window, or of a menu of one, below `parent`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_scene_xdg_surface_create(
    parent: Node,
    surface: *mut *mut c_void,
) -> *mut c_void {
    type Create = unsafe extern "C" fn(Node, *mut *mut c_void) -> *mut c_void;
    type Known = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    let contents = next!(c"wlr_scene_xdg_surface_create" as Create)
        .map_or(null_mut(), |create| unsafe { create(parent, surface) });
    let known = next!(c"wlr_xdg_toplevel_try_from_wlr_surface" as Known);
    // SAFETY: the client, the resource and the surface are the first fields of this structure.
    let surface = unsafe { *surface.add(SURFACE) };
    let toplevel = known.map_or(null_mut(), |known| unsafe { known(surface) });
    if !contents.is_null() && !toplevel.is_null() && unsafe { follow(contents, parent) } {
        let frame = Frame::new(Owner::Wayland(toplevel as usize), contents, false);
        with(|frames| frames.insert(parent as usize, frame));
    }
    contents
}

/// Forgets a frame when its contents are destroyed, by whomever. False if this cannot be known.
unsafe fn follow(contents: Node, parent: Node) -> bool {
    unsafe extern "C" fn gone(listener: *mut Listener, _data: *mut c_void) {
        // SAFETY: the listener is the box made below, which is told once.
        let listener = unsafe { Box::from_raw(listener) };
        if let Some(remove) = next!(c"wl_list_remove" as unsafe extern "C" fn(*const Listener)) {
            unsafe { remove(&*listener) };
        }
        with(|frames| frames.remove(&listener.parent));
    }
    type Insert = unsafe extern "C" fn(*mut c_void, *mut Listener);
    // SAFETY: a node of wlroots 0.19 is larger than this. A list points to itself, or to its only
    // entry, which points back. So another layout is noticed.
    let list = unsafe { contents.byte_add(DESTROYED) };
    let [first, last] = unsafe { *list.cast::<[*mut c_void; 2]>() };
    let known = first == last
        && !first.is_null()
        && unsafe { *first.cast::<[*mut c_void; 2]>() } == [list; 2];
    let Some(insert) = next!(c"wl_list_insert" as Insert).filter(|_| known) else {
        return false;
    };
    let listener = Box::new(Listener {
        link: [null_mut(); 2],
        notify: gone,
        parent: parent as usize,
    });
    unsafe { insert(list, Box::into_raw(listener)) };
    true
}

/// Sway cuts the contents to the size it gives them, except when a window draws its own frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_scene_subsurface_tree_set_clip(node: Node, clip: *const [c_int; 4]) {
    type Clip = unsafe extern "C" fn(Node, *const [c_int; 4]);
    if let Some(set) = next!(c"wlr_scene_subsurface_tree_set_clip" as Clip) {
        unsafe { set(node, clip) };
    }
    // SAFETY: a wlr_box has left, top, width and height; null stands for no cut.
    let size = unsafe { clip.as_ref() }.map_or([0; 2], |clip| [clip[2], clip[3]]);
    with(|frames| {
        if let Some(frame) = frames.get_mut(&(node as usize)) {
            frame.size = size;
            frame.arrange();
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_scene_node_set_position(node: Node, x: c_int, y: c_int) {
    type Place = unsafe extern "C" fn(Node, c_int, c_int);
    if let Some(place) = next!(c"wlr_scene_node_set_position" as Place) {
        unsafe { place(node, x, y) };
    }
    with(|frames| {
        if let Some(frame) = frames.get_mut(&(node as usize)) {
            frame.offset = [x, y];
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xwayland_surface_activate(surface: *mut u32, active: bool) {
    type Activate = unsafe extern "C" fn(*mut u32, bool);
    if let Some(activate) = next!(c"wlr_xwayland_surface_activate" as Activate) {
        unsafe { activate(surface, active) };
    }
    focused(Owner::X11(unsafe { *surface }), active);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xdg_toplevel_set_activated(toplevel: Node, active: bool) -> u32 {
    let set = next!(c"wlr_xdg_toplevel_set_activated" as SetState);
    let serial = set.map_or(0, |set| unsafe { set(toplevel, active) });
    focused(Owner::Wayland(toplevel as usize), active);
    serial
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xdg_toplevel_set_fullscreen(toplevel: Node, whole: bool) -> u32 {
    let window = Owner::Wayland(toplevel as usize);
    let told = match whole {
        true => set_aside::enters(window, toplevel),
        false => set_aside::leaves(window),
    };
    if !told {
        return 0;
    }
    let set = next!(c"wlr_xdg_toplevel_set_fullscreen" as SetState);
    let serial = set.map_or(0, |set| unsafe { set(toplevel, whole) });
    covers(window, whole);
    serial
}

fn focused(window: Owner, active: bool) {
    let before = FOCUS.get();
    if active {
        FOCUS.set(Some(window));
    } else if before == Some(window) {
        FOCUS.set(None);
    }
    before
        .into_iter()
        .chain([window])
        .for_each(|window| change(window, |_| ()));
}

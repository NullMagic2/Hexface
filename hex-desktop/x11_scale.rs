//! Module: desktop.wayland.x11_scale
//! Purpose: Let X11 programs draw at the full resolution of a scaled monitor under Sway.
//! Created: 2026-12-22
//! Architecture: Sway gives its X server a screen of logical size and enlarges the pictures drawn
//! there. This part of the library tells the X server the full size and converts each length in
//! the Wayland messages between the two. x11_windows.rs does the same in those of Sway's X11
//! window manager, and finds the programs that cannot draw larger. Sway still enlarges those.
//! x11_edges.rs cuts pictures whose size cannot be converted.
use super::{Argument, EVENT, Message, NEXT, REQUEST, dlsym, x11_edges};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, c_char, c_int, c_void},
};

/// How many device pixels of X11 programs one logical pixel has.
const SCALE: &str = "HEXFACE_X11_SCALE";
const LARGEST: i32 = 4;
/// The logical size of pointers, and what stands for it when none is set.
const POINTER: &str = "XCURSOR_SIZE";
const USUAL_POINTER: i32 = 24;
/// The global that wlroots offers to its X server alone.
pub const SERVER_ONLY: &CStr = c"xwayland_shell_v1";
/// Requests of wl_surface, and the places of two of their handlers.
const DESTROY: c_int = 0;
const ATTACH: c_int = 1;
const COMMIT: c_int = 6;
const HANDLE_COMMIT: usize = 6;
const HANDLE_SCALE: usize = 8;
/// The request that names a surface for the X server's window, and that for its serial number.
const GET_SURFACE: c_int = 1;
const SET_SERIAL: c_int = 0;
/// The request for a surface's part, and those for a picture in shared or graphics memory. Both
/// tell the picture's number first.
const GET_VIEWPORT: c_int = 1;
const CREATE_BUFFER: c_int = 0;
const CREATE_IMMEDIATELY: c_int = 3;
const PICTURE_SIZE: usize = 2;
const IMMEDIATE_SIZE: usize = 1;
/// The wl_pointer request that shows a surface as pointer.
const SET_CURSOR: c_int = 0;
/// The wl_pointer request that ends its use.
const RELEASE: c_int = 1;
/// The wl_pointer event for the surface that comes below the pointer.
const ENTER: c_int = 0;

/// A Wayland message with lengths: its arguments from `first`, of which those from `sizes` must
/// not come out too small.
struct Lengths {
    direction: c_int,
    interface: &'static CStr,
    opcode: c_int,
    first: usize,
    sizes: usize,
    end: usize,
}

const fn lengths(
    direction: c_int,
    interface: &'static CStr,
    opcode: c_int,
    [first, sizes, end]: [usize; 3],
) -> Lengths {
    Lengths {
        direction,
        interface,
        opcode,
        first,
        sizes,
        end,
    }
}

/// Places of outputs, pointers, fingers and pens go to the X server. Regions, damage, viewports,
/// pointer hints and the hot spots of pointers come from it.
const LENGTHS: [Lengths; 15] = [
    lengths(EVENT, c"zxdg_output_v1", 0, [0, 2, 2]),
    lengths(EVENT, c"zxdg_output_v1", 1, [0, 2, 2]),
    lengths(EVENT, c"wl_pointer", 0, [2, 4, 4]),
    lengths(EVENT, c"wl_pointer", 2, [1, 3, 3]),
    lengths(EVENT, c"zwp_relative_pointer_v1", 0, [2, 4, 4]),
    lengths(EVENT, c"wl_touch", 0, [4, 6, 6]),
    lengths(EVENT, c"wl_touch", 2, [2, 4, 4]),
    lengths(EVENT, c"zwp_tablet_tool_v2", 10, [0, 2, 2]),
    lengths(REQUEST, c"wl_region", 1, [0, 2, 4]),
    lengths(REQUEST, c"wl_region", 2, [0, 2, 4]),
    lengths(REQUEST, c"wl_surface", 2, [0, 2, 4]),
    lengths(REQUEST, c"wp_viewport", 1, [0, 4, 4]),
    lengths(REQUEST, c"wp_viewport", 2, [0, 0, 2]),
    lengths(REQUEST, c"wl_pointer", 0, [2, 4, 4]),
    lengths(REQUEST, c"zwp_locked_pointer_v1", 1, [0, 2, 2]),
];

type SetScale = unsafe extern "C" fn(*const c_void, *mut c_void, i32);
type Commit = unsafe extern "C" fn(*const c_void, *mut c_void);
type SetCursor = unsafe extern "C" fn(*const c_void, *mut c_void, u32, *mut c_void, i32, i32);
type ClientOf = unsafe extern "C" fn(*mut c_void) -> *const c_void;
type ClassOf = unsafe extern "C" fn(*mut c_void) -> *const c_char;

/// The first of the two halves that name one surface: the one from Wayland or the one from X11.
enum Half {
    Surface(*mut c_void),
    Window { window: u32, enlarged: bool },
}

/// The surface that the X server shows as the pointer, as it last asked for it.
#[derive(Clone, Copy)]
struct Pointer {
    device: *mut c_void,
    serial: u32,
    surface: *mut c_void,
    spot: [i32; 2],
    factor: i32,
}

thread_local! {
    static FACTOR: Cell<i32> = const { Cell::new(1) };
    /// The X server among the Wayland clients.
    static SERVER: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };
    static CLIENT_OF: Cell<Option<ClientOf>> = const { Cell::new(None) };
    static HANDLERS: Cell<Option<(SetScale, Commit)>> = const { Cell::new(None) };
    /// Device pixels for each logical one in the window below the pointer.
    static POINTED: Cell<i32> = const { Cell::new(1) };
    static POINTER_SIZE: Cell<i32> = const { Cell::new(USUAL_POINTER) };
    static SHOWN: Cell<Option<Pointer>> = const { Cell::new(None) };
    static HANDLE_CURSOR: Cell<Option<SetCursor>> = const { Cell::new(None) };
    /// The width and height of each picture.
    static PICTURES: RefCell<HashMap<u32, [i32; 2]>> = RefCell::default();
    /// The surfaces that Sway enlarges.
    static ENLARGED: RefCell<Vec<*mut c_void>> = const { RefCell::new(Vec::new()) };
    /// The surface of each X11 window.
    static SHOWING: RefCell<HashMap<u32, *mut c_void>> = RefCell::default();
    static NAMED: RefCell<HashMap<u32, *mut c_void>> = RefCell::default();
    static HALVES: RefCell<HashMap<[u32; 2], Half>> = RefCell::default();
}

/// Device pixels for each logical one, for programs that draw larger.
pub fn factor() -> i32 {
    FACTOR.get()
}

/// Sway calls this once, before it starts any thread or program.
pub fn start() {
    let number = |name| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let wanted = number(SCALE);
    POINTER_SIZE.set(number(POINTER).unwrap_or(USUAL_POINTER));
    // SAFETY: no other thread reads the environment yet.
    unsafe { std::env::remove_var(SCALE) };
    let client_of = next!(c"wl_resource_get_client" as ClientOf);
    if client_of.is_some() {
        CLIENT_OF.set(client_of);
        FACTOR.set(wanted.unwrap_or(1).clamp(1, LARGEST));
        POINTED.set(factor());
    }
}

/// wlroots starts another X server when all X11 programs have ended for a while. Nothing of the
/// server before exists then.
pub fn restarted() {
    SHOWN.set(None);
    POINTED.set(factor());
    PICTURES.with_borrow_mut(HashMap::clear);
    ENLARGED.with_borrow_mut(Vec::clear);
    SHOWING.with_borrow_mut(HashMap::clear);
    NAMED.with_borrow_mut(HashMap::clear);
    HALVES.with_borrow_mut(HashMap::clear);
    x11_edges::restarted();
}

pub fn serves(client: *const c_void) {
    SERVER.set(client);
}

pub fn round_up(length: i32, factor: i32) -> i32 {
    length.saturating_add(factor - 1).div_euclid(factor)
}

fn factor_of(surface: *mut c_void) -> i32 {
    if let Some(pointer) = SHOWN.get().filter(|pointer| pointer.surface == surface) {
        return pointer.factor;
    }
    let enlarged = ENLARGED.with_borrow(|all| all.contains(&surface));
    if enlarged { 1 } else { factor() }
}

unsafe fn scale(surface: *mut c_void) {
    if let Some((set, _)) = HANDLERS.get() {
        let factor = x11_edges::usable(surface, factor_of(surface));
        unsafe { set(SERVER.get(), surface, factor) };
        // Sway takes pointers of any size.
        if SHOWN.get().is_none_or(|pointer| pointer.surface != surface) {
            unsafe { x11_edges::fit(SERVER.get(), surface, factor) };
        }
    }
}

/// Joins what Wayland and X11 tell about the surface with this serial number.
fn join(serial: [u32; 2], half: Half) {
    let other = HALVES.with_borrow_mut(|halves| halves.remove(&serial));
    match (half, other) {
        (Half::Surface(surface), Some(Half::Window { window, enlarged }))
        | (Half::Window { window, enlarged }, Some(Half::Surface(surface))) => {
            SHOWING.with_borrow_mut(|all| all.insert(window, surface));
            if enlarged {
                ENLARGED.with_borrow_mut(|all| all.push(surface));
                // Its first picture may be there already.
                unsafe { renew(surface) };
            }
        }
        (half, _) => {
            HALVES.with_borrow_mut(|halves| halves.insert(serial, half));
        }
    }
}

/// Shows the picture that a surface has with the scale that it has now.
unsafe fn renew(surface: *mut c_void) {
    unsafe { scale(surface) };
    if let Some((_, commit)) = HANDLERS.get() {
        unsafe { commit(SERVER.get(), surface) };
    }
}

/// Does so for a window that keeps its size, and may not draw another picture.
pub fn stays(window: u32) {
    if let Some(surface) = SHOWING.with_borrow(|all| all.get(&window).copied()) {
        // SAFETY: a destroyed surface has left the list.
        unsafe { renew(surface) };
    }
}

/// X11 names the surface of a window, which Sway enlarges for a program that cannot.
pub fn window(serial: [u32; 2], window: u32, enlarged: bool) {
    join(serial, Half::Window { window, enlarged });
}

/// Changes that for a window which is shown already, from its next picture on.
pub fn enlarge(window: u32, enlarged: bool) {
    let Some(surface) = SHOWING.with_borrow(|all| all.get(&window).copied()) else {
        return;
    };
    ENLARGED.with_borrow_mut(|all| {
        all.retain(|other| *other != surface);
        if enlarged {
            all.push(surface);
        }
    });
}

/// Many X11 programs load a pointer of the logical size, or draw one for a screen without scale.
/// Such a small picture is shown as large as it is.
unsafe fn attach(surface: *mut c_void, picture: Option<[i32; 2]>) {
    x11_edges::attached(surface, picture);
    let Some((pointer, [width, height])) = SHOWN.get().zip(picture) else {
        return;
    };
    let small = 2 * width.max(height) < POINTER_SIZE.get() * (factor() + 1);
    let factor = if small { 1 } else { factor() };
    if pointer.surface != surface || pointer.factor == factor {
        return;
    }
    SHOWN.set(Some(Pointer { factor, ..pointer }));
    // The place that points was converted for the picture before.
    if let Some(set) = HANDLE_CURSOR.get() {
        let [x, y] = pointer.spot.map(|length| length.div_euclid(factor));
        unsafe { set(SERVER.get(), pointer.device, pointer.serial, surface, x, y) };
    }
}

unsafe fn request(class: &CStr, message: &Message) {
    type IdOf = unsafe extern "C" fn(*mut c_void) -> u32;
    let word = |index| unsafe { (*message.arguments.add(index)).word };
    let object = |index| unsafe { (*message.arguments.add(index)).object };
    let gone = match () {
        _ if class == c"wl_surface" => message.opcode == DESTROY,
        _ => class == c"wl_pointer" && message.opcode == RELEASE,
    };
    let uses = |shown: &Pointer| [shown.surface, shown.device].contains(&message.resource);
    if gone && SHOWN.get().as_ref().is_some_and(uses) {
        SHOWN.set(None);
    }
    let id_of = |object: *mut c_void| {
        next!(c"wl_resource_get_id" as IdOf).map_or(0, |id_of| unsafe { id_of(object) })
    };
    let note = |start| {
        let size = [start, start + 1].map(|index| word(index) as i32);
        PICTURES.with_borrow_mut(|all| all.insert(word(0), size));
    };
    if class == c"wl_surface" && message.opcode == COMMIT {
        // The X server may have set another scale for a pointer.
        unsafe { scale(message.resource) };
    } else if class == c"wl_surface" && message.opcode == DESTROY {
        ENLARGED.with_borrow_mut(|all| all.retain(|surface| *surface != message.resource));
        SHOWING.with_borrow_mut(|all| all.retain(|_, surface| *surface != message.resource));
        unsafe { x11_edges::destroyed(message.resource) };
    } else if class == c"wp_viewporter" && message.opcode == GET_VIEWPORT {
        unsafe { x11_edges::asked(word(0), object(1)) };
    } else if class == c"wp_viewport" {
        x11_edges::used(id_of(message.resource), message.opcode);
    } else if class == c"xwayland_shell_v1" && message.opcode == GET_SURFACE {
        NAMED.with_borrow_mut(|named| named.insert(word(0), object(1)));
    } else if class == c"wl_shm_pool" && message.opcode == CREATE_BUFFER {
        note(PICTURE_SIZE);
    } else if class == c"zwp_linux_buffer_params_v1" && message.opcode == CREATE_IMMEDIATELY {
        note(IMMEDIATE_SIZE);
    } else if class == c"wl_surface" && message.opcode == ATTACH {
        let id = Some(object(0))
            .filter(|picture| !picture.is_null())
            .map(id_of);
        let picture = id.and_then(|id| PICTURES.with_borrow(|all| all.get(&id).copied()));
        unsafe { attach(message.resource, picture) };
    } else if class == c"wl_pointer" && message.opcode == SET_CURSOR {
        let before = SHOWN.get().map(|pointer| pointer.factor);
        SHOWN.set(Some(Pointer {
            device: message.resource,
            serial: word(0),
            surface: object(1),
            spot: [2, 3].map(|index| word(index) as i32),
            factor: before.unwrap_or(factor()),
        }));
    } else if class == c"xwayland_surface_v1" && message.opcode == SET_SERIAL {
        let id = id_of(message.resource);
        if let Some(surface) = NAMED.with_borrow_mut(|named| named.remove(&id)) {
            join([word(0), word(1)], Half::Surface(surface));
        }
    }
}

/// Converts a message of the X server in place, before it is sent or handled.
pub unsafe fn convert(direction: c_int, message: &Message, class_of: ClassOf) {
    if FACTOR.get() == 1 {
        return;
    }
    let client = CLIENT_OF.get().map(|of| unsafe { of(message.resource) });
    if client.is_none_or(|client| client != SERVER.get()) {
        return;
    }
    let class = unsafe { class_of(message.resource) };
    if class.is_null() {
        return;
    }
    let class = unsafe { CStr::from_ptr(class) };
    let pointer = class == c"wl_pointer" || class == c"zwp_relative_pointer_v1";
    let shown = pointer && direction == REQUEST;
    if direction == REQUEST {
        unsafe { request(class, message) };
    } else if class == c"wl_pointer" && message.opcode == ENTER {
        POINTED.set(factor_of(unsafe { (*message.arguments.add(1)).object }));
    }
    let factor = match SHOWN.get() {
        Some(pointer) if shown => pointer.factor,
        _ if pointer => POINTED.get(),
        _ => factor(),
    };
    let known = LENGTHS.iter().find(|known| {
        known.direction == direction && known.opcode == message.opcode && known.interface == class
    });
    let Some(known) = known.filter(|known| known.end <= message.count as usize) else {
        return;
    };
    for index in known.first..known.end {
        // SAFETY: the library passes its own copy of the arguments, which it uses afterwards.
        let argument = unsafe { &mut *message.arguments.add(index).cast_mut() };
        let length = unsafe { argument.length };
        let length = match direction {
            EVENT => length.saturating_mul(factor),
            _ if index >= known.sizes => round_up(length, factor),
            _ => length.div_euclid(factor),
        };
        *argument = Argument { length };
    }
}

/// All surfaces have the same table of request handlers, in the order of the public protocol.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wl_resource_set_implementation(
    resource: *mut c_void,
    handlers: *const c_void,
    data: *mut c_void,
    destroy: *const c_void,
) {
    type Set = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *const c_void);
    if let Some(set) = next!(c"wl_resource_set_implementation" as Set) {
        unsafe { set(resource, handlers, data, destroy) };
    }
    if factor() == 1 || handlers.is_null() {
        return;
    }
    let class = next!(c"wl_resource_get_class" as ClassOf).map(|of| unsafe { of(resource) });
    let Some(class) = class.filter(|class| !class.is_null()) else {
        return;
    };
    let class = unsafe { CStr::from_ptr(class) };
    if class == c"wl_pointer" {
        // SAFETY: this is the handler of its first request.
        HANDLE_CURSOR.set(unsafe { *handlers.cast::<Option<SetCursor>>() });
    } else if class == c"wl_surface" {
        // SAFETY: wl_surface has had both handlers since its third version.
        let known = unsafe {
            let handlers = handlers.cast::<*const c_void>();
            let set = std::mem::transmute::<*const c_void, SetScale>(*handlers.add(HANDLE_SCALE));
            let commit = std::mem::transmute::<*const c_void, Commit>(*handlers.add(HANDLE_COMMIT));
            (set, commit)
        };
        HANDLERS.set(Some(known));
    } else if CLIENT_OF
        .get()
        .is_some_and(|of| unsafe { of(resource) } == SERVER.get())
    {
        unsafe { x11_edges::implemented(class, resource, handlers) };
    }
}

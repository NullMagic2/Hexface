//! Module: desktop.wayland.x11_windows
//! Purpose: Convert the places of X11 windows between Sway and its X server.
//! Created: 2026-12-22
//! Architecture: The X11 half of x11_scale.rs, between libxcb and the window manager part of
//! wlroots. A program that cannot draw larger keeps its own size in pixels, which Sway enlarges.
//! Such a program is known by its windows: the toolkits that follow the desktop's scale all give
//! theirs a counter for smooth resizing, others do not. A program with a built-in browser engine
//! follows the scale too, but may show it in plain windows. Menus of a program that is enlarged
//! are placed by their distance from its window. A window that fills the screen, or asks to, keeps
//! every pixel: a game counts the real ones, and takes another size for a refusal.
use super::{
    ATOMS, ATOMS_OF, NEXT, atoms, dlsym, monitor_places, report, x11_fullscreen, x11_scale,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::{c_char, c_uint, c_void},
};

/// X11 events.
const CREATED: u8 = 16;
const DESTROYED: u8 = 17;
const MAPPED: u8 = 19;
const MAP: u8 = 20;
const CONFIGURED: u8 = 22;
const CONFIGURE: u8 = 23;
const CLIENT_MESSAGE: u8 = 33;
/// Bytes where these events tell the window, its place, and whether it is a menu.
const WINDOW: usize = 8;
const MESSAGE_WINDOW: usize = 4;
const CREATED_PLACE: usize = 12;
const CREATED_MENU: usize = 22;
const PLACE: usize = 16;
/// Where a request tells which parts of the place it has, and the bits of a width and a height.
pub const PARTS: usize = 26;
pub const SIZES: u16 = 0b1100;
const MAPPED_MENU: usize = 12;
const CONFIGURED_MENU: usize = 26;
/// Bytes of a client message.
const MESSAGE_NAME: usize = 8;
const MESSAGE_DATA: usize = 12;
/// The pointer's place in a drag message, both halves in one word.
const DRAG_PLACE: usize = 20;
/// An event as X11 sends it, and as libxcb keeps it.
const EVENT_SIZE: usize = 32;
const KEPT_SIZE: usize = 36;
/// A window is configured with values in this order: left, top, width, height and three others.
const POSITIONS: u16 = 0b11;
const PLACES: u16 = 0b1111;
const MAX_VALUES: usize = 7;
/// The part of a window's number that tells the program.
const PROGRAM_SHIFT: u32 = 21;
/// Predefined X11 atoms.
const RESOURCE_MANAGER: u32 = 23;
const STRING: u32 = 31;
const NORMAL_HINTS: u32 = 40;
const NORMAL_DPI: i32 = 96;
/// Where the answer about a property tells its type, and where its value starts.
const PROPERTY_TYPE: usize = 8;
const PROPERTY_VALUE: usize = 32;
/// Programs give a window fewer states than this.
const MOST_NUMBERS: u32 = 64;
/// The Chromium engine as a library, which reads the density of the desktop by itself.
const ENGINE: &str = "/libcef.so";

/// Left, top, width and height.
type Place = [i32; 4];
type GetProperty = unsafe extern "C" fn(*mut c_void, u8, u32, u32, u32, u32, u32) -> c_uint;

/// WM_NORMAL_HINTS as libxcb-icccm reads it.
#[repr(C)]
pub struct SizeHints {
    flags: u32,
    place: Place,
    least: [i32; 2],
    most: [i32; 2],
    step: [i32; 2],
    aspects: [i32; 4],
    base: [i32; 2],
    gravity: u32,
}

/// Where the X server has a window.
#[derive(Clone, Copy)]
struct Window {
    place: Place,
    menu: bool,
}

thread_local! {
    /// The X11 connection of Sway's window manager part.
    static MANAGER: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    static WINDOWS: RefCell<HashMap<u32, Window>> = RefCell::default();
    /// Programs that cannot draw larger, with the window their menus belong to.
    static SMALL: RefCell<HashMap<u32, u32>> = RefCell::default();
    /// The windows of such programs that asked for the whole screen.
    static LARGE: RefCell<HashSet<u32>> = RefCell::default();
    /// The windows whose size hints are on their way, by the number of the request.
    static HINTS: RefCell<HashMap<u16, u32>> = RefCell::default();
    /// An event that waits behind one made here.
    static HELD: Cell<*mut u8> = const { Cell::new(std::ptr::null_mut()) };
}

unsafe extern "C" {
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn free(memory: *mut c_void);
}

fn converts(connection: *mut c_void) -> bool {
    x11_scale::factor() > 1 && connection == MANAGER.get()
}

fn program(window: u32) -> u32 {
    window >> PROGRAM_SHIFT
}

/// Pixels of this window for each logical one.
pub fn factor(window: u32) -> i32 {
    let owner = SMALL.with_borrow(|small| small.get(&program(window)).copied());
    let menu = || WINDOWS.with_borrow(|all| all.get(&window).is_some_and(|window| window.menu));
    let whole =
        |window| x11_fullscreen::is(window) || LARGE.with_borrow(|all| all.contains(&window));
    let small = owner.is_some_and(|owner| !whole(window) && !(whole(owner) && menu()));
    if small { 1 } else { x11_scale::factor() }
}

/// The logical size that these pixels have while the window is not fullscreen.
pub fn usual(window: u32, size: [i32; 2]) -> [i32; 2] {
    let small = SMALL.with_borrow(|small| small.contains_key(&program(window)));
    let factor = if small { 1 } else { x11_scale::factor() };
    size.map(|length| (length / factor).max(1))
}

/// Whether the program draws a title bar itself, which GTK and browsers mark. It may ask for the
/// whole screen just to be maximized.
pub unsafe fn draws_title(connection: *mut c_void, window: u32) -> bool {
    let Some([_, _, _, _, _, hidden, extents, ..]) = (unsafe { atoms(connection) }) else {
        return false;
    };
    let own_title = |name| unsafe { numbers(connection, window, name) }.is_some();
    [hidden, extents].into_iter().any(own_title)
}

/// The place that a window has, in pixels.
pub fn last(window: u32) -> Option<Place> {
    WINDOWS.with_borrow(|all| all.get(&window).map(|window| window.place))
}

/// The logical place of a window that already covers the screen, while that has another size.
pub fn covering(window: u32) -> Option<Place> {
    let known = WINDOWS.with_borrow(|all| all.get(&window).copied())?;
    let place = logical(window, known.place, false);
    monitor_places::covered(place).then_some(place)
}

/// The window became fullscreen, or is no longer. Returns how many pixels it has now for each
/// logical one, which its next picture shows.
pub fn rescaled(window: u32) -> i32 {
    let factor = factor(window);
    x11_scale::enlarge(window, factor == 1);
    factor
}

/// The program wants its window smaller than the screen again.
pub fn shrinks(window: u32) {
    LARGE.with_borrow_mut(|all| all.remove(&window));
}

/// A program that cannot draw larger asks for this place in pixels.
fn resizes(window: u32, place: Place) {
    if !SMALL.with_borrow(|small| small.contains_key(&program(window))) {
        return;
    }
    let changed = LARGE.with_borrow_mut(|all| match fills(place) {
        true => all.insert(window),
        false => all.remove(&window),
    });
    if changed {
        rescaled(window);
    }
}

fn logical(window: u32, place: Place, menu: bool) -> Place {
    let (screen, own) = (x11_scale::factor(), factor(window));
    let [left, top, width, height] = place;
    let owner = SMALL.with_borrow(|small| small.get(&program(window)).copied());
    let owner = owner.filter(|owner| menu && *owner != window);
    let owner = owner.and_then(|owner| WINDOWS.with_borrow(|all| all.get(&owner).copied()));
    let position = match owner {
        Some(Window {
            place: [x, y, ..], ..
        }) => [(left, x), (top, y)].map(|(own, owner)| owner.div_euclid(screen) + own - owner),
        None => [left, top].map(|length| length.div_euclid(screen)),
    };
    let size = [width, height].map(|length| (length / own).max(1));
    [position[0], position[1], size[0], size[1]]
}

unsafe fn word(event: *const u8, start: usize) -> u32 {
    unsafe { *event.add(start).cast() }
}

/// SAFETY: an event has a position with a sign and a size without one, of 16 bits each.
unsafe fn read(event: *const u8, start: usize) -> Place {
    unsafe {
        let [left, top] = *event.add(start).cast::<[i16; 2]>();
        let [width, height] = *event.add(start + 4).cast::<[u16; 2]>();
        [left.into(), top.into(), width.into(), height.into()]
    }
}

unsafe fn write(event: *mut u8, start: usize, [left, top, width, height]: Place) {
    unsafe {
        *event.add(start).cast() = [left as i16, top as i16];
        *event.add(start + 4).cast() = [width as u16, height as u16];
    }
}

/// The number that a window has in this property, or zero when it is not one.
unsafe fn property(connection: *mut c_void, window: u32, name: u32) -> Option<u32> {
    let numbers = unsafe { numbers(connection, window, name) }?;
    Some(<[u32; 1]>::try_from(numbers).map_or(0, |[number]| number))
}

/// The numbers that a window has in this property.
pub unsafe fn numbers(connection: *mut c_void, window: u32, name: u32) -> Option<Vec<u32>> {
    type Reply = unsafe extern "C" fn(*mut c_void, c_uint, *mut *mut c_void) -> *mut u8;
    let get = next!(c"xcb_get_property" as GetProperty);
    let reply = next!(c"xcb_get_property_reply" as Reply);
    let answer = unsafe {
        let cookie = get?(connection, 0, window, name, 0, 0, MOST_NUMBERS);
        reply?(connection, cookie, std::ptr::null_mut())
    };
    if answer.is_null() {
        return None;
    }
    // The type is zero without the property. The length of the value follows after the type.
    let numbers = unsafe {
        let [kind, _, length] = *answer.add(PROPERTY_TYPE).cast::<[u32; 3]>();
        let whole = length > 0 && *answer.add(1) == u32::BITS as u8;
        let values = answer.add(PROPERTY_VALUE).cast::<u32>();
        let values = whole.then(|| std::slice::from_raw_parts(values, length as usize).to_vec());
        (kind != 0).then_some(values.unwrap_or_default())
    };
    unsafe { free(answer.cast()) };
    numbers
}

/// Whether a program contains the browser engine.
fn has_engine(process: u32) -> bool {
    let files = std::fs::read_to_string(format!("/proc/{process}/maps"));
    files.is_ok_and(|files| files.lines().any(|file| file.contains(ENGINE)))
}

/// Whether a window with this place in pixels takes a whole monitor.
pub fn fills(place: Place) -> bool {
    monitor_places::covered(place.map(|length| length.div_euclid(x11_scale::factor())))
}

/// A window is about to be shown, so its marks are set now.
unsafe fn judge(connection: *mut c_void, window: u32) {
    let Some([.., process, _, counter, _]) = (unsafe { atoms(connection) }) else {
        return;
    };
    let known = WINDOWS.with_borrow(|all| all.get(&window).copied());
    let whole = known.is_some_and(|window| fills(window.place));
    let sharp = whole
        || unsafe { property(connection, window, counter) }.is_some()
        || unsafe { property(connection, window, process) }.is_some_and(has_engine);
    SMALL.with_borrow_mut(|small| match sharp {
        true => drop(small.remove(&program(window))),
        false => drop(small.insert(program(window), window)),
    });
}

/// Sway learnt the place of a window before its program was judged. This event corrects it.
unsafe fn correction(event: *const u8, window: u32) -> Option<*mut u8> {
    let known = WINDOWS.with_borrow(|all| all.get(&window).copied())?;
    let made = unsafe { calloc(1, KEPT_SIZE) }.cast::<u8>();
    if made.is_null() {
        return None;
    }
    // SAFETY: the memory holds a whole event. It has the number of the one that waits.
    unsafe {
        std::ptr::copy_nonoverlapping(event, made, 4);
        *made = CONFIGURED;
        *made.add(MESSAGE_WINDOW).cast() = window;
        *made.add(WINDOW).cast() = window;
        write(made, PLACE, logical(window, known.place, known.menu));
        *made.add(CONFIGURED_MENU) = known.menu.into();
    }
    Some(made)
}

/// The event that waits, if one does.
pub fn held(connection: *mut c_void) -> Option<*mut u8> {
    let held = converts(connection).then(|| HELD.replace(std::ptr::null_mut()));
    held.filter(|event| !event.is_null())
}

/// Converts an event from the X server, or returns one that Sway has to see before it.
pub unsafe fn received(connection: *mut c_void, event: *mut u8) -> *mut u8 {
    if !converts(connection) {
        return event;
    }
    let kind = unsafe { *event } & 0x7f;
    let window = unsafe { word(event, WINDOW) };
    match kind {
        CREATED | CONFIGURED | CONFIGURE => {
            let (start, menu) = match kind {
                CREATED => (CREATED_PLACE, unsafe { *event.add(CREATED_MENU) } != 0),
                CONFIGURED => (PLACE, unsafe { *event.add(CONFIGURED_MENU) } != 0),
                _ => (PLACE, false),
            };
            let place = unsafe { read(event, start) };
            if kind == CONFIGURE && unsafe { *event.add(PARTS).cast::<u16>() } & SIZES != 0 {
                resizes(window, place);
            }
            if kind != CONFIGURE {
                WINDOWS.with_borrow_mut(|all| all.insert(window, Window { place, menu }));
            }
            unsafe { write(event, start, logical(window, place, menu)) };
        }
        DESTROYED => {
            WINDOWS.with_borrow_mut(|all| all.remove(&window));
            SMALL.with_borrow_mut(|small| small.retain(|_, owner| *owner != window));
            shrinks(window);
        }
        MAP | MAPPED => {
            let menu = kind == MAPPED && unsafe { *event.add(MAPPED_MENU) } != 0;
            if kind == MAP {
                unsafe { judge(connection, window) };
            }
            if (menu || kind == MAP)
                && factor(window) == 1
                && let Some(made) = unsafe { correction(event, window) }
            {
                HELD.set(event);
                return made;
            }
        }
        CLIENT_MESSAGE => {
            let surface = unsafe { atoms(connection) }.map(|[.., serial]| serial);
            if surface == Some(unsafe { word(event, MESSAGE_NAME) }) {
                let serial = [0, 4].map(|half| unsafe { word(event, MESSAGE_DATA + half) });
                let window = unsafe { word(event, MESSAGE_WINDOW) };
                x11_scale::window(serial, window, factor(window) == 1);
            }
        }
        _ => (),
    }
    event
}

/// Only the window manager part of wlroots does this, once for each X server.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_composite_redirect_subwindows(
    connection: *mut c_void,
    root: u32,
    update: u8,
) -> c_uint {
    type Redirect = unsafe extern "C" fn(*mut c_void, u32, u8) -> c_uint;
    // Each server numbers its atoms anew, and its connection may be where the one before was.
    ATOMS_OF.with_borrow_mut(|known| known.remove(&(connection as usize)));
    if x11_scale::factor() > 1 {
        MANAGER.set(connection);
        x11_scale::restarted();
        WINDOWS.with_borrow_mut(HashMap::clear);
        SMALL.with_borrow_mut(HashMap::clear);
        LARGE.with_borrow_mut(HashSet::clear);
        unsafe { announce(connection, root) };
    }
    next!(c"xcb_composite_redirect_subwindows" as Redirect)
        .map_or(0, |redirect| unsafe { redirect(connection, root, update) })
}

/// The first program may read its settings before the desktop has published them all.
unsafe fn announce(connection: *mut c_void, root: u32) {
    type Change =
        unsafe extern "C" fn(*mut c_void, u8, u32, u32, u32, u8, u32, *const c_void) -> c_uint;
    let factor = x11_scale::factor();
    let text = format!("Xft.dpi:\t{}\n", NORMAL_DPI * factor);
    if let Some(change) = next!(c"xcb_change_property" as Change) {
        let (size, bytes) = (text.len() as u32, text.as_ptr().cast());
        unsafe {
            change(
                connection,
                0,
                root,
                RESOURCE_MANAGER,
                STRING,
                8,
                size,
                bytes,
            )
        };
    }
    let [display, pointer] =
        ["DISPLAY", "XCURSOR_SIZE"].map(|name| std::env::var(name).unwrap_or_default());
    report(&["x11", &display, &factor.to_string(), &pointer]);
}

type Configure = unsafe extern "C" fn(*mut c_void, u32, u16, *const u32) -> c_uint;

unsafe fn configure(
    next: Option<Configure>,
    connection: *mut c_void,
    window: u32,
    mask: u16,
    values: *const u32,
) -> c_uint {
    let Some(next) = next else {
        return 0;
    };
    let count = mask.count_ones() as usize;
    if !converts(connection) || count > MAX_VALUES {
        return unsafe { next(connection, window, mask, values) };
    }
    let mut converted = [0; MAX_VALUES];
    // SAFETY: there is one value for each bit of the mask, from the lowest.
    converted[..count].copy_from_slice(unsafe { std::slice::from_raw_parts(values, count) });
    let positions = (mask & POSITIONS).count_ones() as usize;
    let places = (mask & PLACES).count_ones() as usize;
    for (index, value) in converted[..places].iter_mut().enumerate() {
        let factor = if index < positions {
            x11_scale::factor()
        } else {
            factor(window)
        };
        *value = (*value as i32).saturating_mul(factor) as u32;
    }
    unsafe { next(connection, window, mask, converted.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_configure_window(
    connection: *mut c_void,
    window: u32,
    mask: u16,
    values: *const u32,
) -> c_uint {
    let next = next!(c"xcb_configure_window" as Configure);
    unsafe { configure(next, connection, window, mask, values) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_configure_window_checked(
    connection: *mut c_void,
    window: u32,
    mask: u16,
    values: *const u32,
) -> c_uint {
    let next = next!(c"xcb_configure_window_checked" as Configure);
    unsafe { configure(next, connection, window, mask, values) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_send_event(
    connection: *mut c_void,
    propagate: u8,
    receiver: u32,
    mask: u32,
    event: *const c_char,
) -> c_uint {
    type Send = unsafe extern "C" fn(*mut c_void, u8, u32, u32, *const c_char) -> c_uint;
    let Some(send) = next!(c"xcb_send_event" as Send) else {
        return 0;
    };
    if !converts(connection) {
        return unsafe { send(connection, propagate, receiver, mask, event) };
    }
    #[repr(align(4))]
    struct Copy([u8; EVENT_SIZE]);
    // SAFETY: every X11 event has this size.
    let mut copy = Copy(unsafe { *event.cast() });
    let start = copy.0.as_mut_ptr();
    let screen = x11_scale::factor();
    match copy.0[0] {
        CONFIGURED => unsafe {
            let own = factor(word(start, WINDOW));
            let [left, top, width, height] = read(start, PLACE);
            let place = [left * screen, top * screen, width * own, height * own];
            write(start, PLACE, place);
        },
        CLIENT_MESSAGE => unsafe {
            let position = atoms(connection).map(|names| names[ATOMS.len() - 3]);
            if position == Some(word(start, MESSAGE_NAME)) {
                let place = word(start, DRAG_PLACE);
                let [left, top] = [place >> 16, place & 0xffff].map(|half| half * screen as u32);
                *start.add(DRAG_PLACE).cast() = left << 16 | top & 0xffff;
            }
        },
        _ => (),
    }
    unsafe { send(connection, propagate, receiver, mask, start.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_get_property(
    connection: *mut c_void,
    delete: u8,
    window: u32,
    property: u32,
    kind: u32,
    offset: u32,
    length: u32,
) -> c_uint {
    let Some(get) = next!(c"xcb_get_property" as GetProperty) else {
        return 0;
    };
    let request = unsafe { get(connection, delete, window, property, kind, offset, length) };
    if property == NORMAL_HINTS && converts(connection) {
        HINTS.with_borrow_mut(|hints| hints.insert(request as u16, window));
    }
    request
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_icccm_get_wm_size_hints_from_reply(
    hints: *mut SizeHints,
    reply: *mut c_void,
) -> u8 {
    type Read = unsafe extern "C" fn(*mut SizeHints, *mut c_void) -> u8;
    let found = next!(c"xcb_icccm_get_wm_size_hints_from_reply" as Read)
        .map_or(0, |read| unsafe { read(hints, reply) });
    // SAFETY: the number of the request follows after two bytes of each answer.
    let request = unsafe { *reply.cast::<u16>().add(1) };
    let window = HINTS.with_borrow_mut(|hints| hints.remove(&request));
    if let Some(window) = window.filter(|_| found != 0) {
        let factor = factor(window);
        let down = |length: i32| length.div_euclid(factor);
        // SAFETY: the call above filled them in.
        let hints = unsafe { &mut *hints };
        hints.place = hints.place.map(down);
        hints.least = hints
            .least
            .map(|length| x11_scale::round_up(length, factor));
        hints.most = hints.most.map(down);
        hints.step = hints.step.map(|length| x11_scale::round_up(length, factor));
        hints.base = hints.base.map(down);
    }
    found
}

//! Module: desktop.wayland.window_hook
//! Purpose: Let applications minimize, maximize, restore and drag their windows under Sway.
//! Created: 2026-12-22
//! Architecture: Loaded into Sway only, which offers none of this to applications and drops
//! their requests. Each request goes to wayland_windows.rs, which moves the window with Sway's
//! own commands and names the state the window gets. That state is added when Sway sends the
//! new size, so it never reaches a window that is not ready. A drag is recognised by what Sway
//! does when it starts one, whoever draws the title bar. Only public functions of
//! libwayland-server, wlroots and libxcb are used.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    os::{fd::AsRawFd, unix::net::UnixDatagram},
};

const SOCKET: &str = "HEXFACE_WINDOW_SOCKET";
/// Added to that path for the socket on which Sway's side hears about states.
const STATES: &str = ".state";
const PRELOAD: &str = "HEXFACE_KEEP_PRELOAD";
/// xdg_toplevel requests.
const DESTROY: c_int = 0;
const SET_TITLE: c_int = 2;
const SET_APP_ID: c_int = 3;
const MOVE: c_int = 5;
const SET_MAXIMIZED: c_int = 9;
const UNSET_MAXIMIZED: c_int = 10;
const UNSET_FULLSCREEN: c_int = 12;
const SET_MINIMIZED: c_int = 13;
/// The wl_pointer events for a pointer that comes into a window and for its buttons.
const ENTER: c_int = 0;
const BUTTON: c_int = 3;
/// Where the button event tells whether it is down.
const BUTTON_STATE: usize = 3;
/// The pointer image of Sway while it moves a window.
const MOVING: &CStr = c"grab";
/// WLR_XDG_TOPLEVEL_WM_CAPABILITIES_MAXIMIZE and _MINIMIZE.
const OFFERS: u32 = 1 << 1 | 1 << 3;
/// The protocols by which a compositor offers to draw title bars. Programs of GTK, which draw
/// better ones by themselves, know only the second.
const TITLE_BARS: &CStr = c"zxdg_decoration_manager_v1";
const OLD_TITLE_BARS: &CStr = c"org_kde_kwin_server_decoration_manager";
/// Alt in the state of a keyboard, WLR_MODIFIER_ALT.
const ALT: u32 = 1 << 3;
/// Announced when switching between windows begins.
const SWITCH: &str = "switch";
/// Announced with the title bar of a window.
const PICTURE: &str = "picture";
/// Announced before a window leaves the fullscreen state.
const RELEASE: &str = "release";
/// WL_EVENT_READABLE.
const READABLE: u32 = 1;
/// KEY_UNKNOWN, which has no meaning in any layout.
const UNUSED_KEY: u32 = 240;
const REQUEST: c_int = 0;
const EVENT: c_int = 1;
const MAX_STATE: usize = 16 * 1024;
const CLIENT_MESSAGE: u8 = 33;
const ICONIC_STATE: u32 = 3;
/// Names of the X11 messages and states read here.
const ATOMS: [&CStr; 11] = [
    c"WM_CHANGE_STATE",
    c"_NET_WM_STATE",
    c"_NET_WM_STATE_MAXIMIZED_VERT",
    c"_NET_WM_STATE_MAXIMIZED_HORZ",
    c"_NET_WM_STATE_FULLSCREEN",
    c"_GTK_HIDE_TITLEBAR_WHEN_MAXIMIZED",
    c"_GTK_FRAME_EXTENTS",
    c"_NET_WM_PID",
    c"XdndPosition",
    c"_NET_WM_SYNC_REQUEST_COUNTER",
    c"WL_SURFACE_SERIAL",
];
const NEXT: *mut c_void = -1isize as *mut c_void;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn free(memory: *mut c_void);
}

macro_rules! next {
    ($name:literal as $kind:ty) => {{
        let found = unsafe { dlsym(NEXT, $name.as_ptr()) };
        // SAFETY: the symbol has the C signature named by the caller.
        (!found.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, $kind>(found) })
    }};
}

mod desktop_keys;
mod frames;
mod monitor_places;
mod set_aside;
mod x11_edges;
mod x11_fullscreen;
mod x11_scale;
mod x11_windows;

use frames::Owner;

#[repr(C)]
struct Message {
    resource: *mut c_void,
    opcode: c_int,
    message: *const c_void,
    count: c_int,
    arguments: *const Argument,
}

#[repr(C)]
union Argument {
    text: *const c_char,
    length: i32,
    word: u32,
    object: *mut c_void,
}

#[repr(C)]
struct ClientMessage {
    kind: u8,
    format: u8,
    sequence: u16,
    window: u32,
    name: u32,
    data: [u32; 5],
}

type Logger = unsafe extern "C" fn(*mut c_void, c_int, *const Message);
type ClassOf = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type Filter = unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void) -> bool;

#[derive(Default)]
struct Window {
    client: c_int,
    title: String,
    application: String,
    /// The application asked to be maximized before its window existed.
    early: bool,
}

/// The state one window takes with its next size.
struct State {
    window: Vec<String>,
    maximized: bool,
}

/// The public start of wlr_cursor.
#[repr(C)]
struct Cursor {
    _state: *mut c_void,
    x: f64,
    y: f64,
}

/// wlr_keyboard_modifiers.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Modifiers {
    depressed: u32,
    _latched_locked_group: [u32; 3],
}

thread_local! {
    /// The toplevels by their address, to tell the windows of one client apart.
    static WINDOWS: RefCell<HashMap<usize, Window>> = RefCell::default();
    static ATOMS_OF: RefCell<HashMap<usize, [u32; ATOMS.len()]>> = RefCell::default();
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static INPUT: RefCell<Option<UnixDatagram>> = const { RefCell::new(None) };
    /// What Sway itself hides from some applications.
    static FILTER: Cell<Option<Filter>> = const { Cell::new(None) };
    static ALT_DOWN: Cell<bool> = const { Cell::new(false) };
    /// A switch between windows began and the focused one does not know yet.
    static SWITCHING: Cell<bool> = const { Cell::new(false) };
    static CURSOR: Cell<*const Cursor> = const { Cell::new(std::ptr::null()) };
    /// Sway shows the image it uses while it moves a window.
    static GRABBING: Cell<bool> = const { Cell::new(false) };
    /// Whether a program was told of a press without its release.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
    /// Where the pointer was last reported while Sway moves a window.
    static DRAG: Cell<Option<[i32; 2]>> = const { Cell::new(None) };
}

fn report(fields: &[&str]) {
    let Some(path) = std::env::var_os(SOCKET) else {
        return;
    };
    let Ok(socket) = UnixDatagram::unbound() else {
        return;
    };
    // The compositor must never wait for the desktop.
    if socket.set_nonblocking(true).is_ok() {
        let _ = socket.send_to(fields.join("\0").as_bytes(), path);
    }
}

fn pointer() -> Option<[i32; 2]> {
    let cursor = CURSOR.get();
    // SAFETY: Sway keeps its one cursor until it ends.
    (!cursor.is_null()).then(|| unsafe { [(*cursor).x.floor() as i32, (*cursor).y.floor() as i32] })
}

/// Tells the desktop where the pointer is in a drag that starts, goes on or ends.
fn drag(stage: &str, [x, y]: [i32; 2]) {
    report(&[stage, &x.to_string(), &y.to_string()]);
}

/// Sway takes the pointer away from all windows right after it shows the moving image.
fn grabbed() {
    if GRABBING.get()
        && DRAG.get().is_none()
        && !frames::pressed()
        && let Some(place) = pointer()
    {
        DRAG.set(Some(place));
        drag("hold", place);
    }
}

fn dragged() {
    let cursor = CURSOR.get();
    if !cursor.is_null() {
        // SAFETY: Sway keeps its one cursor until it ends.
        frames::pointed(unsafe { [(*cursor).x, (*cursor).y] });
    }
    if let (Some(last), Some(place)) = (DRAG.get(), pointer())
        && last != place
    {
        DRAG.set(Some(place));
        drag("drag", place);
    }
}

/// The pointer has another image or is back in a window, so the button is up.
fn released() {
    frames::released();
    if let Some(last) = DRAG.take() {
        drag("drop", pointer().unwrap_or(last));
    }
}

/// Sway is about to show another pointer image.
fn shows(cursor: *const c_void, moving: bool) {
    CURSOR.set(cursor.cast());
    GRABBING.set(moving);
    if !moving {
        released();
    }
}

fn tell(request: &str, window: &[String]) {
    let window = window.iter().map(String::as_str);
    let fields: Vec<&str> = [request].into_iter().chain(window).collect();
    report(&fields);
}

unsafe fn client_pid(resource: *mut c_void) -> c_int {
    type ClientOf = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type Credentials = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_uint, *mut c_uint);
    let (Some(client_of), Some(credentials)) = (
        next!(c"wl_resource_get_client" as ClientOf),
        next!(c"wl_client_get_credentials" as Credentials),
    ) else {
        return 0;
    };
    let (mut pid, mut user, mut group) = (0, 0, 0);
    unsafe { credentials(client_of(resource), &mut pid, &mut user, &mut group) };
    pid
}

fn listen() {
    let Some(mut path) = std::env::var_os(SOCKET) else {
        return;
    };
    path.push(STATES);
    let Ok(socket) = UnixDatagram::bind(path) else {
        return;
    };
    if socket.set_nonblocking(true).is_ok() {
        INPUT.set(Some(socket));
    }
}

/// Hears what the desktop announced since the last time.
fn hear() {
    INPUT.with_borrow(|input| {
        let mut bytes = [0; MAX_STATE];
        while let Some(Ok(length)) = input.as_ref().map(|input| input.recv(&mut bytes)) {
            let text = String::from_utf8_lossy(&bytes[..length]);
            let mut fields = text.split('\0').map(str::to_owned);
            let first = fields.next().unwrap_or_default();
            if first == SWITCH {
                SWITCHING.set(true);
                continue;
            }
            let window: Vec<_> = fields.collect();
            if first == PICTURE {
                frames::drawn(&window);
                continue;
            }
            if first == RELEASE {
                set_aside::named(&window).map(set_aside::release);
                continue;
            }
            let maximized = first == "maximized";
            STATE.set(Some(State { window, maximized }));
        }
    });
}

/// Takes the state announced for this window, if its next size brings one.
fn announced(window: &[&str]) -> Option<bool> {
    hear();
    STATE.with_borrow_mut(|state| {
        let found = state.as_ref().is_some_and(|state| state.window == window);
        found
            .then(|| state.take())
            .flatten()
            .map(|state| state.maximized)
    })
}

unsafe extern "C" fn observe(class_of: *mut c_void, direction: c_int, message: *const Message) {
    let message = unsafe { &*message };
    let class_of = unsafe { std::mem::transmute::<*mut c_void, ClassOf>(class_of) };
    unsafe { x11_scale::convert(direction, message, class_of) };
    let entered = match (direction, message.opcode) {
        (EVENT, ENTER | BUTTON) => true,
        (REQUEST, DESTROY | SET_TITLE | SET_APP_ID | desktop_keys::LOCK) => false,
        (REQUEST, MOVE | SET_MAXIMIZED | UNSET_MAXIMIZED) => false,
        (REQUEST, UNSET_FULLSCREEN | SET_MINIMIZED) => false,
        _ => return,
    };
    let class = unsafe { class_of(message.resource) };
    if class.is_null() {
        return;
    }
    let class = unsafe { CStr::from_ptr(class) };
    if direction == REQUEST {
        unsafe { desktop_keys::requested(message, class) };
    }
    if entered && class == c"wl_pointer" {
        let pressed =
            message.opcode == BUTTON && unsafe { (*message.arguments.add(BUTTON_STATE)).word } != 0;
        PRESSED.set(pressed);
        if message.opcode == ENTER {
            released();
        }
    } else if !entered && class == c"xdg_toplevel" && message.opcode != desktop_keys::LOCK {
        // A window sets its parent with that opcode.
        unsafe { requested(message) };
    }
}

unsafe fn requested(message: &Message) {
    type FromResource = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    let Some(from_resource) = next!(c"wlr_xdg_toplevel_from_resource" as FromResource) else {
        return;
    };
    let key = unsafe { from_resource(message.resource) } as usize;
    if key == 0 {
        return;
    }
    let client = unsafe { client_pid(message.resource) };
    let text = || unsafe {
        let text = (*message.arguments).text;
        let text = (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy());
        text.unwrap_or_default().replace('\0', "")
    };
    WINDOWS.with_borrow_mut(|windows| {
        let window = windows.entry(key).or_default();
        // An application that ended without a word leaves its entry to another one.
        if window.client != client {
            *window = Window {
                client,
                ..Window::default()
            };
        }
        let client = client.to_string();
        let name = |window: &Window| {
            let fields = ["wayland", &client, &window.application, &window.title];
            fields.map(str::to_owned)
        };
        match message.opcode {
            DESTROY => drop(windows.remove(&key)),
            SET_TITLE => window.title = text(),
            SET_APP_ID => window.application = text(),
            SET_MINIMIZED => tell("minimize", &name(window)),
            // Sway ignores this once the button is up, as after a tap: it was a click.
            MOVE if !PRESSED.get() => tell("click", &name(window)),
            MOVE | UNSET_FULLSCREEN => (),
            opcode => {
                window.early = opcode == SET_MAXIMIZED;
                let request = if window.early { "maximize" } else { "restore" };
                tell(request, &name(window));
            }
        }
    });
    match message.opcode {
        SET_TITLE | SET_APP_ID => frames::renamed(key),
        UNSET_FULLSCREEN => set_aside::asked(Owner::Wayland(key)),
        DESTROY => set_aside::forget(Owner::Wayland(key)),
        _ => (),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wl_display_create() -> *mut c_void {
    type Create = unsafe extern "C" fn() -> *mut c_void;
    type AddLogger = unsafe extern "C" fn(*mut c_void, Logger, *mut c_void) -> *mut c_void;
    let Some(create) = next!(c"wl_display_create" as Create) else {
        return std::ptr::null_mut();
    };
    // Programs that Sway starts keep the preloads this login had, without this one.
    // SAFETY: Sway creates its display before it starts any thread.
    unsafe {
        match std::env::var_os(PRELOAD).filter(|v| !v.is_empty()) {
            Some(value) => std::env::set_var("LD_PRELOAD", value),
            None => std::env::remove_var("LD_PRELOAD"),
        }
        std::env::remove_var(PRELOAD);
    }
    x11_scale::start();
    let display = unsafe { create() };
    if let (false, Some(add), Some(class_of)) = (
        display.is_null(),
        next!(c"wl_display_add_protocol_logger" as AddLogger),
        next!(c"wl_resource_get_class" as ClassOf),
    ) {
        unsafe { add(display, observe, class_of as *mut c_void) };
        desktop_keys::start(display);
    }
    listen();
    unsafe { watch(display) };
    display
}

/// Hears announcements as they come, not only before the next change of a window.
unsafe fn watch(display: *mut c_void) {
    type LoopOf = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type Heard = unsafe extern "C" fn(c_int, u32, *mut c_void) -> c_int;
    type Add = unsafe extern "C" fn(*mut c_void, c_int, u32, Heard, *mut c_void) -> *mut c_void;
    unsafe extern "C" fn heard(_socket: c_int, _events: u32, _data: *mut c_void) -> c_int {
        hear();
        0
    }
    let socket = INPUT.with_borrow(|input| input.as_ref().map(AsRawFd::as_raw_fd));
    if let (false, Some(socket), Some(loop_of), Some(add)) = (
        display.is_null(),
        socket,
        next!(c"wl_display_get_event_loop" as LoopOf),
        next!(c"wl_event_loop_add_fd" as Add),
    ) {
        unsafe {
            add(
                loop_of(display),
                socket,
                READABLE,
                heard,
                std::ptr::null_mut(),
            )
        };
    }
}

type SetMaximized = unsafe extern "C" fn(*mut c_void, bool) -> u32;

/// Applications hide or disable the buttons that the compositor does not offer. Sway calls this
/// for a new window, which is also when an early request for the state can be granted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xdg_toplevel_set_wm_capabilities(
    toplevel: *mut c_void,
    capabilities: u32,
) -> u32 {
    type Set = unsafe extern "C" fn(*mut c_void, u32) -> u32;
    set_aside::forget(Owner::Wayland(toplevel as usize));
    let early = WINDOWS.with_borrow(|all| all.get(&(toplevel as usize)).is_some_and(|w| w.early));
    if early && let Some(set) = next!(c"wlr_xdg_toplevel_set_maximized" as SetMaximized) {
        unsafe { set(toplevel, true) };
    }
    next!(c"wlr_xdg_toplevel_set_wm_capabilities" as Set)
        .map_or(0, |set| unsafe { set(toplevel, capabilities | OFFERS) })
}

/// Decides which offers of Sway a program sees. Those of Hexface draw their title bars themselves.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wl_display_set_global_filter(
    display: *mut c_void,
    filter: Option<Filter>,
    data: *mut c_void,
) {
    type Set = unsafe extern "C" fn(*mut c_void, Option<Filter>, *mut c_void);
    FILTER.set(filter);
    if let Some(set) = next!(c"wl_display_set_global_filter" as Set) {
        unsafe { set(display, Some(offered), data) };
    }
}

unsafe extern "C" fn offered(
    client: *const c_void,
    global: *const c_void,
    data: *mut c_void,
) -> bool {
    type InterfaceOf = unsafe extern "C" fn(*const c_void) -> *const *const c_char;
    // SAFETY: the name is the first field of the public wl_interface structure.
    let name = next!(c"wl_global_get_interface" as InterfaceOf)
        .map(|interface_of| unsafe { CStr::from_ptr(*interface_of(global)) });
    let hidden =
        name == Some(OLD_TITLE_BARS) || name == Some(TITLE_BARS) && unsafe { ours(client) };
    let shown = !hidden
        && FILTER
            .get()
            .is_none_or(|filter| unsafe { filter(client, global, data) });
    if shown && name == Some(x11_scale::SERVER_ONLY) {
        x11_scale::serves(client);
    }
    shown
}

/// Whether a program is one of Hexface's: from the package, or from the copy that this login runs.
unsafe fn ours(client: *const c_void) -> bool {
    type Credentials = unsafe extern "C" fn(*const c_void, *mut c_int, *mut u32, *mut u32);
    let (mut process, mut user, mut group) = (0, 0, 0);
    if let Some(credentials) = next!(c"wl_client_get_credentials" as Credentials) {
        unsafe { credentials(client, &mut process, &mut user, &mut group) };
    }
    std::fs::read_link(format!("/proc/{process}/exe"))
        .is_ok_and(|program| program.with_file_name("hextk-desktop-session").exists())
}

/// How the desktop finds this toplevel, once it has told something about itself.
fn name_of(toplevel: usize) -> Option<[String; 4]> {
    WINDOWS.with_borrow(|windows| {
        let window = windows.get(&toplevel)?;
        let client = window.client.to_string();
        let fields = ["wayland", &client, &window.application, &window.title];
        Some(fields.map(str::to_owned))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xdg_toplevel_set_size(
    toplevel: *mut c_void,
    width: i32,
    height: i32,
) -> u32 {
    type Set = unsafe extern "C" fn(*mut c_void, i32, i32) -> u32;
    let state = WINDOWS.with_borrow(|windows| {
        let window = windows.get(&(toplevel as usize))?;
        let client = window.client.to_string();
        announced(&["wayland", &client, &window.application, &window.title])
    });
    if let Some(state) = state
        && let Some(set) = next!(c"wlr_xdg_toplevel_set_maximized" as SetMaximized)
    {
        unsafe { set(toplevel, state) };
    }
    let owner = Owner::Wayland(toplevel as usize);
    let [.., width, height] = set_aside::place(owner, toplevel, [0, 0, width, height]);
    next!(c"wlr_xdg_toplevel_set_size" as Set)
        .map_or(0, |set| unsafe { set(toplevel, width, height) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xwayland_surface_configure(
    surface: *mut c_void,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) {
    type Configure = unsafe extern "C" fn(*mut c_void, i16, i16, u16, u16);
    type Set = unsafe extern "C" fn(*mut c_void, bool, bool);
    // SAFETY: the window's number is the first field of this public structure.
    let window = unsafe { *surface.cast::<u32>() };
    let place = [x.into(), y.into(), width.into(), height.into()];
    let place = set_aside::place(Owner::X11(window), surface, place);
    x11_fullscreen::placed(window, place);
    let state = announced(&["x11", &window.to_string()]);
    x11_fullscreen::arranged(window, place, state);
    if let Some(state) = state
        && let Some(set) = next!(c"wlr_xwayland_surface_set_maximized" as Set)
    {
        unsafe { set(surface, state, state) };
    }
    if let Some(configure) = next!(c"wlr_xwayland_surface_configure" as Configure) {
        let [x, y, width, height] = place;
        unsafe { configure(surface, x as i16, y as i16, width as u16, height as u16) };
    }
}

/// Applications open their menu for an Alt that goes down and up alone, and Sway keeps the Tab
/// of a switch to itself. An unused key in between tells them that Alt had another purpose.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_seat_keyboard_notify_key(
    seat: *mut c_void,
    time: u32,
    key: u32,
    state: u32,
) {
    type Notify = unsafe extern "C" fn(*mut c_void, u32, u32, u32);
    let Some(notify) = next!(c"wlr_seat_keyboard_notify_key" as Notify) else {
        return;
    };
    let [released, pressed] = [0, 1];
    if state == released {
        hear();
        if SWITCHING.take() {
            for state in [pressed, released] {
                unsafe { notify(seat, time, UNUSED_KEY, state) };
            }
        }
    }
    unsafe { notify(seat, time, key, state) };
}

/// Tells the desktop when Alt goes down or up, which ends switching between windows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_seat_keyboard_notify_modifiers(
    seat: *mut c_void,
    modifiers: *const Modifiers,
) {
    type Notify = unsafe extern "C" fn(*mut c_void, *const Modifiers);
    if let Some(notify) = next!(c"wlr_seat_keyboard_notify_modifiers" as Notify) {
        unsafe { notify(seat, modifiers) };
    }
    unsafe { desktop_keys::modified(modifiers) };
    unsafe { hold(modifiers) };
}

/// An input method that takes the keyboard gets its state instead of the windows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_input_method_keyboard_grab_v2_send_modifiers(
    grab: *mut c_void,
    modifiers: *const Modifiers,
) {
    type Send = unsafe extern "C" fn(*mut c_void, *const Modifiers);
    if let Some(send) = next!(c"wlr_input_method_keyboard_grab_v2_send_modifiers" as Send) {
        unsafe { send(grab, modifiers) };
    }
    unsafe { hold(modifiers) };
}

unsafe fn hold(modifiers: *const Modifiers) {
    // SAFETY: wlroots passes the state of the keyboard, or null for none.
    let down = unsafe { modifiers.as_ref() }.is_some_and(|state| state.depressed & ALT != 0);
    if ALT_DOWN.replace(down) != down {
        report(&["alt", if down { "down" } else { "up" }]);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_cursor_move(
    cursor: *mut c_void,
    device: *mut c_void,
    right: f64,
    down: f64,
) {
    type Move = unsafe extern "C" fn(*mut c_void, *mut c_void, f64, f64);
    if let Some(shift) = next!(c"wlr_cursor_move" as Move) {
        unsafe { shift(cursor, device, right, down) };
    }
    dragged();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_cursor_set_xcursor(
    cursor: *mut c_void,
    manager: *mut c_void,
    name: *const c_char,
) {
    type Set = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char);
    if let Some(set) = next!(c"wlr_cursor_set_xcursor" as Set) {
        unsafe { set(cursor, manager, name) };
    }
    let moving = !name.is_null() && unsafe { CStr::from_ptr(name) } == MOVING;
    shows(cursor, moving);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_cursor_set_surface(
    cursor: *mut c_void,
    surface: *mut c_void,
    left: i32,
    top: i32,
) {
    type Set = unsafe extern "C" fn(*mut c_void, *mut c_void, i32, i32);
    if let Some(set) = next!(c"wlr_cursor_set_surface" as Set) {
        unsafe { set(cursor, surface, left, top) };
    }
    shows(cursor, false);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_seat_pointer_notify_clear_focus(seat: *mut c_void) {
    type Clear = unsafe extern "C" fn(*mut c_void);
    if let Some(clear) = next!(c"wlr_seat_pointer_notify_clear_focus" as Clear) {
        unsafe { clear(seat) };
    }
    grabbed();
}

/// X11 applications ask with messages that the window manager part of wlroots reads here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xcb_poll_for_event(connection: *mut c_void) -> *mut ClientMessageEvent {
    type Poll = unsafe extern "C" fn(*mut c_void) -> *mut ClientMessageEvent;
    let Some(poll) = next!(c"xcb_poll_for_event" as Poll) else {
        return std::ptr::null_mut();
    };
    if let Some(event) = x11_windows::held(connection) {
        return event.cast();
    }
    let mut event = unsafe { poll(connection) };
    if !event.is_null() {
        unsafe { x11_fullscreen::received(connection, event.cast()) };
        event = unsafe { x11_windows::received(connection, event.cast()) }.cast();
    }
    if !event.is_null() && unsafe { *event.cast::<u8>() } & 0x7f == CLIENT_MESSAGE {
        // SAFETY: a client message fills the whole 32 byte event.
        let message = unsafe { &*event.cast::<ClientMessage>() };
        if message.format == 32
            && let Some(atoms) = unsafe { atoms(connection) }
        {
            asked(message, atoms);
        }
    }
    event
}

fn asked(message: &ClientMessage, [change, state, tall, wide, whole, ..]: [u32; ATOMS.len()]) {
    let window = message.window.to_string();
    let [first, second, third, ..] = message.data;
    if message.name == state && first != 1 && [second, third].contains(&whole) {
        set_aside::asked(Owner::X11(message.window));
    }
    if message.name == change && first == ICONIC_STATE {
        report(&["minimize", "x11", &window]);
    } else if message.name == state && [second, third].iter().any(|s| [tall, wide].contains(s)) {
        let request = match first {
            0 => "restore",
            1 => "maximize",
            _ => "toggle",
        };
        if first <= 1 {
            x11_fullscreen::maximized(message.window, first == 1);
        }
        report(&[request, "x11", &window]);
    }
}

#[repr(C)]
pub struct ClientMessageEvent {
    _event: [u8; 32],
}

unsafe fn atoms(connection: *mut c_void) -> Option<[u32; ATOMS.len()]> {
    type Intern = unsafe extern "C" fn(*mut c_void, u8, u16, *const c_char) -> c_uint;
    type Reply = unsafe extern "C" fn(*mut c_void, c_uint, *mut *mut c_void) -> *mut u32;
    let key = connection as usize;
    if let Some(atoms) = ATOMS_OF.with_borrow(|known| known.get(&key).copied()) {
        return Some(atoms);
    }
    let intern = next!(c"xcb_intern_atom" as Intern)?;
    let reply = next!(c"xcb_intern_atom_reply" as Reply)?;
    let mut atoms = [0; ATOMS.len()];
    for (name, atom) in ATOMS.iter().zip(&mut atoms) {
        let answer = unsafe {
            let cookie = intern(connection, 0, name.count_bytes() as u16, name.as_ptr());
            reply(connection, cookie, std::ptr::null_mut())
        };
        if answer.is_null() {
            return None;
        }
        // response type, sequence and length take the first eight bytes.
        *atom = unsafe { *answer.add(2) };
        unsafe { free(answer.cast()) };
    }
    ATOMS_OF.with_borrow_mut(|known| known.insert(key, atoms));
    Some(atoms)
}

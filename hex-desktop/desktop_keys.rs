//! Module: desktop.wayland.window_hook.desktop_keys
//! Purpose: Give the desktop the keyboard while no window has it.
//! Created: 2026-12-23
//! Architecture: Part of the library loaded into Sway, where the desktop gets keys only after a
//! click. When the last window closes or is minimized, nobody has the keyboard. This is noticed
//! once Sway is done, so a change between windows does not count.
//! A locked session never gives its keys to the desktop.
use super::{Message, Modifiers, NEXT, dlsym};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_int, c_void},
    ptr::null_mut,
};

/// The request get_layer_surface of zwlr_layer_shell_v1 and where it has the surface and layer.
const GET_LAYER_SURFACE: c_int = 0;
const SURFACE: usize = 1;
const LAYER: usize = 3;
/// Surfaces of this layer lie below all windows.
const BACKGROUND: u32 = 0;
/// The request lock of ext_session_lock_manager_v1.
pub const LOCK: c_int = 1;
/// The request unlock_and_destroy of ext_session_lock_v1.
const UNLOCK: c_int = 2;

thread_local! {
    /// The desktop's surfaces, one for each monitor. The last one had the keyboard last.
    static DESKTOPS: RefCell<Vec<*mut c_void>> = const { RefCell::new(Vec::new()) };
    static DISPLAY: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    /// The resources of all surfaces whose end is awaited.
    static FOLLOWED: RefCell<Vec<*mut c_void>> = const { RefCell::new(Vec::new()) };
    static SEAT: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    /// The resource of the surface that has the keyboard, or null.
    static HOLDER: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    static LOCKED: Cell<bool> = const { Cell::new(false) };
    static MODIFIERS: Cell<Option<Modifiers>> = const { Cell::new(None) };
}

/// A wl_listener for the end of a resource.
#[repr(C)]
struct Listener {
    link: [*mut c_void; 2],
    notify: unsafe extern "C" fn(*mut Listener, *mut c_void),
}

type Enter = unsafe extern "C" fn(*mut c_void, *mut c_void, *const u32, usize, *const Modifiers);

pub fn start(display: *mut c_void) {
    DISPLAY.set(display);
}

/// Learns the desktop's surfaces and when the session is locked. Sway hears of a request after
/// this, and does not know that the desktop may have the keyboard.
pub unsafe fn requested(message: &Message, class: &CStr) {
    if class == c"ext_session_lock_manager_v1" && message.opcode == LOCK {
        LOCKED.set(true);
        if !SEAT.get().is_null() {
            unsafe { wlr_seat_keyboard_notify_clear_focus(SEAT.get()) };
        }
    } else if class == c"ext_session_lock_v1" && message.opcode == UNLOCK {
        LOCKED.set(false);
    } else if class == c"zwlr_layer_shell_v1" && message.opcode == GET_LAYER_SURFACE {
        // SAFETY: the request has the arguments of its protocol.
        let (surface, layer) = unsafe {
            (
                (*message.arguments.add(SURFACE)).object,
                (*message.arguments.add(LAYER)).word,
            )
        };
        if layer == BACKGROUND && !surface.is_null() {
            unsafe { follow(surface) };
            DESKTOPS.with_borrow_mut(|all| all.insert(0, surface));
        }
    }
}

/// Forgets a surface when its resource is gone. If it had the keyboard, nobody has it then.
unsafe fn follow(surface: *mut c_void) {
    type Add = unsafe extern "C" fn(*mut c_void, *mut Listener);
    unsafe extern "C" fn gone(listener: *mut Listener, resource: *mut c_void) {
        // The list that has the listener ends too, so nobody uses it again.
        // SAFETY: the listener is the box made below, which is told once.
        drop(unsafe { Box::from_raw(listener) });
        for list in [&FOLLOWED, &DESKTOPS] {
            list.with_borrow_mut(|all| all.retain(|surface| *surface != resource));
        }
        if HOLDER.get() == resource {
            released();
        }
    }
    if FOLLOWED.with_borrow(|all| all.contains(&surface)) {
        return;
    }
    if let Some(add) = next!(c"wl_resource_add_destroy_listener" as Add) {
        let listener = Box::new(Listener {
            link: [null_mut(); 2],
            notify: gone,
        });
        unsafe { add(surface, Box::into_raw(listener)) };
        FOLLOWED.with_borrow_mut(|all| all.push(surface));
    }
}

/// Looks for a new holder of the keyboard once Sway is done.
fn released() {
    type LoopOf = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type Add = unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void),
        *mut c_void,
    ) -> *mut c_void;
    HOLDER.set(null_mut());
    if let (false, Some(loop_of), Some(add)) = (
        DISPLAY.get().is_null(),
        next!(c"wl_display_get_event_loop" as LoopOf),
        next!(c"wl_event_loop_add_idle" as Add),
    ) {
        unsafe { add(loop_of(DISPLAY.get()), settled, null_mut()) };
    }
}

fn surface_of(resource: *mut c_void) -> *mut c_void {
    type FromResource = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    next!(c"wlr_surface_from_resource" as FromResource)
        .map_or(null_mut(), |from| unsafe { from(resource) })
}

/// Keeps the state of the keyboard, which a surface gets together with it.
pub unsafe fn modified(modifiers: *const Modifiers) {
    // SAFETY: wlroots passes the state of the keyboard, or null for none.
    MODIFIERS.set(unsafe { modifiers.as_ref() }.copied());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_seat_keyboard_notify_enter(
    seat: *mut c_void,
    surface: *mut c_void,
    keys: *const u32,
    count: usize,
    modifiers: *const Modifiers,
) {
    SEAT.set(seat);
    // SAFETY: the resource is the first field of a wlr_surface.
    let resource = unsafe { *surface.cast::<*mut c_void>() };
    if !resource.is_null() {
        unsafe { follow(resource) };
        DESKTOPS.with_borrow_mut(|all| all.sort_by_key(|desktop| *desktop == resource));
    }
    HOLDER.set(resource);
    if let Some(enter) = next!(c"wlr_seat_keyboard_notify_enter" as Enter) {
        unsafe { enter(seat, surface, keys, count, modifiers) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_seat_keyboard_notify_clear_focus(seat: *mut c_void) {
    type Clear = unsafe extern "C" fn(*mut c_void);
    if let Some(clear) = next!(c"wlr_seat_keyboard_notify_clear_focus" as Clear) {
        unsafe { clear(seat) };
    }
    released();
}

/// Sway is done, and may have given the keyboard to another window.
unsafe extern "C" fn settled(_data: *mut c_void) {
    let desktop = DESKTOPS.with_borrow(|all| all.last().copied());
    let free = HOLDER.get().is_null() && !LOCKED.get() && !SEAT.get().is_null();
    let Some(desktop) = desktop.filter(|_| free) else {
        return;
    };
    let surface = surface_of(desktop);
    let modifiers = MODIFIERS.get();
    let modifiers = modifiers.as_ref().map_or(std::ptr::null(), |state| state);
    if let Some(enter) = next!(c"wlr_seat_keyboard_notify_enter" as Enter) {
        HOLDER.set(desktop);
        unsafe { enter(SEAT.get(), surface, std::ptr::null(), 0, modifiers) };
    }
}

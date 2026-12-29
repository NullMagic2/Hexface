//! Module: desktop.wayland.x11_fullscreen
//! Purpose: Keep fullscreen X11 windows whole under Sway.
//! Created: 2026-12-22
//! Architecture: Part of window_hook.rs, between libxcb and the window manager part of wlroots.
//! Sway moves and shrinks a fullscreen window that asks for a size, so such a request is given
//! the size the window has. A game may also just cover the screen without asking for the state,
//! even one that it marked as maximized; wayland_windows.rs hears about sizes, and decides. It
//! also hears of windows that open maximized, which Sway forgets. x11_windows.rs lets fullscreen
//! windows keep every pixel.
use super::{
    NEXT, announced, atoms, dlsym, frames, report, set_aside, wlr_xwayland_surface_configure,
    x11_scale, x11_windows,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::{c_uint, c_void},
};
use x11_windows::{PARTS, SIZES};

/// X11 events, and the bytes where the request for a place tells it.
const DESTROYED: u8 = 17;
const MAP: u8 = 20;
const CONFIGURE: u8 = 23;
const WINDOW: usize = 8;
const PLACE: usize = 16;
const SIZE: usize = 20;

/// A fullscreen window with its last place in pixels.
struct Whole {
    surface: *mut c_void,
    place: Option<[i32; 4]>,
    /// No longer fullscreen, but without another size so far.
    leaving: bool,
}

thread_local! {
    static WHOLE: RefCell<HashMap<u32, Whole>> = RefCell::default();
    /// Maximized windows, with their places in pixels.
    static MAXIMIZED: RefCell<HashMap<u32, [i32; 4]>> = RefCell::default();
    /// Windows that open maximized, and that wayland_windows.rs did not place yet.
    static OPENING: RefCell<HashSet<u32>> = RefCell::default();
}

/// Whether this window has the size and the pixels of a fullscreen one.
pub fn is(window: u32) -> bool {
    WHOLE.with_borrow(|all| all.contains_key(&window))
}

/// A window that left the state gets its next size, and with it the pixels it had before.
fn leave(window: u32) {
    let left = WHOLE.with_borrow_mut(|all| {
        let leaving = all.get(&window).is_some_and(|whole| whole.leaving);
        leaving.then(|| all.remove(&window)).is_some()
    });
    if left {
        x11_windows::rescaled(window);
    }
}

/// Notes the logical place that Sway is about to give a window.
pub fn placed(window: u32, place: [i32; 4]) {
    leave(window);
    let factor = x11_windows::factor(window);
    WHOLE.with_borrow_mut(|all| {
        if let Some(whole) = all.get_mut(&window) {
            whole.place = Some(place.map(|length| length * factor));
        }
    });
}

/// Notes the logical place of a window that wayland_windows.rs maximized or restored with it.
pub fn arranged(window: u32, place: [i32; 4], state: Option<bool>) {
    let place = place.map(|length| length * x11_windows::factor(window));
    if state.is_some() {
        OPENING.with_borrow_mut(|all| all.remove(&window));
    }
    MAXIMIZED.with_borrow_mut(|all| {
        let known = all.get(&window) == Some(&place);
        match state.unwrap_or(known) {
            true => all.insert(window, place),
            false => all.remove(&window),
        }
    });
}

/// Answers a request at once. The window gets that size when it is no longer fullscreen, but its
/// program may wait for the answer.
pub fn maximized(window: u32, state: bool) {
    type Set = unsafe extern "C" fn(*mut c_void, bool, bool);
    let surface = WHOLE.with_borrow(|all| {
        let whole = all.get(&window).filter(|whole| !whole.leaving);
        whole.map(|whole| whole.surface)
    });
    if let Some(surface) = surface
        && let Some(set) = next!(c"wlr_xwayland_surface_set_maximized" as Set)
    {
        // SAFETY: a destroyed window has left the list.
        unsafe { set(surface, state, state) };
    }
}

/// Tells of a window that already has the maximized state when it is about to be shown.
unsafe fn opens(connection: *mut c_void, window: u32) {
    let Some([_, state, tall, wide, ..]) = (unsafe { atoms(connection) }) else {
        return;
    };
    let states = unsafe { x11_windows::numbers(connection, window, state) }.unwrap_or_default();
    if [tall, wide].iter().all(|state| states.contains(state)) {
        OPENING.with_borrow_mut(|all| all.insert(window));
        report(&["maximize", "x11", &window.to_string()]);
    }
}

/// Looks at an event before Sway does, in the pixels of the X server.
///
/// SAFETY: `event` is a whole X11 event of this connection.
pub unsafe fn received(connection: *mut c_void, event: *mut u8) {
    let kind = unsafe { *event } & 0x7f;
    let window = unsafe { *event.add(WINDOW).cast::<u32>() };
    if kind == MAP {
        unsafe { opens(connection, window) };
    }
    if kind == DESTROYED {
        WHOLE.with_borrow_mut(|all| all.remove(&window));
        MAXIMIZED.with_borrow_mut(|all| all.remove(&window));
        OPENING.with_borrow_mut(|all| all.remove(&window));
        set_aside::forget(frames::Owner::X11(window));
        // Another program may get the same number, but not the state meant for this window.
        announced(&["x11", &window.to_string()]);
    }
    if kind != CONFIGURE || unsafe { *event.add(PARTS).cast::<u16>() } & SIZES == 0 {
        return;
    }
    leave(window);
    let id = window.to_string();
    let size = unsafe { *event.add(SIZE).cast::<[u16; 2]>() }.map(i32::from);
    let [left, top] = unsafe { *event.add(PLACE).cast::<[i16; 2]>() }.map(i32::from);
    let place = WHOLE.with_borrow(|all| all.get(&window).map(|whole| whole.place));
    let Some(place) = place else {
        let whole = x11_windows::fills([left, top, size[0], size[1]]);
        let titled = whole && unsafe { x11_windows::draws_title(connection, window) };
        let maximized = MAXIMIZED.with_borrow(|all| all.get(&window).copied());
        // Sway would prefer the size of this request to the one that the window is about to get.
        let opening = OPENING.with_borrow(|all| all.contains(&window));
        let known = maximized.or_else(|| x11_windows::last(window).filter(|_| opening));
        if let Some(place) = known.filter(|_| titled) {
            return unsafe { answer(event, place) };
        }
        let covers = whole && !titled;
        let owner = frames::Owner::X11(window);
        match covers {
            true => set_aside::hold(owner),
            false => set_aside::let_go(owner),
        }
        return report(&[if covers { "covers" } else { "sized" }, "x11", &id]);
    };
    let Some(place) = place else {
        return;
    };
    let [.., width, height] = place;
    if size[0] < width || size[1] < height {
        x11_windows::shrinks(window);
        let [width, height] = x11_windows::usual(window, size).map(|length| length.to_string());
        report(&["shrink", &id, &width, &height]);
    }
    unsafe { answer(event, place) };
}

/// Lets the window ask for the place that it has.
///
/// SAFETY: the request holds two signed and two unsigned numbers of 16 bits.
unsafe fn answer(event: *mut u8, [left, top, width, height]: [i32; 4]) {
    unsafe {
        *event.add(PLACE).cast() = [left as i16, top as i16];
        *event.add(SIZE).cast() = [width as u16, height as u16];
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_xwayland_surface_set_fullscreen(
    surface: *mut c_void,
    fullscreen: bool,
) -> c_uint {
    type Set = unsafe extern "C" fn(*mut c_void, bool) -> c_uint;
    // SAFETY: the window's number is the first field of this public structure.
    let window = unsafe { *surface.cast::<u32>() };
    let owner = frames::Owner::X11(window);
    let told = match fullscreen {
        true => set_aside::enters(owner, surface),
        false => set_aside::leaves(owner),
    };
    if !told {
        return 0;
    }
    let factor = x11_windows::factor(window);
    let before = x11_windows::covering(window).filter(|_| fullscreen);
    WHOLE.with_borrow_mut(|all| match fullscreen {
        true => {
            let whole = all.entry(window).or_insert(Whole {
                surface,
                place: None,
                leaving: false,
            });
            whole.leaving = false;
        }
        false => {
            if let Some(whole) = all.get_mut(&window) {
                whole.leaving = true;
            }
        }
    });
    frames::covers(owner, fullscreen);
    let changed = x11_windows::rescaled(window) != factor;
    let place = before.filter(|_| changed);
    if before.is_some() {
        x11_scale::stays(window);
    }
    let answer = next!(c"wlr_xwayland_surface_set_fullscreen" as Set)
        .map_or(0, |set| unsafe { set(surface, fullscreen) });
    if let Some([left, top, width, height]) = place {
        // Sway tells a window only of another logical size, not of other pixels.
        let [left, top] = [left as i16, top as i16];
        let [width, height] = [width as u16, height as u16];
        unsafe { wlr_xwayland_surface_configure(surface, left, top, width, height) };
    }
    answer
}

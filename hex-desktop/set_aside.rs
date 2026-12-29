//! Module: desktop.wayland.set_aside
//! Purpose: Keep fullscreen programs whole while another window is in front of them.
//! Created: 2026-12-23
//! Architecture: Part of window_hook.rs. Sway ends the fullscreen state of a window as soon as
//! another one gets the keyboard, and of one that is minimized. Games then change their size, and
//! come back wrong. So a program is told only when it asked for that itself or when
//! wayland_windows.rs says so, which also gives the state back once the window is used again.
//! Until then the program keeps its size, and the place Sway has for it waits here.
use super::{
    frames::{Owner, wlr_xdg_toplevel_set_fullscreen},
    hear, monitor_places, name_of, report, wlr_xdg_toplevel_set_size,
    wlr_xwayland_surface_configure,
    x11_fullscreen::wlr_xwayland_surface_set_fullscreen,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::c_void,
    time::{Duration, Instant},
};

/// Left, top, width and height as Sway counts them.
type Place = [i32; 4];

/// How long wayland_windows.rs may take to give a window the state.
const DECIDING: Duration = Duration::from_secs(2);

/// An X11 window that asked for a whole monitor, and does not have the state yet.
struct Held {
    until: Instant,
    /// The window and the last place that Sway had for it.
    next: Option<(*mut c_void, Place)>,
}

/// A program that has the fullscreen state, whatever Sway thinks.
struct Whole {
    surface: *mut c_void,
    /// The place it has with that state.
    place: Option<Place>,
    /// Sway ended the state, and the program does not know.
    aside: bool,
    /// The place it gets when it leaves the state.
    next: Option<Place>,
}

thread_local! {
    static WHOLE: RefCell<HashMap<Owner, Whole>> = RefCell::default();
    static HELD: RefCell<HashMap<Owner, Held>> = RefCell::default();
    /// Windows that may really leave the state.
    static LEAVING: RefCell<HashSet<Owner>> = RefCell::default();
}

/// The window asked for a whole monitor. Sway may still give it a size that it chose before.
pub fn hold(window: Owner) {
    let until = Instant::now() + DECIDING;
    HELD.with_borrow_mut(|all| all.insert(window, Held { until, next: None }));
}

/// The window asked for another size instead.
pub fn let_go(window: Owner) {
    HELD.with_borrow_mut(|all| all.remove(&window));
}

/// The place of a window that waits for the state.
fn held(window: Owner, surface: *mut c_void, place: Place) -> Place {
    HELD.with_borrow_mut(|all| {
        let Some(held) = all.get_mut(&window) else {
            return place;
        };
        if held.until < Instant::now() {
            all.remove(&window);
            return place;
        }
        held.next = Some((surface, place));
        monitor_places::below(place).unwrap_or(place)
    })
}

/// The window got the state from Sway. Returns whether the program has to be told.
pub fn enters(window: Owner, surface: *mut c_void) -> bool {
    let_go(window);
    LEAVING.with_borrow_mut(|all| all.remove(&window));
    WHOLE.with_borrow_mut(|all| {
        if let Some(whole) = all.get_mut(&window) {
            whole.next = None;
            return !std::mem::take(&mut whole.aside);
        }
        let whole = Whole {
            surface,
            place: None,
            aside: false,
            next: None,
        };
        all.insert(window, whole);
        true
    })
}

/// Sway ends the state. Returns whether the program has to be told.
pub fn leaves(window: Owner) -> bool {
    hear();
    if LEAVING.with_borrow_mut(|all| all.remove(&window)) {
        WHOLE.with_borrow_mut(|all| all.remove(&window));
        return true;
    }
    let kept = WHOLE.with_borrow_mut(|all| {
        let whole = all.get_mut(&window)?;
        Some(!std::mem::replace(&mut whole.aside, true))
    });
    if kept == Some(true) {
        tell("aside", window);
    }
    kept.is_none()
}

/// The place for a window to which Sway gives this one. A size from before the state may still
/// come after it, and a game gives up when it gets that.
pub fn place(window: Owner, surface: *mut c_void, place: Place) -> Place {
    let place = held(window, surface, place);
    WHOLE.with_borrow_mut(|all| {
        let Some(whole) = all.get_mut(&window) else {
            return place;
        };
        if whole.aside {
            whole.next = Some(place);
        } else {
            let late = matches!(window, Owner::X11(_)) && !monitor_places::covered(place);
            whole.place = monitor_places::below(place)
                .filter(|_| late)
                .or(Some(place));
        }
        whole.place.unwrap_or(place)
    })
}

/// The program itself asks to leave the state, perhaps after Sway has ended it.
pub fn asked(window: Owner) {
    if let Some(true) = release(window) {
        tell("left", window);
    }
}

/// Lets a window leave the state. Returns whether Sway had ended it before, if it has the state.
pub fn release(window: Owner) -> Option<bool> {
    let held = HELD.with_borrow_mut(|all| all.remove(&window));
    if let Some((surface, place)) = held.and_then(|held| held.next) {
        // SAFETY: a destroyed window has left the list.
        unsafe { configure(surface, place) };
    }
    let (surface, aside, next) = WHOLE.with_borrow(|all| {
        let whole = all.get(&window)?;
        Some((whole.surface, whole.aside, whole.next))
    })?;
    LEAVING.with_borrow_mut(|all| all.insert(window));
    if !aside {
        return Some(false);
    }
    // SAFETY: a destroyed window has left the list.
    unsafe {
        match window {
            Owner::X11(_) => {
                wlr_xwayland_surface_set_fullscreen(surface, false);
                if let Some(place) = next {
                    configure(surface, place);
                }
            }
            Owner::Wayland(_) => {
                wlr_xdg_toplevel_set_fullscreen(surface, false);
                if let Some([.., width, height]) = next {
                    wlr_xdg_toplevel_set_size(surface, width, height);
                }
            }
        }
    }
    Some(true)
}

unsafe fn configure(surface: *mut c_void, [left, top, width, height]: Place) {
    let [left, top] = [left as i16, top as i16];
    let [width, height] = [width as u16, height as u16];
    unsafe { wlr_xwayland_surface_configure(surface, left, top, width, height) };
}

/// The window is gone, or another one begins with the same number.
pub fn forget(window: Owner) {
    let_go(window);
    WHOLE.with_borrow_mut(|all| all.remove(&window));
    LEAVING.with_borrow_mut(|all| all.remove(&window));
}

/// The window that wayland_windows.rs calls so.
pub fn named(name: &[String]) -> Option<Owner> {
    let known = |window: &Owner| fields(*window).is_some_and(|fields| fields == name);
    WHOLE
        .with_borrow(|all| all.keys().copied().find(known))
        .or_else(|| HELD.with_borrow(|all| all.keys().copied().find(known)))
}

fn fields(window: Owner) -> Option<Vec<String>> {
    match window {
        Owner::X11(id) => Some(vec!["x11".into(), id.to_string()]),
        Owner::Wayland(toplevel) => name_of(toplevel).map(Vec::from),
    }
}

fn tell(request: &str, window: Owner) {
    let Some(name) = fields(window) else {
        return;
    };
    let name = name.iter().map(String::as_str);
    report(&[request].into_iter().chain(name).collect::<Vec<_>>());
}

//! Module: desktop.wayland.x11_edges
//! Purpose: Cut the last row and column that make a picture of an X11 program odd in size.
//! Created: 2026-12-22
//! Architecture: A part of x11_scale.rs. Sway takes only pictures whose size its scale divides
//! and ends the whole X server otherwise, but X11 menus have any size. A viewport shows the
//! part that divides, so the rest stays sharp. It is made here for the X server, which does not
//! learn of it and may still ask for its own, which then replaces this one.
use super::{NEXT, dlsym};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, c_int, c_void},
};

/// The protocol's name for a picture's part, the maker of these, and places of their handlers.
const VIEWPORT: &CStr = c"wp_viewport";
const MAKER: &CStr = c"wp_viewporter";
const MAKE: usize = 1;
const SET_SOURCE: usize = 1;
const DESTROY: c_int = 0;
/// One pixel in the numbers of Wayland that have fractions.
const PIXEL: i32 = 256;
/// Stands for a whole picture.
const WHOLE: [i32; 4] = [-PIXEL; 4];
/// The number for which the library chooses a free one.
const ANY_ID: u32 = 0;

type Make = unsafe extern "C" fn(*const c_void, *mut c_void, u32, *mut c_void);
type SetSource = unsafe extern "C" fn(*const c_void, *mut c_void, i32, i32, i32, i32);
type Destroy = unsafe extern "C" fn(*mut c_void);

struct Picture {
    size: [i32; 2],
    /// The viewport made here, and the part it shows.
    viewport: Option<*mut c_void>,
    part: [i32; 4],
}

thread_local! {
    static MAKERS: Cell<Option<(*mut c_void, Make)>> = const { Cell::new(None) };
    static SOURCE: Cell<Option<SetSource>> = const { Cell::new(None) };
    /// The viewport that wlroots made last.
    static MADE: Cell<Option<*mut c_void>> = const { Cell::new(None) };
    static SHOWN: RefCell<HashMap<*mut c_void, Picture>> = RefCell::default();
    /// Surfaces with a viewport of the X server, by the number of that.
    static TAKEN: RefCell<HashMap<u32, *mut c_void>> = RefCell::default();
}

/// Another X server has none of the surfaces before.
pub fn restarted() {
    SHOWN.with_borrow_mut(HashMap::clear);
    TAKEN.with_borrow_mut(HashMap::clear);
}

/// Learns the handlers of wlroots, whose tables follow the order of the public protocol.
pub unsafe fn implemented(class: &CStr, resource: *mut c_void, handlers: *const c_void) {
    let handlers = handlers.cast::<*const c_void>();
    unsafe {
        if class == MAKER {
            let make = std::mem::transmute::<*const c_void, Make>(*handlers.add(MAKE));
            MAKERS.set(Some((resource, make)));
        } else if class == VIEWPORT {
            let set = std::mem::transmute::<*const c_void, SetSource>(*handlers.add(SET_SOURCE));
            SOURCE.set(Some(set));
            MADE.set(Some(resource));
        }
    }
}

pub fn attached(surface: *mut c_void, size: Option<[i32; 2]>) {
    let size = size.unwrap_or_default();
    SHOWN.with_borrow_mut(|shown| {
        let new = || Picture {
            size,
            viewport: None,
            part: WHOLE,
        };
        shown.entry(surface).or_insert_with(new).size = size;
    });
}

/// Ends the viewport made here for this surface.
unsafe fn release(surface: *mut c_void) {
    let viewport = SHOWN.with_borrow_mut(|shown| {
        let picture = shown.get_mut(&surface)?;
        picture.part = WHOLE;
        picture.viewport.take()
    });
    let destroy = next!(c"wl_resource_destroy" as Destroy);
    if let (Some(viewport), Some(destroy)) = (viewport, destroy) {
        unsafe { destroy(viewport) };
    }
}

pub unsafe fn destroyed(surface: *mut c_void) {
    unsafe { release(surface) };
    SHOWN.with_borrow_mut(|shown| shown.remove(&surface));
    TAKEN.with_borrow_mut(|taken| taken.retain(|_, known| *known != surface));
}

/// The X server asks for a viewport of its own, and a surface can have only one.
pub unsafe fn asked(viewport: u32, surface: *mut c_void) {
    unsafe { release(surface) };
    TAKEN.with_borrow_mut(|taken| taken.insert(viewport, surface));
}

/// The X server makes a request on its viewport.
pub fn used(viewport: u32, opcode: c_int) {
    if opcode == DESTROY {
        TAKEN.with_borrow_mut(|taken| taken.remove(&viewport));
    }
}

/// The scale for a surface, which is none for a picture smaller than one logical pixel.
pub fn usable(surface: *mut c_void, factor: i32) -> i32 {
    let size = SHOWN.with_borrow(|shown| shown.get(&surface).map(|picture| picture.size));
    let small = size.is_some_and(|size| size.iter().any(|length| *length < factor));
    if small { 1 } else { factor }
}

/// Shows the part of a surface's picture that the factor divides.
pub unsafe fn fit(client: *const c_void, surface: *mut c_void, factor: i32) {
    if TAKEN.with_borrow(|taken| taken.values().any(|known| *known == surface)) {
        return;
    }
    let known = SHOWN.with_borrow(|shown| {
        let picture = shown.get(&surface)?;
        Some((picture.size, picture.viewport, picture.part))
    });
    let Some((size, viewport, before)) = known else {
        return;
    };
    let odd = size.iter().any(|length| length % factor != 0);
    let [width, height] = size.map(|length| length / factor * PIXEL);
    let part = match odd {
        true => [0, 0, width, height],
        false => WHOLE,
    };
    if part == before {
        return;
    }
    let viewport = viewport.or_else(|| {
        let (maker, make) = MAKERS.get()?;
        MADE.set(None);
        unsafe { make(client, maker, ANY_ID, surface) };
        MADE.get()
    });
    let (Some(viewport), Some(set)) = (viewport, SOURCE.get()) else {
        return;
    };
    let [left, top, width, height] = part;
    unsafe { set(client, viewport, left, top, width, height) };
    SHOWN.with_borrow_mut(|shown| {
        if let Some(picture) = shown.get_mut(&surface) {
            (picture.viewport, picture.part) = (Some(viewport), part);
        }
    });
}

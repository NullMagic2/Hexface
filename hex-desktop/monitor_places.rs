//! Module: desktop.wayland.monitor_places
//! Purpose: Tell the parts of window_hook.rs where the monitors are.
//! Created: 2026-12-23
//! Architecture: Asks the layout of wlroots, which Sway creates once. Places are logical ones.
use super::{NEXT, dlsym};
use std::{cell::Cell, ffi::c_void};

/// Left, top, width and height.
type Place = [i32; 4];

thread_local! {
    static LAYOUT: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlr_output_layout_create(display: *mut c_void) -> *mut c_void {
    type Create = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    let layout = next!(c"wlr_output_layout_create" as Create)
        .map_or(std::ptr::null_mut(), |create| unsafe { create(display) });
    LAYOUT.set(layout);
    layout
}

/// The monitor under the middle of a window, or the one in the middle of all.
pub fn below([left, top, width, height]: Place) -> Option<Place> {
    type At = unsafe extern "C" fn(*mut c_void, f64, f64) -> *mut c_void;
    type Center = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type BoxOf = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut Place);
    let layout = Some(LAYOUT.get()).filter(|layout| !layout.is_null())?;
    let middle = |start: i32, length: i32| f64::from(start) + f64::from(length) / 2.;
    let mut place = [0; 4];
    // SAFETY: Sway keeps its layout until it ends.
    unsafe {
        let mut output = next!(c"wlr_output_layout_output_at" as At)?(
            layout,
            middle(left, width),
            middle(top, height),
        );
        if output.is_null() {
            output = next!(c"wlr_output_layout_get_center_output" as Center)?(layout);
        }
        if output.is_null() {
            return None;
        }
        next!(c"wlr_output_layout_get_box" as BoxOf)?(layout, output, &mut place);
    }
    Some(place)
}

/// Whether a window takes a whole monitor.
pub fn covered(place: Place) -> bool {
    below(place).is_some_and(|[.., width, height]| place[2] >= width && place[3] >= height)
}

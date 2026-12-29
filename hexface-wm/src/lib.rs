//! Hexface X11 window policy and event handling on the streamlined system toolkit.
pub use hextk::{PixelRect, ScaleFactor, geometry, scaling};
pub mod desktop_snap;
pub use hextk::toolkit_init;
mod manager;
#[path = "../../apps/hexface/src/window_placement.rs"]
pub mod window_placement;
#[path = "../../apps/hexface/src/wm_session.rs"]
pub mod wm_session;
pub mod workarea;
pub use manager::{Switch, SwitchWindows, key_modifiers, run, run_managed, run_on, run_with_services};
pub mod title_bar;

/// Logical pixels, before per-output scaling.
pub use hexface_display::pointer::DEFAULT_CURSOR_SIZE;

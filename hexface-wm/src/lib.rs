//! Hexface X11 window policy and event handling on the streamlined system toolkit.
pub use hextk::{PixelRect, ScaleFactor, geometry, scaling};
pub mod desktop_snap;
mod manager;
pub mod workarea;
pub use manager::run;
mod title;

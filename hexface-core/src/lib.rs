//! Shared facilities for Hexface. Loading the library never opens a display or bus.
// This workspace owns the Xfconf protocol. Only transport comes from HexTk.
use hextk::desktop_bus;
#[path = "../../src/xfconf.rs"]
mod xfconf;

pub mod config;
pub mod local_time;
pub mod utils;

pub mod services;
#[cfg(feature = "desktop-ui")]
pub mod shortcuts;
#[cfg(feature = "desktop-ui")]
pub mod ui;

//! Shared facilities for Hexface. Loading the library never opens a display or bus.
// This workspace owns the Xfconf protocol. Only transport comes from HexTk.
use hextk::desktop_bus;
#[path = "../../src/xfconf.rs"]
mod xfconf;

pub mod config;
pub mod local_time;
pub mod utils;

pub mod services;

/// Standard org.freedesktop.DBus names, paths, interfaces, and RequestName flags.
pub mod dbus {
    pub const SERVICE: &str = "org.freedesktop.DBus";
    pub const PATH: &str = "/org/freedesktop/DBus";
    pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
    pub const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
    pub const PEER: &str = "org.freedesktop.DBus.Peer";
    pub const DO_NOT_QUEUE: u32 = 4;
    pub const PRIMARY_OWNER: u32 = 1;
}
#[cfg(feature = "desktop-ui")]
pub mod shortcuts;
#[cfg(feature = "desktop-ui")]
pub mod ui;

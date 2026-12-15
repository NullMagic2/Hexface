//! Shared, display-lazy HexTk controls. Keep the owner on its main context.
pub mod about;
pub mod accessibility;
pub mod actions;
pub mod dialogs;
pub mod filename;
pub mod help;
pub mod layout {
    pub use hextk::{fixed::*, grid::*};
}
pub mod placement;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub use hextk::calendar;
pub mod controls {
    pub use hextk::{ListBox, ListBoxRow as Row, MenuButton, SpinButton};
}
mod notices;

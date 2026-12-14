//! Shared, display-lazy HexTk controls. Keep the owner on its main context.
pub mod about;
pub mod accessibility;
pub mod actions;
pub mod dialogs;
pub mod filename;
pub mod help;
pub mod layout;
pub mod placement;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub mod calendar;
pub mod controls;
mod notices;

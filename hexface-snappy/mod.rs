//! Module: hexface.snappy
//! Purpose: Screenshots and screen recordings with Hexface's own windows, on X11 and Wayland.
//! Created: 2026-12-22
//! Architecture: The capture, export and settings rules follow Snappy, which remains a separate
//! GTK program for other desktops and shares its preferences file. Pictures come from the
//! capture module; the windows are HexTk's.
pub mod encoders;
mod export_window;
pub mod files;
mod folder_row;
pub mod i18n;
pub mod image_export;
pub mod launch;
pub mod monitor;
mod notice;
pub mod ocr;
pub mod ocr_catalog;
pub mod ocr_packs;
mod overlay;
mod packs_window;
mod pill;
pub mod preferences;
pub mod preset;
pub mod recorder;
pub mod selection;
mod settings_window;
mod studio;
mod text_window;
pub mod worker;

use studio::Purpose;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Starts one capture whose picture is written to the file that follows.
pub const PICTURE: &str = "--picture";

pub fn command(arguments: &[String]) -> Result<()> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        [] | ["--capture"] => studio::run(Purpose::Desk, false),
        ["--settings"] => studio::run(Purpose::Desk, true),
        [PICTURE, file] => studio::run(Purpose::Picture(file.into()), false),
        ["--help"] => {
            println!("snappy: take a screenshot or record the screen. --capture, --settings");
            Ok(())
        }
        _ => Err(format!("Unknown option {}", arguments[0]).into()),
    }
}

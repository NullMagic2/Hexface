//! Module: hexface.portal
//! Purpose: Offer screenshots and screen sharing to applications through xdg-desktop-portal.
//! Created: 2026-12-22
//! Architecture: The service owns the bus name and the live streams and shows no window itself.
//! Questions for the user run in a short-lived process of the same program, so a dialog can
//! neither block the bus nor outlive its request. Pictures and streams come from the capture
//! module, for X11 and Wayland alike.
mod chooser;
mod service;
pub mod values;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Starts the program as the question window instead of the service.
pub const CHOOSE: &str = "--choose";

pub fn command(arguments: Vec<String>) -> Result<()> {
    match arguments.split_first() {
        None => service::run(),
        Some((first, rest)) if first == CHOOSE => chooser::run(&chooser::Question::parse(rest)?),
        Some((first, _)) if first == "--help" => {
            println!(
                "hexface-portal: screenshots and screen sharing for xdg-desktop-portal. Started by D-Bus."
            );
            Ok(())
        }
        Some((first, _)) => Err(format!("Unknown option {first}").into()),
    }
}

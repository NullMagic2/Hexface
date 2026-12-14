//! Module: hexface.bin.session_preferences
//! Purpose: Open native autostart or running-client preferences.
//! Created: 2026-12-09
//! Architecture: Reuses installed SDK controls and application-owned editor authorities.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::session_manager::preferences_command(std::env::args().skip(1))
}

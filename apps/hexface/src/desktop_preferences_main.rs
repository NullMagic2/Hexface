//! Module: hexface.bin.desktop_preferences
//! Purpose: Open native desktop background, icon, menu and shortcut preferences.
//! Created: 2026-12-10
//! Architecture: Delegates to application-owned policy and installed HexTk native controls.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::hex_desktop::preferences_ui::command(std::env::args().skip(1))
}

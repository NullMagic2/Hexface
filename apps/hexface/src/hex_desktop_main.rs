//! Module: hexface.bin.hex-desktop
//! Purpose: Run the independently owned desktop component against the installed HexTk SDK.
//! Created: 2026-12-09
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::hex_desktop::command(std::env::args().skip(1))
}

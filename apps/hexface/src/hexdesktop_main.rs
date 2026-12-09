//! Module: hexface.bin.hexdesktop
//! Purpose: Run the independently owned desktop component against the installed HexTk SDK.
//! Created: 2026-12-09
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::hexdesktop::command(std::env::args().skip(1))
}

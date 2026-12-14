//! Module: hexface.bin.logout
//! Purpose: Expose compatible logout flags without a toolkit or helper fallback.
//! Created: 2026-12-09
//! Architecture: Reuses the application-owned pinned manager client and native action dialog.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    hexface::session_manager::logout_command(std::env::args().skip(1))
}

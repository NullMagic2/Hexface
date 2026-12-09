//! Module: hex_toolkit.bin.hextk_display_scaling
//! Purpose: Preserve the workspace command while using the installed-SDK Hexface executable.
//! Created: 2026-11-26
//! Architecture: This launcher delegates to the separate application package; it compiles no UI.

#[path = "../../apps/hexface/compat.rs"]
mod compat;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    compat::run("hextk-display-scaling")
}

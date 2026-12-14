//! Module: hexface.bin.scaling
//! Purpose: Run the companion scale utility using the installed HexTk development SDK.
//! Created: 2026-12-06
//! Architecture: The shared controller uses installed toolkit APIs and application installation guards.

extern crate hexface as hex_toolkit;

#[path = "../../display_scaling/controller.rs"]
mod controller;

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let display = args
        .windows(2)
        .find(|a| a[0] == "--display")
        .map(|a| a[1].clone())
        .or_else(|| std::env::var("DISPLAY").ok());
    let _color = display
        .as_deref()
        .map(|display| hexface::color_policy::ColorFeed::start(display, "display-scaling"));
    controller::run()
}

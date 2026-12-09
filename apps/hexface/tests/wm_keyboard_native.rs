//! Module: hexface.tests.wm_keyboard_native
//! Purpose: Verify snap keymap and passive-grab regressions against the installed SDK facade.
//! Created: 2026-12-07
//! Architecture: Shared private-Xorg cases execute Hexface. The constructor case selects the
//! public Deref target, since the branding wrapper exposes only a display-name constructor.
extern crate self as hex_toolkit;
pub use hexface::*;
pub mod desktop_wm {
    pub use hexface::desktop_wm::*;
    pub type DesktopWindowManager =
        <hexface::desktop_wm::DesktopWindowManager as std::ops::Deref>::Target;
}
#[path = "../../../tests/verify_desktop_keyboard.rs"]
mod scenarios;

//! Module: hexface.tests.wm_keyboard_native
//! Purpose: Verify snap keymap and passive-grab regressions against the installed SDK facade.
//! Created: 2026-12-07
//! Architecture: An independent X11 connection tests the running manager.
extern crate hexface as hex_toolkit;
#[path = "support/keys.rs"]
mod keys;
#[path = "../../../tests/verify_desktop_keyboard.rs"]
mod scenarios;

//! Module: hexface.tests.wm_policy
//! Purpose: Run native WM geometry, snapping and lifecycle regressions against application policy.
//! Created: 2026-12-06
//! Architecture: Shared private-X11 fixtures link the installed SDK facade and execute Hexface.

extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_desktop_wm.rs"]
mod scenarios;

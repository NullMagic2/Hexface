//! Module: hexface.tests.native_desktop
//! Purpose: Run existing desktop and scale contracts against the installed development SDK.
//! Created: 2026-12-06
//! Architecture: Isolated integration fixtures import the application facade and SDK types.

extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_native_desktop.rs"]
mod scenarios;

//! Module: hexface.tests.desktop_installation
//! Purpose: Run desktop contracts against the installed SDK build.
//! Created: 2026-12-06
//! Architecture: Existing isolated fixtures import the application facade and installed toolkit.

extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_desktop_installation.rs"]
mod scenarios;

//! Module: hexface.tests.hidpi_widgets_native
//! Purpose: Qualify installed SDK popup, input, caret and cursor services used by Hexface roles.
//! Created: 2026-12-08
//! Architecture: Existing independent mixed-output/IM fixtures run against the installed SDK
//! through the application facade; private Xorg/Xvfb never touch host windows or scale policy.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_hidpi_mixed.rs"]
mod scenarios;

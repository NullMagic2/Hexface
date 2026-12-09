//! Module: hexface.tests.icc_profiles
//! Purpose: Qualify the installed SDK's bounded ICC decoder and explicit CPU transform policies.
//! Created: 2026-12-08
//! Architecture: Existing independent ICC fixtures import the application facade. The scoped
//! run selects parser/conversion/CPU-final/packing cases; GPU certification is a separate run.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_hex/h01/support.rs"]
mod hex_h01_support;
#[path = "../../../tests/verify_hex/h04/support.rs"]
mod hex_h04_support;
#[path = "../../../tests/verify_hex/h04/icc.rs"]
mod scenarios;

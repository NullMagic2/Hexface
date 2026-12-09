//! Module: hex_toolkit.tests.verify_hidpi_settings
//! Purpose: Forward desktop scaling-form validation to the installed-SDK application build.
//! Created: 2026-11-24
//! Architecture: Desktop forms belong to apps/hexface. Root tests launch its isolated test target
//! instead of compiling application UI against the independently editable workspace toolkit.
use std::process::Command;

#[test]
fn scaling_forms_use_the_installed_development_sdk() {
    let result = Command::new("cargo")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/apps/hexface"))
        .args([
            "test",
            "--offline",
            "--locked",
            "--test",
            "hidpi_settings",
            "--",
            "--test-threads=1",
        ])
        .output()
        .expect("installed-SDK application tests start");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

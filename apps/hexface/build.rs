//! Keep X11 available with pre-xdg-shell versions of the installed 0.5.0 SDK.
//! The Debian packaging revision is not part of the Rust package version.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(hextk_xdg_toplevel)");
    println!("cargo:rerun-if-env-changed=HEXTK_SDK_ROOT");
    let root = std::env::var_os("HEXTK_SDK_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/usr/share/hextk/rust-vendor/hex-toolkit-0.5.0".into());
    println!("cargo:rustc-check-cfg=cfg(hextk_wayland_overlay)");
    // Debian can preserve older source timestamps across upgrades. The
    // installed-SDK build helper rewrites this marker on checksum changes.
    if let Some(out) = std::env::var_os("OUT_DIR") {
        for dir in std::path::Path::new(&out).ancestors() {
            let stamp = dir.join("hexface-installed-sdk.json");
            if stamp.is_file() {
                println!("cargo:rerun-if-changed={}", stamp.display());
                break;
            }
        }
    }
    let layer = root.join("src/wayland.rs");
    println!("cargo:rerun-if-changed={}", layer.display());
    if std::fs::read_to_string(layer).is_ok_and(|src| {
        src.contains("pub fn create_overlay(") && src.contains("pub fn set_overlay_input(")
    }) {
        println!("cargo:rustc-cfg=hextk_wayland_overlay");
    }
    let input = root.join("src/wayland/input.rs");
    println!("cargo:rerun-if-changed={}", input.display());
    if std::fs::read_to_string(input).is_ok_and(|src| src.contains("pub fn create_toplevel(")) {
        println!("cargo:rustc-cfg=hextk_xdg_toplevel");
    }
}

//! The native manifest declares the installed Wayland add-on explicitly.
fn main() {
    for name in ["hextk_xdg_toplevel", "hextk_wayland_overlay"] {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if std::env::var_os("CARGO_FEATURE_NATIVE_WAYLAND").is_some() {
            println!("cargo:rustc-cfg={name}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_NATIVE_WAYLAND").is_some() {
        window_hook();
    }
}

/// The library that the Wayland session loads into Sway is kept inside the host program.
fn window_hook() {
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = root.join("../../hex-desktop/window_hook.rs");
    println!("cargo:rerun-if-changed={}", source.display());
    for part in [
        "desktop_keys.rs",
        "x11_edges.rs",
        "frames.rs",
        "monitor_places.rs",
        "set_aside.rs",
        "x11_fullscreen.rs",
        "x11_scale.rs",
        "x11_windows.rs",
    ] {
        println!("cargo:rerun-if-changed={}", source.with_file_name(part).display());
    }
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let status = std::process::Command::new(std::env::var_os("RUSTC").unwrap())
        .args(["--edition", "2024", "--crate-type", "cdylib", "--crate-name", "window_hook"])
        .args(["-O", "-C", "panic=abort", "-C", "strip=symbols", "--target"])
        .arg(std::env::var_os("TARGET").unwrap())
        .arg("-o")
        .arg(output.join("window_hook.so"))
        .arg(source)
        .status()
        .expect("run rustc");
    assert!(status.success(), "window hook did not compile");
}

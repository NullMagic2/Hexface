//! The native manifest declares the installed Wayland add-on explicitly.
fn main() {
    for name in ["hextk_xdg_toplevel", "hextk_wayland_overlay"] {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if std::env::var_os("CARGO_FEATURE_NATIVE_WAYLAND").is_some() {
            println!("cargo:rustc-cfg={name}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}

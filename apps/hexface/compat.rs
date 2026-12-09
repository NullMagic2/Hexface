//! Module: hexface.compat
//! Purpose: Forward old workspace binary commands to the installed-SDK application build.
//! Created: 2026-12-06
//! Architecture: Compatibility entry points contain no desktop implementation. They exec the
//! separately built Hexface executable; HEXFACE_BIN_DIR can select another SDK build directory.

pub fn run(binary: &str) -> Result<(), Box<dyn std::error::Error>> {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let directory = std::env::var_os("HEXFACE_BIN_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(profile)
        });
    let executable = directory.join(binary);
    if !executable.is_file() {
        return Err(format!("build Hexface against the installed development SDK first: python3 tools/build_hexface.py{} (missing {})",
            if profile == "release" { " --release" } else { "" }, executable.display()).into());
    }
    if std::fs::canonicalize(&executable)? == std::fs::canonicalize(std::env::current_exe()?)? {
        return Err("HEXFACE_BIN_DIR points at a compatibility launcher".into());
    }
    let mut command = std::process::Command::new(executable);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Some(invocation) = std::env::args_os().next() {
            command.arg0(invocation);
        }
        Err(command.exec().into())
    }
    #[cfg(not(unix))]
    {
        if command.status()?.success() {
            Ok(())
        } else {
            Err("Hexface failed".into())
        }
    }
}

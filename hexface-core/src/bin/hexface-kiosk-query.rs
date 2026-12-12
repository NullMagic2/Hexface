//! Inspect the system policy for the invoking account. No user-controlled
//! directory or username can override this command's source of authority.
use hexface_core::utils::kiosk::{KIOSK_DIRECTORY, KioskPolicy, PolicyIdentity};
use std::{
    env,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

fn main() -> ExitCode {
    if env::args_os().skip(1).eq([std::ffi::OsString::from("-v")]) {
        println!(
            "hexface-kiosk-query (hexface-core) {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    hexface_core::utils::command(
        "hexface-kiosk-query",
        "MODULE CAPABILITY ...\n  -v             Show version",
        |args| {
            let [module, first, rest @ ..] = args else {
                return Err("expected MODULE CAPABILITY ...".into());
            };
            if args
                .iter()
                .any(|s| s.is_empty() || s.starts_with('-') || s.chars().any(char::is_control))
            {
                return Err("invalid module or capability".into());
            }
            let policy = KioskPolicy::load(Path::new(KIOSK_DIRECTORY), module)?;
            let identity = PolicyIdentity::current()?;
            let mut out = io::stdout().lock();
            writeln!(out, "MODULE \"{module}\"")?;
            for key in std::iter::once(first).chain(rest) {
                let result = if policy.allows(key, &identity.user, &identity.groups) {
                    "ALLOWED"
                } else {
                    "DENIED"
                };
                writeln!(out, "  CAP \"{key}\" = {result}")?;
            }
            Ok(())
        },
    )
}

//! Standalone service. Never launched implicitly by the demo.
use hexface_core::{services::signals::Guard, utils};
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command("hex-power-manager", "[--daemon]", |args| {
        if !args.is_empty() && args != ["--daemon"] {
            return Err("expected --daemon".into());
        }
        let guard = Guard::install(&[1, 2, 3, 15])?;
        hex_power_management::manager::serve(|| guard.take().is_some())
    })
}

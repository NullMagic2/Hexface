//! Standalone service. Never launched implicitly by the demo.
use hex_power_management::manager::deployment;
use hexface_core::{services::signals::Guard, utils};
use std::{path::Path, process::ExitCode, time::Duration};

fn main() -> ExitCode {
    utils::command(
        "hex-power-manager",
        "[--daemon | --stage PREFIX | --rollback PREFIX | --remove PREFIX | --supervise PREFIX]",
        |args| {
            if let [action, prefix] = args {
                let path = Path::new(prefix);
                if action == "--supervise" {
                    let guard = Guard::install(&[1, 2, 3, 15])?;
                    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
                    if let Some(mut services) = deployment::Supervisor::open(path, &address)? {
                        while guard.take().is_none() {
                            services.poll(|_| {});
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                    return Ok(());
                }
                return Ok(deployment::select(path, action)?);
            }
            if !args.is_empty() && args != ["--daemon"] {
                return Err("expected --daemon".into());
            }
            let guard = Guard::install(&[1, 2, 3, 15])?;
            hex_power_management::manager::serve(|| guard.take().is_some())
        },
    )
}

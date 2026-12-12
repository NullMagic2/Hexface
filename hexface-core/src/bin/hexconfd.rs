use hexface_core::{config, utils};
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command(
        "hexconfd",
        "[--memory]\nServe temporary settings on the session bus. All changes disappear on exit.",
        |args| {
            if !args.is_empty() && args != ["--memory"] {
                return Err("expected --memory or no arguments (see --help)".into());
            }
            config::serve(config::MemoryStore::default())
        },
    )
}

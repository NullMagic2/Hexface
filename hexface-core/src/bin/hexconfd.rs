use hexface_core::{
    config,
    services::{clipboard, profile, signals::Guard},
    utils,
};
use std::process::ExitCode;

fn main() -> ExitCode {
    utils::command(
        "hexconfd",
        "[--memory | -b BACKEND ...]\n  -b, --backends ID  Ordered provider (xfce-perchannel-xml by default, or memory)\n  --memory           Use temporary settings only\n  --clipboard-x11 DISPLAY  Serve SAVE_TARGETS on an X11 display\n  --profile PREFIX select-core | select-xfce PROGRAM [--user-unit] | rollback | run COMMAND ... | verify",
        |args| {
            if let [flag, prefix, rest @ ..] = args {
                if flag == "--profile" {
                    return Ok(profile::command(prefix.as_ref(), rest)?);
                }
            }
            let stop = Guard::install(&[1, 2, 3, 15])?;
            if let [flag, display] = args {
                if flag == "--clipboard-x11" {
                    let mut manager = clipboard::Manager::start_x11(display)?;
                    while stop.take().is_none()
                        && manager.poll(std::time::Duration::from_millis(50))?
                    {}
                    return Ok(());
                }
            }
            config::serve_until(config::Providers::from_args(args)?, || {
                stop.take().is_some()
            })
        },
    )
}

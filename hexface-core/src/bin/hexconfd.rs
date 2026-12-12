use hexface_core::{config, utils};
use std::{
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
};

static STOP: AtomicBool = AtomicBool::new(false);
unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
}
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

fn watch_shutdown() -> std::io::Result<()> {
    // The standalone daemon owns these Linux signal dispositions until exit.
    for number in [1, 2, 3, 15] {
        // SAFETY: HUP/INT/QUIT/TERM only set a lock-free flag. The service
        // loop handles all file and D-Bus operations outside the handler.
        if unsafe { signal(number, stop as *const () as usize) } == usize::MAX {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    utils::command(
        "hexconfd",
        "[--memory | -b BACKEND ...]\n  -b, --backends ID  Ordered provider (xfce-perchannel-xml by default, or memory)\n  --memory           Use temporary settings only",
        |args| {
            watch_shutdown()?;
            config::serve_until(config::Providers::from_args(args)?, || {
                STOP.load(Ordering::Relaxed)
            })
        },
    )
}

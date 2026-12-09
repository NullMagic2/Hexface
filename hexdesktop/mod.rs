//! Module: hexface.hexdesktop
//! Purpose: Own the desktop-only process and xfdesktop-compatible command authority.
//! Created: 2026-12-09
//! Architecture: Application policy uses the installed HexTk SDK. The native host owns only
//! desktop surfaces; bounded typed commands keep compatibility names without importing GLib.
//! Provenance: xfdesktop 4.20.3 main.c and xfdesktop-application.c, GPL-2.0-or-later;
//! independently implemented Rust command ordering and desktop startup boundary.

mod native;
mod ownership;
mod options;
mod service;
pub use options::{Action, Backend, Invocation, Options, parse};
pub use service::{INTERFACE, PATH, SERVICE, Service, Startup, acquire};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const HELP: &str = "Hexdesktop — native Rust desktop component\n\
Usage: hexdesktop [OPTIONS]\n\
  -h, --help                   Show this help without starting a desktop\n\
  -V, --version                Show version and backend capabilities\n\
  -Q, --quit                   Quit the current desktop\n\
  -R, --reload                 Reload desktop settings\n\
  -N, --next                   Advance wallpaper (requires wallpaper milestones)\n\
  -M, --menu                   Desktop menu (requires menu milestones)\n\
  -W, --windowlist             Window list (requires menu milestones)\n\
  -A, --arrange                Arrange icons (requires icon-layout milestones)\n\
  -e, --enable-debug           Enable desktop diagnostics\n\
  -d, --disable-debug          Disable desktop diagnostics\n\
  -D, --disable-wm-check       Start without waiting for an X11 window manager\n\
      --backend x11|wayland    Explicit backend; native Wayland is not implemented\n\
      --display DISPLAY       Explicit X11 display\n\
      --config PATH           Shared exact-scale preferences (read, never rewritten)\n\
      --duration SECONDS      Bound this desktop process lifetime\n\
      --status-file PATH      Publish this component's diagnostic state\n\
The action order is quit, reload, next, menu, windowlist, arrange, enable-debug, disable-debug.\n\
Only the highest-priority requested action runs. Remote-only actions never start a desktop.\n";

pub fn command(arguments: impl IntoIterator<Item = String>) -> Result<()> {
    match parse(arguments)? {
        Invocation::Help => {
            print!("{HELP}");
            Ok(())
        }
        Invocation::Version => {
            println!(
                "Hexdesktop {VERSION}\nRust / installed HexTk 0.5.0 SDK\nNative backend: Linux/X11\nNative Wayland: not implemented (XD57–XD64)\nDesktop wallpaper cycling, icon arrangement and menus: pending later XD milestones"
            );
            Ok(())
        }
        Invocation::Run(options) => match acquire(options)? {
            Startup::Remote => Ok(()),
            Startup::Primary { options, service } => native::run(options, service),
        },
    }
}

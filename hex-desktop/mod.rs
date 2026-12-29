//! Module: hexface.hex_desktop
//! Purpose: Own the desktop-only process and xfdesktop-compatible command authority.
//! Created: 2026-12-09
//! Architecture: Application policy uses the installed HexTk SDK. The native host owns only
//! desktop surfaces; bounded typed commands keep compatibility names without importing GLib.
//! Provenance: xfdesktop 4.20.3 main.c and xfdesktop-application.c, GPL-2.0-or-later;
//! independently implemented Rust command ordering and desktop startup boundary.

pub mod accessibility;
mod actions;
pub mod applications_menu;
pub mod assets;
pub mod backdrop;
pub mod backdrop_loader;
mod backdrop_resources;
pub mod capabilities;
pub(crate) mod caption;
pub mod cycle_catalog;
mod cycle_runtime;
pub mod cycling;
#[path = "../hexface-thunar/desktop/file_actions.rs"]
pub mod file_actions;
#[path = "../hexface-thunar/desktop/file_model.rs"]
pub mod file_model;
pub mod icon_grid;
pub mod icon_metadata;
pub mod icon_policy;
pub mod icon_positions;
mod icon_viewport;
pub mod input;
pub mod installation;
pub mod layout_assignment;
pub mod layout_migration;
pub mod managed;
pub mod monitors;
pub mod names;
mod native;
mod options;
mod ownership;
pub mod policy;
mod position_yaml;
pub mod preferences;
pub mod preferences_ui;
mod publication;
pub mod selection;
pub mod shared_positions;
mod service;
mod session;
pub mod settings;
pub mod shortcut_settings;
pub(crate) mod signals;
pub mod spanning;
#[path = "../hexface-thunar/desktop/thumbnails.rs"]
pub mod thumbnails;
#[path = "../hexface-thunar/desktop/transfer_completion.rs"]
pub mod transfer_completion;
#[cfg(feature = "native-wayland")]
mod wayland;
#[cfg(feature = "native-wayland")]
pub mod wayland_color;
#[cfg(feature = "native-wayland")]
pub mod wayland_interaction;
#[cfg(feature = "native-wayland")]
pub mod wayland_menu;
pub mod wayland_platform;
#[cfg(not(feature = "native-wayland"))]
pub mod wayland_session {
    pub fn capabilities() -> serde_json::Value {
        serde_json::json!({"implemented":false,"available":false,"reason":"X11-only build"})
    }
}

#[cfg(feature = "native-wayland")]
pub mod wayland_scene;
#[cfg(feature = "native-wayland")]
pub mod wayland_session;
#[cfg(feature = "native-wayland")]
pub mod wayland_transfer;
pub mod window_icons;
pub mod window_menu;
pub mod workspaces;
pub use options::{Action, Backend, Invocation, Options, parse};
pub use service::{INTERFACE, PATH, SERVICE, Service, Startup, acquire};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const HELP: &str = "Hex-desktop — native Rust desktop using HexTk\n\
Usage: hex-desktop [OPTIONS]\n\
  -h, --help                   Show this help without starting a desktop\n\
  -V, --version                Show version and backend capabilities\n\
      --capabilities           Pure support/intent/availability inventory\n\
      --require-feature ID     Require compiled support before startup mutation\n\
  -Q, --quit                   Quit the current desktop\n\
  -R, --reload                 Reload desktop settings\n\
  -N, --next                   Advance enabled wallpaper cycles\n\
  -M, --menu                   Open the desktop applications menu\n\
  -W, --windowlist             Open the desktop window-list menu\n\
  -A, --arrange                Sort and arrange desktop file icons\n\
  -e, --enable-debug           Enable desktop diagnostics\n\
  -d, --disable-debug          Disable desktop diagnostics\n\
  -D, --disable-wm-check       Start without waiting for an X11 window manager\n\
      --backend x11|wayland    Explicit X11 or admitted native Wayland desktop backend\n\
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
                "Hex-desktop {VERSION}\nRust / installed HexTk 0.5.0 SDK\nNative backends: Linux/X11 and admitted Wayland layer-shell desktop\nWayland seats, popups, clipboard, file drops, optional windows/workspaces and compositor-owned color\nX11 desktop actions: reload, next, menu, windowlist, arrange, debug, quit\nWayland actions: reload, next, menu, windowlist, debug, quit; menus require fresh seat input\nManaged Wayland desktop sessions require an admitted compositor. X11 panel plugins and general preferences remain separate."
            );
            Ok(())
        }
        Invocation::Capabilities(backend) => {
            println!("{}", capabilities::Manifest::pure(backend).value());
            Ok(())
        }
        Invocation::Run(mut options) => {
            let backend = Some(wayland_platform::resolve_selected(options.backend)?);
            options.backend = backend;
            capabilities::validate_start(backend, &options.required)?;
            if backend == Some(Backend::Wayland) {
                #[cfg(not(feature="native-wayland"))]
return Err("Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle.".into());
                #[cfg(feature = "native-wayland")]
                wayland::validate(&options)?;
            }
            match acquire(options)? {
                Startup::Remote => Ok(()),
                Startup::Primary { options, service } => {
                    let installed = installation::Installation::from_current()?;
                    let _lease = installed
                        .as_ref()
                        .map(|i| i.activity("desktop"))
                        .transpose()?;
                    if options.backend == Some(Backend::Wayland)
                        || (options.backend.is_none()
                            && std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland"))
                    {
                        #[cfg(not(feature = "native-wayland"))]
                        {
                            Err("Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle.".into())
                        }
                        #[cfg(feature = "native-wayland")]
                        {
                            wayland::run(options, service)
                        }
                    } else {
                        native::run(options, service)
                    }
                }
            }
        }
    }
}

pub mod dnd;
mod dnd_native;
#[path = "../hexface-thunar/desktop/drop_io.rs"]
pub mod drop_io;

#[path = "../hexface-thunar/desktop/drop_unix.rs"]
mod drop_unix;

#[path = "../hexface-thunar/desktop/launcher.rs"]
pub mod launcher;

#[path = "../hexface-thunar/desktop/creation.rs"]
pub mod creation;
#[path = "../hexface-thunar/desktop/rename.rs"]
pub mod rename;

#[path = "../hexface-thunar/desktop/clipboard.rs"]
pub mod clipboard;
#[path = "../hexface-thunar/desktop/transfers.rs"]
pub mod transfers;

pub mod devices;
#[path = "../hexface-thunar/desktop/removal.rs"]
pub mod removal;
#[path = "../hexface-thunar/desktop/shortcuts.rs"]
pub mod shortcuts;
#[path = "../hexface-thunar/desktop/special_places.rs"]
pub mod special_places;

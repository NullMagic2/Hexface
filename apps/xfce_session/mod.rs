//! Module: hex_toolkit.apps.xfce_session
//! Purpose: Host native desktop components on HexTk's shared exact-scale window foundation.
//! Created: 2026-11-26
//! Architecture: One caller-thread runtime owns panels, desktop surfaces and required dialogs.
//! EWMH services retain existing WM/session behavior. No GTK plugin ABI or native GTK UI is loaded.

mod accessibility_settings;
mod appearance;
mod appearance_settings;
mod auxiliary_menus;
mod color_settings;
mod customization;
mod default_applications;
mod device_settings;
mod display_settings;
#[path = "../../hex-appfinder/mod.rs"]
pub mod finder;
mod installation;
mod keyboard;
pub mod keyway;
mod launcher;
#[path = "../../hexface-notifications/mod.rs"]
pub mod notification_service;
#[path = "../../hexface-notifications/settings/mod.rs"]
pub mod notification_settings;
mod notifications;
mod panel;
mod plugins;
#[path = "../../hex-power_management/ui/settings.rs"]
pub mod power_settings;
#[cfg(feature = "native-wayland")]
#[path = "../../hex-power_management/ui/wayland.rs"]
mod power_wayland;
mod profiles;
mod roles;
#[path = "../display_scaling/settings.rs"]
mod scaling_settings;
mod settings_access;
mod settings_dashboard;
#[cfg(feature = "native-wayland")]
mod settings_wayland;
mod shell;
pub(crate) use shell::prefer_large_image_renderer;
#[path = "../../hexface-thunar/ui/mod.rs"]
pub mod thunar;
pub use shell::indicator::launch_notification_settings;
mod workspaces;
mod wallpaper;

use hex_toolkit::application::ApplicationRuntime;
use hex_toolkit::box_layout::BoxOrientation;
use hex_toolkit::desktop_installation::DESKTOP_SESSION_NAME;
use hex_toolkit::desktop_shell::{DesktopShell, DesktopShellResult};
use hex_toolkit::display_scaling::{OutputScaleConfig, OutputScaleInstallation};
use hex_toolkit::gdk_desktop::{GdkMonitorSnapshot, GdkNativeDisplay};
use hex_toolkit::menu::{Menu, MenuEnvironment, MenuItem};
use hex_toolkit::style_context::STYLE_PROVIDER_PRIORITY_APPLICATION as STYLE_PRIORITY;
use hex_toolkit::toolkit_init::GtkInitialization;
use hex_toolkit::uri_launcher::{DesktopAppRegistry, DesktopDirectories, UriLaunchEnvironment};
use hex_toolkit::widget_box::WidgetBox;
use hex_toolkit::{Button, Label, OwnedWidget, Window};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

type Result<T> = DesktopShellResult<T>;
const NATIVE_TIMEOUT: Duration = Duration::from_secs(10);
const UPDATE_MS: u64 = 250;
fn matches_status_role(role: &str) -> bool {
    matches!(
        role,
        "color-settings"
            | "settings"
            | "panel-profile"
            | "settings-manager"
            | "notification-settings"
            | "files"
            | "power-settings"
            | "saver-settings"
            | "display-settings"
            | "appearance-themes"
            | "accessibility-settings"
            | "default-applications"
            | "configuration-editor"
            | "input-devices"
            | "applications"
            | "logout"
            | "appearance"
            | "workspace-preferences"
            | "panel-preferences"
            | "desktop-preferences"
    )
}
// Preserve the original artwork proportions even on explicitly sized panels.
const PANEL_ART_HEIGHT: i32 = 56;
const PANEL_HEIGHT: i32 = 64;
const PANEL_START_INSET: i16 = 10;
const DEFAULT_ICON_SIZE: i32 = 32;
const DIALOG_MAX_EDGE: i64 = 480;
const SPACING: i16 = 6;
const MARGIN: i16 = 10;
const MILLISECONDS_PER_SECOND: u64 = 1000;
fn session_style() -> String {
    hex_toolkit::panel_navigation::verano::current().style(STYLE)
}

const STYLE: &str = r#"
* { border: 0px solid transparent; background-image: none; }
window, viewport { background-color: #f6f5f4; color: #202020; }
.hextk-panel { background-color: @panel; border-radius: 0px; color: #142337; font-size: 16px; }
.hextk-panel viewport { background-color: transparent; }
.hextk-desktop, .hextk-desktop viewport { background-color: #253b53; color: #ffffff; }
.hextk-desktop flowbox { background-color: transparent; color: #ffffff; }
button, entry, spinbutton { background-color: #ffffff; color: #202020; border: 1px solid #8f8f8f; padding: 4px; }
scale#power-brightness trough { min-height: 12px; background-color: #d9dce6; border-radius: 6px; }
scale#power-brightness highlight { background-color: #b92e76; border-radius: 6px; }
scale#power-brightness slider { min-height: 20px; min-width: 20px; background-color: #482f72; border-radius: 10px; }
.finder-item { background-color: #f6f5f4; border-color: #f6f5f4; color: #17202e; }
.finder-item:hover { background-color: @hover; border-color: @active; }
.finder-selected { background-color: @active; color: #102440; border-color: @focus; }
.finder-completion { background-color: #ffffff; color: #202020; }
.finder-completion:selected { background-color: @active; color: #102440; }
button:hover { background-color: @hover; }
.hextk-desktop .desktop-place { color: #ffffff; background-color: transparent; font-weight: bold; border: 1px solid transparent; border-radius: 0; font-size: 13px; padding: 4px; }
.hextk-desktop .desktop-caption { background-color: transparent; color: #ffffff; font-weight: bold; font-size: 13px; }
.hextk-desktop .shortcut-pressed .desktop-caption { background-color: #0048e0; color: #ffffff; }
.hextk-desktop .desktop-place:hover, .hextk-desktop .desktop-place:focus { background-color: transparent; border-color: transparent; }
.hextk-panel button { background-color: transparent; border: 0px solid transparent; padding: 6px 8px; min-height: 28px; }
.hextk-panel .hex-start { font-size: 19px; font-weight: bold; color: #122035; }
.hextk-panel .hex-control { padding: 5px; min-height: 0; min-width: 0; }
.hextk-panel button:hover { background-color: @hover; }
.hextk-panel .hextk-pager-cell { padding: 0; min-height: 0; min-width: 0; font-size: 11px; }
.hextk-panel .hextk-task-active { background-color: @active; }
.hextk-panel .hextk-task-urgent { background-color: #ffe18a; }
button:focus, entry:focus { border-color: @focus; }
.hextk-panel button:focus { background-color: #bad9ff; border: 1px solid #1857ae; }
.start-surface { color: #17243c; font-size: 15px; }
.start-surface button, .start-surface button:hover, .start-surface button:focus { background-color: transparent; color: #17243c; border: 0px solid transparent; padding: 0px; min-width: 0; min-height: 0; }
.start-surface button:hover, .start-surface button.start-hover { background-color: rgba(255,255,255,0.34); border-radius: 12px; }
.start-surface button:focus, .start-surface button.start-focused { background-color: rgba(255,255,255,0.46); border: 1px solid #8e487a; border-radius: 12px; }
.start-surface button.start-preferences { background-color: #fcf9ff; border: 1px solid #bfc5dd; border-radius: 13px; }
.start-surface button.category.start-focused, .start-surface button.category:focus, .start-surface button.category:hover { background-color: transparent; border: 0px solid transparent; }
.start-surface button.start-avatar { color: #ffffff; background-color: #9b356d; background-image: linear-gradient(to bottom right, #ff797e, #c03176, #563b9b); border-radius: 22px; }
.start-surface .start-avatar label { color: #ffffff; }
.start-surface scale trough { background-color: #f3eef6; min-height: 10px; border-radius: 5px; }
.start-surface scale highlight { background-color: #9b356d; border-radius: 5px; }
.start-surface scale slider { background-color: #862a56; min-width: 16px; min-height: 16px; border-radius: 8px; }
.start-surface label { color: #17243c; font-size: 14px; }
.start-surface .category, .start-surface .category label { font-size: 16px; }
.start-surface .current, .start-surface .current label { color: #ffffff; }
.start-surface entry { background-color: #fcf9ff; border: 1px solid #bfc5dd; border-radius: 13px; padding: 6px 12px; font-size: 16px; }
.start-surface entry:focus { border-color: #9b356d; }
.session-sheet label { color: #17243c; font-size: 15px; }
.session-sheet button {
 background-color: transparent; color: #17243c; border: 1px solid transparent; border-radius: 15px; padding: 2px;
 transition-property: background-image, background-color, border-color, color;
 transition-duration: 200ms; transition-timing-function: ease;
}
.session-sheet button.lit { transition-duration: 165ms; }
.session-sheet button.session-close { background-color: rgba(255,255,255,0.4); border-radius: 18px; border: 0px solid transparent; padding: 0px; min-height: 0; min-width: 0; }
.session-sheet button.session-close label { font-size: 26px; transition: color 165ms ease; }
.session-sheet button.session-close.lit { background-color: #992f63; }
.session-sheet button.session-close.lit label { color: #ffffff; }
.session-sheet.violet button.session-close.lit { background-color: #6343ae; }
.session-sheet.frost button.session-close.lit { background-color: #52648a; }
/* Light accent tints keep the icon colors and dark captions legible. */
.session-sheet button.session-tile.lit {
 background-image: linear-gradient(to bottom, #fcebf3, #f8dfea 46%, #f4d5e4 49%, #f5d9e8 94%, #fffafd); border-color: #d794b4;
}
.session-sheet.violet button.session-tile.lit {
 background-image: linear-gradient(to bottom, #f3eefd, #eae2fa 46%, #dfd5f6 49%, #e6def8 94%, #faf8ff); border-color: #ac96d8;
}
.session-sheet.frost button.session-tile.lit {
 background-image: linear-gradient(to bottom, #ffffff, #f6f8ff 46%, #edf1fc 49%, #f6f8ff 94%, #ffffff); border-color: #b0bcd8;
}
.session-sheet button label:disabled { color: #566079; }
menu { background-color: @menu; color: #17202e; font-size: 14px; border: 1px solid #c9d1dc; padding: 4px; }
menuitem { color: #17202e; min-height: 24px; padding: 6px 10px; }
menuitem:hover { background-color: @hover; }
tooltip { background-color: @menu; color: #17202e; font-size: 14px; border: 1px solid #c9d1dc; padding: 6px 8px; }
"#;

pub(super) struct App {
    icon_preference: Option<crate::xfconf::Binding<String>>,
    color: hex_toolkit::color_policy::ColorFeed,
    color_token: Cell<Option<hex_toolkit::color_policy::PolicyToken>>,
    _color_owner: Option<hex_toolkit::color_policy::ColorService>,
    customization: RefCell<customization::CustomizationHost>,
    runtime: ApplicationRuntime,
    role: &'static str,
    desktop_owner: RefCell<Option<roles::DesktopOwner>>,
    panel_process: RefCell<Option<roles::PanelProcess>>,
    profile_editor: RefCell<Option<profiles::ProfileEditor>>,
    extensions: RefCell<plugins::Extensions>,
    clock: RefCell<plugins::ClockHost>,
    tray: RefCell<shell::tray::TrayHost>,
    plugin_menus: RefCell<Vec<Menu>>,
    plugin_menu_generation: Cell<u64>,
    panel_plugs: RefCell<Vec<hex_toolkit::xembed::Plug>>,
    session_application: hex_toolkit::application::Application,
    display: GdkNativeDisplay,
    backend: DesktopShell,
    output_watch: RefCell<crate::display_modes::OutputWatch>,
    shell_watch: RefCell<Option<crate::shell_watch::ShellWatch>>,
    task_layout_changed: Cell<bool>,
    menus: MenuEnvironment,
    registry: DesktopAppRegistry,
    finder_catalog: RefCell<Option<finder::catalog::Worker>>,
    finder_views: RefCell<Vec<Rc<launcher::View>>>,
    directories: DesktopDirectories,
    config: PathBuf,
    desktop_dir: PathBuf,
    scaling_installation: OutputScaleInstallation,
    surfaces: RefCell<BTreeMap<String, shell::OutputSurfaces>>,
    dialogs: RefCell<Vec<Window>>,
    session_editors: RefCell<Vec<hex_toolkit::session_manager::SessionPreferences>>,
    scale_dialogs: RefCell<Vec<scaling_settings::ScalingSettings>>,
    notifications: notifications::NotificationHost,
    panel_service: Option<hex_toolkit::desktop_panel::PanelService>,
    panel_items: RefCell<hex_toolkit::desktop_panel::PanelItems>,
    restart: Cell<bool>,
    busy: Cell<bool>,
    previous_error: RefCell<Option<String>>,
    status_file: Option<PathBuf>,
    preferences: RefCell<Option<hex_toolkit::desktop_shell::DesktopComponentPreferences>>,
    appearance_active: Cell<bool>,
    provider: hex_toolkit::css::CssProvider,
    pending_jobs: Cell<u32>,
    job_sender: std::sync::mpsc::Sender<std::result::Result<(), String>>,
    job_receiver: std::sync::mpsc::Receiver<std::result::Result<(), String>>,
}

pub fn run() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--notifications") {
        return notification_service::command(args.skip(1).collect());
    }
    run_host(args, None)
}

fn run_host(
    mut arguments: impl Iterator<Item = String>,
    mut finder: Option<finder::Host>,
) -> Result<()> {
    let mut config = std::env::var_os("HEXTK_DESKTOP_SCALE_CONFIG").map(PathBuf::from);
    let mut duration = None;
    let mut display = None;
    let mut desktop_dir = None;
    let mut status_file = None;
    let mut transaction_socket = None;
    let mut wm_session_path = None;
    let invoked = std::env::args_os().next().and_then(|path| {
        PathBuf::from(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    });
    let mut role = hex_toolkit::desktop_installation::DESKTOP_COMPONENT_COMMANDS
        .iter()
        .find(|(command, _)| invoked.as_deref() == Some(command))
        .map_or("session", |(_, role)| *role);
    if finder.is_some() {
        role = "applications";
    }
    let mut notification_socket = 0;
    let mut file_location = None;
    let mut show_hidden = false;
    let mut power_device = None;
    #[cfg(feature = "native-wayland")]
    let mut panel_output = None;
    let mut activation = false;
    let mut install = false;
    let mut packaged = false;
    let mut uninstall = false;
    let mut prefix = None;
    let mut session_backend = None;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--help" => {
                println!(
                    "{DESKTOP_SESSION_NAME} desktop (HexTk)\n  --session                 Desktop/notification host with independent panel (default)\n  --panel                   Independent native panel service\n  --desktop                 Desktop surfaces only\n  --notifications           Notification service only\n  --window-manager          Native WM for the selected X11 session\n  --color-renderer cpu|auto|gpu  Choose the final color renderer
  --session-manager         Native policy and supervised bootstrap (explicit opt-in)
  --session-manager-status  Inspect the native manager without acquiring ownership\n  --session-capabilities     Read build/configuration capabilities without a display\n  --session-manager-capabilities  Query live session capabilities
  --session-manager-config PATH  Native manager JSON (separate from shared --config)
  --color-settings           Native color profiles and capabilities
  --color-publication BOOL   Publish external working-profile metadata
  --color-calibration OUT MODE Native or external calibration ownership
  --color-policy            Own native per-output color assignments\n  --color-status            Read native color catalog and active policy\n  --color-validate FILE     Validate an ICC display matrix/TRC profile\n  --color-import FILE       Import a private validated ICC copy\n  --color-assign OUT ID     Assign an imported profile to an output\n  --color-default OUT ID    Select an assigned default profile\n  --color-enable OUT BOOL   Enable or disable an output assignment\n  --color-remove OUT ID     Remove an assignment\n  --color-reset OUT         Reset an output to no native profile\n  --wm-session PATH         WM checkpoint file (save/restore data only)\n  --wm-save-session         Request an acknowledged native WM checkpoint\n  --start-session           Start the selected Hexface session backend\n  --start-wayland-session   Start a managed desktop under a dedicated Sway compositor\n  --session-backend MODE     Override managed native|retained selection\n  --select-session-backend MODE  Persist native|retained for the managed entry\n  --select-desktop-backend MODE  Select native|retained desktop for next login\n  --select-desktop-platform MODE  Select auto|x11|wayland desktop for next login\n  --retained-desktop PATH       Explicit external xfdesktop executable for selection\n  --retained-desktop-settings PATH  Optional explicit retained settings command\n  --desktop-selection           Inspect installed desktop selection without starting it\n  --applications            Find applications or run a command\n  --notification-settings   Notification preferences and history\n  --settings-manager        Native desktop settings dashboard\n  --accessibility-settings  Native keyboard accessibility controls\n  --default-applications    Native MIME/default application editor\n  --settings-daemon         Native profiles, lid policy and XSETTINGS (requires handoff)\n  --configuration-editor    Native typed configuration editor\n  --input-devices            Device inventory and policy capabilities\n  --panel-preferences       Native panel preferences\n  --panel-items             Native plugin and launcher management\n  --panel-profile           Native profile import/export editor\n  --workspace-preferences   Native workspace count and names\n  --desktop-preferences     Native desktop preferences\n  --appearance              Font/cursor appearance settings\n  --appearance-themes       Theme, icons and font rendering\n  --display-settings        Display modes, placement and safe confirmation\n  --settings                Display scale settings\n  --logout-dialog           Native session confirmation\n  --config PATH             Shared display scale preferences\n  --desktop-dir PATH        Desktop files directory\n  --panel-output NAME       Move the native Wayland power indicator (with --panel)\n  --display DISPLAY         Explicit X11 display\n  --duration SECONDS        Bound the process lifetime\n  --status-file PATH        Publish native component state for session diagnostics\n  --install                 Install native components under --prefix\n  --install-login           Prepare a private native login under --prefix\n  --uninstall               Remove owned native component installation\n  --prefix PATH             Installation prefix (default: $HOME/.local)"
                );
                return Ok(());
            }
            "--config" => {
                config = Some(PathBuf::from(
                    arguments.next().ok_or("missing configuration path")?,
                ))
            }
            "--duration" => {
                duration = Some(arguments.next().ok_or("missing duration")?.parse::<u64>()?)
            }
            "--display" => display = Some(arguments.next().ok_or("missing display")?),
            "--transaction-socket" => {
                transaction_socket = Some(PathBuf::from(
                    arguments.next().ok_or("missing transaction socket")?,
                ))
            }
            "--display-transaction" => role = "display-transaction",
            "--desktop-dir" => {
                desktop_dir = Some(PathBuf::from(
                    arguments.next().ok_or("missing desktop directory")?,
                ))
            }
            "--status-file" => {
                status_file = Some(PathBuf::from(
                    arguments.next().ok_or("missing status path")?,
                ))
            }
            "--prefix" => prefix = Some(PathBuf::from(arguments.next().ok_or("missing prefix")?)),
            "--install" => install = true,
            "--install-login" => {
                install = true;
                packaged = true;
            }
            "--uninstall" => uninstall = true,
            "--session" => role = "session",
            "--panel" => role = "panel",
            #[cfg(feature = "native-wayland")]
            "--panel-output" if role == "panel" => {
                panel_output = Some(arguments.next().ok_or("Missing output name")?)
            }
            "--desktop" => role = "desktop",
            "--notifications" => role = "notifications",
            "--activate" if role == "notifications" => activation = true,
            "--window-manager" => role = "window-manager",
            "--wm-save-session" => role = "wm-save-session",
            "--wm-session" => {
                wm_session_path = Some(PathBuf::from(
                    arguments.next().ok_or("missing WM session path")?,
                ))
            }
            "--start-session" => role = "start-session",
            "--start-wayland-session" => role = "start-wayland-session",
            "--session-backend" | "--select-session-backend" => {
                if argument == "--select-session-backend" {
                    role = "select-session-backend";
                }
                session_backend = Some(match arguments.next().as_deref() {
                    Some("native") => true,
                    Some("retained") => false,
                    _ => return Err("session backend must be native or retained".into()),
                });
            }
            "--minimal" => {}
            "--appearance" => role = "appearance",
            "--appearance-themes" => role = "appearance-themes",
            "--color-settings" => role = "color-settings",
            "--accessibility-settings" => role = "accessibility-settings",
            "--default-applications" => role = "default-applications",
            "--settings" => role = "settings",
            "--logout-dialog" => role = "logout",
            "--notification-settings" => role = "notification-settings",
            "--files" | "--files-all" => {
                role = "files";
                show_hidden = argument == "--files-all";
                file_location = Some(arguments.next().ok_or("Missing folder")?);
            }
            "--power-settings" => role = "power-settings",
            "--saver-settings" => role = "saver-settings",
            "--device-id" | "--device" if role == "power-settings" => {
                power_device = Some(arguments.next().ok_or("Missing device path")?)
            }
            "--notification-socket" if role == "notification-settings" => {
                notification_socket = arguments.next().ok_or("missing socket")?.parse::<u32>()?;
            }
            "--settings-manager" => role = "settings-manager",
            "--display-settings" => role = "display-settings",
            "--settings-daemon" => role = "settings-daemon",
            "--configuration-editor" => role = "configuration-editor",
            "--input-devices" => role = "input-devices",
            "--panel-preferences" => role = "panel-preferences",
            "--panel-items" => role = "panel-items",
            "--panel-profile" => role = "panel-profile",
            "--workspace-preferences" => role = "workspace-preferences",
            "--desktop-preferences" => role = "desktop-preferences",
            _ => return Err(format!("unknown argument {argument}").into()),
        }
    }
    if install && uninstall {
        return Err("choose one installation action".into());
    }
    if !install && !uninstall && prefix.is_none() {
        prefix = std::env::current_exe()?
            .parent()
            .filter(|path| path.file_name().is_some_and(|name| name == "bin"))
            .and_then(|path| path.parent())
            .map(PathBuf::from);
    }
    let prefix = installation::prefix(prefix)?;
    let config = match config {
        Some(config) => config,
        None if !install && !uninstall => {
            hex_toolkit::desktop_installation::DesktopComponentInstallation::from_receipt(&prefix)?
                .map(|selection| selection.preferences_path().to_owned())
                .unwrap_or(OutputScaleConfig::user_path()?)
        }
        None => OutputScaleConfig::user_path()?,
    };
    if (install || uninstall) && session_backend.is_some() {
        return Err("installation/removal and backend selection are separate actions".into());
    }
    if install || uninstall {
        return installation::update(&prefix, &config, install, packaged);
    }
    if session_backend.is_some() && !matches!(role, "start-session" | "select-session-backend") {
        return Err("--session-backend requires --start-session".into());
    }
    if role == "select-session-backend" {
        return installation::select_backend(
            &prefix,
            &config,
            session_backend.ok_or("missing session backend")?,
        );
    }
    if matches!(role, "start-session" | "start-wayland-session") {
        return installation::start_session(
            &prefix,
            &config,
            display.as_deref(),
            session_backend,
            role == "start-wayland-session",
            duration,
            status_file,
        );
    }
    let config = hex_toolkit::display_scaling::policy_path(&config)?;
    if role == "settings-daemon" {
        return Ok(hex_toolkit::display_policy::run(
            &display
                .or_else(|| std::env::var("DISPLAY").ok())
                .ok_or("no display")?,
            &config,
            duration.map(Duration::from_secs),
            status_file.as_deref(),
        )?);
    }
    if display.is_none()
        && matches!(
            role,
            "power-settings" | "saver-settings" | "panel" | "files" | "settings-manager"
        )
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty())
        && (std::env::var_os("DISPLAY").is_none()
            || std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland"))
    {
        if role == "files" {
            return thunar::run(
                file_location.ok_or("Missing folder")?,
                show_hidden,
                None,
                duration,
                status_file,
            );
        }
        #[cfg(not(feature = "native-wayland"))]
        return Err(
            "Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle."
                .into(),
        );
        #[cfg(feature = "native-wayland")]
        if role == "settings-manager" {
            return settings_wayland::run(
                duration.map(Duration::from_secs),
                status_file.as_deref(),
            );
        }
        #[cfg(feature = "native-wayland")]
        return power_wayland::run(
            role,
            panel_output.or(power_device),
            duration.map(Duration::from_secs),
            status_file.as_deref(),
        );
    }
    if role == "display-transaction" {
        return Ok(hex_toolkit::display_transaction::guardian(
            &transaction_socket.ok_or("missing transaction socket")?,
            &display
                .or_else(|| std::env::var("DISPLAY").ok())
                .ok_or("no display")?,
            &config,
        )?);
    }
    if role == "wm-save-session" {
        let display = display
            .or_else(|| std::env::var("DISPLAY").ok())
            .ok_or("no X11 display")?;
        if !hex_toolkit::wm_session::request_save(&display)? {
            return Err("Current WM does not offer native session checkpoints".into());
        }
        return Ok(());
    }
    if role == "window-manager" {
        let display = display
            .or_else(|| std::env::var("DISPLAY").ok())
            .ok_or("no X11 display")?;
        let path = if std::env::var_os("HEXFACE_SESSION_MANAGED").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            None
        } else {
            Some(wm_session_path.unwrap_or(hexface_wm::wm_session::path_for(&config, &display)?))
        };
        return crate::desktop_wm::run(display, duration.map(Duration::from_secs), path);
    }
    let desktop_owner = if matches!(role, "session" | "desktop") {
        Some(roles::DesktopOwner::acquire()?)
    } else {
        None
    };
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut arguments = vec!["hextk-desktop-session".to_owned()];
    if let Some(display) = display {
        arguments.extend(["--display".to_owned(), display]);
    }
    if !runtime
        .context()
        .wait_future(initialization.init_check(&mut arguments), NATIVE_TIMEOUT)?
    {
        return Err("could not initialize the native X11 display".into());
    }
    let display = runtime
        .display_manager()
        .get_default_display()
        .ok_or("no native display")?;
    runtime.context().wait_future(
        display.desktop_scale_policy(hex_toolkit::scale_policy::ScalePolicyCommand::Inspect {
            path: config.clone(),
        }),
        NATIVE_TIMEOUT,
    )??;
    let styles = initialization.style_environment();
    let provider = hex_toolkit::css::CssProvider::new();
    provider.load_from_data(&session_style(), STYLE_PRIORITY)?;
    styles.add_css_provider_for_screen(
        &display.get_default_screen().identity(),
        &provider,
        STYLE_PRIORITY,
    );
    let directories = DesktopDirectories::from_environment();
    let menus =
        MenuEnvironment::with_image_provider(Rc::new(runtime.window_environment().icon_theme()));
    menus.set_window_environment(&runtime.window_environment());
    let scaling_installation = OutputScaleInstallation::for_user(
        Some(&prefix),
        None,
        hex_toolkit::display_scaling::OutputScaleStartup::user_entry_path()?,
        config.clone(),
        None,
    )?;
    let panel_service = if role == "panel" {
        Some(hex_toolkit::desktop_panel::PanelService::connect_session()?)
    } else {
        None
    };
    // Finder startup is independent of the panel's configuration and migrations.
    let (panel_items, customization) = if finder.is_some() || role == "notifications" {
        (Default::default(), Default::default())
    } else {
        (
            hex_toolkit::desktop_panel::PanelItems::load(
                &hex_toolkit::desktop_panel::PanelItems::path_for(&config),
            )?,
            customization::CustomizationHost::load(&config)?,
        )
    };
    let _shutdown = (role == "notifications")
        .then(notification_service::signals::Guard::install)
        .transpose()?;
    let notifications = notifications::NotificationHost::new(role, activation)?;
    let session_application =
        hex_toolkit::application::Application::new(Some("org.hextk.Desktop"), &runtime)?;
    session_application.set_flags(hex_toolkit::application::ApplicationFlags::NON_UNIQUE)?;
    session_application
        .set_session_policy(hex_toolkit::application::ApplicationSessionPolicy::Desktop)?;
    session_application.set_register_session(
        matches!(role, "session" | "panel" | "desktop" | "notifications")
            && std::env::var_os("SESSION_MANAGER").is_some(),
    );
    // Native drawing waits use the runtime loop. Lifecycle sources belong to this separate
    // application loop, so a close cannot accidentally quit only an inner drawing wait.
    session_application.register()?;
    let quit = session_application.main_loop();
    display.connect_closed(move |_| {
        quit.main_quit();
    });
    let (job_sender, job_receiver) = std::sync::mpsc::channel();
    let extensions = if role == "panel" {
        plugins::Extensions::load(&config)?
    } else {
        plugins::Extensions::default()
    };
    let color = hex_toolkit::color_policy::ColorFeed::start(display.get_name(), role);
    let color_owner = (role == "session")
        .then(|| hex_toolkit::color_policy::ColorService::start(display.get_name(), &config));
    let app = Rc::new(App {
        color,
        color_token: Cell::new(None),
        _color_owner: color_owner,
        customization: RefCell::new(customization),
        output_watch: RefCell::new(crate::display_modes::OutputWatch::new(display.get_name())),
        shell_watch: RefCell::new((role == "panel").then(|| crate::shell_watch::ShellWatch::new(display.get_name(),true)).flatten()),
        task_layout_changed: Cell::new(false),
        backend: DesktopShell::new(&display),
        display,
        menus,
        registry: if finder.is_some() || role == "notifications" {
            // The panel registry scans XDG directories synchronously. Finder discovery
            // belongs exclusively to its background worker.
            DesktopAppRegistry::new(&DesktopDirectories::default())
        } else {
            DesktopAppRegistry::new(&directories)
        },
        finder_views: Default::default(),
        finder_catalog: Default::default(),
        directories,
        desktop_dir: desktop_dir.unwrap_or_else(installation::desktop_directory),
        runtime: runtime.clone(),
        icon_preference: crate::xfconf::Binding::icon_theme(
            runtime.window_environment().icon_theme(),
        )
        .ok(),
        role,
        desktop_owner: RefCell::new(desktop_owner),
        panel_process: RefCell::new(None),
        profile_editor: RefCell::new(None),
        panel_plugs: RefCell::new(Vec::new()),
        extensions: RefCell::new(extensions),
        plugin_menus: RefCell::new(Vec::new()),
        plugin_menu_generation: Cell::new(0),
        clock: RefCell::new(plugins::ClockHost::new(role == "panel")),
        tray: RefCell::new(Default::default()),
        session_application,
        config,
        scaling_installation,
        surfaces: RefCell::new(BTreeMap::new()),
        dialogs: RefCell::new(Vec::new()),
        session_editors: RefCell::new(Vec::new()),
        scale_dialogs: RefCell::new(Vec::new()),
        notifications,
        panel_service,
        panel_items: RefCell::new(panel_items),
        restart: Cell::new(false),
        busy: Cell::new(false),
        previous_error: RefCell::new(None),
        status_file,
        preferences: RefCell::new(None),
        appearance_active: Cell::new(false),
        provider,
        pending_jobs: Cell::new(0),
        job_sender,
        job_receiver,
    });
    app.report(app.update_preferences());
    app.report(app.apply_appearance());
    // The independent panel can initialize while this process prepares
    // the wallpaper. PanelProcess still owns cleanup if startup fails.
    if role == "session" {
        *app.panel_process.borrow_mut() = Some(roles::PanelProcess::spawn(&app, duration)?);
    }
    match role {
        "appearance" => app.appearance()?,
        "appearance-themes" => app.theme_settings()?,
        "color-settings" => app.color_settings()?,
        "accessibility-settings" => app.accessibility_settings()?,
        "default-applications" => app.default_applications()?,
        "settings" => app.scaling()?,
        "logout" => app.session_sheet(None)?,
        "notification-settings" => notification_settings::open(&app, notification_socket)?,
        "files" => thunar::run(
            file_location.ok_or("Missing folder")?,
            show_hidden,
            Some(&app),
            None,
            None,
        )?,
        "power-settings" | "saver-settings" => {
            power_settings::open(&app, role == "saver-settings", power_device)?
        }
        "settings-manager" => app.settings_manager()?,
        "display-settings" => app.display_modes_dialog()?,
        "configuration-editor" => app.configuration_editor()?,
        "input-devices" => app.input_devices()?,
        "panel-preferences" => app.preferences_dialog(true)?,
        "panel-items" => app.request_panel_items()?,
        "panel-profile" => app.profile_dialog()?,
        "workspace-preferences" => app.workspace_preferences()?,
        "desktop-preferences" => app.preferences_dialog(false)?,
        "applications" => finder
            .as_mut()
            .ok_or("Missing finder invocation")?
            .start(&app)?,
        _ => app.refresh()?,
    }
    if role == "session" {
        let weak = Rc::downgrade(&app);
        app.session_application.connect_query_end(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(
                    hex_toolkit::wm_session::request_save(app.display.get_name())
                        .map(|_| ())
                        .map_err(Into::into),
                );
            }
        });
    }
    if role == "notifications" {
        notifications::NotificationHost::listen(&app);
    } else if role == "session" {
        let weak = Rc::downgrade(&app);
        app.session_application
            .main_loop()
            .timeout_add(25, move || {
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                if !app.busy.replace(true) {
                    let result = app.notifications.tick(&app);
                    app.busy.set(false);
                    if result.is_err() {
                        app.report(result);
                    }
                }
                true
            })?;
    }
    let weak = Rc::downgrade(&app);
    let failure = Rc::new(RefCell::new(None));
    let loop_failure = failure.clone();
    let mut idle = shell::IdleRefresh::new(&app);
    app.session_application.main_loop().timeout_add(
        if finder.is_some() {
            50
        } else if role == "notifications" {
            // Delivery and expiry have a separate fast timer above.
            500
        } else {
            UPDATE_MS
        },
        move || {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            if role == "notifications"
                && (notification_service::signals::pending() || app.notifications.finished())
            {
                app.session_application.main_loop().main_quit();
                return false;
            }
            if let Some(binding) = &app.icon_preference {
                binding.sync();
            }
            app.report(app.refresh_color_policy());
            app.finish_jobs();
            app.report(app.poll_finders());
            app.report(app.reap_profile_editor());
            if app.session_application.quit_requested() {
                app.session_application.main_loop().main_quit();
                return false;
            }
            if matches!(role, "session" | "panel" | "desktop" | "notifications") {
                if let Some(owner) = app.desktop_owner.borrow_mut().as_mut() {
                    if let Err(error) = owner.check() {
                        app.report(Err(error));
                        app.session_application.quit();
                        return false;
                    }
                }
                let ended = app
                    .panel_process
                    .borrow_mut()
                    .as_mut()
                    .map(|child| child.running())
                    .transpose();
                match ended {
                    Ok(Some(false)) => {
                        app.panel_process.borrow_mut().take();
                    }
                    Err(error) => app.report(Err(error)),
                    _ => (),
                }
                if let Err(error) = app.poll_panel() {
                    app.report(Err(error));
                    app.session_application.quit();
                    return false;
                }
                if app.session_application.quit_requested() {
                    return false;
                }
                if idle.due(&app) {
                    let result = app.refresh();
                    idle.record_result(result.is_ok());
                    app.report(result);
                }
            } else {
                // Standalone dialogs still need the native runtime's frame and event sources.
                // Lifecycle ownership stays on this application loop while sync pumps that loop.
                app.report((|| -> Result<()> {
                    app.runtime
                        .context()
                        .wait_future(app.sync_dialog_display(), NATIVE_TIMEOUT)??;
                    if self::matches_status_role(role) {
                        app.write_profile_status()?;
                    }
                    Ok(())
                })());
                if let Some(host) = &mut finder {
                    match host.tick(&app) {
                        Ok(true) => return true,
                        Ok(false) => (),
                        Err(error) => *loop_failure.borrow_mut() = Some(error),
                    }
                    app.session_application.main_loop().main_quit();
                    return false;
                }
                if app.pending_jobs.get() == 0
                    && app
                        .dialogs
                        .borrow()
                        .iter()
                        .all(|window| closed_window(window))
                    && app
                        .scale_dialogs
                        .borrow()
                        .iter()
                        .all(|dialog| closed_window(&dialog.window))
                {
                    app.session_application.main_loop().main_quit();
                    return false;
                }
            }
            true
        },
    )?;
    if let Some(seconds) = duration {
        let quit = app.session_application.main_loop();
        app.session_application.main_loop().timeout_add(
            seconds
                .checked_mul(MILLISECONDS_PER_SECOND)
                .ok_or("duration overflow")?,
            move || {
                quit.main_quit();
                false
            },
        )?;
    }
    app.session_application.main_loop().main()?;
    app.finder_catalog.borrow_mut().take();
    for plug in app.panel_plugs.borrow().iter() {
        plug.widget().destroy();
    }
    let surfaces = std::mem::take(&mut *app.surfaces.borrow_mut());
    for surface in surfaces.values() {
        app.report(surface.retire_navigation(&app));
        surface.destroy();
    }
    for dialog in app.dialogs.borrow().iter() {
        dialog.widget().destroy();
    }
    if let Some(error) = failure.take() {
        return Err(error);
    }
    if app.restart.get() {
        let mut command = roles::restart_command(&app, duration)?;
        if let Some(path) = &app.status_file {
            command.arg("--status-file").arg(path);
        }
        drop(app);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            return Err(command.exec().into());
        }
        #[cfg(not(unix))]
        {
            return Err("panel restart requires Unix exec".into());
        }
    }
    Ok(())
}

impl App {
    // A frame can fill all X11 slots before the periodic dialog sync. Wait
    // within the same timeout and retry only a refused submission. Capacity
    // notifications do not reserve a slot, so another producer may win it.
    async fn sync_dialog_display(&self) -> Result<()> {
        use hex_toolkit::{gdk_desktop::GdkNativeDesktopError, x11_worker::X11WorkerError};
        loop {
            match self.display.sync().await {
                Ok(_) => return Ok(()),
                Err(GdkNativeDesktopError::Worker(X11WorkerError::Backpressure)) => {
                    self.display.worker().wait_for_capacity()?.await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn refresh_color_policy(&self) -> Result<()> {
        let token = self.color.snapshot().token();
        if self.color_token.replace(token) != token {
            for surface in self.surfaces.borrow().values() {
                surface.redraw_color()?;
            }
            for dialog in self.dialogs.borrow().iter() {
                dialog.widget().queue_draw()?;
            }
            for dialog in self.scale_dialogs.borrow().iter() {
                dialog.window.widget().queue_draw()?;
            }
            self.notifications.redraw_color()?;
        }
        Ok(())
    }
    fn report(&self, result: Result<()>) {
        match result {
            Ok(()) => {
                self.previous_error.borrow_mut().take();
            }
            Err(error) => {
                let message = error.to_string();
                if self.previous_error.borrow().as_ref() != Some(&message) {
                    eprintln!("native desktop: {message}");
                }
                self.previous_error.replace(Some(message));
            }
        }
    }

    fn error_dialog(self: &Rc<Self>, message: &str) {
        self.error_for(message, None);
    }

    fn error_for(self: &Rc<Self>, message: &str, parent: Option<&Window>) {
        let result = (|| -> Result<()> {
            let root = column();
            let label = Label::new(message);
            label.set_line_wrap(true)?;
            add(&root, OwnedWidget::new(label), false)?;
            let window = self.dialog("Desktop action", &root)?;
            if let Some(owner) = parent {
                window.set_transient_for(Some(owner))?;
                window.set_destroy_with_parent(true);
            }
            let close = Button::new("Close");
            let weak = window.downgrade();
            close.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    window.widget().destroy();
                }
            })?;
            add(&root, OwnedWidget::new(close), false)?;
            Ok(())
        })();
        self.report(result);
    }

    fn dialog(&self, title: &str, root: &WidgetBox) -> Result<Window> {
        self.dialog_with_options(title, root, "", None)
    }

    fn dialog_with_options(
        &self,
        title: &str,
        root: &WidgetBox,
        startup_id: &str,
        finder: Option<&launcher::Geometry>,
    ) -> Result<Window> {
        let window = Window::with_environment(&self.runtime.window_environment())?;
        window.set_title(Some(title))?;
        settings_access::fit(&window, &self.display)?;
        if let Some(g) = finder {
            g.prepare(&window, &self.display)?;
        }
        if !startup_id.is_empty() {
            self.runtime
                .context()
                .wait_future(window.set_startup_id(Some(startup_id)), NATIVE_TIMEOUT)??;
        }
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.set_child(Some(OwnedWidget::new(root.clone())))?;
        window.set_child(Some(&OwnedWidget::new(viewport)))?;
        if finder.is_some() {
            settings_access::prepare_controls(&window)?;
        } else {
            settings_access::prepare(&window, root)?;
        }
        if let Err(error) = window.widget().show_all() {
            window.widget().destroy();
            return Err(format!("Unable to show {title}: {error}").into());
        }
        if let Some(error) = window.take_native_error() {
            window.widget().destroy();
            return Err(format!("Unable to render {title}: {error}").into());
        }
        settings_access::install(
            &self.session_application.main_loop(),
            &window,
            &self.display,
            &self.runtime.context(),
        )?;
        self.dialogs
            .borrow_mut()
            .retain(|window| !window.widget().is_destroyed());
        self.dialogs.borrow_mut().push(window.clone());
        Ok(window)
    }

    fn scaling(&self) -> Result<()> {
        let dialog = scaling_settings::ScalingSettings::new(
            &self.runtime,
            &self.display,
            self.config.clone(),
            self.scaling_installation.startup(),
            &self.runtime.window_environment().style_environment(),
        )?;
        dialog.show()?;
        self.scale_dialogs
            .borrow_mut()
            .retain(|dialog| !dialog.window.widget().is_destroyed());
        self.scale_dialogs.borrow_mut().push(dialog);
        Ok(())
    }

    fn menu_base(self: &Rc<Self>) -> Result<Menu> {
        let menu = Menu::new(&self.menus)?;
        for (label, action) in [
            ("Display scaling", "scaling"),
            ("Appearance", "appearance"),
            ("Find an application", "applications"),
            ("Run Program…", "run-program"),
            ("Desktop settings", "settings-manager"),
            ("Log out…", "logout"),
        ] {
            let item = MenuItem::new_with_label(label)?;
            let weak = Rc::downgrade(self);
            item.connect_activate(move |_| {
                if let Some(app) = weak.upgrade() {
                    let result = match action {
                        "scaling" => app.scaling(),
                        "appearance" => app.appearance(),
                        "applications" | "run-program" => app.applications(action == "run-program"),
                        "settings-manager" => app.settings_manager(),
                        _ => app.session_sheet(None),
                    };
                    app.report(result);
                }
            });
            menu.shell().append(&item)?;
        }
        menu.widget().show_all()?;
        Ok(menu)
    }
}

fn column() -> WidgetBox {
    let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
    let _ = root
        .widget()
        .set_margins(hex_toolkit::widget_layout::WidgetMargins {
            left: MARGIN,
            right: MARGIN,
            top: MARGIN,
            bottom: MARGIN,
        });
    root
}

fn add(parent: &WidgetBox, child: OwnedWidget, expand: bool) -> Result<()> {
    child.widget_state().show()?;
    parent.pack_start(child, expand, true, 0)?;
    Ok(())
}

// An external WM destroy can retire the native resource before the widget's delete dispatch.
fn closed_window(window: &Window) -> bool {
    window.widget().is_destroyed()
        || window
            .widget()
            .get_window()
            .is_some_and(|native| native.is_destroyed())
}

use hex_toolkit::scale_policy::DisplayPolicy;

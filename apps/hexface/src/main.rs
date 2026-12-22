//! Module: hexface.bin.desktop
//! Purpose: Run Hexface using the installed HexTk development SDK.
//! Created: 2026-12-06
//! Architecture: The desktop application imports the application facade and installed SDK.

extern crate hexface as hex_toolkit;

use hexface::session_host as desktop;
mod scaling;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    hexface::configure_presentation();
    let alias = std::env::args_os().next().and_then(|p| {
        std::path::Path::new(&p)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    });
    // The release bundle shares one Rust image across the desktop entry points.
    // Keep OS strings intact until the file manager has parsed local paths.
    match alias.as_deref() {
        Some("hextk-display-scaling") => return scaling::main(),
        Some("hexface-wm") => return hexface_wm::run(),
        Some("hexface-thunar") => {
            return desktop::thunar::command(std::env::args_os().skip(1));
        }
        Some("hex-desktop") => return hexface::hex_desktop::command(std::env::args().skip(1)),
        Some("hex-desktop-settings") => {
            return hexface::hex_desktop::preferences_ui::command(std::env::args().skip(1));
        }
        Some("hex-power-manager-settings") => return desktop::power_settings::command("power"),
        Some("hex-screensaver-settings") => return desktop::power_settings::command("saver"),
        _ => (),
    }
    let mut session_arguments = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "Arguments must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    if session_arguments.first().is_some_and(|arg| arg == "--keyway") {
        return desktop::keyway::command(&session_arguments[1..]);
    }
    if session_arguments.first().is_some_and(|arg| arg == "--snappy") {
        return hexface::snappy::command(&session_arguments[1..]);
    }
    if alias.as_deref() == Some("hexface-portal") {
        return hexface::portal::command(session_arguments);
    }
    if let Some(result) = desktop::thunar::desktop_entry(&session_arguments) {
        return result;
    }
    if alias.as_deref() == Some("hexface-notifications") {
        return desktop::notification_service::command(session_arguments);
    }
    if alias.as_deref() == Some("hexface-notifications-settings") {
        return desktop::notification_settings::command(session_arguments);
    }
    if session_arguments
        .first()
        .is_some_and(|v| v == "--notification-settings")
    {
        return desktop::notification_settings::command(
            session_arguments.into_iter().skip(1).collect(),
        );
    }
    if matches!(
        alias.as_deref(),
        Some("hex-appfinder" | "xfce4-appfinder" | "xfrun4")
    ) || session_arguments
        .iter()
        .any(|arg| matches!(arg.as_str(), "--applications" | "--collapsed"))
    {
        return desktop::finder::command(alias.as_deref(), session_arguments.into_iter());
    }
    if let Some(result) =
        hexface::hex_desktop::managed::dispatch(alias.as_deref(), session_arguments.clone())
    {
        return result;
    }
    if matches!(
        alias.as_deref(),
        Some("hexface-session-settings" | "xfce4-session-settings")
    ) {
        return hexface::session_manager::preferences_command(session_arguments);
    }
    if alias.as_deref() == Some("hexface-session-manager") {
        if session_arguments.as_slice() == ["--help"] {
            println!(
                "HexTk Hexface native session manager: --config PATH, --session-manager-config PATH, --display DISPLAY, --duration SECONDS"
            );
            return Ok(());
        }
        let current = std::env::current_exe()?;
        let prefix = current
            .parent()
            .and_then(|p| p.parent())
            .ok_or("missing managed prefix")?;
        let managed = hexface::session_manager::ManagedSessionInstallation::from_prefix(prefix)?
            .ok_or("manager alias needs a managed installation")?;
        if !session_arguments.iter().any(|s| {
            matches!(
                s.as_str(),
                "--session-capabilities"
                    | "--session-manager-capabilities"
                    | "--session-manager-status"
                    | "--session-manager-list-sessions"
                    | "--session-manager"
            )
        }) {
            session_arguments.insert(0, "--session-manager".into());
        }
        if session_arguments.iter().any(|s| s == "--session-manager") {
            if !session_arguments.iter().any(|s| s == "--config") {
                session_arguments.extend([
                    "--config".into(),
                    managed
                        .desktop()
                        .preferences_path()
                        .to_string_lossy()
                        .into_owned(),
                ]);
            }
            session_arguments.extend([
                "--managed-prefix".into(),
                prefix.to_string_lossy().into_owned(),
            ]);
        }
        return hexface::session_manager::command(session_arguments.into_iter());
    }
    if matches!(
        alias.as_deref(),
        Some("xfce4-session-logout" | "hexface-session-logout")
    ) {
        return hexface::session_manager::logout_command(session_arguments);
    }
    if session_arguments
        .first()
        .is_some_and(|s| s == "--session-logout")
    {
        session_arguments.remove(0);
        return hexface::session_manager::logout_command(session_arguments);
    }
    if session_arguments
        .first()
        .is_some_and(|s| s == "--session-preferences")
    {
        session_arguments.remove(0);
        return hexface::session_manager::preferences_command(session_arguments);
    }
    if session_arguments.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--session-manager"
                | "--session-manager-status"
                | "--session-manager-list-sessions"
                | "--session-capabilities"
                | "--session-manager-capabilities"
        )
    }) {
        let result = hexface::session_manager::command(session_arguments.into_iter());
        if let Err(error) = &result {
            if let Some(status) = error.downcast_ref::<hexface::session_manager::SessionExit>() {
                std::process::exit(status.0);
            }
        }
        return result;
    }
    let mut arguments = std::env::args().skip(1);
    let mode = arguments.next();
    if mode.as_deref() == Some("--pointer-typing-worker") {
        let display = arguments.next().ok_or("missing typing-worker display")?;
        if arguments.next().is_some() {
            return Err("unexpected typing-worker argument".into());
        }
        return hexface::pointer_policy::typing::run(&display).map_err(Into::into);
    }
    if mode.as_deref() == Some("--native-plugin") {
        let kind = arguments.next().ok_or("missing native plugin kind")?;
        if arguments.next().is_some() {
            return Err("unexpected native plugin argument".into());
        }
        return hexface::native_plugins::run_child(&kind).map_err(Into::into);
    }
    let color_arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if color_arguments.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--color-policy"
                | "--color-status"
                | "--color-import"
                | "--color-validate"
                | "--color-assign"
                | "--color-default"
                | "--color-remove"
                | "--color-reset"
                | "--color-enable"
                | "--color-renderer"
                | "--color-calibration"
                | "--color-publication"
        )
    }) {
        return hexface::color_policy::command(color_arguments.into_iter());
    }
    let result = desktop::run();
    if let Err(error) = &result {
        if let Some(status) = error.downcast_ref::<hexface::session_manager::SessionExit>() {
            std::process::exit(status.0);
        }
    }
    result
}

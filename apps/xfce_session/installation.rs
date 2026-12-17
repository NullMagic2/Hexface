//! Module: hex_toolkit.apps.xfce_session.installation
//! Purpose: Select explicit native desktop installation roots and the user's desktop directory.
//! Created: 2026-11-26
//! Architecture: CLI paths select the reusable managed installer. XDG directories are data;
//! parsing never evaluates a shell and installation never changes the current login environment.

use super::*;
use hex_toolkit::desktop_installation::DesktopComponentInstallation;
use hex_toolkit::display_scaling::OutputScaleStartup;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Instant;

const CONTROLLER_POLL: Duration = Duration::from_millis(250);

struct SessionChild(Child);

impl Drop for SessionChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn prefix(value: Option<PathBuf>) -> Result<PathBuf> {
    let path = value
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local")))
        .ok_or("no user installation prefix")?;
    Ok(if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    })
}

pub(super) fn update(prefix: &Path, config: &Path, install: bool, packaged: bool) -> Result<()> {
    let dirs = DesktopDirectories::from_environment();
    let config_root = dirs
        .config
        .first()
        .ok_or("no user configuration directory")?;
    let data_root = if std::env::var_os("XDG_DATA_HOME").is_some() {
        dirs.data.first().ok_or("no user data directory")?.clone()
    } else {
        prefix.join("share")
    };
    let config = if config.is_absolute() {
        config.to_owned()
    } else {
        std::env::current_dir()?.join(config)
    };
    let installation = if packaged {
        DesktopComponentInstallation::packaged(prefix, &config)?
    } else if !install
        && let Some(existing) = DesktopComponentInstallation::from_receipt(prefix)?
        && existing.is_packaged()
    {
        existing
    } else {
        DesktopComponentInstallation::new(prefix, config_root, &data_root, &config)?
    };
    let config_root = installation.config_root();
    let data_root = installation.data_root();
    let managed =
        hex_toolkit::session_manager::ManagedSessionInstallation::new(installation.clone());
    if install {
        managed.preflight()?;
        let controller = OutputScaleInstallation::new(
            prefix,
            &data_root.join("applications"),
            config_root.join("autostart/hextk-display-scaling.desktop"),
            config.clone(),
            None,
        )?;
        let source = std::env::current_exe()?.with_file_name("hextk-display-scaling");
        if source.is_file() {
            managed.install(&std::env::current_exe()?, Some((&controller, &source)))?;
        } else {
            if !controller.is_installed()? {
                return Err(
                    "install the companion hextk-display-scaling executable beside this program"
                        .into(),
                );
            }
            managed.install(&std::env::current_exe()?, None)?;
        }
    } else {
        managed.uninstall()?;
    }
    println!(
        "{} {DESKTOP_SESSION_NAME} desktop: {}",
        if install { "Installed" } else { "Removed" },
        installation.executable().display()
    );
    Ok(())
}

pub(super) fn start_session(
    prefix: &Path,
    config: &Path,
    display_name: Option<&str>,
    native_manager: Option<bool>,
    dedicated_wayland: bool,
    duration: Option<u64>,
    status: Option<PathBuf>,
) -> Result<()> {
    #[cfg(not(feature = "native-wayland"))]
    let _ = status;
    let installation = DesktopComponentInstallation::from_receipt(prefix)?
        .ok_or("no managed native desktop selection under this prefix")?;
    if config != installation.preferences_path() {
        return Err("session preferences differ from the installed selection".into());
    }
    let managed =
        hex_toolkit::session_manager::ManagedSessionInstallation::new(installation.clone());
    use hex_toolkit::hex_desktop::{Backend, wayland_platform};
    let deployment = managed.desktop_deployment();
    let platform = wayland_platform::resolve(
        deployment.selected_platform()?,
        dedicated_wayland.then_some(Backend::Wayland),
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
    )?;
    if installation.is_packaged() && native_manager == Some(false) {
        return Err("Packaged logins use the native session manager".into());
    }
    if platform == Backend::Wayland {
        if display_name.is_some() || native_manager == Some(false) {
            return Err("Native Wayland login cannot use an X11 display override or retained session manager".into());
        }
        if !dedicated_wayland
            && native_manager.is_none()
            && managed.selected_backend()? != hex_toolkit::session_manager::SessionBackend::Native
        {
            return Err(
                "Select the native session manager before starting a Wayland session".into(),
            );
        }
        #[cfg(not(feature = "native-wayland"))]
        return Err(
            "Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle."
                .into(),
        );
        #[cfg(feature = "native-wayland")]
        return hex_toolkit::hex_desktop::wayland_session::login(
            &managed,
            dedicated_wayland,
            duration,
            status,
        );
    }
    let native_manager = native_manager.unwrap_or(
        managed.selected_backend()? == hex_toolkit::session_manager::SessionBackend::Native,
    );

    let name = display_name
        .map(str::to_owned)
        .or_else(|| std::env::var("DISPLAY").ok())
        .ok_or("no X11 display")?;
    let native_display = hex_toolkit::x11::X11Display::parse(&name)?;
    let cookie = hex_toolkit::toolkit_init::xauthority_cookie(&name);
    let mut observer =
        hex_toolkit::x11::X11Connection::connect(native_display, cookie.as_ref(), NATIVE_TIMEOUT)?;
    let root = observer.peer_window(observer.screen().root)?;
    if observer.query_window_attributes(root)?.all_event_masks
        & hex_toolkit::x11::X11EventMask::SUBSTRUCTURE_REDIRECT.bits()
        != 0
    {
        return Err(
            "this X11 display already has a window manager; start the selected session from login"
                .into(),
        );
    }
    if native_manager {
        let lease = managed.acquire_session()?;
        use hex_toolkit::session_manager as session;
        let profile = session::SessionConfig::path_for(config);
        let mut environment = session::SessionEnvironment::capture(&name)?;
        if installation.is_packaged() {
            session::initialize_profile(&profile, session::LOGIN_CHANNEL)?;
        } else {
            session::initialize_managed_profile(&profile)?;
        }
        environment.apply_installation(&installation)?;
        environment.set("XDG_DATA_DIRS", managed.notification_data_dirs()?)?;
        let mut paths = vec![prefix.join("bin")];
        paths.extend(
            std::env::var_os("PATH")
                .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        environment.set("PATH", std::env::join_paths(paths)?)?;
        drop(lease);
        return hex_toolkit::session_manager::start_native_session_for(
            installation.executable(),
            config,
            &name,
            &environment,
            duration,
        );
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        let status = Command::new("dbus-run-session")
            .arg("--")
            .arg(installation.executable())
            .arg("--start-session")
            .args(["--session-backend", "retained"])
            .arg("--config")
            .arg(config)
            .arg("--display")
            .arg(&name)
            .status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(format!("session bus starter exited with {status}").into())
        };
    }
    let _lease = managed.acquire_session()?;
    let mut settings_ownership =
        hex_toolkit::desktop_settings::DesktopSettingsOwnership::connect_session()?;
    let mut paths = vec![prefix.join("bin")];
    paths.extend(
        std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    let environment = |command: &mut Command| -> Result<()> {
        command
            .env("DISPLAY", &name)
            .env("PATH", std::env::join_paths(&paths)?)
            .env("HEXTK_DESKTOP_SCALE_CONFIG", config)
            .env("HEXTK_POLICY_SUPERVISED", "1")
            .env("XDG_CONFIG_HOME", installation.config_root())
            .env("XDG_DATA_HOME", installation.data_root());
        Ok(())
    };
    let executable = prefix.join("bin/hextk-display-scaling");
    let startup = OutputScaleStartup::new(
        installation
            .config_root()
            .join("autostart/hextk-display-scaling.desktop"),
        executable.clone(),
        config.to_owned(),
        None,
    )?;
    let restore = startup.is_enabled()?;
    let start_controller = || -> Result<SessionChild> {
        let mut command = Command::new(&executable);
        environment(&mut command)?;
        Ok(SessionChild(
            command.arg("--watch").arg("--config").arg(config).spawn()?,
        ))
    };
    let mut controller = if restore {
        Some(start_controller()?)
    } else {
        None
    };
    if let Some(child) = controller.as_mut() {
        let start = Instant::now();
        loop {
            if let Some(status) = child.0.try_wait()? {
                return Err(format!("session scale controller exited with {status}").into());
            }
            let state = hex_toolkit::scale_policy::operate(
                &name,
                hex_toolkit::scale_policy::ScalePolicyCommand::Inspect {
                    path: config.to_owned(),
                },
            )?;
            if state.owner.is_some() {
                break;
            }
            if start.elapsed() >= NATIVE_TIMEOUT {
                return Err("session scale controller did not acquire ownership".into());
            }
            std::thread::sleep(CONTROLLER_POLL);
        }
    }
    let mut command = Command::new("xfce4-session");
    environment(&mut command)?;
    let mut session = SessionChild(command.spawn()?);
    let status = loop {
        if let Some(status) = session.0.try_wait()? {
            break status;
        }
        settings_ownership.check()?;
        if restore {
            if let Some(child) = controller.as_mut() {
                if child.0.try_wait()?.is_some() {
                    controller = None;
                }
            }
            if !executable.is_file() {
                controller = None;
            } else if controller.is_none() {
                controller = Some(start_controller()?);
            }
        }
        std::thread::sleep(CONTROLLER_POLL);
    };
    if !status.success() {
        return Err(format!("Xfce session exited with {status}").into());
    }
    Ok(())
}

pub(super) fn desktop_directory() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let dirs = DesktopDirectories::from_environment();
    if let Some(root) = dirs.config.first() {
        if let Ok(bytes) = std::fs::read(root.join("user-dirs.dirs")) {
            const MAX_USER_DIR_BYTES: usize = 16 * 1024;
            if bytes.len() <= MAX_USER_DIR_BYTES {
                for line in String::from_utf8_lossy(&bytes).lines() {
                    if let Some(value) = line
                        .trim()
                        .strip_prefix("XDG_DESKTOP_DIR=")
                        .and_then(|value| value.strip_prefix('"'))
                        .and_then(|value| value.strip_suffix('"'))
                    {
                        let path = value
                            .strip_prefix("$HOME/")
                            .map(|relative| home.join(relative))
                            .unwrap_or_else(|| PathBuf::from(value));
                        if path.is_absolute() && !value.contains(['`', '\n', '\0']) {
                            return path;
                        }
                    }
                }
            }
        }
    }
    home.join("Desktop")
}

pub(super) fn select_backend(prefix: &Path, config: &Path, native: bool) -> Result<()> {
    let installation =
        hex_toolkit::session_manager::ManagedSessionInstallation::from_prefix(prefix)?
            .ok_or("no managed desktop installation")?;
    if config != installation.desktop().preferences_path() {
        return Err("session preferences differ from installed selection".into());
    }
    let backend = if native {
        hex_toolkit::session_manager::SessionBackend::Native
    } else {
        hex_toolkit::session_manager::SessionBackend::Retained
    };
    installation.select_backend(backend)?;
    println!(
        "Selected Hexface {} session manager for the managed login entry",
        backend.name()
    );
    Ok(())
}

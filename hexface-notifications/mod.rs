//! Service entry point shared by display login and standalone invocations.
use super::Result;
use std::{env, fs, path::Path};

pub(super) mod signals;

pub fn command(args: Vec<String>) -> Result<()> {
    match args.as_slice() {
        [flag] if matches!(flag.as_str(), "-V" | "--version") => {
            println!(
                "hexface-notifications {} (Hexface, HexTk)",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        [flag] if flag == "--focus-latest" => {
            let mut bus = crate::desktop_bus::DesktopBusConnection::connect_session()?;
            let owner = bus.get_name_owner("org.xfce.Notifyd")?;
            bus.call(
                &owner,
                "/org/xfce/Notifyd",
                "org.hexface.Notifications",
                "FocusLatest",
                vec![],
            )?;
            return Ok(());
        }
        [flag] if matches!(flag.as_str(), "-h" | "--help") => {
            println!(
                "hexface-notifications [--display DISPLAY] [--duration SECONDS] [--config PATH] [--status-file PATH]\n  --focus-latest    Request keyboard access to the latest notification\n  -V, --version\n  --install-activation NEW_DIRECTORY [--systemd]\n  --activate    Start from a Hexface session activation entry"
            );
            return Ok(());
        }
        [flag, dir, tail @ ..] if flag == "--install-activation" => {
            if !tail.is_empty() && tail != ["--systemd"] {
                return Err("expected --install-activation NEW_DIRECTORY [--systemd]".into());
            }
            return install_activation(Path::new(dir), !tail.is_empty());
        }
        [flag] if flag == "--activate" => {
            if !env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .any(|s| s == "Hexface")
            {
                return Err("notification activation requires a Hexface session".into());
            }
        }
        _ => {
            for pair in args.chunks(2) {
                if pair.len() != 2
                    || pair[1].is_empty()
                    || !matches!(
                        pair[0].as_str(),
                        "--display" | "--duration" | "--config" | "--status-file"
                    )
                {
                    return Err(format!(
                        "invalid notification option or missing value: {}",
                        pair[0]
                    )
                    .into());
                }
                if pair[0] == "--duration" && pair[1].parse::<u64>()?.checked_mul(1000).is_none() {
                    return Err("duration overflow".into());
                }
            }
        }
    }
    let explicit = args.chunks_exact(2).any(|a| a[0] == "--display");
    let session = env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if !explicit
        && (session == "wayland"
            || (session != "x11"
                && env::var_os("DISPLAY").is_none()
                && env::var_os("WAYLAND_DISPLAY").is_some()))
    {
        #[cfg(hextk_wayland_overlay)]
        return super::notifications::wayland::run(&args);
        #[cfg(not(hextk_wayland_overlay))]
        return Err("native notifications require libhextk-dev 0.5.0-1+hexface7 or later".into());
    }
    super::run_host(std::iter::once("--notifications".into()).chain(args), None)
}

// A dedicated pair of XDG roots, selected before starting the session bus.
// Never overwrite another desktop's provider or a managed installation receipt.
fn install_activation(root: &Path, systemd: bool) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let exe = env::current_exe()?;
    let path = exe.to_str().ok_or("activation path must be UTF-8")?;
    if path.contains(['\\', '"', '%', '$', '\u{60}', '\n', '\r', '\t']) {
        return Err("unsupported character in activation executable path".into());
    }
    let role = if exe
        .file_name()
        .is_some_and(|n| n == "hextk-desktop-session")
    {
        " --notifications"
    } else {
        ""
    };
    let exec = format!("\"{path}\"{role} --activate");
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let write = |relative: &str, contents: String| -> Result<()> {
        let file = root.join(relative);
        fs::create_dir_all(file.parent().ok_or("invalid activation path")?)?;
        fs::write(file, contents)?;
        Ok(())
    };
    let result = (|| -> Result<()> {
        write(
            "config/autostart/xfce4-notifyd.desktop",
            "[Desktop Entry]\nType=Application\nName=Replaced by Hexface\nHidden=true\n".into(),
        )?;
        write(
            "config/autostart/hexface-notifications.desktop",
            format!(
                "[Desktop Entry]\nType=Application\nName=Hexface Notifications\nOnlyShowIn=Hexface;\nExec={exec}\nStartupNotify=false\n"
            ),
        )?;
        let unit = if systemd {
            write(
                "config/systemd/user/hexface-notifications.service",
                format!(
                    "[Unit]\nDescription=Hexface Notifications\nPartOf=graphical-session.target\n\n[Service]\nType=dbus\nBusName=org.freedesktop.Notifications\nExecStart={exec}\n"
                ),
            )?;
            "SystemdService=hexface-notifications.service\n"
        } else {
            ""
        };
        for name in ["org.freedesktop.Notifications", "org.xfce.Notifyd"] {
            write(
                &format!("data/dbus-1/services/{name}.service"),
                format!("[D-BUS Service]\nName={name}\nExec={exec}\n{unit}"),
            )?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(root);
    }
    result
}

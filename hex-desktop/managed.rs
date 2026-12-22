//! Module: hexface.hex_desktop.managed
//! Purpose: Route owned desktop aliases and supervise the selected managed desktop role.
//! Created: 2026-12-10
//! Architecture: Explicit stored executable receipts and literal argv replace no foreign PATH
//! command. Existing D-Bus/X11 owners are observed before launch; children retain final leases.
use super::{
    Result,
    installation::{DesktopBackend, Installation},
    wayland_platform::{DesktopPlatform, resolve},
};
use std::{
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};
const STEP: Duration = Duration::from_millis(25);
/// A component that ran this long had started properly, so its next failure is a new one.
const SETTLED: Duration = Duration::from_secs(60);
const SUPERVISOR_POLL: Duration = Duration::from_millis(100);
pub(super) const STOP_WAIT: Duration = Duration::from_secs(2);
pub(super) struct OwnedChild(pub(super) Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_some() {
            return;
        }
        let _ = super::signals::terminate(self.0.id());
        let until = Instant::now() + STOP_WAIT;
        while Instant::now() < until {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(STEP);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn install(prefix: Option<PathBuf>) -> Result<Installation> {
    if let Some(p) = prefix {
        return Installation::from_prefix(&p)?
            .ok_or_else(|| "No managed desktop deployment".into());
    }
    Installation::from_current()?.ok_or_else(|| "No managed desktop deployment".into())
}

fn text_value(args: &[String], name: &str) -> Result<Option<String>> {
    let mut value = None;
    for (index, argument) in args.iter().enumerate() {
        let found = if argument == name {
            Some(
                args.get(index + 1)
                    .ok_or_else(|| format!("Missing {name} value"))?
                    .clone(),
            )
        } else {
            argument
                .strip_prefix(name)
                .and_then(|tail| tail.strip_prefix('='))
                .map(str::to_owned)
        };
        if let Some(found) = found {
            if value.replace(found).is_some() {
                return Err(format!("Repeated {name}").into());
            }
        }
    }
    Ok(value)
}

fn current_config(install: &Installation, args: &[String]) -> Result<()> {
    if let Some(config) = text_value(args, "--config")? {
        if Path::new(&config) != install.base().preferences_path() {
            return Err("Managed desktop configuration differs from installed selection".into());
        }
    }
    Ok(())
}

pub(super) fn bus_free() -> Result<()> {
    let mut bus = crate::desktop_bus::DesktopBusConnection::connect_session()?;
    for name in [super::SERVICE, "org.hextk.DesktopComponents"] {
        match bus.get_name_owner(name) {
            Ok(_) => {
                return Err(
                    "A desktop owner is already running; stop it before starting the selected role"
                        .into(),
                );
            }
            Err(crate::desktop_bus::DesktopBusError::RemoteError(m))
                if m.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
            {
                ()
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
/// A desktop that was cut off leaves its identity behind, and the X server gives the window
/// number to another client: only a window that says it is a desktop counts.
fn is_desktop(x: &mut crate::x11::X11Connection, id: u32) -> Result<bool> {
    let mut atom = |name: &str| -> Result<_> {
        Ok(x.intern_atom(&crate::x11::X11AtomName::new(name.as_bytes().to_vec())?, true)?)
    };
    let (Some(kind), Some(desktop)) = (
        atom("_NET_WM_WINDOW_TYPE")?,
        atom("_NET_WM_WINDOW_TYPE_DESKTOP")?,
    ) else {
        return Ok(false);
    };
    let window = x.peer_window(id)?;
    Ok(x.get_property(window, kind, None, 0, 16, false)
        .is_ok_and(|reply| {
            reply.data.is_some_and(|types| {
                types
                    .encoded()
                    .chunks_exact(4)
                    .any(|value| value == desktop.id().to_le_bytes())
            })
        }))
}
fn owner_free(display: &str) -> Result<()> {
    bus_free()?;
    let mut x = crate::x11::X11Connection::connect(
        crate::x11::X11Display::parse(display)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        STOP_WAIT,
    )?;
    for name in [
        format!(
            "_NET_DESKTOP_MANAGER_S{}",
            crate::x11::X11Display::parse(display)?.screen
        ),
        format!(
            "XFDESKTOP_SELECTION_{}",
            crate::x11::X11Display::parse(display)?.screen
        ),
    ] {
        if let Some(a) = x.intern_atom(&crate::x11::X11AtomName::new(name.into_bytes())?, true)? {
            if x.get_selection_owner(a)?.window.is_some() {
                return Err("An X11 desktop selection is already owned".into());
            }
        }
    }
    let root = x.peer_window(x.screen().root)?;
    for property in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
        if let Some(atom) = x.intern_atom(
            &crate::x11::X11AtomName::new(property.as_bytes().to_vec())?,
            true,
        )? {
            let reply = x.get_property(root, atom, None, 0, 1, false)?;
            if let Some(data) = reply.data {
                let bytes = data.encoded();
                if bytes.is_empty() {
                    continue;
                }
                if reply.format != 32 || bytes.len() != 4 || reply.bytes_after != 0 {
                    return Err("A desktop identity property cannot be qualified".into());
                }
                let id = u32::from_le_bytes(bytes.try_into()?);
                if id != 0 && is_desktop(&mut x, id)? {
                    return Err("A live desktop identity is already published".into());
                }
            }
        }
    }
    Ok(())
}

fn display(args: &[String]) -> Result<String> {
    text_value(args, "--display")?
        .or_else(|| std::env::var("DISPLAY").ok())
        .ok_or_else(|| "Missing managed X11 display".into())
}

fn run_child(mut command: Command) -> Result<()> {
    let _signals = super::signals::Guard::install()?;
    let mut child = OwnedChild(command.spawn()?);
    loop {
        if let Some(status) = child.0.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("Selected desktop command exited with {status}").into())
            };
        }
        if super::signals::pending().is_some() {
            return Ok(());
        }
        std::thread::sleep(SUPERVISOR_POLL);
    }
}

fn desktop(install: &Installation, args: Vec<String>) -> Result<()> {
    current_config(install, &args)?;
    let native = install.selected()? == DesktopBackend::Native;
    let mut command = install.desktop_command()?;
    if native {
        let parsed = super::parse(args.clone())?;
        if let super::Invocation::Run(ref o) = parsed {
            let backend = resolve(
                install.selected_platform()?,
                o.backend,
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            )?;
            super::capabilities::validate_start(Some(backend), &o.required)?;
            if o.action.is_none() {
                if backend == super::Backend::Wayland {
                    bus_free()?;
                } else {
                    owner_free(&display(&args)?)?;
                }
            }
        }
        let explicit = if let super::Invocation::Run(ref options) = parsed {
            options.backend
        } else {
            None
        };
        let backend = resolve(
            install.selected_platform()?,
            explicit,
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        )?;
        let mut skip = false;
        for arg in args {
            if skip {
                skip = false;
                continue;
            }
            if arg == "--backend" {
                skip = true;
            } else if !arg.starts_with("--backend=") {
                command.arg(arg);
            }
        }
        command.args([
            "--backend",
            if backend == super::Backend::Wayland {
                "wayland"
            } else {
                "x11"
            },
        ]);
        if text_value(
            &command
                .get_args()
                .map(|s| s.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            "--config",
        )?
        .is_none()
        {
            command
                .arg("--config")
                .arg(install.base().preferences_path());
        }
        run_child(command)
    } else {
        let parsed = super::parse(args.clone())?;
        let remote = if let super::Invocation::Run(o) = parsed {
            let backend = resolve(
                install.selected_platform()?,
                o.backend,
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            )?;
            if backend == super::Backend::Wayland {
                return Err("Retained xfdesktop is X11 compatibility only; select the native Rust desktop for Wayland".into());
            }
            super::capabilities::validate_start(Some(backend), &o.required)?;
            if o.action.is_none() {
                owner_free(&display(&args)?)?;
            }
            o.action.is_some_and(super::Action::remote_only)
        } else {
            true
        };
        let _active = if remote {
            None
        } else {
            Some(install.activity("desktop")?)
        };
        // Retained xfdesktop does not consume Hexface's shared JSON or native backend selector.
        let mut skip = false;
        for arg in args {
            if skip {
                skip = false;
                continue;
            }
            if matches!(arg.as_str(), "--config" | "--backend") {
                skip = true;
            } else if !arg.starts_with("--backend=") && !arg.starts_with("--config=") {
                command.arg(arg);
            }
        }
        run_child(command)
    }
}

/// A display server that stopped answering, as it does while a hung GPU resets, still accepts
/// connections; one that exited refuses them.
fn stalled(display: &str) -> bool {
    crate::native_wire::NativeWire::connect(display).is_err_and(|error| {
        !matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
        )
    })
}
fn components(install: &Installation, args: &[String]) -> Result<()> {
    let super::Invocation::Run(options) = super::parse(args.iter().cloned())? else {
        return Err("Use the desktop information options without --session".into());
    };
    let backend = resolve(
        install.selected_platform()?,
        options.backend,
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
    )?;
    super::capabilities::validate_start(Some(backend), &options.required)?;
    if options.action.is_some() {
        return Err("Use xfdesktop for individual desktop actions".into());
    }
    if backend == super::Backend::Wayland {
        current_config(install, args)?;
        #[cfg(not(feature = "native-wayland"))]
        return Err(
            "Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle."
                .into(),
        );
        #[cfg(feature = "native-wayland")]
        {
            super::wayland::validate(&options)?;
            return super::wayland_session::components(install, options);
        }
    }
    current_config(install, args)?;
    let name = display(args)?;
    owner_free(&name)?;
    let _lease = install.activity("components")?;
    let _signals = super::signals::Guard::install()?;
    let seconds = text_value(args, "--duration")?
        .map(|n| n.parse::<u64>())
        .transpose()?;
    if seconds.is_some_and(|n| n == 0 || n > 86400) {
        return Err("Duration must be 1–86400 seconds".into());
    }
    let mut children = Vec::new();
    let packaged = install.base().is_packaged();
    for role in [
        "--panel",
        "--notifications",
        "--color-policy",
        "--managed-desktop",
    ] {
        let mut command = Command::new(install.base().executable());
        install.environment(&mut command);
        command
            .args([role, "--display", &name, "--config"])
            .arg(install.base().preferences_path());
        if let Some(n) = seconds {
            command.args(["--duration", &n.to_string()]);
        }
        if role == "--managed-desktop" {
            if let Some(status) = text_value(args, "--status-file")? {
                command.args(["--status-file", &status]);
            }
        }
        command.env_remove("DESKTOP_AUTOSTART_ID");
        let child = OwnedChild(command.spawn()?);
        children.push((role, command, Some(child), 0u32, None::<Instant>, Instant::now()));
    }
    let began = Instant::now();
    while super::signals::pending().is_none()
        && seconds.is_none_or(|n| began.elapsed() < Duration::from_secs(n))
    {
        // The display manager owns the login, not the notification daemon
        // or panel. A crashed helper must not drop every other OwnedChild.
        for (role, command, slot, failures, retry, started) in &mut children {
            if let Some(child) = slot {
                let Some(status) = child.0.try_wait()? else { continue };
                *slot = None;
                if status.success() {
                    continue; // Explicit component quits and restarts are intentional.
                }
                if !packaged {
                    return Err(format!("Managed desktop component {role} exited with {status}").into());
                }
                eprintln!("Hexface {role} exited with {status}");
                if started.elapsed() >= SETTLED {
                    *failures = 0;
                }
                if *failures < 3 {
                    *retry = Some(Instant::now() + Duration::from_millis(250 << *failures));
                }
            }
            if retry.is_some_and(|time| time <= Instant::now()) {
                if stalled(&name) {
                    // The stall ended it, and restarts before it is over would fail as well.
                    *failures = 0;
                    *retry = Some(Instant::now() + SUPERVISOR_POLL);
                    continue;
                }
                *retry = None;
                *started = Instant::now();
                match command.spawn() {
                    Ok(child) => *slot = Some(OwnedChild(child)),
                    Err(error) => eprintln!("Hexface {role} restart failed: {error}"),
                }
                *failures += 1;
            }
        }
        if children.iter().all(|(_, _, child, _, retry, _)| child.is_none() && retry.is_none()) {
            break;
        }
        std::thread::sleep(SUPERVISOR_POLL);
    }
    Ok(())
}
/// Returns None for ordinary uninstalled demo roles. Information-only aliases run before
/// receipt lookup, bus connection, file creation, activity leases or component startup.
pub fn dispatch(alias: Option<&str>, args: Vec<String>) -> Option<Result<()>> {
    let desktop_alias = alias == Some("xfdesktop");
    let settings_alias = alias == Some("xfdesktop-settings");
    if desktop_alias
        && args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--help" | "-h" | "--version" | "-V" | "--capabilities"
            )
        })
    {
        return Some(super::command(args));
    }
    if settings_alias
        && args
            .iter()
            .any(|a| matches!(a.as_str(), "--help" | "-h" | "--capabilities"))
    {
        return Some(super::preferences_ui::command(args));
    }
    if !desktop_alias && !settings_alias && args.iter().any(|a| a == "--help") {
        return None;
    }
    if args
        .first()
        .is_some_and(|a| a == "--select-desktop-backend")
    {
        return Some((|| {
            let backend = DesktopBackend::parse(args.get(1).ok_or("Desktop selection missing")?)?;
            for pair in args[2..].chunks(2) {
                if pair.len() != 2
                    || ![
                        "--prefix",
                        "--config",
                        "--retained-desktop",
                        "--retained-desktop-settings",
                    ]
                    .contains(&pair[0].as_str())
                {
                    return Err("Unknown or incomplete desktop selection argument".into());
                }
            }
            let i = install(text_value(&args, "--prefix")?.map(PathBuf::from))?;
            current_config(&i, &args)?;
            let managed = crate::session_manager::ManagedSessionInstallation::new(i.base().clone());
            managed.select_desktop_backend(
                backend,
                text_value(&args, "--retained-desktop")?
                    .as_deref()
                    .map(Path::new),
                text_value(&args, "--retained-desktop-settings")?
                    .as_deref()
                    .map(Path::new),
            )?;
            println!(
                "Selected {} desktop for the next managed login",
                backend.name()
            );
            Ok(())
        })());
    }
    if args
        .first()
        .is_some_and(|a| a == "--select-desktop-platform")
    {
        return Some((|| {
            let platform = DesktopPlatform::parse(args.get(1).ok_or("Desktop platform missing")?)?;
            for pair in args[2..].chunks(2) {
                if pair.len() != 2 || !["--prefix", "--config"].contains(&pair[0].as_str()) {
                    return Err("Unknown or incomplete desktop platform selection argument".into());
                }
            }
            let installation = install(text_value(&args, "--prefix")?.map(PathBuf::from))?;
            current_config(&installation, &args)?;
            crate::session_manager::ManagedSessionInstallation::new(installation.base().clone())
                .select_desktop_platform(platform)?;
            println!(
                "Selected {} desktop platform for the next managed login",
                platform.name()
            );
            Ok(())
        })());
    }
    if args.first().is_some_and(|a| a == "--desktop-selection") {
        return Some((|| {
            for pair in args[1..].chunks(2) {
                if pair.len() != 2 || !["--prefix", "--config"].contains(&pair[0].as_str()) {
                    return Err("Unknown desktop query argument".into());
                }
            }
            let i = install(text_value(&args, "--prefix")?.map(PathBuf::from))?;
            current_config(&i, &args)?;
            println!(
                "{}",
                serde_json::json!({"backend":i.selected()?.name(),"platform":i.selected_platform()?.name(),"execution":false,"wayland_session":super::wayland_session::capabilities()})
            );
            Ok(())
        })());
    }
    let role = args.first().cloned();
    if !(desktop_alias
        || settings_alias
        || matches!(
            role.as_deref(),
            Some("--desktop" | "--desktop-preferences" | "--session" | "--managed-desktop")
        ))
    {
        return None;
    }
    let selected = match Installation::from_current() {
        Ok(Some(i)) => i,
        Ok(None)
            if !desktop_alias
                && !settings_alias
                && role.as_deref() != Some("--managed-desktop") =>
        {
            return None;
        }
        Ok(None) => return Some(Err("No owned desktop deployment for this alias".into())),
        Err(e) => return Some(Err(e)),
    };
    Some((|| {
        let mut args = args;
        if !desktop_alias && !settings_alias {
            args.remove(0);
        }
        if role.as_deref() == Some("--session") {
            return components(&selected, &args);
        }
        if settings_alias || role.as_deref() == Some("--desktop-preferences") {
            current_config(&selected, &args)?;
            let _settings_active = if selected.selected()? == DesktopBackend::Retained {
                Some(selected.activity("settings")?)
            } else {
                None
            };
            if resolve(
                selected.selected_platform()?,
                None,
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            )? == super::Backend::Wayland
            {
                return Err("Standalone desktop preferences require X11. Use the native Desktop icons menu on Wayland.".into());
            }
            let mut cmd = selected.settings_command()?;
            let mut skip = false;
            for arg in args {
                if skip {
                    skip = false;
                    continue;
                }
                if arg == "--config" {
                    skip = true;
                } else if !arg.starts_with("--config=") {
                    cmd.arg(arg);
                }
            }
            return run_child(cmd);
        }
        desktop(&selected, args)
    })())
}

//! Module: hexface.hex_desktop.wayland_session
//! Purpose: Supervise an installed desktop on an admitted Wayland compositor.
//! Created: 2026-12-12
//! Architecture: The login entry owns a dedicated Sway process or joins an explicitly
//! supplied display. A private per-run directory separates readiness across children.
//! Only the installed Rust desktop owns its D-Bus service, buffers and interaction state.
use super::{
    Backend, Options, Result,
    installation::{DesktopBackend, Installation},
    managed::{OwnedChild, bus_free},
    signals,
    wayland_platform::resolve,
};
use crate::{session_manager::ManagedSessionInstallation, wayland::Client};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[path = "wayland_cycle.rs"]
mod cycle;
#[path = "wayland_logout.rs"]
mod logout;
#[path = "wayland_preview.rs"]
mod preview;
#[path = "wayland_restore.rs"]
mod restore;
#[path = "wayland_windows.rs"]
mod windows;
#[path = "wayland_switcher.rs"]
pub(crate) mod switcher;

const START_TIMEOUT: Duration = Duration::from_secs(12);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(50);
const STARTUP_POLL: Duration = Duration::from_millis(15);
const XWAYLAND_WAIT: Duration = Duration::from_millis(600);
const MAX_RESTARTS: u32 = 2;
/// A desktop that ran this long before it failed gets all its restarts back.
const SETTLED: Duration = Duration::from_secs(60);
const MAX_STATUS: u64 = 8 * 1024 * 1024;
const SWAY: &str = "/usr/bin/sway";
const CONFIG: &str = "xwayland enable
swaybg_command -
default_border normal 1
default_floating_border normal 1
titlebar_padding 12 8
title_align center
font pango:Sans Bold 11
client.focused #00000000 #00000000 #00000000 #00000000 #00000000
client.focused_inactive #00000000 #00000000 #00000000 #00000000 #00000000
client.unfocused #00000000 #00000000 #00000000 #00000000 #00000000
hide_edge_borders both
input type:pointer pointer_accel 0.35
floating_modifier Mod4 normal
focus_follows_mouse no
bindsym Mod4+Shift+q kill
bindsym Mod4+Shift+e exit
bindsym Mod4+f fullscreen toggle
bindsym Mod4+space floating toggle
bindsym Mod1+Tab nop hexface-next-window
bindsym Mod1+Shift+Tab nop hexface-previous-window
bindsym Mod4+Tab focus next
bindsym Print exec \"$HEXFACE_SESSION_BIN\" --snappy
bindsym Shift+Print exec \"$HEXFACE_SESSION_BIN\" --snappy
bindsym Mod1+Print exec \"$HEXFACE_SESSION_BIN\" --snappy
for_window [all] floating enable
exec sh -c 'for try in 1 2 3 4; do \"$HEXFACE_SESSION_BIN\" --panel && break; [ -S \"$SWAYSOCK\" ] || break; sleep 1; done'
";
#[path = "../hexface-platform/protocols.rs"]
pub mod protocols;

pub fn capabilities() -> Value {
    json!({"implemented":cfg!(target_os="linux"),"available":null,
        "platform":"wayland","compositor":"external","dedicated_compositor":SWAY,
        "requires":protocols::REQUIRED.iter().map(|&(name, min)| match name {
            "wl_shm" => "wl_shm ARGB8888".into(),
            _ if min == 1 => name.to_owned(),
            _ => format!("{name} v{min}"),
        }).collect::<Vec<_>>(),
        "xwayland":{"required":false,"enabled_by_login":true,"bridge_qualified":false},
        "x11_session_manager":false,"panel_plugins":false,"managed_power_indicator":true,
        "optional":["foreign-toplevel","ext-workspace","fractional-scale","color-management"]})
}

/// Reject background-only compositors for managed interactive sessions. Seats can
/// acquire a pointer or keyboard after startup, including in virtual sessions.
pub(super) fn admit(client: &Client) -> Result<()> {
    let missing = protocols::blockers(client);
    if !missing.is_empty() {
        return Err(format!("Managed Wayland unavailable · {}", missing.join(", ")).into());
    }
    Ok(())
}

struct Runtime(PathBuf);
impl Runtime {
    fn new() -> Result<Self> {
        let base =
            PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("Missing XDG_RUNTIME_DIR")?);
        let meta = fs::symlink_metadata(&base)?;
        if !base.is_absolute() || !meta.is_dir() || meta.mode() & 0o077 != 0 {
            return Err("Managed Wayland requires a private absolute runtime directory".into());
        }
        let path = base.join(format!("hexface-wl-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        // Only remove files created by this run. Never recursively remove client data.
        for file in ["sway.conf", "desktop.json"] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn safe_output_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn sway_transform(rotation: u16) -> &'static str {
    use crate::display_modes::{
        REFLECT_X, REFLECT_Y, ROTATE_INVERTED, ROTATE_LEFT, ROTATE_RIGHT,
    };
    let flipped_x = rotation & REFLECT_X != 0;
    let flipped_y = rotation & REFLECT_Y != 0;
    let base = match rotation & 15 {
        r if r == ROTATE_LEFT => 90,
        r if r == ROTATE_INVERTED => 180,
        r if r == ROTATE_RIGHT => 270,
        _ => 0,
    };
    let (flipped, angle) = match (flipped_x, flipped_y) {
        (false, false) => (false, base),
        (true, false) => (true, base),
        (false, true) => (true, (base + 180) % 360),
        (true, true) => (false, (base + 180) % 360),
    };
    match (flipped, angle) {
        (false, 0) => "normal",
        (false, 90) => "90",
        (false, 180) => "180",
        (false, 270) => "270",
        (true, 0) => "flipped",
        (true, 90) => "flipped-90",
        (true, 180) => "flipped-180",
        (true, 270) => "flipped-270",
        _ => "normal",
    }
}

/// Read currently connected DRM connectors and optional validated EDIDs so Sway can
/// boot straight into the saved display profile on its very first frame.
fn connected_drm_outputs() -> Vec<(String, Option<String>)> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut outputs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(full) = name.to_str() else { continue };
        let Some((card, connector)) = full.split_once('-') else {
            continue;
        };
        if !card.starts_with("card") || !card[4..].bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        if fs::read_to_string(path.join("status"))
            .ok()
            .as_deref()
            .map(str::trim)
            != Some("connected")
        {
            continue;
        }
        let edid = fs::read(path.join("edid"))
            .ok()
            .and_then(|bytes| crate::display_profiles::validated_edid(&bytes))
            .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect());
        outputs.push((connector.to_owned(), edid));
    }
    outputs
}

fn append_saved_display_profile(preferences: &Path, text: &mut String) {
    let Ok(settings) = crate::display_profiles::DisplayProfiles::load(preferences) else {
        return;
    };
    if !settings.automatic || settings.profiles.is_empty() {
        return;
    }
    let live = connected_drm_outputs();
    let chosen = if !live.is_empty() {
        let matches: Vec<_> = settings
            .profiles
            .iter()
            .filter(|profile| {
                if profile.outputs.len() != live.len() {
                    return false;
                }
                let mut used = std::collections::BTreeSet::new();
                for saved in &profile.outputs {
                    let same_saved = profile
                        .outputs
                        .iter()
                        .filter(|s| s.edid == saved.edid)
                        .count();
                    let by_edid: Vec<usize> = live
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, edid))| saved.edid.is_some() && *edid == saved.edid)
                        .map(|(i, _)| i)
                        .collect();
                    let index = if saved.edid.is_some() && same_saved == 1 && by_edid.len() == 1 {
                        Some(by_edid[0])
                    } else {
                        live.iter()
                            .position(|(name, edid)| *name == saved.connector && *edid == saved.edid)
                    };
                    if let Some(i) = index {
                        if !used.insert(i) {
                            return false;
                        }
                    } else {
                        return false;
                    }
                }
                true
            })
            .collect();
        if matches.len() == 1 {
            Some(matches[0])
        } else {
            None
        }
    } else if settings.profiles.len() == 1 {
        Some(&settings.profiles[0])
    } else {
        None
    };
    let Some(profile) = chosen else { return };
    for saved in &profile.outputs {
        let connector = if !live.is_empty() && saved.edid.is_some() {
            live.iter()
                .find(|(_, edid)| *edid == saved.edid)
                .map(|(name, _)| name.as_str())
                .unwrap_or(saved.connector.as_str())
        } else {
            saved.connector.as_str()
        };
        if !safe_output_name(connector) {
            continue;
        }
        if let Some([w, h, mhz]) = saved.mode {
            let transform = sway_transform(saved.rotation);
            if mhz > 0 {
                let hz = f64::from(mhz) / 1000.0;
                text.push_str(&format!(
                    "output {connector} enable mode {w}x{h}@{hz:.3}Hz pos {} {} transform {transform}\n",
                    saved.x, saved.y
                ));
            } else {
                text.push_str(&format!(
                    "output {connector} enable mode {w}x{h} pos {} {} transform {transform}\n",
                    saved.x, saved.y
                ));
            }
        } else {
            text.push_str(&format!("output {connector} disable\n"));
        }
    }
}

struct Display {
    socket: PathBuf,
    compositor: Option<OwnedChild>,
    ipc: Option<PathBuf>,
    /// Sway's Xwayland, passed to session children so X11-only apps open too.
    x11: Option<String>,
    /// What applications ask for their windows, which Sway ignores.
    windows: Option<windows::Requests>,
}
impl Display {

    fn start(runtime: &Runtime, dedicated: bool, preferences: &Path) -> Result<Self> {
        if !dedicated {
            let name = PathBuf::from(
                std::env::var_os("WAYLAND_DISPLAY")
                    .ok_or("Missing WAYLAND_DISPLAY for managed Wayland components")?,
            );
            if std::env::var_os("WAYLAND_SOCKET").is_some()
                || (!name.is_absolute() && name.components().count() != 1)
            {
                return Err("Managed Wayland requires a named compositor socket".into());
            }
            let socket = runtime
                .0
                .parent()
                .ok_or("Missing runtime parent")?
                .join(name);
            return Ok(Self {
                socket,
                compositor: None,
                ipc: None,
                x11: std::env::var("DISPLAY").ok(),
                windows: None,
            });
        }
        let sway = std::env::var_os("HEXFACE_SWAY")
            .map(PathBuf::from)
            .unwrap_or_else(|| SWAY.into());
        if !sway.is_absolute() || !sway.is_file() {
            return Err("Install Sway for dedicated Wayland login or provide an absolute HEXFACE_SWAY executable".into());
        }
        let base = runtime.0.parent().ok_or("Missing runtime parent")?;
        let config = runtime.0.join("sway.conf");
        let keyway = crate::keyway_config::KeywayConfig::load();
        let mut text = String::new();
        for line in CONFIG.lines() {
            if keyway.uses_alt_tab() && line.contains("bindsym Mod1+Tab ") {
                continue;
            }
            if keyway.uses_alt_shift_tab() && line.contains("bindsym Mod1+Shift+Tab ") {
                continue;
            }
            text.push_str(line);
            text.push('\n');
        }
        for line in keyway.sway_bindings() {
            text.push_str(&line);
            text.push('\n');
        }
        let kb = crate::keyway_config::SystemKeyboard::load().with_chosen_layouts();
        let merged_opts = kb.merged_options(&keyway);
        if !kb.model.is_empty()
            || !kb.layout.is_empty()
            || !kb.variant.is_empty()
            || !merged_opts.is_empty()
        {
            text.push_str("input type:keyboard {\n");
            let safe = |s: &str| !s.contains(['"', '\\', '\n', '\r']);
            if !kb.model.is_empty() && safe(&kb.model) {
                text.push_str(&format!("    xkb_model \"{}\"\n", kb.model));
            }
            if !kb.layout.is_empty() && safe(&kb.layout) {
                text.push_str(&format!("    xkb_layout \"{}\"\n", kb.layout));
            }
            if !kb.variant.is_empty() && safe(&kb.variant) {
                text.push_str(&format!("    xkb_variant \"{}\"\n", kb.variant));
            }
            if !merged_opts.is_empty() && safe(&merged_opts) {
                text.push_str(&format!("    xkb_options \"{}\"\n", merged_opts));
            }
            text.push_str("}\n");
        }
        // Apply any saved automatic display profile directly in Sway's initial
        // configuration so the session starts at the right resolution right away.
        append_saved_display_profile(preferences, &mut text);
        // Let the compositor announce one scale to all clients. Never override
        // outputs on an existing compositor or inject a second toolkit scale.
        let scales = crate::display_scaling::OutputScaleConfig::load(preferences)?;
        let mut largest: f64 = 1.0;
        // Without a saved scale per output, use the desktop scale the X11 session uses, so
        // both sessions show the desktop at the same size.
        if !scales.preferences().any(|(_, scale)| scale.is_some()) {
            if let Some(scale) = crate::desktop_scale_bridge::XfceScaleBridge::session_window_scale()
                .filter(|s| (2..=4).contains(s))
            {
                text.push_str(&format!("output * scale {scale}\n"));
                largest = f64::from(scale);
            }
        }
        for (name, scale) in scales.preferences() {
            let Some(scale) = scale else { continue };
            if safe_output_name(name) {
                let ratio = f64::from(scale.numerator()) / f64::from(scale.denominator());
                if (0.5..=4.0).contains(&ratio) {
                    text.push_str(&format!("output {name} scale {ratio}\n"));
                    largest = largest.max(ratio);
                }
            }
        }
        // Same logical cursor as the X11 session; Sway scales it per output.
        let appearance = crate::desktop_scale_bridge::DesktopScaleBridgeProfile::load(
            &crate::desktop_scale_bridge::DesktopScaleBridgeProfile::path_for(preferences),
        )
        .ok()
        .filter(|profile| profile.enabled);
        let cursor_size =
            hexface_display::pointer::cursor_size(appearance.as_ref().map(|p| p.cursor_size));
        let cursor_theme = hexface_display::pointer::cursor_theme(
            appearance.as_ref().and_then(|p| p.cursor_theme.as_deref()),
        )
        .filter(|theme| !theme.contains(['"', '\\']));
        text.push_str(&format!(
            "seat * xcursor_theme \"{}\" {cursor_size}\n",
            cursor_theme.as_deref().unwrap_or("default")
        ));
        for (key, _) in crate::desktop_snap::SNAP_KEYS {
            for shift in ["", windows::SHIFT] {
                text.push_str(&format!(
                    "bindsym Mod4+{shift}{key} {}{shift}{key}\n",
                    switcher::SNAP
                ));
            }
        }
        text.push_str(&cycle::shortcuts());
        for workspace in 1..=9 {
            text.push_str(&format!("bindsym Mod4+{workspace} workspace number {workspace}\nbindsym Mod4+Shift+{workspace} move container to workspace number {workspace}\n"));
        }
        fs::write(&config, text)?;
        let mut command = Command::new(&sway);
        let mut paths = vec![sway.parent().ok_or("Invalid Sway path")?.to_owned()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        command
            .args(["-c"])
            .arg(config)
            .env("PATH", std::env::join_paths(paths)?)
            .env(
                "HEXFACE_SESSION_BIN",
                std::env::current_exe()?.with_file_name("hextk-desktop-session"),
            )
            .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_RUNTIME_DIR", base)
            .env("HEXFACE_WAYLAND_WINDOWS", &runtime.0)
            // X11 programs know one whole scale. Sway shrinks their pictures where it is less.
            .env("HEXFACE_X11_SCALE", largest.ceil().to_string())
            // Qt 5 follows the X11 font resolution only when told to. Later versions always do.
            .env("QT_ENABLE_HIGHDPI_SCALING", "1")
            .env("QT_AUTO_SCREEN_SCALE_FACTOR", "1")
            .envs(hexface_display::pointer::cursor_environment(
                cursor_size,
                cursor_theme.as_deref(),
            ));
        for key in [
            "DISPLAY",
            "XAUTHORITY",
            "WAYLAND_DISPLAY",
            "WAYLAND_SOCKET",
            "SWAYSOCK",
            "I3SOCK",
        ] {
            command.env_remove(key);
        }
        // A display manager hands this login's screen and input over through logind.
        // libseat would otherwise prefer a running seatd (installed by gamescope, for
        // example), which takes the seat away from that handover.
        if std::env::var_os("XDG_SESSION_ID").is_some()
            && std::env::var_os("LIBSEAT_BACKEND").is_none()
        {
            command.env("LIBSEAT_BACKEND", "logind");
        }
        let windows = windows::Requests::prepare(&mut command, &runtime.0)
            .map_err(|e| eprintln!("Applications cannot change their windows: {e}"))
            .ok();
        // A crashed compositor leaves its socket, whose name the next one takes with a new file.
        let identity = |entry: &fs::DirEntry| {
            let file = entry.metadata().ok()?;
            Some((entry.file_name(), file.ino(), file.ctime(), file.ctime_nsec()))
        };
        let existing: Vec<_> = fs::read_dir(base)?
            .filter_map(|e| identity(&e.ok()?))
            .collect();
        let mut compositor = OwnedChild(command.spawn()?);
        let pid = compositor.0.id();
        let ipc_name = format!("sway-ipc.{}.{pid}.sock", fs::metadata(base)?.uid());
        let until = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(exit) = compositor.0.try_wait()? {
                return Err(format!("Sway failed to start ({exit})").into());
            }
            if signals::pending().is_some() || Instant::now() >= until {
                return Err("Wayland compositor startup interrupted or timed out".into());
            }
            let mut socket = None;
            let mut ipc = None;
            for entry in fs::read_dir(base)? {
                let entry = entry?;
                if !entry.file_type()?.is_socket() {
                    continue;
                }
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("wayland-")
                    && identity(&entry).is_some_and(|file| !existing.contains(&file))
                {
                    socket = Some(entry.path())
                }
                if name.to_string_lossy() == ipc_name {
                    ipc = Some(entry.path())
                }
            }
            if let (Some(socket), Some(ipc)) = (socket, ipc) {
                // Sway reserves its Xwayland display just after opening IPC;
                // the X lock file names the compositor that holds it.
                let reserved = || {
                    (0..64).find_map(|n| {
                        fs::read_to_string(format!("/tmp/.X{n}-lock"))
                            .ok()
                            .filter(|owner| owner.trim_matches([' ', '\n', '\0']) == pid.to_string())
                            .map(|_| format!(":{n}"))
                    })
                };
                let mut x11 = reserved();
                let wait = Instant::now() + XWAYLAND_WAIT;
                while x11.is_none()
                    && Path::new("/usr/bin/Xwayland").exists()
                    && Instant::now() < wait
                {
                    std::thread::sleep(STARTUP_POLL);
                    x11 = reserved();
                }
                return Ok(Self {
                    socket,
                    compositor: Some(compositor),
                    ipc: Some(ipc),
                    x11,
                    windows,
                });
            }
            std::thread::sleep(STARTUP_POLL);
        }
    }
    fn check(&self, runtime: &Runtime) -> Result<()> {
        if !fs::symlink_metadata(&self.socket)?.file_type().is_socket() {
            return Err("Invalid Wayland session endpoint".into());
        }
        let mut client = Client::from_stream(
            UnixStream::connect(&self.socket)?,
            runtime.0.clone(),
            IO_TIMEOUT,
        )?;
        admit(&client)?;
        client.shutdown();
        Ok(())
    }
}

pub fn login(
    managed: &ManagedSessionInstallation,
    dedicated: bool,
    duration: Option<u64>,
    status: Option<PathBuf>,
) -> Result<()> {
    let installation = managed.desktop_deployment();
    installation.preflight()?;
    if installation.selected()? != DesktopBackend::Native {
        return Err("Wayland sessions require a native desktop selection".into());
    }
    if duration.is_some_and(|n| !(1..=86400).contains(&n)) {
        return Err("Duration must be 1–86400 seconds".into());
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        if std::env::var_os("HEXFACE_STARTING_WAYLAND_BUS").is_some() {
            return Err("The session bus starter did not supply a session address".into());
        }
        let mut command = Command::new("/usr/bin/dbus-run-session");
        command
            .env("HEXFACE_STARTING_WAYLAND_BUS", "1")
            .env_remove("DISPLAY")
            .env_remove("XAUTHORITY");
        command.arg("--").arg(installation.base().executable());
        if dedicated {
            command.arg("--start-wayland-session");
        } else {
            command.args(["--start-session", "--session-backend", "native"]);
        }
        command
            .arg("--config")
            .arg(installation.base().preferences_path());
        if let Some(n) = duration {
            command.arg("--duration").arg(n.to_string());
        }
        if let Some(path) = status {
            command.arg("--status-file").arg(path);
        }
        return Err(command.exec().into());
    }
    let _session = managed.acquire_session()?;
    let launch = dedicated || std::env::var_os("WAYLAND_DISPLAY").is_none();
    supervise(&installation, launch, duration, status.as_deref(), &[])
}

pub(super) fn components(installation: &Installation, options: Options) -> Result<()> {
    supervise(
        installation,
        false,
        options.duration,
        options.status_file.as_deref(),
        &options.required,
    )
}

fn supervise(
    installation: &Installation,
    dedicated: bool,
    duration: Option<u64>,
    status: Option<&Path>,
    required: &[super::capabilities::Feature],
) -> Result<()> {
    let _lease = installation.activity("components")?;
    installation.preflight()?;
    resolve(
        installation.selected_platform()?,
        Some(Backend::Wayland),
        None,
    )?;
    if installation.selected()? != DesktopBackend::Native {
        return Err("Wayland sessions require the native desktop".into());
    }
    bus_free()?;
    let _signals = signals::Guard::install()?;
    let runtime = Runtime::new()?;
    let mut display = Display::start(&runtime, dedicated, installation.base().preferences_path())?;
    // Publish WAYLAND_DISPLAY / SWAYSOCK / DISPLAY to D-Bus and systemd --user so
    // portals and desktop-activated services never hang waiting for a display.
    if dedicated {
        let mut env_update = Command::new("dbus-update-activation-environment");
        env_update
            .args([
                "--systemd",
                "WAYLAND_DISPLAY",
                "SWAYSOCK",
                "XDG_CURRENT_DESKTOP",
                "XDG_SESSION_TYPE",
            ])
            .env("WAYLAND_DISPLAY", &display.socket)
            .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
            .env("XDG_SESSION_TYPE", "wayland");
        if let Some(ipc) = &display.ipc {
            env_update.env("SWAYSOCK", ipc);
        }
        if let Some(x11) = &display.x11 {
            env_update.arg("DISPLAY").env("DISPLAY", x11);
        }
        let _ = env_update.status();
    }
    // Only a compositor started by this login has a private IPC endpoint.
    let _switcher = display.ipc.as_deref().and_then(|path| {
        let windows = display.windows.as_ref().map(|requests| requests.path().to_owned());
        switcher::Switcher::start(path, windows)
            .map_err(|e| eprintln!("Wayland window switching unavailable: {e}"))
            .ok()
    });
    let _windows = display.windows.take().zip(display.ipc.as_deref()).and_then(|(requests, path)| {
        requests
            .serve(path, &display.socket, display.x11.clone())
            .map_err(|e| eprintln!("Applications cannot change their windows: {e}"))
            .ok()
    });
    // The managed alias shares the admitted image. Run it on this socket
    // only and let it exit quietly if the bus has another provider.
    #[cfg(hextk_wayland_overlay)]
    let _notifications = if installation
        .base()
        .executable()
        .with_file_name("hexface-notifications")
        .is_file()
    {
        let child = Command::new(installation.base().executable())
            .args(["--notifications", "--activate"])
            .env("WAYLAND_DISPLAY", &display.socket)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
            .env_remove("DISPLAY")
            .envs(display.x11.iter().map(|d| ("DISPLAY", d)))
            .env_remove("XAUTHORITY")
            .env_remove("WAYLAND_SOCKET")
            .spawn()?;
        Some(OwnedChild(child))
    } else {
        None
    };
    let mut power = installation
        .base()
        .executable()
        .parent()
        .and_then(Path::parent)
        .and_then(|prefix| {
            let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
            hex_power_management::manager::deployment::Supervisor::open(prefix, &address)
                .unwrap_or_else(|e| {
                    eprintln!("Managed Wayland power services unavailable: {e}");
                    None
                })
        });
    let mut sleep_authority = power.as_ref().and_then(|_| {
        hex_power_management::manager::authority::Authority::open()
            .map_err(|e| eprintln!("Managed sleep unavailable: {e}"))
            .ok()
    });
    // The panel Sway starts is the same one as on X11, power indicator included.
    let began = Instant::now();
    let report = runtime.0.join("desktop.json");
    let mut clients = restore::Clients::new(installation, &runtime);
    // A compositor that Hexface only joined is not ours to end.
    let logout = dedicated
        .then(|| logout::Logout::start(clients.channel(), power.is_some()))
        .and_then(|started| {
            started
                .map_err(|e| eprintln!("Session actions unavailable: {e}"))
                .ok()
        });
    let mut generation = 0;
    let mut failures = 0;
    loop {
        if failures > MAX_RESTARTS {
            return Err("Managed Wayland desktop exhausted its restart limit".into());
        }
        display.check(&runtime)?;
        bus_free()?;
        let mut command = installation.desktop_command()?;
        command
            .args(["--backend", "wayland", "--config"])
            .arg(installation.base().preferences_path())
            .arg("--status-file")
            .arg(&report)
            .env("WAYLAND_DISPLAY", &display.socket)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
            .env("HEXFACE_MANAGED_WAYLAND", "1")
            .env_remove("HEXFACE_STARTING_WAYLAND_BUS")
            .env_remove("DISPLAY")
            .envs(display.x11.iter().map(|d| ("DISPLAY", d)))
            .env_remove("XAUTHORITY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DESKTOP_AUTOSTART_ID")
            .env_remove("SESSION_MANAGER");
        if let Some(ipc) = &display.ipc {
            clients.configure(&mut command);
            command.env("SWAYSOCK", ipc);
        }
        for feature in required {
            command.arg("--require-feature").arg(feature.id());
        }
        let mut desktop = OwnedChild(command.spawn()?);
        let started = Instant::now();
        let deadline = started + START_TIMEOUT;
        let mut ready = false;
        let mut last = None;
        loop {
            if let Some(authority) = &mut sleep_authority {
                if let Err(e) = authority.poll() {
                    eprintln!("Managed sleep service stopped: {e}");
                    sleep_authority = None;
                }
            }
            if let Some(roles) = &mut power {
                roles.poll(|command| {
                    installation.environment(command);
                    command
                        .env("HEXFACE_MANAGED_WAYLAND", "1")
                        .env_remove("HEXFACE_POWER_SWAY_IPC");
                    if let Some(path) = &display.ipc {
                        command.env("HEXFACE_POWER_SWAY_IPC", path);
                    }
                    command
                        .env("WAYLAND_DISPLAY", &display.socket)
                        .env("XDG_SESSION_TYPE", "wayland")
                        .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
                        .env_remove("DISPLAY")
                        .envs(display.x11.iter().map(|d| ("DISPLAY", d)))
                        .env_remove("XAUTHORITY")
                        .env_remove("WAYLAND_SOCKET");
                });
            }
            let compositor_exit = match &mut display.compositor {
                Some(compositor) => compositor.0.try_wait()?,
                None => None,
            };
            let exit = desktop.0.try_wait()?;
            let stop = compositor_exit.is_some()
                || signals::pending().is_some()
                || logout.as_ref().is_some_and(logout::Logout::requested)
                || duration.is_some_and(|n| began.elapsed() >= Duration::from_secs(n));
            if clients.started
                && let Some(ipc) = display.ipc.as_deref()
            {
                clients.observe(ipc, stop);
            }
            if stop && exit.is_none() {
                super::signals::terminate(desktop.0.id())?;
                let until = Instant::now() + super::managed::STOP_WAIT;
                while desktop.0.try_wait()?.is_none() && Instant::now() < until {
                    std::thread::sleep(TICK)
                }
            }
            match fs::File::open(&report) {
                Ok(file) => {
                    let meta = file.metadata()?;
                    let revision = (meta.ino(), meta.mtime(), meta.mtime_nsec());
                    if last != Some(revision) || stop || exit.is_some() {
                        let mut bytes = Vec::new();
                        file.take(MAX_STATUS + 1).read_to_end(&mut bytes)?;
                        if bytes.len() as u64 > MAX_STATUS {
                            return Err("Desktop readiness message too large".into());
                        }
                        let mut value: Value = serde_json::from_slice(&bytes)?;
                        if value["process_id"] != desktop.0.id()
                            || value["backend"] != "wayland"
                            || value["display_dependency"] != false
                        {
                            return Err("Unexpected native desktop identity".into());
                        }
                        ready |= value["commits"].as_u64().unwrap_or(0) > 0
                            && value["surfaces"].as_array().is_some_and(|v| !v.is_empty());
                        if ready
                            && !stop
                            && exit.is_none()
                            && display.ipc.is_some()
                            && !clients.started
                        {
                            if let Err(error) = clients.start(installation, &display) {
                                eprintln!("Native session restore: {error}")
                            }
                        }
                        if let Some(path) = status {
                            let current = ready
                                && !stop
                                && exit.is_none()
                                && value["active"] == true
                                && value["surfaces"].as_array().is_some_and(|v| !v.is_empty());
                            value["managed_session"] = json!({
                                "generation": generation, "ready": current, "restored_clients":clients.restored,
                                "compositor": if dedicated {"owned-sway"} else {"external"},
                                "native": true, "xwayland_required": false, "x11_roles_started": false
                            });
                            let data = serde_json::to_vec_pretty(&value)?;
                            crate::display_scaling::replace_file(path, false, |file| {
                                file.write_all(&data)?;
                                Ok(())
                            })?;
                        }
                        last = Some(revision);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
            if let Some(exit) = compositor_exit {
                if !exit.success() || !ready {
                    return Err(format!("Owned Wayland compositor exited ({exit})").into());
                }
            }
            if ready
                && (stop || exit.is_some_and(|s| s.success()))
                && let Err(error) = clients.save()
            {
                eprintln!("Native session save: {error}");
            }
            if ready
                && (stop || exit.is_some_and(|s| s.success()))
                && compositor_exit.is_none()
                && let Some(ipc) = &display.ipc
                && let Err(error) = switcher::close_clients(ipc)
            {
                eprintln!("Native session logout: {error}");
            }
            if stop {
                if let Some(logout) = &logout
                    && let Err(error) = logout.finish()
                {
                    eprintln!("Session end: {error}");
                }
                return Ok(());
            }
            if let Some(exit) = exit {
                if exit.success() {
                    return Ok(());
                }
                if !ready {
                    return Err(format!("Native desktop failed before readiness ({exit})").into());
                }
                fs::remove_file(&report)?;
                generation += 1;
                let settled = started.elapsed() >= SETTLED;
                failures = if settled { 1 } else { failures + 1 };
                break;
            }
            if !ready && Instant::now() >= deadline {
                return Err("Native desktop did not present a configured output".into());
            }
            std::thread::sleep(TICK);
        }
    }
}

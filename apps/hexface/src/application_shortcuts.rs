//! Module: hexface.application_shortcuts
//! Purpose: Own application accelerator grabs and launch literal argv commands.
//! Created: 2026-12-07
//! Architecture: Installed SDK accelerator parsing, keymap discovery, exact passive grabs and
//! event decoding are used. A dedicated worker keeps dispatch responsive during display changes;
//! only this connection's successful grants are retired after config or mapping changes.
use crate::x11::drag_grab::X11DragKey;
use crate::x11::*;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use hexface_core::shortcuts::{self, COMMANDS, Provider};
use std::collections::BTreeMap;
use std::io;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
const MAX_BINDINGS: usize = 256;
const MAX_COMMAND: usize = 16 * 1024;
const MAX_CHILDREN: usize = 32;
const MAX_ARGUMENTS: usize = 1024;
const CORE_MODIFIER_BITS: u16 = u8::MAX as u16;
const RECONNECT_TICKS: usize = 50;

const TICK: Duration = Duration::from_millis(20);
const REFRESH: Duration = Duration::from_secs(1);
const LAUNCH_INTERVAL: Duration = Duration::from_millis(150);
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutCommand {
    pub accelerator: String,
    pub argv: Vec<String>,
}

pub fn commands(values: &BTreeMap<String, V>) -> io::Result<Vec<ShortcutCommand>> {
    let provider = Provider::active(values, COMMANDS)?;
    provider
        .bindings
        .values()
        .map(|binding| {
            Ok(ShortcutCommand {
                accelerator: binding.accelerator.clone(),
                argv: crate::snappy::launch::shortcut(shortcuts::command_argv(&binding.action)?),
            })
        })
        .collect()
}

use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{ConnectionExt, GrabMode},
    },
    rust_connection::RustConnection,
};
pub struct ApplicationShortcuts {
    grabs: RustConnection,
    connection: X11Connection,
    display: String,
    owned: Vec<(X11DragKey, Vec<String>)>,
    configured: Vec<ShortcutCommand>,
    last_launch: Option<Instant>,
    children: Vec<std::process::Child>,
    pub conflicts: Vec<String>,
    pub last_error: Option<String>,
}
impl ApplicationShortcuts {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut connection = X11Connection::connect(
            X11Display::parse(display).map_err(io::Error::other)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            Duration::from_secs(2),
        )
        .map_err(io::Error::other)?;
        connection
            .desktop_operation(X11DesktopOperation::Native(
                X11NativeDesktopOperation::XkbSelectEvents,
            ))
            .map_err(io::Error::other)?;
        Ok(Self {
            grabs: x11rb::connect(Some(display)).map_err(io::Error::other)?.0,
            connection,
            display: display.into(),
            owned: Vec::new(),
            configured: Vec::new(),
            last_launch: None,
            children: Vec::new(),
            conflicts: Vec::new(),
            last_error: None,
        })
    }

    fn hexface_wm_active(&self, root: u32) -> bool {
        use x11rb::protocol::xproto::AtomEnum;
        let advertised = || -> Option<bool> {
            let supported = self
                .grabs
                .intern_atom(true, b"_NET_SUPPORTED")
                .ok()?
                .reply()
                .ok()?
                .atom;
            let snap = self
                .grabs
                .intern_atom(true, b"_HEXTK_WM_SNAP")
                .ok()?
                .reply()
                .ok()?
                .atom;
            if supported == 0 || snap == 0 {
                return None;
            }
            let capabilities = self
                .grabs
                .get_property(false, root, supported, AtomEnum::ATOM, 0, 256)
                .ok()?
                .reply()
                .ok()?;
            Some(capabilities.value32()?.any(|atom| atom == snap))
        };
        advertised().unwrap_or(false)
    }

    pub fn configure(&mut self, commands: &[ShortcutCommand]) -> io::Result<()> {
        if commands.len() > MAX_BINDINGS {
            return Err(invalid("Shortcut count limit"));
        }
        for command in commands {
            shortcuts::accelerator(&command.accelerator)?;
            if command.argv.first().is_none_or(|s| s.is_empty())
                || command.argv.len() > MAX_ARGUMENTS
                || command.argv.iter().map(String::len).sum::<usize>() > MAX_COMMAND
                || command.argv.iter().any(|s| s.contains('\0'))
            {
                return Err(invalid("Invalid shortcut argv"));
            }
        }
        let keys = self
            .connection
            .keyboard_mapping()
            .map_err(io::Error::other)?;
        let modifiers = self
            .connection
            .modifier_mapping()
            .map_err(io::Error::other)?;
        let root = self.connection.screen().root;
        let wm = self.hexface_wm_active(root);
        let mut groups: Vec<(Vec<String>, Vec<X11DragKey>)> = Vec::new();
        self.conflicts.clear();
        for command in commands {
            match crate::shortcut_bindings::resolve(&command.accelerator, &keys, &modifiers) {
                Err(error) => self
                    .conflicts
                    .push(format!("{}: {error}", command.accelerator)),
                Ok(resolved) => {
                    // Layout changes can move the arrow keys to new keycodes.
                    // Do not race the WM to acquire its bindings on the new map.
                    if wm
                        && resolved.keys.iter().any(|key| {
                            let row = keys.row(key.keycode).unwrap_or_default();
                            row.first().is_some_and(|sym| {
                                hexface_wm::key_modifiers(*sym)
                                    .iter()
                                    .any(|mask| u16::from(*mask) == key.modifiers & !resolved.locks)
                            })
                        })
                    {
                        self.conflicts.push(format!(
                            "{} is already owned by Hexface",
                            command.accelerator
                        ));
                    } else if groups
                        .iter()
                        .any(|(_, keys)| keys.iter().any(|k| resolved.keys.contains(k)))
                    {
                        self.conflicts
                            .push(format!("{}: duplicate accelerator", command.accelerator));
                    } else {
                        // Two shortcuts for one executable own independent lock variants.
                        groups.push((command.argv.clone(), resolved.keys));
                    }
                }
            }
        }
        let mut acquired = Vec::new();
        for (argv, keys) in groups {
            let mut fresh = Vec::new();
            let mut accepted = true;
            for key in &keys {
                if self.owned.iter().any(|(k, _)| k == key) {
                    continue;
                }
                if self
                    .grabs
                    .grab_key(
                        false,
                        root,
                        key.modifiers.into(),
                        key.keycode,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    )
                    .map_err(io::Error::other)?
                    .check()
                    .is_ok()
                {
                    fresh.push(*key);
                } else {
                    self.conflicts.push(format!(
                        "Key {} modifiers {} is already owned",
                        key.keycode, key.modifiers
                    ));
                    accepted = false;
                    break;
                }
            }
            if accepted {
                acquired.extend(keys.into_iter().map(|key| (key, argv.clone())));
            } else {
                for key in fresh {
                    self.grabs
                        .ungrab_key(key.keycode, root, key.modifiers.into())
                        .map_err(io::Error::other)?
                        .check()
                        .map_err(io::Error::other)?;
                }
            }
        }
        for (key, _) in &self.owned {
            if !acquired.iter().any(|(k, _)| k == key) {
                self.grabs
                    .ungrab_key(key.keycode, root, key.modifiers.into())
                    .map_err(io::Error::other)?
                    .check()
                    .map_err(io::Error::other)?;
            }
        }
        self.owned = acquired;
        self.configured = commands.to_vec();
        Ok(())
    }

    pub fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let mut event = self.grabs.poll_for_event().map_err(io::Error::other)?;
        if event.is_none() {
            // The passive grabs arrive on the x11rb connection. Sleep on
            // that socket instead of waking every 15 ms on the mapping wire.
            use rustix::event::{PollFd, PollFlags, Timespec, poll};
            let wait = Timespec::try_from(timeout).map_err(io::Error::other)?;
            let mut descriptors = [PollFd::new(self.grabs.stream(), PollFlags::IN)];
            match poll(&mut descriptors, Some(&wait)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => (),
                Ok(_) => event = self.grabs.poll_for_event().map_err(io::Error::other)?,
                Err(error) => return Err(error.into()),
            }
            if let Some(X11ServerMessage::Event(event)) = self
                .connection
                .poll_message(Duration::ZERO)
                .map_err(io::Error::other)?
            {
                if matches!(
                    event.kind,
                    X11EventKind::MappingChanged(_) | X11EventKind::Xkb(_)
                ) {
                    self.configure(&self.configured.clone())?;
                }
            }
        }
        match event {
            Some(Event::MappingNotify(_)) => self.configure(&self.configured.clone())?,
            Some(Event::KeyPress(input)) if input.response_type & 128 == 0 => {
                if let Some((_, argv)) = self.owned.iter().find(|(k, _)| {
                    k.keycode == input.detail
                        && k.modifiers == u16::from(input.state) & CORE_MODIFIER_BITS
                }) {
                    if self
                        .last_launch
                        .is_none_or(|t| t.elapsed() >= LAUNCH_INTERVAL)
                    {
                        self.last_launch = Some(Instant::now());
                        if self.children.len() >= MAX_CHILDREN {
                            self.last_error =
                                Some("Too many shortcut commands are still running".into());
                            return Ok(false);
                        }
                        // Only redirect the three bare compatibility commands.
                        // Absolute user-specified programs keep their original meaning.
                        let mut command = match argv[0].as_str() {
                            "hex-appfinder" | "xfce4-appfinder" | "xfrun4" => {
                                let mut cmd =
                                    crate::session_host::finder::x11_command(argv[0] == "xfrun4")?;
                                cmd.arg("--display").arg(&self.display);
                                cmd
                            }
                            _ => std::process::Command::new(&argv[0]),
                        };
                        match command
                            .args(&argv[1..])
                            .env("DISPLAY", &self.display)
                            .stdin(std::process::Stdio::null())
                            .spawn()
                        {
                            Ok(child) => self.children.push(child),
                            Err(error) => {
                                self.last_error = Some(error.to_string());
                                return Ok(false);
                            }
                        }
                        self.last_error = None;
                        return Ok(true);
                    }
                }
            }
            _ => (),
        }
        Ok(false)
    }

    pub fn owned_count(&self) -> usize {
        self.owned.len()
    }
}

impl Drop for ApplicationShortcuts {
    fn drop(&mut self) {
        // Running applications outlive this service; a bounded set of reapers owns their exits.
        for mut child in self.children.drain(..) {
            let _ = std::thread::Builder::new()
                .name("hexface-shortcut-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

// A session may expose DISPLAY for XWayland. Never install X11 passive grabs
// there as a substitute for compositor approval.
fn portal_worker(stop: &AtomicBool, diagnostic: &Mutex<String>) -> io::Result<()> {
    use hexface_core::{
        shortcuts::portal::{Portal, Status},
        utils::launch::{self, Startup, Watch},
    };
    let mut channel =
        XfconfChannel::connect_session(shortcuts::CHANNEL).map_err(io::Error::other)?;
    let mut generation = None;
    let mut portal: Option<Portal> = None;
    let mut children = Vec::<Watch>::new();
    let mut last = None::<Instant>;
    let mut refreshed = Instant::now() - REFRESH;
    let status = |message: String| {
        *diagnostic.lock().unwrap() = message;
    };
    while !stop.load(Ordering::Relaxed) {
        if refreshed.elapsed() >= REFRESH {
            channel.refresh().map_err(io::Error::other)?;
            refreshed = Instant::now();
            match Provider::active(channel.cached_properties(), COMMANDS) {
                Ok(provider) if generation.as_ref() != Some(&provider) => {
                    // Retire the old session before requesting the new generation.
                    portal.take();
                    if provider.bindings.is_empty() {
                        status("No global shortcuts configured".into());
                    } else {
                        match Portal::begin(&provider, "") {
                            Ok(session) => {
                                portal = Some(session);
                                status("Waiting for shortcut approval".into());
                            }
                            Err(error) => status(error.to_string()),
                        }
                    }
                    generation = Some(provider);
                }
                Err(e) => status(format!("Retained application shortcuts: {e}")),
                _ => (),
            }
        }
        let Some(session) = portal.as_mut() else {
            std::thread::sleep(TICK);
            continue;
        };
        let before = (session.status().clone(), session.grants().len());
        let event = match session.poll(TICK) {
            Ok(event) => event,
            Err(error) => {
                status(format!("Global shortcut service unavailable: {error}"));
                portal.take();
                continue;
            }
        };
        if matches!(session.status(), Status::Closed | Status::Denied) {
            status(format!("Global shortcuts: {:?}", session.status()));
            portal.take();
            continue;
        }
        if before != (session.status().clone(), session.grants().len())
            && *session.status() == Status::Active
        {
            status(format!(
                "{} of {} global shortcuts approved",
                session.grants().len(),
                generation.as_ref().map_or(0, |p| p.bindings.len())
            ));
        }
        let Some(event) = event else { continue };
        children.retain(|w| {
            matches!(
                w.completion.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            )
        });
        if children.len() >= MAX_CHILDREN || last.is_some_and(|t| t.elapsed() < LAUNCH_INTERVAL) {
            continue;
        }
        last = Some(Instant::now());
        let argv = shortcuts::command_argv(&event.binding.action)?;
        let mut cmd = match argv[0].as_str() {
            "hex-appfinder" | "xfce4-appfinder" | "xfrun4" => {
                let mut cmd = std::process::Command::new(std::env::current_exe()?);
                cmd.arg(if argv[0] == "xfrun4" {
                    "--collapsed"
                } else {
                    "--applications"
                })
                .args(&argv[1..]);
                cmd
            }
            _ => launch::command(&argv, None)?,
        };
        cmd.stdin(std::process::Stdio::null());
        match launch::spawn(&mut cmd, Startup::Wayland { token: event.token }, None) {
            Ok(watch) => children.push(watch),
            Err(error) => status(format!("Shortcut launch: {error}")),
        }
    }
    Ok(())
}

pub struct ShortcutWorker {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub status: Arc<Mutex<String>>,
}
impl ShortcutWorker {
    pub fn start(display: &str) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new("Starting application shortcuts".into()));
        let (stopped, diagnostic, display) = (stop.clone(), status.clone(), display.to_owned());
        let thread = std::thread::Builder::new()
            .name("hexface-command-shortcuts".into())
            .spawn(move || {
                let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
                if session == "wayland"
                    || (session != "x11" && std::env::var_os("WAYLAND_DISPLAY").is_some())
                {
                    if let Err(error) = portal_worker(&stopped, &diagnostic) {
                        *diagnostic.lock().unwrap() =
                            format!("Wayland shortcuts unavailable: {error}");
                    }
                    return;
                }
                while !stopped.load(Ordering::Relaxed) {
                    let result = (|| -> io::Result<()> {
                        let mut service = ApplicationShortcuts::connect(&display)?;
                        let mut channel = XfconfChannel::connect_session(shortcuts::CHANNEL)
                            .map_err(io::Error::other)?;
                        let mut refreshed = Instant::now() - REFRESH;
                        while !stopped.load(Ordering::Relaxed) {
                            if refreshed.elapsed() >= REFRESH {
                                channel.update().map_err(io::Error::other)?;
                                let next = match commands(channel.cached_properties()) {
                                    Ok(next) => next,
                                    Err(error) => {
                                        *diagnostic.lock().unwrap() =
                                            format!("Retained application shortcuts: {error}");
                                        refreshed = Instant::now();
                                        continue;
                                    }
                                };
                                if service.configured != next || !service.conflicts.is_empty() {
                                    service.configure(&next)?;
                                }
                                *diagnostic.lock().unwrap() = if service.conflicts.is_empty() {
                                    format!("{} application shortcut grants", service.owned_count())
                                } else {
                                    service.conflicts.join("; ")
                                };
                                refreshed = Instant::now();
                            }
                            service.poll(Duration::from_millis(250))?;
                            if let Some(error) = &service.last_error {
                                *diagnostic.lock().unwrap() = format!("Shortcut launch: {error}");
                            }
                        }
                        Ok(())
                    })();
                    if let Err(e) = result {
                        *diagnostic.lock().unwrap() =
                            format!("Application shortcuts unavailable: {e}");
                    }
                    for _ in 0..RECONNECT_TICKS {
                        if stopped.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(TICK);
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            status,
        })
    }
}
impl Drop for ShortcutWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

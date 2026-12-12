//! Module: hexface.application_shortcuts
//! Purpose: Own application accelerator grabs and launch literal argv commands.
//! Created: 2026-12-07
//! Architecture: Installed SDK accelerator parsing, keymap discovery, exact passive grabs and
//! event decoding are used. A dedicated worker keeps dispatch responsive during display changes;
//! only this connection's successful grants are retired after config or mapping changes.
use crate::accelerator::*;
use crate::panel_applications::parse_exec;
use crate::x11::drag_grab::X11DragKey;
use crate::x11::*;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::BTreeMap;
use std::io;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
const PREFIX: &str = "/commands/custom/";
const DEFAULT_PREFIX: &str = "/commands/default/";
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
    let custom = match values.get("/commands/custom/override") {
        Some(V::Bool(b)) => *b,
        None => values
            .keys()
            .any(|k| k.starts_with(PREFIX) && !k.ends_with("/startup-notify")),
        _ => return Err(invalid("Shortcut override must be boolean")),
    };
    let prefix = if custom { PREFIX } else { DEFAULT_PREFIX };
    let mut result = Vec::new();
    for (path, value) in values {
        let Some(accelerator) = path.strip_prefix(prefix) else {
            continue;
        };
        if accelerator == "override" || accelerator.contains('/') {
            continue;
        }
        let V::String(command) = value else {
            return Err(invalid("Shortcut command must be a string"));
        };
        if command.is_empty() {
            continue;
        }
        if command.len() > MAX_COMMAND {
            return Err(invalid("Shortcut command limit"));
        }
        let argv = parse_exec(command)?;
        if argv.first().is_none_or(|a| a.is_empty()) {
            return Err(invalid("Empty shortcut executable"));
        }
        AcceleratorPolicy::default()
            .parse(accelerator)
            .map_err(|_| invalid("Invalid accelerator"))?;
        result.push(ShortcutCommand {
            accelerator: accelerator.into(),
            argv,
        });
    }
    if result.len() > MAX_BINDINGS {
        return Err(invalid("Shortcut count limit"));
    }
    Ok(result)
}

pub struct ApplicationShortcuts {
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

    pub fn configure(&mut self, commands: &[ShortcutCommand]) -> io::Result<()> {
        if commands.len() > MAX_BINDINGS {
            return Err(invalid("Shortcut count limit"));
        }
        for command in commands {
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
        let root = self
            .connection
            .peer_window(self.connection.screen().root)
            .map_err(io::Error::other)?;
        let mut desired = Vec::new();
        self.conflicts.clear();
        for command in commands {
            let resolved =
                match crate::shortcut_bindings::resolve(&command.accelerator, &keys, &modifiers) {
                    Ok(resolved) => resolved,
                    Err(e) => {
                        self.conflicts.push(format!("{}: {e}", command.accelerator));
                        continue;
                    }
                };
            for grant in resolved.keys {
                if desired
                    .iter()
                    .any(|(k, _): &(X11DragKey, Vec<String>)| *k == grant)
                {
                    self.conflicts
                        .push(format!("{}: duplicate accelerator", command.accelerator));
                    continue;
                }
                desired.push((grant, command.argv.clone()));
            }
        }
        // Acquire all lock variants of each command together. A conflict disables that
        // command rather than allowing it to work only when an unrelated lock is enabled.
        let mut groups: BTreeMap<Vec<String>, Vec<X11DragKey>> = BTreeMap::new();
        for (key, argv) in desired {
            groups.entry(argv).or_default().push(key);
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
                    .connection
                    .wm_grab_key(root, *key)
                    .map_err(io::Error::other)?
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
                    self.connection
                        .wm_ungrab_key(root, key)
                        .map_err(io::Error::other)?;
                }
            }
        }
        for (key, _) in &self.owned {
            if !acquired.iter().any(|(k, _)| k == key) {
                self.connection
                    .wm_ungrab_key(root, *key)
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
        let Some(message) = self
            .connection
            .poll_message(timeout)
            .map_err(io::Error::other)?
        else {
            return Ok(false);
        };
        let X11ServerMessage::Event(event) = message else {
            return Ok(false);
        };
        if event.synthetic {
            return Ok(false);
        }
        match event.kind {
            X11EventKind::MappingChanged(_) => {
                self.configure(&self.configured.clone())?;
            }
            X11EventKind::Xkb(xkb)
                if matches!(
                    xkb.notification,
                    X11XkbNotification::Map { .. } | X11XkbNotification::NewKeyboard { .. }
                ) =>
            {
                self.configure(&self.configured.clone())?;
            }
            X11EventKind::Input(input) if input.kind == X11InputKind::KeyPress => {
                if let Some((_, argv)) = self.owned.iter().find(|(k, _)| {
                    k.keycode == input.detail && k.modifiers == input.state & CORE_MODIFIER_BITS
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
                while !stopped.load(Ordering::Relaxed) {
                    let result = (|| -> io::Result<()> {
                        let mut service = ApplicationShortcuts::connect(&display)?;
                        let mut channel =
                            XfconfChannel::connect_session("xfce4-keyboard-shortcuts")
                                .map_err(io::Error::other)?;
                        let mut refreshed = Instant::now() - REFRESH;
                        while !stopped.load(Ordering::Relaxed) {
                            if refreshed.elapsed() >= REFRESH {
                                channel.refresh().map_err(io::Error::other)?;
                                service.configure(&commands(channel.cached_properties())?)?;
                                *diagnostic.lock().unwrap() = if service.conflicts.is_empty() {
                                    format!("{} application shortcut grants", service.owned_count())
                                } else {
                                    service.conflicts.join("; ")
                                };
                                refreshed = Instant::now();
                            }
                            service.poll(TICK)?;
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

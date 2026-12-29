//! Module: hexface.session_manager.autostart
//! Purpose: Inventory effective XDG entries and own generation-qualified autostart/hook execution.
//! Created: 2026-12-08
//! Architecture: The selected environment supplies ordered roots and executable lookup. Inventory
//! and shared checked launch plans drive owned children and bounded X11 startup notifications.
//! Reference: xfce4-session 4.20.4 xfsm-global and libxfce4util 4.20.1 resource precedence.
use super::startup::{MAX_ENTRY_BYTES, escaped_list, key_file, read_text, resolve_program};
use super::*;

const MAX_AUTOSTART_ROOTS: usize = 16;
const MAX_AUTOSTART_FILES: usize = 512;
const MAX_DIRECTORY_ENTRIES: usize = 4096;
const MAX_INVENTORY_BYTES: usize = 8 * 1024 * 1024;
const LAST_RUN_HOOK: u8 = 7;

#[derive(Clone, Debug)]
pub struct AutostartEntry {
    pub basename: String,
    pub path: PathBuf,
    pub exec: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    pub directory: Option<PathBuf>,
    pub terminal: bool,
    pub startup_notify: bool,
    pub run_hook: u8,
    pub accessibility: bool,
    pub eligible: bool,
    pub reason: String,
}

impl AutostartEntry {
    pub fn value(&self) -> Value {
        json!({"basename":self.basename,"path":self.path,"exec":self.exec,"terminal":self.terminal,"startup_notify":self.startup_notify,"run_hook":self.run_hook,"accessibility":self.accessibility,"eligible":self.eligible,"reason":self.reason})
    }

    pub fn evaluate(
        basename: &str,
        path: PathBuf,
        text: &str,
        environment: &SessionEnvironment,
        desktops: &[String],
        accessibility: bool,
        run_hook: u8,
    ) -> Self {
        let mut entry = Self {
            basename: basename.into(),
            path,
            exec: None,
            name: basename.into(),
            icon: None,
            directory: None,
            terminal: false,
            startup_notify: false,
            run_hook: 0,
            accessibility: basename.starts_with("at-spi-"),
            eligible: false,
            reason: String::new(),
        };
        let result = (|| -> io::Result<String> {
            if text.len() > MAX_ENTRY_BYTES || text.contains('\0') {
                return Err(invalid("Autostart byte limit or NUL"));
            }
            let file = key_file(text)?;
            let values = file
                .get("Desktop Entry")
                .ok_or_else(|| invalid("Missing Desktop Entry group"))?;
            let boolean = |key: &str| -> io::Result<bool> {
                match values.get(key).map(|v| v.trim().to_ascii_lowercase()) {
                    None => Ok(false),
                    Some(v) if matches!(v.as_str(), "false" | "off" | "no") => Ok(false),
                    Some(v) if matches!(v.as_str(), "true" | "on" | "yes") => Ok(true),
                    _ => Err(invalid(format!("Invalid {key} boolean"))),
                }
            };
            entry.exec = values.get("Exec").cloned();
            entry.name = values
                .get("Name")
                .map(|v| super::startup::scalar(v))
                .transpose()?
                .unwrap_or_else(|| basename.into());
            entry.icon = values
                .get("Icon")
                .map(|v| super::startup::scalar(v))
                .transpose()?;
            entry.directory = values
                .get("Path")
                .filter(|v| !v.is_empty())
                .map(|v| super::startup::scalar(v).map(PathBuf::from))
                .transpose()?;
            if entry.directory.as_ref().is_some_and(|p| !p.is_absolute()) {
                return Err(invalid("Autostart Path must be absolute"));
            }

            entry.terminal = boolean("Terminal")?;
            entry.startup_notify = boolean("StartupNotify")?;
            entry.run_hook = values
                .get("RunHook")
                .map(|v| v.parse::<u8>().map_err(other))
                .transpose()?
                .unwrap_or(0);
            if entry.run_hook > LAST_RUN_HOOK || run_hook > LAST_RUN_HOOK {
                return Err(invalid("Invalid RunHook"));
            }
            if boolean("Hidden")? {
                return Ok("hidden".into());
            }
            if entry.run_hook != run_hook {
                return Ok("different run hook".into());
            }
            let matches = |key: &str| -> io::Result<Option<bool>> {
                values
                    .get(key)
                    .map(|v| {
                        escaped_list(v, ';').map(|items| {
                            items.iter().any(|name| {
                                desktops
                                    .iter()
                                    .any(|desktop| name.eq_ignore_ascii_case(desktop))
                            })
                        })
                    })
                    .transpose()
            };
            let only = matches("OnlyShowIn")?;
            let excluded = matches("NotShowIn")?.unwrap_or(false);
            let override_only = boolean("X-XFCE-Autostart-Override")?;
            let mut visible = (override_only || only.unwrap_or(true)) && !excluded;
            // XFCE's at-spi pass overrides desktop visibility but never Hidden/hook/type/TryExec.
            if entry.accessibility {
                visible = accessibility;
            } else if accessibility {
                return Ok("ordinary entry excluded from accessibility pass".into());
            }
            if !visible {
                return Ok(if entry.accessibility {
                    "accessibility pass only"
                } else if excluded {
                    "excluded desktop"
                } else {
                    "desktop not included"
                }
                .into());
            }
            if values
                .get("Type")
                .is_some_and(|v| !v.eq_ignore_ascii_case("Application"))
            {
                return Ok("non-application type".into());
            }
            if let Some(program) = values.get("TryExec") {
                let programs = escaped_list(program, '\0')?;
                let program = programs.first().map(String::as_str).unwrap_or("");
                let program = if program.starts_with('/') {
                    program
                } else {
                    program.split(' ').next().unwrap_or("")
                };
                if programs.len() != 1 || resolve_program(program, environment).is_none() {
                    return Ok("TryExec unavailable".into());
                }
            }
            if entry.exec.as_ref().is_none_or(|v| v.trim().is_empty()) {
                return Ok("missing Exec".into());
            }
            entry.eligible = true;
            Ok("eligible".into())
        })();
        entry.reason = match result {
            Ok(reason) => reason,
            Err(e) => format!("invalid entry: {e}"),
        };
        entry
    }
}

#[derive(Clone, Debug)]
pub struct AutostartInventory {
    pub entries: Vec<AutostartEntry>,
    pub diagnostics: Vec<String>,
}

impl AutostartInventory {
    pub fn roots(environment: &SessionEnvironment) -> io::Result<Vec<PathBuf>> {
        let user = environment
            .get("XDG_CONFIG_HOME")
            .ok_or_else(|| invalid("Missing config home"))?;
        let mut roots = vec![PathBuf::from(user)];
        let system = environment
            .get("XDG_CONFIG_DIRS")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| std::ffi::OsStr::new("/etc/xdg"));
        for path in std::env::split_paths(system) {
            if !path.is_absolute() {
                continue;
            }
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
        if !roots.iter().all(|p| p.is_absolute()) || roots.len() > MAX_AUTOSTART_ROOTS {
            return Err(invalid("Autostart root limit or relative user root"));
        }
        Ok(roots)
    }

    pub fn scan(
        roots: &[PathBuf],
        environment: &SessionEnvironment,
        desktops: &[String],
        accessibility: bool,
        run_hook: u8,
    ) -> io::Result<Self> {
        if roots.len() > MAX_AUTOSTART_ROOTS
            || roots.iter().any(|p| !p.is_absolute())
            || desktops.len() > MAX_AUTOSTART_ROOTS
            || desktops.iter().any(|d| d.len() > MAX_NAME_BYTES)
        {
            return Err(invalid("Autostart inventory bounds"));
        }
        let mut selected = BTreeMap::new();
        let mut diagnostics = Vec::new();
        let mut examined = 0;
        for root in roots {
            let directory = root.join("autostart");
            let files = match fs::read_dir(&directory) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for file in files {
                examined += 1;
                if examined > MAX_DIRECTORY_ENTRIES {
                    return Err(invalid("Autostart directory-entry limit"));
                }
                let file = file?;
                let name = file.file_name();
                let Some(name) = name.to_str().filter(|s| s.ends_with(".desktop")) else {
                    continue;
                };
                if selected.contains_key(name) {
                    diagnostics.push(format!("{} masked by earlier root", file.path().display()));
                    continue;
                }
                if selected.len() == MAX_AUTOSTART_FILES {
                    return Err(invalid("Autostart file count limit"));
                }
                selected.insert(name.to_owned(), file.path());
            }
        }
        let mut entries = Vec::new();
        let mut bytes = 0;
        for (name, path) in selected {
            let entry = match read_text(&path, MAX_ENTRY_BYTES) {
                Ok(text) => {
                    bytes += text.len();
                    if bytes > MAX_INVENTORY_BYTES {
                        return Err(invalid("Autostart total byte budget"));
                    }
                    AutostartEntry::evaluate(
                        &name,
                        path,
                        &text,
                        environment,
                        desktops,
                        accessibility,
                        run_hook,
                    )
                }
                Err(e) => AutostartEntry {
                    basename: name.clone(),
                    path,
                    exec: None,
                    name: name.clone(),
                    icon: None,
                    directory: None,
                    terminal: false,
                    startup_notify: false,
                    run_hook: 0,
                    accessibility: name.starts_with("at-spi-"),
                    eligible: false,
                    reason: format!("unreadable effective entry: {e}"),
                },
            };
            entries.push(entry);
        }
        diagnostics.sort();
        Ok(Self {
            entries,
            diagnostics,
        })
    }

    pub fn value(&self) -> Value {
        json!({"execution_implemented":true,"executed":false,"entries":self.entries.iter().map(AutostartEntry::value).collect::<Vec<_>>(),"diagnostics":self.diagnostics})
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum RunHook {
    Login = 0,
    Logout = 1,
    Shutdown = 2,
    Restart = 3,
    Suspend = 4,
    Hibernate = 5,
    HybridSleep = 6,
    SwitchUser = 7,
}

impl RunHook {
    pub fn for_operation(operation: PolicyOperation) -> io::Result<Self> {
        match operation {
            PolicyOperation::Logout => Ok(Self::Logout),
            PolicyOperation::Shutdown => Ok(Self::Shutdown),
            PolicyOperation::Restart => Ok(Self::Restart),
            PolicyOperation::Suspend => Ok(Self::Suspend),
            PolicyOperation::Hibernate => Ok(Self::Hibernate),
            PolicyOperation::HybridSleep => Ok(Self::HybridSleep),
            PolicyOperation::SwitchUser => Ok(Self::SwitchUser),
            _ => Err(invalid("No autostart hook for this operation")),
        }
    }
}

impl AutostartEntry {
    pub fn command(&self, environment: &SessionEnvironment) -> io::Result<Vec<String>> {
        use crate::panel_applications::{ApplicationEntry, LaunchPlan, launch_plan, terminal_argv};
        if !self.eligible {
            return Err(invalid("Ineligible autostart entry"));
        }
        let app = ApplicationEntry {
            id: self.basename.clone(),
            path: self.path.clone(),
            name: self.name.clone(),
            generic_name: String::new(),
            keywords: String::new(),
            comment: String::new(),
            icon: self.icon.clone(),
            categories: BTreeSet::new(),
            visible: true,
            exec: self.exec.clone(),
            terminal: self.terminal,
            directory: self.directory.clone(),
            dbus: false,
            startup_notify: self.startup_notify,
            window_class: None,
            prefers_non_default_gpu: false,
            actions: vec![],
        };
        let LaunchPlan::Commands(mut plans) = launch_plan(&app, &[], None)? else {
            return Err(invalid("Unexpected autostart bus plan"));
        };
        if plans.len() != 1 {
            return Err(invalid("Autostart requires one command"));
        }
        let mut argv = plans.remove(0).argv;
        if self.terminal {
            argv = terminal_argv(argv, |name| resolve_program(name, environment))?;
        }
        if argv.len() > MAX_LAUNCH_ARGUMENTS
            || argv.iter().map(String::len).sum::<usize>() > MAX_LAUNCH_BYTES
        {
            return Err(invalid("Autostart command budget"));
        }
        let program = resolve_program(&argv[0], environment).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Autostart executable unavailable")
        })?;
        argv[0] = program
            .to_str()
            .ok_or_else(|| invalid("Autostart executable encoding"))?
            .into();
        Ok(argv)
    }
}

use std::process::{Child, Command, Stdio};
use std::time::Instant;
const MAX_LAUNCH_ARGUMENTS: usize = 64;
const MAX_LAUNCH_BYTES: usize = 8192;
const MAX_HOOK_GENERATIONS: usize = 128;
const MAX_HOOK_CHILDREN: usize = 512;
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(30);

struct HookChild {
    hook: RunHook,
    child: Child,
    reaped: bool,
    notification: Option<(String, Instant)>,
}

impl Drop for HookChild {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Receipts are committed before effects. A monotonically increasing operation generation
/// admits one hook and at most its two login passes; cancelled receipts are never undone/replayed.
pub struct AutostartRunner {
    environment: SessionEnvironment,
    display: String,
    last_generation: u64,
    last_hook: Option<RunHook>,
    receipts: BTreeMap<(u64, bool), Value>,
    children: Vec<HookChild>,
    notification: Option<LaunchNotification>,
    sequence: u64,
    diagnostics: Vec<String>,
}

impl AutostartRunner {
    pub fn new(environment: SessionEnvironment, display: String) -> io::Result<Self> {
        X11Display::parse(&display).map_err(other)?;
        if environment.get("DISPLAY").and_then(|value| value.to_str()) != Some(display.as_str()) {
            return Err(invalid(
                "Autostart display differs from selected environment",
            ));
        }
        Ok(Self {
            environment,
            display,
            last_generation: 0,
            last_hook: None,
            receipts: BTreeMap::new(),
            children: vec![],
            notification: None,
            sequence: 0,
            diagnostics: vec![],
        })
    }

    pub fn next_generation(&self) -> io::Result<u64> {
        self.last_generation
            .checked_add(1)
            .ok_or_else(|| invalid("Hook generation exhausted"))
    }

    pub fn dispatch(
        &mut self,
        generation: u64,
        hook: RunHook,
        accessibility: bool,
    ) -> io::Result<Value> {
        if generation == 0
            || generation < self.last_generation
            || (generation == self.last_generation && self.last_hook != Some(hook))
            || (accessibility && hook != RunHook::Login)
        {
            return Err(invalid("Stale or mismatched hook generation"));
        }
        if let Some(receipt) = self.receipts.get(&(generation, accessibility)) {
            return Ok(receipt.clone());
        }
        let roots = AutostartInventory::roots(&self.environment)?;
        let inventory = AutostartInventory::scan(
            &roots,
            &self.environment,
            &self.environment.desktops(),
            accessibility,
            hook as u8,
        )?;
        self.dispatch_inventory(generation, hook, accessibility, inventory)
    }

    pub fn dispatch_inventory(
        &mut self,
        generation: u64,
        hook: RunHook,
        accessibility: bool,
        inventory: AutostartInventory,
    ) -> io::Result<Value> {
        if generation == 0
            || generation < self.last_generation
            || (generation == self.last_generation && self.last_hook != Some(hook))
            || (accessibility && hook != RunHook::Login)
        {
            return Err(invalid("Stale or mismatched hook generation"));
        }
        if let Some(receipt) = self.receipts.get(&(generation, accessibility)) {
            return Ok(receipt.clone());
        }
        self.poll()?;
        if self.receipts.len() >= MAX_HOOK_GENERATIONS {
            let key = *self.receipts.keys().next().unwrap();
            self.receipts.remove(&key);
        }
        self.last_generation = generation;
        self.last_hook = Some(hook);
        self.receipts.insert((generation,accessibility),json!({"generation":generation,"hook":hook as u8,"accessibility":accessibility,"committed":true,"cancelled":false,"launches":[]}));
        let mut launches = Vec::new();
        for entry in &inventory.entries {
            if !entry.eligible {
                continue;
            }
            let result = (|| -> io::Result<Value> {
                if entry.run_hook != hook as u8 || entry.accessibility != accessibility {
                    return Err(invalid("Inventory belongs to another hook/pass"));
                }
                if self.children.len() >= MAX_HOOK_CHILDREN {
                    return Err(invalid("Autostart owned-child limit"));
                }
                let argv = entry.command(&self.environment)?;
                let own = std::env::current_exe()?;
                if std::fs::canonicalize(&argv[0])? == std::fs::canonicalize(own)?
                    && argv.iter().any(|s| {
                        matches!(
                            s.as_str(),
                            "--session-manager" | "--start-session" | "--session"
                        )
                    })
                {
                    return Err(invalid("Recursive autostart manager refused"));
                }
                let mut command = Command::new(&argv[0]);
                self.environment.apply(&mut command);
                command.env_remove("DESKTOP_STARTUP_ID");
                command.args(&argv[1..]);
                if let Some(directory) = &entry.directory {
                    command.current_dir(directory);
                }
                let notification = if entry.startup_notify {
                    if self.notification.is_none() {
                        self.notification = Some(LaunchNotification::connect(&self.display)?);
                    }
                    self.sequence = self
                        .sequence
                        .checked_add(1)
                        .ok_or_else(|| invalid("Launch ID exhausted"))?;
                    let id = format!(
                        "hexface-{}-{generation}-{}_TIME0",
                        std::process::id(),
                        self.sequence
                    );
                    self.notification
                        .as_mut()
                        .unwrap()
                        .begin(&id, &entry.name, &argv[0])?;
                    command.env("DESKTOP_STARTUP_ID", &id);
                    Some((id, Instant::now() + NOTIFICATION_TIMEOUT))
                } else {
                    None
                };
                let child = match command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(child) => child,
                    Err(e) => {
                        if let Some((id, _)) = &notification {
                            let _ = self.notification.as_mut().unwrap().remove(id);
                        }
                        return Err(e);
                    }
                };
                let receipt = json!({"entry":entry.basename,"pid":child.id(),"argv":argv,"directory":entry.directory,"startup_id":notification.as_ref().map(|(id,_)|id)});
                self.children.push(HookChild {
                    hook,
                    child,
                    reaped: false,
                    notification,
                });
                Ok(receipt)
            })();
            launches.push(match result {
                Ok(receipt) => receipt,
                Err(e) => json!({"entry":entry.basename,"error":e.to_string()}),
            });
        }
        let receipt = json!({"generation":generation,"hook":hook as u8,"accessibility":accessibility,"committed":true,"cancelled":false,"launches":launches,"inventory":inventory.value()});
        self.receipts
            .insert((generation, accessibility), receipt.clone());
        Ok(receipt)
    }

    pub fn cancel(&mut self, generation: u64) -> io::Result<()> {
        let mut found = false;
        for ((recorded, _), receipt) in &mut self.receipts {
            if *recorded == generation {
                receipt["cancelled"] = true.into();
                found = true;
            }
        }
        if !found {
            return Err(invalid("Unknown hook generation"));
        }
        Ok(())
    }

    pub fn poll(&mut self) -> io::Result<()> {
        for child in &mut self.children {
            if !child.reaped {
                child.reaped = child.child.try_wait()?.is_some();
            }
            if child.reaped
                || child
                    .notification
                    .as_ref()
                    .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
            {
                if let Some((id, _)) = child.notification.take() {
                    if let Some(notifier) = &mut self.notification {
                        if let Err(e) = notifier.remove(&id) {
                            if self.diagnostics.len() < MAX_HOOK_GENERATIONS {
                                self.diagnostics.push(e.to_string());
                            }
                        }
                    }
                }
            }
        }
        self.children.retain(|child| !child.reaped);
        Ok(())
    }

    pub(super) fn has_active_exit_hook(&self) -> bool {
        self.children.iter().any(|child| {
            !child.reaped && matches!(child.hook, RunHook::Logout | RunHook::Shutdown | RunHook::Restart)
        })
    }

    pub(super) fn has_launches(&self) -> bool {
        self.receipts.values().any(|receipt| {
            receipt["launches"]
                .as_array()
                .is_some_and(|launches| launches.iter().any(|launch| launch.get("pid").is_some()))
        })
    }

    pub fn value(&self) -> Value {
        json!({"receipts":self.receipts.values().collect::<Vec<_>>(),"owned_children":self.children.iter().map(|child|child.child.id()).collect::<Vec<_>>(),"diagnostics":self.diagnostics})
    }
}

impl Drop for AutostartRunner {
    fn drop(&mut self) {
        if let Some(notifier) = &mut self.notification {
            for child in &mut self.children {
                if let Some((id, _)) = child.notification.take() {
                    let _ = notifier.remove(&id);
                }
            }
        }
    }
}

// The installed SDK authenticates NativeWire. This narrow format-eight SendEvent adapter
// fills the launch-begin gap without changing the installed SDK or introducing C bindings.
pub(crate) struct LaunchNotification {
    wire: crate::native_wire::NativeWire,
    sender: u32,
    begin: u32,
    continuation: u32,
}
const OP_CREATE_WINDOW: u8 = 1;
const OP_DESTROY_WINDOW: u8 = 4;
const OP_INTERN_ATOM: u8 = 16;
const OP_SEND_EVENT: u8 = 25;
const OP_GET_INPUT_FOCUS: u8 = 43;
const ATOM_REPLY_VALUE_OFFSET: usize = 8;
const SENDER_EDGE: u16 = 1;
const INPUT_OUTPUT_CLASS: u16 = 1;
const EVENT_CLIENT_MESSAGE: u8 = 33;
const CLIENT_MESSAGE_FORMAT: u8 = 8;
const CLIENT_MESSAGE_DATA: usize = 20;
const SEND_EVENT_BODY_BYTES: usize = 40;
const PROPERTY_CHANGE_MASK: u32 = 1 << 22;

impl LaunchNotification {
    pub(crate) fn connect(display: &str) -> io::Result<Self> {
        use crate::native_wire::{NativeWire, put16, put32};
        let mut wire = NativeWire::connect(display)?;
        let atom = |wire: &mut NativeWire, name: &str| -> io::Result<u32> {
            let mut body = Vec::new();
            put16(&mut body, name.len() as u16);
            put16(&mut body, 0);
            body.extend(name.as_bytes());
            wire.request(OP_INTERN_ATOM, 0, body)?
                .u32(ATOM_REPLY_VALUE_OFFSET)
        };
        let begin = atom(&mut wire, "_NET_STARTUP_INFO_BEGIN")?;
        let continuation = atom(&mut wire, "_NET_STARTUP_INFO")?;
        let sender = wire.resource_base | (1 & wire.resource_mask);
        let mut body = Vec::new();
        for value in [sender, wire.root] {
            put32(&mut body, value);
        }
        for value in [0, 0, SENDER_EDGE, SENDER_EDGE, 0, INPUT_OUTPUT_CLASS] {
            put16(&mut body, value);
        }
        put32(&mut body, 0);
        put32(&mut body, 0);
        wire.send(OP_CREATE_WINDOW, 0, body)?;
        wire.request(OP_GET_INPUT_FOCUS, 0, vec![])?;
        Ok(Self {
            wire,
            sender,
            begin,
            continuation,
        })
    }

    fn quoted(value: &str) -> String {
        format!(
            "\"{}\"",
            value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace(' ', "\\ ")
        )
    }

    pub(crate) fn begin(&mut self, id: &str, name: &str, program: &str) -> io::Result<()> {
        self.broadcast(&format!(
            "new: ID={} NAME={} SCREEN={} BIN={}",
            Self::quoted(id),
            Self::quoted(name),
            self.wire.screen,
            Self::quoted(program)
        ))
    }

    pub(crate) fn remove(&mut self, id: &str) -> io::Result<()> {
        self.broadcast(&format!("remove: ID={}", Self::quoted(id)))
    }

    fn broadcast(&mut self, message: &str) -> io::Result<()> {
        use crate::native_wire::put32;
        if message.len() > MAX_LAUNCH_BYTES || message.chars().any(char::is_control) {
            return Err(invalid("Startup notification message budget"));
        }
        let bytes = message
            .as_bytes()
            .iter()
            .copied()
            .chain([0])
            .collect::<Vec<_>>();
        for (index, chunk) in bytes.chunks(CLIENT_MESSAGE_DATA).enumerate() {
            let mut body = Vec::new();
            put32(&mut body, self.wire.root);
            put32(&mut body, PROPERTY_CHANGE_MASK);
            body.extend([EVENT_CLIENT_MESSAGE, CLIENT_MESSAGE_FORMAT, 0, 0]);
            put32(&mut body, self.sender);
            put32(
                &mut body,
                if index == 0 {
                    self.begin
                } else {
                    self.continuation
                },
            );
            body.extend(chunk);
            body.resize(SEND_EVENT_BODY_BYTES, 0);
            self.wire.send(OP_SEND_EVENT, 0, body)?;
        }
        self.wire.request(OP_GET_INPUT_FOCUS, 0, vec![])?;
        Ok(())
    }
}

impl Drop for LaunchNotification {
    fn drop(&mut self) {
        let _ = self
            .wire
            .send(OP_DESTROY_WINDOW, 0, self.sender.to_le_bytes().to_vec());
        let _ = self.wire.request(OP_GET_INPUT_FOCUS, 0, vec![]);
    }
}

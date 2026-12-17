//! Module: hexface.session_manager.startup
//! Purpose: Select saved/failsafe clients and supervise bounded priority-group startup.
//! Created: 2026-12-08
//! Architecture: Application-owned plans translate the pinned XFCE configuration into native
//! roles. A monotonic scheduler consumes verified child/provider events; client wire protocols stay separate.
//! Reference: xfce4-session 4.20.4 manager, properties and startup behavior (GPL-2.0-or-later).
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

pub const MAX_STARTUP_CLIENTS: usize = 128;
pub const MAX_SCREENS: usize = 16;
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const MAX_ENTRY_BYTES: usize = 64 * 1024;
const MAX_CACHE_BYTES: usize = 1024 * 1024;
const MAX_KEY_ENTRIES: usize = 8192;
const MAX_COMMAND_BYTES: usize = 8192;
const MAX_COMMAND_ARGUMENTS: usize = 64;
const DEFAULT_PRIORITY: u8 = 50;
const MAX_RESTART_HINT: u8 = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupConfig {
    pub enabled: bool,
    pub cache_file: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for StartupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cache_file: None,
            timeout: DEFAULT_STARTUP_TIMEOUT,
        }
    }
}

impl StartupConfig {
    pub fn value(&self) -> Value {
        json!({"enabled":self.enabled,"cache_file":self.cache_file,"timeout_ms":self.timeout.as_millis()})
    }

    pub(super) fn parse(value: &Value) -> io::Result<Self> {
        fields(value, &["enabled", "cache_file", "timeout_ms"])?;
        let result = Self {
            enabled: value["enabled"]
                .as_bool()
                .ok_or_else(|| invalid("Startup enabled must be boolean"))?,
            cache_file: if value["cache_file"].is_null() {
                None
            } else {
                Some(PathBuf::from(value["cache_file"].as_str().ok_or_else(
                    || invalid("Startup cache path must be string or null"),
                )?))
            },
            timeout: Duration::from_millis(
                value["timeout_ms"]
                    .as_u64()
                    .ok_or_else(|| invalid("Startup timeout must be integer milliseconds"))?,
            ),
        };
        result.validate()?;
        Ok(result)
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.timeout.is_zero()
            || self.timeout > MAX_STARTUP_TIMEOUT
            || self
                .cache_file
                .as_ref()
                .is_some_and(|p| !p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0))
        {
            return Err(invalid("Invalid startup cache path or timeout"));
        }
        Ok(())
    }
}

pub(super) fn read_text(path: &Path, maximum: usize) -> io::Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > maximum as u64 {
        return Err(invalid("Startup file type or size limit"));
    }
    let mut text = String::new();
    file.by_ref()
        .take(maximum as u64 + 1)
        .read_to_string(&mut text)?;
    let after = file.metadata()?;
    if text.len() > maximum
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || text.contains('\0')
    {
        return Err(invalid("Startup file changed or exceeded bounds"));
    }
    Ok(text)
}

pub(super) type KeyFile = BTreeMap<String, BTreeMap<String, String>>;

pub(super) fn key_file(text: &str) -> io::Result<KeyFile> {
    if text.contains('\0') {
        return Err(invalid("Key-file NUL"));
    }
    let mut result = KeyFile::new();
    let mut group = None;
    let mut entries = 0;
    for line in text.lines() {
        let line = line.trim_start();
        if line.trim().is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let header = line.trim_end();
        if header.starts_with('[') && header.ends_with(']') {
            let name = &header[1..header.len() - 1];
            if name.is_empty() || result.contains_key(name) || result.len() >= MAX_KEY_ENTRIES {
                return Err(invalid("Invalid or duplicate startup group"));
            }
            group = Some(name.to_owned());
            result.insert(name.into(), BTreeMap::new());
        } else {
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| invalid("Malformed startup entry"))?;
            let map = result
                .get_mut(
                    group
                        .as_deref()
                        .ok_or_else(|| invalid("Startup key outside group"))?,
                )
                .unwrap();
            entries += 1;
            if key.trim().is_empty()
                || entries > MAX_KEY_ENTRIES
                || map
                    .insert(key.trim().into(), value.trim_start().into())
                    .is_some()
            {
                return Err(invalid("Duplicate or excessive startup keys"));
            }
        }
    }
    Ok(result)
}

pub(super) fn escaped_list(text: &str, separator: char) -> io::Result<Vec<String>> {
    let mut values = Vec::new();
    let mut value = String::new();
    let mut escaped = false;
    for c in text.chars() {
        if escaped {
            value.push(match c {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                c if c == separator => separator,
                _ => return Err(invalid("Unknown key-file escape")),
            });
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == separator {
            values.push(std::mem::take(&mut value));
        } else {
            value.push(c);
        }
    }
    if escaped {
        return Err(invalid("Incomplete key-file escape"));
    }
    if !value.is_empty() {
        values.push(value);
    }
    Ok(values)
}

pub(super) fn scalar(text: &str) -> io::Result<String> {
    Ok(escaped_list(text, '\0')?
        .into_iter()
        .next()
        .unwrap_or_default())
}

fn same_program(a: &Path, b: &Path) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b)
}

pub fn resolve_program(program: &str, environment: &SessionEnvironment) -> Option<PathBuf> {
    let executable = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let path = Path::new(program);
    if program.is_empty() || program.contains('\0') {
        return None;
    }
    if path.is_absolute() {
        return executable(path).then(|| path.to_owned());
    }
    if program.contains('/') {
        return None;
    }
    let search = environment
        .get("PATH")
        .unwrap_or_else(|| std::ffi::OsStr::new("/usr/local/bin:/usr/bin:/bin"));
    std::env::split_paths(search)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(program))
        .find(|p| executable(p))
}

fn expand_argument(text: &str, environment: &SessionEnvironment) -> io::Result<String> {
    let mut result = String::new();
    let mut chars = text.chars().peekable();
    if text.starts_with("~/") {
        chars.next();
        result.push_str(
            environment
                .get("HOME")
                .and_then(|v| v.to_str())
                .ok_or_else(|| invalid("Missing HOME for startup expansion"))?,
        );
    }
    while let Some(c) = chars.next() {
        if c != '$' {
            result.push(c);
            continue;
        }
        let mut name = String::new();
        if chars.peek() == Some(&'{') {
            chars.next();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                name.push(c);
            }
            if !closed {
                return Err(invalid("Unclosed startup variable"));
            }
        } else {
            while chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                name.push(chars.next().unwrap());
            }
        }
        if name.is_empty() {
            result.push('$');
        } else if name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            if let Some(value) = environment.get(&name) {
                result.push_str(
                    value
                        .to_str()
                        .ok_or_else(|| invalid("Non UTF-8 startup variable"))?,
                );
            }
        } else {
            return Err(invalid("Unsupported startup variable expression"));
        }
        if result.len() > MAX_COMMAND_BYTES {
            return Err(invalid("Expanded startup argument limit"));
        }
    }
    Ok(result)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupClient {
    pub id: String,
    pub previous_id: Option<String>,
    pub command: Vec<String>,
    pub priority: u8,
    pub per_screen: bool,
    pub screen: usize,
    pub directory: Option<PathBuf>,
    pub restart_hint: u8,
}

#[derive(Clone, Debug)]
pub struct StartupPlan {
    pub source: String,
    pub clients: Vec<StartupClient>,
    pub diagnostics: Vec<String>,
}

impl StartupPlan {
    // A packaged login owns its shell. Never import the user's Xfce
    // failsafe list, which may be absent or start a second desktop.
    pub(super) fn hexface(executable: &Path, config: &Path) -> io::Result<Self> {
        let host = executable
            .to_str()
            .ok_or_else(|| invalid("Invalid executable path"))?;
        let shared = config
            .to_str()
            .ok_or_else(|| invalid("Invalid display preferences path"))?;
        let clients = [("window-manager", 15), ("settings-daemon", 20)]
            .into_iter()
            .map(|(role, priority)| StartupClient {
                id: format!("hexface-{role}"),
                previous_id: None,
                command: vec![
                    host.into(),
                    format!("--{role}"),
                    "--config".into(),
                    shared.into(),
                ],
                priority,
                per_screen: false,
                screen: 0,
                directory: None,
                restart_hint: 0,
            })
            .collect();
        Ok(Self {
            source: "failsafe:Hexface".into(),
            clients,
            diagnostics: Vec::new(),
        })
    }

    pub fn select(
        saved: Option<&str>,
        settings: &SessionSettings,
        properties: &BTreeMap<String, XfconfValue>,
        screens: usize,
    ) -> io::Result<Self> {
        if screens == 0 || screens > MAX_SCREENS {
            return Err(invalid("Invalid X11 startup screen count"));
        }
        let mut diagnostics = Vec::new();
        if let Some(text) = saved {
            match Self::saved(text, &settings.session_name) {
                Ok(mut plan) => {
                    plan.expand_screens(screens)?;
                    return Ok(plan);
                }
                Err(e) => diagnostics.push(format!("Saved session unavailable: {e}")),
            }
        } else {
            diagnostics.push("Saved session missing; selected failsafe".into());
        }
        let mut plan = Self::failsafe(
            settings
                .failsafe_name
                .as_deref()
                .ok_or_else(|| invalid("No configured failsafe session"))?,
            properties,
        )?;
        plan.diagnostics = diagnostics;
        plan.expand_screens(screens)?;
        Ok(plan)
    }

    pub fn saved(text: &str, name: &str) -> io::Result<Self> {
        if text.len() > MAX_CACHE_BYTES {
            return Err(invalid("Session cache exceeds budget"));
        }
        let file = key_file(text)?;
        let group = file
            .get(&format!("Session: {name}"))
            .ok_or_else(|| invalid("Named session missing"))?;
        let count = group
            .get("Count")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|c| *c > 0 && *c <= MAX_STARTUP_CLIENTS)
            .ok_or_else(|| invalid("Invalid saved client count"))?;
        let mut clients = Vec::new();
        let mut diagnostics = Vec::new();
        let mut ids = BTreeSet::new();
        // XFCE loads saved clients backwards, retaining that order inside equal priorities.
        for i in (0..count).rev() {
            let load = || -> io::Result<StartupClient> {
                let get = |key: &str| {
                    group
                        .get(&format!("Client{i}_{key}"))
                        .ok_or_else(|| invalid(format!("Missing client {key}")))
                };
                let previous_id = scalar(get("ClientId")?)?;
                let hostname = scalar(get("Hostname")?)?;
                if previous_id.is_empty()
                    || previous_id.len() > MAX_NAME_BYTES
                    || previous_id.chars().any(char::is_control)
                    || hostname.is_empty()
                    || hostname.len() > MAX_NAME_BYTES
                {
                    return Err(invalid("Invalid saved client identity"));
                }
                let command = escaped_list(get("RestartCommand")?, ',')?
                    .into_iter()
                    .map(|s| s.replace("\\,", ","))
                    .collect::<Vec<_>>();
                validate_command(&command)?;
                if scalar(get("Program")?)?.is_empty() {
                    return Err(invalid("Missing saved program"));
                }
                let priority = group
                    .get(&format!("Client{i}_Priority"))
                    .map(|v| v.parse::<u8>().map_err(other))
                    .transpose()?
                    .unwrap_or(DEFAULT_PRIORITY);
                let restart_hint = group
                    .get(&format!("Client{i}_RestartStyleHint"))
                    .map(|v| v.parse::<u8>().map_err(other))
                    .transpose()?
                    .unwrap_or(0);
                if restart_hint > MAX_RESTART_HINT {
                    return Err(invalid("Invalid restart hint"));
                }
                let directory = group
                    .get(&format!("Client{i}_CurrentDirectory"))
                    .filter(|s| !s.is_empty())
                    .map(|s| scalar(s).map(PathBuf::from))
                    .transpose()?;
                if directory.as_ref().is_some_and(|p| !p.is_absolute()) {
                    return Err(invalid("Saved current directory must be absolute"));
                }
                Ok(StartupClient {
                    id: format!("saved-{i}"),
                    previous_id: Some(previous_id),
                    command,
                    priority,
                    per_screen: false,
                    screen: 0,
                    directory,
                    restart_hint,
                })
            };
            match load() {
                Ok(client) if ids.insert(client.previous_id.clone()) => clients.push(client),
                Ok(_) => diagnostics.push(format!("Client{i}: duplicate identity skipped")),
                Err(e) => diagnostics.push(format!("Client{i}: {e}")),
            }
        }
        if clients.is_empty() {
            return Err(invalid("Saved session contains no valid clients"));
        }
        clients.sort_by_key(|c| c.priority);
        Ok(Self {
            source: format!("saved:{name}"),
            clients,
            diagnostics,
        })
    }

    pub fn failsafe(name: &str, properties: &BTreeMap<String, XfconfValue>) -> io::Result<Self> {
        if name.is_empty() || name.contains('/') {
            return Err(invalid("Invalid failsafe name"));
        }
        let prefix = format!("/sessions/{name}/");
        if properties.get(&format!("{prefix}IsFailsafe")) != Some(&XfconfValue::Bool(true)) {
            return Err(invalid("Session is not marked failsafe"));
        }
        let integer = |key: &str, default: i32| -> io::Result<i32> {
            match properties.get(&format!("{prefix}{key}")) {
                None => Ok(default),
                Some(XfconfValue::I32(n)) => Ok(*n),
                _ => Err(invalid("Failsafe integer type")),
            }
        };
        let count = integer("Count", 0)?;
        if count <= 0 || count as usize > MAX_STARTUP_CLIENTS {
            return Err(invalid("Empty or excessive failsafe client count"));
        }
        let mut clients = Vec::new();
        let mut diagnostics = Vec::new();
        for i in 0..count {
            let Some(command) = properties.get(&format!("{prefix}Client{i}_Command")) else {
                diagnostics.push(format!("Client{i}: missing command skipped"));
                continue;
            };
            let XfconfValue::Array(values) = command else {
                return Err(invalid("Failsafe command requires string array"));
            };
            let command = values
                .iter()
                .map(|v| match v {
                    XfconfValue::String(s) => Ok(s.clone()),
                    _ => Err(invalid("Failsafe command element type")),
                })
                .collect::<io::Result<Vec<_>>>()?;
            validate_command(&command)?;
            let priority = u8::try_from(integer(
                &format!("Client{i}_Priority"),
                DEFAULT_PRIORITY.into(),
            )?)
            .map_err(other)?;
            let per_screen = match properties.get(&format!("{prefix}Client{i}_PerScreen")) {
                None => false,
                Some(XfconfValue::Bool(b)) => *b,
                _ => return Err(invalid("Failsafe PerScreen type")),
            };
            clients.push(StartupClient {
                id: format!("failsafe-{i}"),
                previous_id: None,
                command,
                priority,
                per_screen,
                screen: 0,
                directory: None,
                restart_hint: 0,
            });
        }
        if clients.is_empty() {
            return Err(invalid("Failsafe has no usable clients"));
        }
        clients.sort_by_key(|c| c.priority);
        Ok(Self {
            source: format!("failsafe:{name}"),
            clients,
            diagnostics,
        })
    }

    fn expand_screens(&mut self, screens: usize) -> io::Result<()> {
        let mut clients = Vec::new();
        for client in &self.clients {
            for screen in 0..if client.per_screen { screens } else { 1 } {
                let mut c = client.clone();
                c.screen = screen;
                if client.per_screen {
                    c.id = format!("{}-screen-{screen}", c.id);
                }
                clients.push(c);
                if clients.len() > MAX_STARTUP_CLIENTS {
                    return Err(invalid("Per-screen startup plan exceeds budget"));
                }
            }
        }
        self.clients = clients;
        Ok(())
    }

    /// Legacy desktop authorities are replaced with native roles, once per role across screens.
    /// Commands and variables remain argument vectors; no shell or saved remote transport is used.
    pub fn prepare(
        &mut self,
        executable: &Path,
        shared_config: &Path,
        environment: &SessionEnvironment,
        bootstrap: &[ChildSpec],
    ) -> io::Result<()> {
        let component = executable.parent().map(|p| p.join("hex-desktop"));
        let mut roles = BTreeSet::new();
        for child in bootstrap {
            if component.as_deref() == Some(child.program.as_path()) {
                roles.insert("--desktop".to_string());
            }
            if same_program(&child.program, executable) {
                if child.arguments.iter().any(|a| a == "--session") {
                    roles.insert("--panel".into());
                    roles.insert("--desktop".into());
                }
                for role in native_roles() {
                    if child.arguments.iter().any(|a| a == role) {
                        roles.insert(role.to_owned());
                    }
                }
            }
        }
        let mut accepted = Vec::new();
        for mut client in std::mem::take(&mut self.clients) {
            validate_command(&client.command)?;
            let program = Path::new(&client.command[0])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let native_role = if same_program(Path::new(&client.command[0]), executable) {
                native_roles()
                    .into_iter()
                    .find(|role| client.command[1..].iter().any(|arg| arg == role))
            } else {
                None
            };
            if let Some(role) = native_role {
                if !roles.insert(role.to_owned()) {
                    self.diagnostics.push(format!(
                        "{}: native {role} already owned in plan",
                        client.id
                    ));
                    continue;
                }
            }
            let role = if component.as_deref() == Some(Path::new(&client.command[0])) {
                Some("--desktop")
            } else {
                match program {
                    "xfwm4" => Some("--window-manager"),
                    "xfsettingsd" => Some("--settings-daemon"),
                    "xfce4-panel" => Some("--panel"),
                    "xfdesktop" => Some("--desktop"),
                    _ => None,
                }
            };
            if let Some(role) = role {
                if !roles.insert(role.into()) {
                    self.diagnostics.push(format!(
                        "{}: native {role} already owned in plan",
                        client.id
                    ));
                    continue;
                }
                client.command = vec![
                    executable
                        .to_str()
                        .ok_or_else(|| invalid("Native executable is not UTF-8"))?
                        .into(),
                    role.into(),
                    "--config".into(),
                    shared_config
                        .to_str()
                        .ok_or_else(|| invalid("Shared config is not UTF-8"))?
                        .into(),
                ];
                client.directory = None;
            } else if !self.source.starts_with("restored:") {
                client.command = client
                    .command
                    .iter()
                    .map(|s| expand_argument(s, environment))
                    .collect::<io::Result<_>>()?;
            }
            validate_command(&client.command)?;
            // Missing executables are recorded at spawn and release the group barrier.
            if let Some(path) = resolve_program(&client.command[0], environment) {
                client.command[0] = path.to_string_lossy().into_owned();
            }
            accepted.push(client);
        }
        self.clients = accepted;
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!({"source":self.source,"diagnostics":self.diagnostics,"clients":self.clients.iter().map(|c|json!({"id":c.id,"previous_id":c.previous_id,"command":c.command,"priority":c.priority,"per_screen":c.per_screen,"screen":c.screen,"directory":c.directory,"restart_hint":c.restart_hint})).collect::<Vec<_>>()})
    }
}

fn native_roles() -> [&'static str; 4] {
    [
        "--window-manager",
        "--settings-daemon",
        "--panel",
        "--desktop",
    ]
}

pub(super) fn validate_command(command: &[String]) -> io::Result<()> {
    if command.is_empty()
        || command[0].is_empty()
        || command.len() > MAX_COMMAND_ARGUMENTS
        || command.iter().any(|a| a.contains('\0'))
        || command.iter().map(String::len).sum::<usize>() > MAX_COMMAND_BYTES
    {
        return Err(invalid("Invalid or excessive startup command"));
    }
    Ok(())
}

pub fn session_cache_path(
    environment: &SessionEnvironment,
    display: &str,
    hostname: &str,
) -> io::Result<PathBuf> {
    let (host, number) = display
        .rsplit_once(':')
        .ok_or_else(|| invalid("Missing X11 display number"))?;
    let number = number.split('.').next().unwrap();
    let host = if host.is_empty() { hostname } else { host };
    if host.is_empty()
        || host.contains('/')
        || host.chars().any(char::is_control)
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid("Invalid session cache display identity"));
    }
    Ok(PathBuf::from(
        environment
            .get("XDG_CACHE_HOME")
            .ok_or_else(|| invalid("Missing cache home"))?,
    )
    .join("sessions")
    .join(format!("xfce4-session-{host}:{number}")))
}

pub(super) fn load_plan(
    config: &StartupConfig,
    settings: &SessionSettings,
    properties: &BTreeMap<String, XfconfValue>,
    environment: &SessionEnvironment,
    display: &str,
    screens: usize,
    executable: &Path,
    shared: &Path,
    bootstrap: &[ChildSpec],
) -> io::Result<StartupPlan> {
    let cache = match &config.cache_file {
        Some(path) => path.clone(),
        None => session_cache_path(
            environment,
            display,
            read_text(Path::new("/proc/sys/kernel/hostname"), MAX_NAME_BYTES)?.trim(),
        )?,
    };
    let mut diagnostics = Vec::new();
    let text = match read_text(&cache, MAX_CACHE_BYTES) {
        Ok(t) => Some(t),
        Err(e) => {
            diagnostics.push(format!("Cache {}: {e}", cache.display()));
            None
        }
    };
    let mut plan = StartupPlan::select(text.as_deref(), settings, properties, screens)?;
    plan.diagnostics.extend(diagnostics);
    plan.prepare(executable, shared, environment, bootstrap)?;
    Ok(plan)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LaunchTicket {
    pub generation: u64,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupPhase {
    Pending,
    Launching,
    Starting,
    Registered,
    Exited,
    TimedOut,
    Failed,
    RetryWaiting,
}

struct Progress {
    generation: u64,
    phase: StartupPhase,
    pid: Option<u32>,
    deadline: Option<Instant>,
}

/// A ticket is generation-qualified and bound to a current child PID. Wire providers must
/// authenticate the registering client before forwarding it; this is not public client registration.
pub struct StartupScheduler {
    plan: StartupPlan,
    generation: u64,
    timeout: Duration,
    progress: Vec<Progress>,
    last: Instant,
    completed: bool,
    completion_taken: bool,
}

impl StartupScheduler {
    pub fn new(
        plan: StartupPlan,
        generation: u64,
        timeout: Duration,
        now: Instant,
    ) -> io::Result<Self> {
        if generation == 0
            || plan.clients.len() > MAX_STARTUP_CLIENTS
            || timeout.is_zero()
            || timeout > MAX_STARTUP_TIMEOUT
        {
            return Err(invalid("Startup scheduler bounds"));
        }
        let mut ids = BTreeSet::new();
        for client in &plan.clients {
            validate_command(&client.command)?;
            if !ids.insert(&client.id)
                || client.id.is_empty()
                || client.id.len() > MAX_NAME_BYTES
                || client.screen >= MAX_SCREENS
                || client.directory.as_ref().is_some_and(|p| !p.is_absolute())
            {
                return Err(invalid("Invalid or duplicate startup client"));
            }
        }
        let progress = plan
            .clients
            .iter()
            .map(|_| Progress {
                generation,
                phase: StartupPhase::Pending,
                pid: None,
                deadline: None,
            })
            .collect();
        Ok(Self {
            plan,
            generation,
            timeout,
            progress,
            last: now,
            completed: false,
            completion_taken: false,
        })
    }

    pub fn advance(&mut self, now: Instant) -> io::Result<Vec<LaunchTicket>> {
        self.expire(now)?;
        if self.progress.iter().any(|p| {
            matches!(
                p.phase,
                StartupPhase::Starting | StartupPhase::Launching | StartupPhase::RetryWaiting
            )
        }) {
            return Ok(Vec::new());
        }
        let priority = self
            .progress
            .iter()
            .zip(&self.plan.clients)
            .filter(|(p, _)| p.phase == StartupPhase::Pending)
            .map(|(_, c)| c.priority)
            .min();
        let mut tickets = Vec::new();
        if let Some(priority) = priority {
            for (index, (p, c)) in self.progress.iter_mut().zip(&self.plan.clients).enumerate() {
                if p.phase == StartupPhase::Pending && c.priority == priority {
                    p.phase = StartupPhase::Launching;
                    tickets.push(LaunchTicket {
                        generation: p.generation,
                        index,
                    });
                }
            }
        } else {
            self.completed = true;
        }
        Ok(tickets)
    }

    pub fn spawned(
        &mut self,
        ticket: LaunchTicket,
        pid: Option<u32>,
        now: Instant,
    ) -> io::Result<()> {
        if now < self.last {
            return Err(invalid("Startup clock moved backwards"));
        }
        let timeout = self.timeout;
        let p = self.current(ticket)?;
        if p.phase != StartupPhase::Launching || pid == Some(0) {
            return Err(invalid("Unexpected startup spawn completion"));
        }
        p.phase = if pid.is_some() {
            StartupPhase::Starting
        } else {
            StartupPhase::Failed
        };
        p.pid = pid;
        p.deadline = pid.map(|_| now + timeout);
        self.last = now;
        Ok(())
    }

    fn current(&mut self, ticket: LaunchTicket) -> io::Result<&mut Progress> {
        let p = self
            .progress
            .get_mut(ticket.index)
            .ok_or_else(|| invalid("Unknown startup ticket"))?;
        if ticket.generation != p.generation {
            return Err(invalid("Stale startup generation"));
        }
        Ok(p)
    }

    fn expire(&mut self, now: Instant) -> io::Result<Vec<usize>> {
        if now < self.last {
            return Err(invalid("Startup clock moved backwards"));
        }
        self.last = now;
        let mut expired = Vec::new();
        for (index, p) in self.progress.iter_mut().enumerate() {
            if p.phase == StartupPhase::Starting
                && p.deadline.is_some_and(|deadline| now >= deadline)
            {
                p.phase = StartupPhase::TimedOut;
                p.deadline = None;
                expired.push(index);
            }
        }
        Ok(expired)
    }

    fn retry_waiting(&mut self, index: usize) {
        let p = &mut self.progress[index];
        p.phase = StartupPhase::RetryWaiting;
        p.deadline = None;
    }

    fn replacement(&mut self, index: usize) -> io::Result<LaunchTicket> {
        if self.progress[index].phase != StartupPhase::RetryWaiting {
            return Err(invalid("Client is not waiting for replacement"));
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("Restart generation exhausted"))?;
        let p = &mut self.progress[index];
        p.generation = self.generation;
        p.phase = StartupPhase::Launching;
        p.pid = None;
        p.deadline = None;
        Ok(LaunchTicket {
            generation: p.generation,
            index,
        })
    }

    pub fn registered(&mut self, ticket: LaunchTicket, pid: u32, now: Instant) -> io::Result<()> {
        if now < self.last {
            return Err(invalid("Startup clock moved backwards"));
        }
        self.last = now;
        let p = self.current(ticket)?;
        if p.phase != StartupPhase::Starting || p.pid != Some(pid) {
            return Err(invalid("Stale or mismatched startup registration"));
        }
        if p.deadline.is_some_and(|deadline| now >= deadline) {
            p.phase = StartupPhase::TimedOut;
            p.deadline = None;
            return Err(invalid("Startup registration arrived after its deadline"));
        }
        p.phase = StartupPhase::Registered;
        p.deadline = None;
        Ok(())
    }

    pub fn exited(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        let p = self.current(ticket)?;
        if p.pid != Some(pid)
            || !matches!(
                p.phase,
                StartupPhase::Starting | StartupPhase::Registered | StartupPhase::TimedOut
            )
        {
            return Err(invalid("Stale startup child exit"));
        }
        p.phase = StartupPhase::Exited;
        p.deadline = None;
        Ok(())
    }

    pub fn take_complete(&mut self) -> bool {
        if self.completed && !self.completion_taken {
            self.completion_taken = true;
            true
        } else {
            false
        }
    }

    pub fn phase(&self, index: usize) -> Option<StartupPhase> {
        self.progress.get(index).map(|p| p.phase)
    }

    pub fn value(&self) -> Value {
        json!({"generation":self.generation,"complete":self.completed,"plan":self.plan.value(),"progress":self.progress.iter().map(|p|json!({"phase":format!("{:?}",p.phase),"pid":p.pid,"generation":p.generation})).collect::<Vec<_>>()})
    }
}

struct StartupChild {
    ticket: LaunchTicket,
    child: Child,
    reaped: bool,
}

impl Drop for StartupChild {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub struct StartupExecutor {
    scheduler: StartupScheduler,
    children: Vec<Option<StartupChild>>,
    policies: Vec<RestartPolicy>,
    retries: Vec<Option<Instant>>,
    environment: SessionEnvironment,
    display: String,
    errors: Vec<String>,
}

impl StartupExecutor {
    pub fn new(
        plan: StartupPlan,
        generation: u64,
        timeout: Duration,
        environment: SessionEnvironment,
        display: String,
        now: Instant,
    ) -> io::Result<Self> {
        X11Display::parse(&display).map_err(other)?;
        if environment.get("DISPLAY").and_then(|value| value.to_str()) != Some(display.as_str()) {
            return Err(invalid(
                "Startup display differs from the selected environment",
            ));
        }
        let scheduler = StartupScheduler::new(plan, generation, timeout, now)?;
        let policies = scheduler
            .plan
            .clients
            .iter()
            .map(|client| {
                RestartStyle::parse(client.restart_hint).map(|style| RestartPolicy::new(style, now))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let children = (0..policies.len()).map(|_| None).collect();
        let retries = vec![None; policies.len()];
        Ok(Self {
            scheduler,
            children,
            policies,
            retries,
            environment,
            display,
            errors: vec![],
        })
    }

    fn error(&mut self, message: String) {
        if self.errors.len() == MAX_STARTUP_CLIENTS {
            self.errors.remove(0);
        }
        self.errors.push(message);
    }

    fn failed(
        &mut self,
        index: usize,
        replacement_spawn_failed: bool,
        now: Instant,
    ) -> io::Result<()> {
        if let RestartDecision::RetryAt(deadline) =
            self.policies[index].failed(now, replacement_spawn_failed)?
        {
            // A timed-out owned process is reaped before replacement; no overlapping generation.
            if let Some(child) = &mut self.children[index] {
                if !child.reaped {
                    child.child.kill()?;
                    child.child.wait()?;
                    child.reaped = true;
                }
            }
            self.retries[index] = Some(deadline);
            self.scheduler.retry_waiting(index);
        }
        Ok(())
    }

    fn spawn(&mut self, ticket: LaunchTicket, replacement: bool, now: Instant) -> io::Result<()> {
        let client = &self.scheduler.plan.clients[ticket.index];
        let result = (|| -> io::Result<Child> {
            let executable =
                resolve_program(&client.command[0], &self.environment).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "Startup executable unavailable")
                })?;
            if std::fs::canonicalize(&executable)?
                == std::fs::canonicalize(std::env::current_exe()?)?
                && client.command.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "--start-session" | "--session-manager" | "--session"
                    )
                })
            {
                return Err(invalid("Recursive or combined session child refused"));
            }
            let mut command = Command::new(executable);
            self.environment.apply(&mut command);
            command.args(&client.command[1..]);
            if client.per_screen {
                let base = self
                    .display
                    .rsplit_once('.')
                    .filter(|(_, suffix)| {
                        suffix.bytes().all(|c| c.is_ascii_digit())
                            && self.display.rfind('.').unwrap() > self.display.rfind(':').unwrap()
                    })
                    .map(|(base, _)| base)
                    .unwrap_or(&self.display);
                command.env("DISPLAY", format!("{base}.{}", client.screen));
            }
            if let Some(directory) = &client.directory {
                command.current_dir(directory);
            }
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        })();
        match result {
            Ok(child) => {
                self.scheduler.spawned(ticket, Some(child.id()), now)?;
                self.children[ticket.index] = Some(StartupChild {
                    ticket,
                    child,
                    reaped: false,
                });
            }
            Err(error) => {
                self.error(format!("{}: {error}", client.id));
                self.scheduler.spawned(ticket, None, now)?;
                self.failed(ticket.index, replacement, now)?;
            }
        }
        Ok(())
    }

    pub fn poll(&mut self, now: Instant) -> io::Result<bool> {
        if now < self.scheduler.last {
            return Err(invalid("Startup clock moved backwards"));
        }
        for index in 0..self.children.len() {
            let exited = if let Some(child) = &mut self.children[index] {
                if !child.reaped && child.child.try_wait()?.is_some() {
                    child.reaped = true;
                    Some((child.ticket, child.child.id()))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((ticket, pid)) = exited {
                self.scheduler.exited(ticket, pid)?;
                self.failed(index, false, now)?;
            }
        }
        for index in self.scheduler.expire(now)? {
            self.failed(index, false, now)?;
        }
        for index in 0..self.retries.len() {
            if self.retries[index].is_some_and(|deadline| now >= deadline) {
                self.retries[index] = None;
                let ticket = self.scheduler.replacement(index)?;
                self.spawn(ticket, true, now)?;
            }
        }
        loop {
            let tickets = self.scheduler.advance(now)?;
            if tickets.is_empty() {
                break;
            }
            for ticket in tickets {
                self.spawn(ticket, false, now)?;
            }
        }
        Ok(self.scheduler.take_complete())
    }

    /// Snapshot the plan generation and owned process candidates. The registry separately binds
    /// kernel identities, and registration still passes identify/registered before releasing a gate.
    pub(super) fn registration_slots(
        &self,
    ) -> Vec<(StartupClient, LaunchTicket, Option<u32>, String)> {
        self.scheduler
            .plan
            .clients
            .iter()
            .enumerate()
            .map(|(index, client)| {
                let progress = &self.scheduler.progress[index];
                let pid = self.children[index]
                    .as_ref()
                    .filter(|child| {
                        !child.reaped
                            && child.ticket.generation == progress.generation
                            && matches!(
                                progress.phase,
                                StartupPhase::Starting | StartupPhase::Registered
                            )
                    })
                    .map(|child| child.child.id());
                (
                    client.clone(),
                    LaunchTicket {
                        generation: progress.generation,
                        index,
                    },
                    pid,
                    self.scheduler.plan.source.clone(),
                )
            })
            .collect()
    }

    fn identify(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<bool> {
        let child = self
            .children
            .get_mut(ticket.index)
            .and_then(Option::as_mut)
            .filter(|child| child.ticket == ticket && child.child.id() == pid)
            .ok_or_else(|| invalid("Event does not identify the current owned generation"))?;
        if child.reaped {
            return Ok(false);
        }
        if child.child.try_wait()?.is_some() {
            child.reaped = true;
            self.scheduler.exited(ticket, pid)?;
            self.failed(ticket.index, false, Instant::now())?;
            return Ok(false);
        }
        Ok(true)
    }

    pub fn registered(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        if !self.identify(ticket, pid)? {
            return Err(invalid("Startup child already exited"));
        }
        let now = Instant::now();
        if let Err(error) = self.scheduler.registered(ticket, pid, now) {
            if self.scheduler.phase(ticket.index) == Some(StartupPhase::TimedOut) {
                self.failed(ticket.index, false, now)?;
            }
            return Err(error);
        }
        self.policies[ticket.index].registered(now)
    }

    /// Only the current owned generation may revise its future launch. Validate all launch
    /// fields first; absent RestartCommand suppresses restart without executing stale argv.
    pub(super) fn update_properties(
        &mut self,
        ticket: LaunchTicket,
        pid: u32,
        properties: &super::SmProperties,
    ) -> io::Result<()> {
        let mut client = self
            .scheduler
            .plan
            .clients
            .get(ticket.index)
            .cloned()
            .ok_or_else(|| invalid("Unknown startup slot"))?;
        let command = match properties.get("RestartCommand") {
            Some(super::SmValue::Strings(argv)) => {
                validate_command(argv)?;
                Some(argv.clone())
            }
            None => None,
            _ => return Err(invalid("Invalid restart command property")),
        };
        client.directory = match properties.get("CurrentDirectory") {
            Some(super::SmValue::String(value)) if Path::new(value).is_absolute() => {
                Some(value.into())
            }
            None => None,
            _ => return Err(invalid("Restart directory must be absolute")),
        };
        client.priority = properties.priority();
        client.restart_hint = properties.restart_style();
        let style = if command.is_some() {
            RestartStyle::parse(client.restart_hint)?
        } else {
            RestartStyle::Never
        };
        if let Some(command) = command {
            client.command = command;
        }
        if !self.identify(ticket, pid)?
            || self.scheduler.phase(ticket.index) != Some(StartupPhase::Registered)
        {
            return Err(invalid(
                "Properties do not identify a registered owned generation",
            ));
        }
        self.policies[ticket.index].update(style);
        self.scheduler.plan.clients[ticket.index] = client;
        Ok(())
    }

    pub fn update_restart_hint(
        &mut self,
        ticket: LaunchTicket,
        pid: u32,
        style: RestartStyle,
    ) -> io::Result<()> {
        if !self.identify(ticket, pid)? {
            return Err(invalid("Restart property sender is no longer running"));
        }
        if !matches!(
            self.scheduler.phase(ticket.index),
            Some(StartupPhase::Starting | StartupPhase::Registered)
        ) {
            return Err(invalid("Restart property client is no longer admitted"));
        }
        self.policies[ticket.index].update(style);
        self.scheduler.plan.clients[ticket.index].restart_hint = style as u8;
        Ok(())
    }

    pub(super) fn suppress_restart(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        if !self.identify(ticket, pid)? {
            return Err(invalid("Owned client generation changed"));
        }
        self.policies[ticket.index].terminate();
        self.retries[ticket.index] = None;
        Ok(())
    }

    pub fn terminate(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        self.scheduler.current(ticket)?;
        let child = self
            .children
            .get_mut(ticket.index)
            .and_then(Option::as_mut)
            .filter(|child| child.ticket == ticket && child.child.id() == pid)
            .ok_or_else(|| invalid("Termination does not identify owned generation"))?;
        self.policies[ticket.index].terminate();
        self.retries[ticket.index] = None;
        if !child.reaped {
            child.child.kill()?;
            child.child.wait()?;
            child.reaped = true;
        }
        let progress = &mut self.scheduler.progress[ticket.index];
        progress.phase = StartupPhase::Exited;
        progress.deadline = None;
        Ok(())
    }

    pub(super) fn applications_alive(&self) -> bool {
        let host = std::env::current_exe().ok();
        self.children.iter().zip(&self.scheduler.plan.clients).any(|(child, client)| {
            child.as_ref().is_some_and(|c| !c.reaped)
                && !(client.command.get(1).is_some_and(|role| native_roles().contains(&role.as_str()))
                    && host.as_ref().is_some_and(|exe| same_program(Path::new(&client.command[0]), exe)))
        })
    }

    pub fn owned_alive(&self) -> bool {
        self.children.iter().flatten().any(|child| !child.reaped)
    }

    pub fn finish_shutdown(&mut self) -> io::Result<()> {
        self.quiesce(true);
        for index in 0..self.children.len() {
            if let Some(child) = &mut self.children[index] {
                if !child.reaped {
                    if child.child.try_wait()?.is_none() {
                        child.child.kill()?;
                        child.child.wait()?;
                    }
                    child.reaped = true;
                }
            }
            self.policies[index].terminate();
            self.retries[index] = None;
            self.scheduler.progress[index].phase = StartupPhase::Exited;
            self.scheduler.progress[index].deadline = None;
        }
        Ok(())
    }

    pub fn quiesce(&mut self, quiescing: bool) {
        for index in 0..self.policies.len() {
            self.policies[index].quiesce(quiescing);
            if quiescing && self.retries[index].take().is_some() {
                self.scheduler.progress[index].phase = StartupPhase::Exited;
            }
        }
    }

    pub(super) fn inventory(&self) -> io::Result<AutostartInventory> {
        AutostartInventory::scan(
            &AutostartInventory::roots(&self.environment)?,
            &self.environment,
            &self.environment.desktops(),
            false,
            0,
        )
    }

    pub(super) fn has_children(&self) -> bool {
        self.children.iter().any(Option::is_some)
    }

    pub fn value(&self) -> Value {
        let retained = self
            .policies
            .iter()
            .enumerate()
            .filter(|(index, policy)| {
                policy.save_eligible(
                    self.children[*index]
                        .as_ref()
                        .is_some_and(|child| !child.reaped),
                )
            })
            .map(|(index, _)| self.scheduler.plan.clients[index].id.clone())
            .collect::<Vec<_>>();
        json!({"scheduler":self.scheduler.value(),"errors":self.errors,"restart":self.policies.iter().map(RestartPolicy::value).collect::<Vec<_>>(),"save_eligible_clients":retained})
    }
}

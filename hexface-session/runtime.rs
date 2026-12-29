//! Module: hexface.session_manager.runtime
//! Purpose: Plan session environments and supervise explicitly owned bootstrap processes.
//! Created: 2026-12-08
//! Architecture: Rust std owns process handles and literal argv; installed D-Bus transport
//! publishes activation values. Standard dbus-run-session owns a bus only when one is absent.
use super::*;
use crate::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};
use std::ffi::{OsStr, OsString};
use std::process::{Child, Command, ExitStatus, Stdio};

/// What a login calls itself. Confined programs cannot read the settings of the desktop. Their own
/// defaults know this second name, and without it give a title bar only the button that closes.
pub(crate) const LOGIN_DESKTOPS: &str = "Hexface:ubuntu";
const MAX_CHILDREN: usize = 16;
const MAX_ARGUMENTS: usize = 64;
const MAX_ARGUMENT_BYTES: usize = 8192;
const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(2);
const WAIT_STEP: Duration = Duration::from_millis(20);
const ACTIVATION_KEYS: &[&str] = &[
    "SESSION_MANAGER",
    "ICEAUTHORITY",
    "DISPLAY",
    "XAUTHORITY",
    "XAUTHLOCALHOSTNAME",
    "PATH",
    "DESKTOP_SESSION",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_MENU_PREFIX",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "XDG_SEAT",
    "XDG_SEAT_PATH",
    "XDG_SESSION_CLASS",
    "XDG_SESSION_ID",
    "XDG_SESSION_PATH",
    "DBUS_SESSION_BUS_ADDRESS",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChildSpec {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub required: bool,
}

impl ChildSpec {
    pub fn value(&self) -> Value {
        json!({"program":self.program,"arguments":self.arguments,"required":self.required})
    }
}

pub(super) fn parse_children(value: &Value) -> io::Result<Vec<ChildSpec>> {
    let array = value
        .as_array()
        .ok_or_else(|| invalid("Children must be an array"))?;
    if array.len() > MAX_CHILDREN {
        return Err(invalid("Too many supervised children"));
    }
    let mut children = Vec::new();
    for item in array {
        fields(item, &["program", "arguments", "required"])?;
        let arguments = item["arguments"]
            .as_array()
            .ok_or_else(|| invalid("Child arguments must be an array"))?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid("Child argument is not text"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        children.push(ChildSpec {
            program: item["program"]
                .as_str()
                .ok_or_else(|| invalid("Missing child program"))?
                .into(),
            arguments,
            required: item["required"]
                .as_bool()
                .ok_or_else(|| invalid("Child required flag must be boolean"))?,
        });
    }
    validate_children(&children)?;
    Ok(children)
}

pub(super) fn validate_children(children: &[ChildSpec]) -> io::Result<()> {
    if children.len() > MAX_CHILDREN {
        return Err(invalid("Too many supervised children"));
    }
    for child in children {
        let program = child
            .program
            .to_str()
            .ok_or_else(|| invalid("Invalid child program encoding"))?;
        if !child.program.is_absolute()
            || program.contains('\0')
            || child.arguments.len() > MAX_ARGUMENTS
            || child.arguments.iter().any(|s| s.contains('\0'))
            || program.len() + child.arguments.iter().map(String::len).sum::<usize>()
                > MAX_ARGUMENT_BYTES
        {
            return Err(invalid("Invalid or excessive supervised child command"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct SessionEnvironment {
    values: BTreeMap<OsString, OsString>,
}

impl SessionEnvironment {
    pub fn capture(display: &str) -> io::Result<Self> {
        Self::new(std::env::vars_os().collect(), display)
    }

    pub fn capture_current(display: Option<&str>) -> io::Result<Self> {
        match display {
            Some(display) => Self::capture(display),
            None => Self::new_wayland(std::env::vars_os().collect()),
        }
    }

    fn new_wayland(mut values: BTreeMap<OsString, OsString>) -> io::Result<Self> {
        for (key, value) in [
            ("DESKTOP_SESSION", "Hexface"),
            ("XDG_CURRENT_DESKTOP", "Hexface:XFCE"),
            ("XDG_SESSION_DESKTOP", "Hexface"),
            ("XDG_SESSION_TYPE", "wayland"),
        ] {
            values.insert(key.into(), value.into());
        }
        values
            .entry("XDG_MENU_PREFIX".into())
            .or_insert_with(|| "xfce-".into());
        for (key, suffix) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            let value = values
                .get(OsStr::new(key))
                .filter(|v| !v.is_empty())
                .cloned();
            let path = match value {
                Some(path) => PathBuf::from(path),
                None => PathBuf::from(
                    values
                        .get(OsStr::new("HOME"))
                        .ok_or_else(|| invalid("Missing HOME for XDG defaults"))?,
                )
                .join(suffix),
            };
            if !path.is_absolute() {
                return Err(invalid("Session XDG directories must be absolute"));
            }
            values.insert(key.into(), path.into_os_string());
        }
        let result = Self { values };
        result.activation_values()?;
        Ok(result)
    }

    pub fn capture_for_config(display: &str, configuration: &Path) -> io::Result<Self> {
        let mut values: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        if !values.contains_key(OsStr::new("HOME")) {
            let absolute = if configuration.is_absolute() {
                configuration.to_owned()
            } else {
                std::env::current_dir()?.join(configuration)
            };
            let root = absolute
                .parent()
                .ok_or_else(|| invalid("Missing explicit configuration directory"))?;
            for (key, suffix) in [
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_CACHE_HOME", "cache"),
                ("XDG_STATE_HOME", "state"),
            ] {
                values
                    .entry(key.into())
                    .or_insert_with(|| root.join(suffix).into_os_string());
            }
        }
        Self::new(values, display)
    }

    pub fn new(mut values: BTreeMap<OsString, OsString>, display: &str) -> io::Result<Self> {
        X11Display::parse(display).map_err(other)?;
        values.insert("DISPLAY".into(), display.into());
        for (key, value) in [
            ("DESKTOP_SESSION", "Hexface"),
            ("XDG_CURRENT_DESKTOP", "Hexface:XFCE"),
            ("XDG_SESSION_DESKTOP", "Hexface"),
            ("XDG_SESSION_TYPE", "x11"),
        ] {
            values.insert(key.into(), value.into());
        }
        values
            .entry("XDG_MENU_PREFIX".into())
            .or_insert_with(|| "xfce-".into());
        for (key, suffix) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            let value = values
                .get(OsStr::new(key))
                .filter(|v| !v.is_empty())
                .cloned();
            let path = match value {
                Some(path) => PathBuf::from(path),
                None => PathBuf::from(
                    values
                        .get(OsStr::new("HOME"))
                        .ok_or_else(|| invalid("Missing HOME for XDG defaults"))?,
                )
                .join(suffix),
            };
            if !path.is_absolute() {
                return Err(invalid("Session XDG directories must be absolute"));
            }
            values.insert(key.into(), path.into_os_string());
        }
        let result = Self { values };
        result.activation_values()?;
        Ok(result)
    }

    pub fn set(&mut self, name: &str, value: impl AsRef<OsStr>) -> io::Result<()> {
        if name.is_empty()
            || name.contains(['=', '\0'])
            || value.as_ref().as_encoded_bytes().contains(&0)
        {
            return Err(invalid("Invalid session environment entry"));
        }
        self.values.insert(name.into(), value.as_ref().to_owned());
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        self.values.remove(OsStr::new(name));
    }

    pub(crate) fn apply_installation(
        &mut self,
        install: &crate::desktop_installation::DesktopComponentInstallation,
    ) -> io::Result<()> {
        if install.is_packaged() {
            // Keep the real XDG homes for applications. Package-owned
            // launchers are already on the greeter's XDG search paths.
            self.set("XDG_CURRENT_DESKTOP", LOGIN_DESKTOPS)?;
        } else {
            self.set("XDG_CONFIG_HOME", install.config_root())?;
            self.set("XDG_DATA_HOME", install.data_root())?;
        }
        Ok(())
    }

    pub(super) fn desktops(&self) -> Vec<String> {
        self.get("XDG_CURRENT_DESKTOP")
            .and_then(OsStr::to_str)
            .unwrap_or("Hexface:XFCE")
            .split(':')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<&OsStr> {
        self.values.get(OsStr::new(name)).map(OsString::as_os_str)
    }

    pub fn apply(&self, command: &mut Command) {
        command.env_clear().envs(&self.values);
    }

    pub fn activation_values(&self) -> io::Result<BTreeMap<String, String>> {
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(path) = self.get(key) {
                if path.is_empty() || !Path::new(path).is_absolute() {
                    return Err(invalid("Invalid session XDG directory"));
                }
            }
        }
        let mut result = BTreeMap::new();
        let mut bytes = 0;
        for key in ACTIVATION_KEYS {
            if let Some(value) = self.values.get(OsStr::new(key)) {
                let value = value
                    .to_str()
                    .ok_or_else(|| invalid("Activation environment requires UTF-8"))?;
                bytes += key.len() + value.len();
                if value.contains('\0') || bytes > MAX_CONFIG_BYTES {
                    return Err(invalid("Activation environment budget"));
                }
                result.insert((*key).into(), value.into());
            }
        }
        Ok(result)
    }

    pub fn publish(&self, bus: &mut DesktopBusConnection) -> io::Result<Value> {
        self.publish_values(bus, self.activation_values()?)
    }

    pub fn publish_with_services(&self, bus: &mut DesktopBusConnection) -> io::Result<Value> {
        let mut values = self.activation_values()?;
        for key in ["SSH_AUTH_SOCK", "GNUPGHOME", "GNOME_KEYRING_CONTROL"] {
            if let Some(value) = self.get(key) {
                let value = value
                    .to_str()
                    .ok_or_else(|| invalid("Service environment encoding"))?;
                if value.len() > MAX_ENVIRONMENT_BYTES {
                    return Err(invalid("Service environment bound"));
                }
                values.insert(key.into(), value.into());
            }
        }
        self.publish_values(bus, values)
    }

    fn publish_values(
        &self,
        bus: &mut DesktopBusConnection,
        values: BTreeMap<String, String>,
    ) -> io::Result<Value> {
        let body = values
            .iter()
            .map(|(k, v)| {
                B::DictEntry(
                    Box::new(B::String(k.clone())),
                    Box::new(B::String(v.clone())),
                )
            })
            .collect();
        let reply = bus
            .call_timeout(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "UpdateActivationEnvironment",
                vec![B::Array {
                    element_signature: "{ss}".into(),
                    values: body,
                }],
                ENDPOINT_TIMEOUT,
            )
            .map_err(other)?;
        if reply.kind != BusMessageKind::MethodReturn || !reply.body.is_empty() {
            return Err(io::Error::other(
                "Session activation environment update failed",
            ));
        }
        let systemd = match bus.get_name_owner("org.freedesktop.systemd1") {
            Ok(owner) => {
                let entries = values
                    .iter()
                    .map(|(k, v)| B::String(format!("{k}={v}")))
                    .collect();
                let reply = bus
                    .call_timeout(
                        &owner,
                        "/org/freedesktop/systemd1",
                        "org.freedesktop.systemd1.Manager",
                        "SetEnvironment",
                        vec![B::Array {
                            element_signature: "s".into(),
                            values: entries,
                        }],
                        ENDPOINT_TIMEOUT,
                    )
                    .map_err(other)?;
                if bus
                    .get_name_owner("org.freedesktop.systemd1")
                    .map_err(other)?
                    != owner
                    || reply.kind != BusMessageKind::MethodReturn
                    || !reply.body.is_empty()
                {
                    return Err(io::Error::other("User activation manager update failed"));
                }
                "updated"
            }
            Err(ref err)
                if err
                    .dbus_remote_error()
                    .is_some_and(|message| {
                        message.error_name.as_deref()
                            == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                    }) =>
            {
                "not-running"
            }
            Err(e) => return Err(other(e)),
        };
        Ok(
            json!({"session_bus":"updated","user_manager":systemd,"keys":values.keys().collect::<Vec<_>>() }),
        )
    }
}

struct OwnedChild {
    child: Child,
    required: bool,
    program: PathBuf,
    exit: Option<ExitStatus>,
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.exit.is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub struct SessionSupervisor {
    children: Vec<OwnedChild>,
}
impl Drop for SessionSupervisor {
    fn drop(&mut self) {
        if !self.children.is_empty() {
            let _ = self.finish_shutdown();
        }
    }
}
impl SessionSupervisor {
    pub fn start(specs: &[ChildSpec], environment: &SessionEnvironment) -> io::Result<Self> {
        validate_children(specs)?;
        let mut supervisor = Self {
            children: Vec::new(),
        };
        let current = std::env::current_exe()?;
        for spec in specs {
            if std::fs::canonicalize(&spec.program).ok() == std::fs::canonicalize(&current).ok()
                && spec
                    .arguments
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "--session-manager" | "--start-session"))
            {
                return Err(invalid("Recursive session-manager child refused"));
            }
            let mut command = Command::new(&spec.program);
            environment.apply(&mut command);
            command
                .args(&spec.arguments)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = command.spawn()?;
            supervisor.children.push(OwnedChild {
                child,
                required: spec.required,
                program: spec.program.clone(),
                exit: None,
            });
        }
        Ok(supervisor)
    }
    pub fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        for child in &mut self.children {
            if child.exit.is_none() {
                child.exit = child.child.try_wait()?;
            }
            if child.required && child.exit.is_some() {
                return Ok(child.exit);
            }
        }
        Ok(None)
    }
    pub fn owned_alive(&self) -> bool {
        self.children.iter().any(|child| child.exit.is_none())
    }

    pub fn finish_shutdown(&mut self) -> io::Result<()> {
        // Give the shell time to stop its panel, notification service and
        // desktop before reaping the supervisor. Share one bounded deadline.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        for child in &mut self.children {
            if child.exit.is_none() {
                child.exit = child.child.try_wait()?;
                if child.exit.is_none() {
                    let _ = crate::hex_desktop::signals::terminate(child.child.id());
                }
            }
        }
        while self.owned_alive() && std::time::Instant::now() < deadline {
            for child in &mut self.children {
                if child.exit.is_none() {
                    child.exit = child.child.try_wait()?;
                }
            }
            if self.owned_alive() {
                std::thread::sleep(WAIT_STEP);
            }
        }
        for child in &mut self.children {
            if child.exit.is_none() {
                child.exit = child.child.try_wait()?;
                if child.exit.is_none() {
                    child.child.kill()?;
                    child.exit = Some(child.child.wait()?);
                }
            }
        }
        self.children.clear();
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!(self.children.iter().map(|c|json!({"pid":c.child.id(),"program":c.program,"required":c.required,"exit":c.exit.and_then(|s|s.code())})).collect::<Vec<_>>())
    }
}

#[derive(Debug)]
pub struct SessionExit(pub i32);
impl std::fmt::Display for SessionExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session child exited with status {}", self.0)
    }
}
impl std::error::Error for SessionExit {}

pub(super) fn status_result(status: ExitStatus) -> Result<(), Box<dyn std::error::Error>> {
    if status.success() {
        Ok(())
    } else {
        Err(Box::new(SessionExit(status.code().unwrap_or(1))))
    }
}

pub fn start_native_session(
    executable: &Path,
    shared_config: &Path,
    display: &str,
    environment: &SessionEnvironment,
) -> Result<(), Box<dyn std::error::Error>> {
    start_native_session_for(executable, shared_config, display, environment, None)
}

pub fn start_native_session_for(
    executable: &Path,
    shared_config: &Path,
    display: &str,
    environment: &SessionEnvironment,
    duration: Option<u64>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut command = Command::new(executable);
    if let Some(n) = duration {
        command.arg("--duration").arg(n.to_string());
    }
    if let Some(prefix) = executable.parent().and_then(Path::parent) {
        if let Some(managed) = ManagedSessionInstallation::from_prefix(prefix)? {
            if managed.desktop().executable() != executable
                || managed.desktop().preferences_path() != shared_config
            {
                return Err(invalid("Native starter differs from admitted installation").into());
            }
            command.arg("--managed-prefix").arg(prefix);
        }
    }

    environment.apply(&mut command);
    let child = command
        .args(["--session-manager", "--config"])
        .arg(shared_config)
        .args(["--display", display])
        .spawn()?;
    let mut owned = OwnedChild {
        child,
        required: true,
        program: executable.into(),
        exit: None,
    };
    let status = loop {
        if let Some(status) = owned.child.try_wait()? {
            owned.exit = Some(status);
            break status;
        }
        std::thread::sleep(WAIT_STEP);
    };
    status_result(status)
}

pub(super) fn bootstrap_bus(
    arguments: &[String],
    environment: &SessionEnvironment,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut command = Command::new("/usr/bin/dbus-run-session");
    environment.apply(&mut command);
    let child = command
        .arg("--")
        .arg(std::env::current_exe()?)
        .args(arguments)
        .spawn()?;
    let mut owned = OwnedChild {
        child,
        required: true,
        program: "/usr/bin/dbus-run-session".into(),
        exit: None,
    };
    let status = loop {
        if let Some(status) = owned.child.try_wait()? {
            owned.exit = Some(status);
            break status;
        }
        std::thread::sleep(WAIT_STEP);
    };
    status_result(status)
}

/// Foreground helper ownership is exclusively a retained Rust Child handle. Output is bounded
/// private-file data; no parsed PID ever becomes a signal or cleanup authority.
pub(super) struct HelperProcess {
    child: std::process::Child,
    output: std::fs::File,
    error: std::fs::File,
    _scratch: crate::platform_command::Scratch,
    reaped: bool,
}

pub(super) const HELPER_TIMEOUT: Duration = Duration::from_secs(2);
const HELPER_OUTPUT_BYTES: u64 = 64 * 1024;
const HELPER_STOP_GRACE: Duration = Duration::from_millis(250);

impl HelperProcess {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let scratch = crate::platform_command::Scratch::new()?;
        let file = |name: &str| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(scratch.0.join(name))
        };
        let output = file("stdout")?;
        let error = file("stderr")?;
        let child = command
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(error.try_clone()?)
            .spawn()?;
        Ok(Self {
            child,
            output,
            error,
            _scratch: scratch,
            reaped: false,
        })
    }

    pub(super) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(super) fn running(&mut self) -> io::Result<bool> {
        if self.reaped {
            return Ok(false);
        }
        if self.child.try_wait()?.is_some() {
            self.reaped = true;
            return Ok(false);
        }
        self.check_output()?;
        Ok(true)
    }

    fn check_output(&self) -> io::Result<()> {
        if self.output.metadata()?.len() > HELPER_OUTPUT_BYTES
            || self.error.metadata()?.len() > HELPER_OUTPUT_BYTES
        {
            return Err(invalid("Startup helper output budget"));
        }
        Ok(())
    }

    pub(super) fn output(&mut self) -> io::Result<String> {
        use std::io::{Seek, SeekFrom};
        self.check_output()?;
        self.output.seek(SeekFrom::Start(0))?;
        let mut value = String::new();
        self.output
            .by_ref()
            .take(HELPER_OUTPUT_BYTES + 1)
            .read_to_string(&mut value)?;
        if value.len() as u64 > HELPER_OUTPUT_BYTES {
            return Err(invalid("Startup helper output budget"));
        }
        Ok(value)
    }

    pub(super) fn stop(&mut self) {
        if self.reaped {
            return;
        }
        match self.child.try_wait() {
            Ok(None) => (),
            Ok(Some(_)) | Err(_) => {
                self.reaped = true;
                return;
            }
        }
        // The unreaped child reserves its PID; only this directly spawned process is signalled.
        let _ = Command::new("/usr/bin/kill")
            .args(["-TERM", "--", &self.child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let end = std::time::Instant::now() + HELPER_STOP_GRACE;
        while std::time::Instant::now() < end {
            if self.child.try_wait().ok().flatten().is_some() {
                self.reaped = true;
                return;
            }
            std::thread::sleep(WAIT_STEP);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }

    pub(super) fn owns_pid(&mut self, mut pid: u32) -> io::Result<bool> {
        if !self.running()? {
            return Ok(false);
        }
        const MAX_PARENT_DEPTH: usize = 32;
        for _ in 0..MAX_PARENT_DEPTH {
            if pid == self.id() {
                return self.running();
            }
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
            let fields = stat
                .rsplit_once(") ")
                .ok_or_else(|| invalid("Malformed helper process ancestry"))?
                .1
                .split_whitespace()
                .collect::<Vec<_>>();
            pid = fields
                .get(1)
                .ok_or_else(|| invalid("Missing helper parent"))?
                .parse()
                .map_err(other)?;
            if pid <= 1 {
                return Ok(false);
            }
        }
        Ok(false)
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn helper_probe(command: &mut Command) -> io::Result<(bool, String)> {
    let mut process = HelperProcess::spawn(command)?;
    let end = std::time::Instant::now() + HELPER_TIMEOUT;
    loop {
        if let Some(status) = process.child.try_wait()? {
            process.reaped = true;
            let mut output = process.output()?;
            use std::io::{Seek, SeekFrom};
            process.error.seek(SeekFrom::Start(0))?;
            process
                .error
                .by_ref()
                .take(HELPER_OUTPUT_BYTES + 1)
                .read_to_string(&mut output)?;
            if output.len() as u64 > HELPER_OUTPUT_BYTES {
                return Err(invalid("Helper capability output budget"));
            }
            return Ok((status.success(), output));
        }
        process.check_output()?;
        if std::time::Instant::now() >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Startup helper deadline",
            ));
        }
        std::thread::sleep(WAIT_STEP);
    }
}

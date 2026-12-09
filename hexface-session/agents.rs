//! Module: hexface.session_manager.agents
//! Purpose: Reuse compatible external agents or start explicitly selected foreground agents.
//! Created: 2026-12-08
//! Architecture: Typed settings and bounded socket probes produce a child environment. Only
//! retained direct Child handles authorize cleanup; historical helper output is never evaluated.
//! Reference: xfce4-session 4.20.4 startup/compat adapters, Benedikt Meurer (GPL-2.0-or-later).
use super::runtime::{HELPER_TIMEOUT, HelperProcess, helper_probe};
use super::startup::resolve_program;
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::Instant;

const SOCKET_TIMEOUT: Duration = Duration::from_millis(100);
const READY_STEP: Duration = Duration::from_millis(20);
const MAX_AGENT_FRAME: usize = 64 * 1024;
const MAX_IDENTITIES: u32 = 1024;
const AGENT_REQUEST_IDENTITIES: u8 = 11;
const AGENT_IDENTITIES_ANSWER: u8 = 12;
const AGENT_FAILURE: u8 = 5;
const MAX_AGENT_OUTPUT: usize = 16 * 1024;
const MAX_ASSUAN_LINES: usize = 16;
const MAX_ASSUAN_LINE: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SshAgentKind {
    OpenSsh,
    Gpg,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentOptions {
    pub ssh: bool,
    pub gpg: bool,
    pub ssh_kind: SshAgentKind,
}

impl AgentOptions {
    pub fn from_values(values: &BTreeMap<String, XfconfValue>) -> io::Result<Self> {
        let flag = |name: &str| match values.get(name) {
            None => Ok(true),
            Some(XfconfValue::Bool(value)) => Ok(*value),
            _ => Err(invalid("Agent option requires boolean")),
        };
        let ssh_kind = match values.get("/startup/ssh-agent/type") {
            None => SshAgentKind::OpenSsh,
            Some(XfconfValue::String(value)) if value == "ssh-agent" => SshAgentKind::OpenSsh,
            Some(XfconfValue::String(value)) if value == "gpg-agent" => SshAgentKind::Gpg,
            _ => return Err(invalid("Unsupported SSH agent selection")),
        };
        Ok(Self {
            ssh: flag("/startup/ssh-agent/enabled")?,
            gpg: flag("/startup/gpg-agent/enabled")?,
            ssh_kind,
        })
    }
}

/// Parse allowlisted literal assignments, including the historical KEY=value; export KEY form.
/// Reported PIDs are validated data only, never cleanup targets. No shell expressions are accepted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentEnvironment {
    pub values: BTreeMap<String, String>,
}

impl AgentEnvironment {
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > MAX_AGENT_OUTPUT || text.contains('\0') {
            return Err(invalid("Agent environment budget or NUL"));
        }
        let mut values = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let (key, rest) = line
                .split_once('=')
                .ok_or_else(|| invalid("Malformed agent assignment"))?;
            if !matches!(
                key,
                "SSH_AUTH_SOCK"
                    | "SSH_AGENT_PID"
                    | "GPG_AGENT_INFO"
                    | "GNOME_KEYRING_CONTROL"
                    | "GNOME_KEYRING_PID"
            ) {
                return Err(invalid("Unrecognized agent environment key"));
            }
            let suffix = format!("; export {key};");
            let raw = rest.strip_suffix(&suffix).unwrap_or(rest).trim();
            let value = if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
                &raw[1..raw.len() - 1]
            } else if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
                &raw[1..raw.len() - 1]
            } else {
                raw
            };
            if value.is_empty()
                || value.chars().any(char::is_control)
                || value.contains(['$', '`', ';', '\'', '"', '\\'])
                || values.contains_key(key)
            {
                return Err(invalid("Nonliteral or duplicate agent value"));
            }
            match key {
                "SSH_AGENT_PID" | "GNOME_KEYRING_PID" => {
                    parse_pid(value)?;
                }
                "GPG_AGENT_INFO" => {
                    legacy_info(value)?;
                }
                _ => {
                    if !Path::new(value).is_absolute() {
                        return Err(invalid("Agent path must be absolute"));
                    }
                }
            }
            values.insert(key.into(), value.into());
        }
        Ok(Self { values })
    }
}

fn parse_pid(value: &str) -> io::Result<u32> {
    value
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 1 && value.bytes().all(|c| c.is_ascii_digit()))
        .ok_or_else(|| invalid("Invalid agent PID data"))
}

fn legacy_info(value: &str) -> io::Result<(PathBuf, u32)> {
    let mut fields = value.rsplitn(3, ':');
    let version = fields.next();
    let pid = fields
        .next()
        .ok_or_else(|| invalid("Missing historical agent PID"))?;
    let path = PathBuf::from(
        fields
            .next()
            .ok_or_else(|| invalid("Missing historical agent socket"))?,
    );
    if version != Some("1") || !path.is_absolute() {
        return Err(invalid("Invalid historical GPG agent info"));
    }
    Ok((path, parse_pid(pid)?))
}

fn connect(path: &Path) -> io::Result<UnixStream> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().len() > MAX_AGENT_OUTPUT {
        return Err(invalid("Invalid agent socket path"));
    }
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    Ok(stream)
}

pub fn probe_ssh_agent(path: &Path) -> io::Result<()> {
    let mut stream = connect(path)?;
    stream.write_all(&[0, 0, 0, 1, AGENT_REQUEST_IDENTITIES])?;
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_AGENT_FRAME {
        return Err(invalid("SSH agent response budget"));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    if bytes == [AGENT_FAILURE] {
        return Ok(());
    }
    if bytes.len() < 5 || bytes[0] != AGENT_IDENTITIES_ANSWER {
        return Err(invalid("Incompatible SSH agent response"));
    }
    let count = u32::from_be_bytes(bytes[1..5].try_into().unwrap());
    if count > MAX_IDENTITIES {
        return Err(invalid("SSH agent identity limit"));
    }
    let mut at = 5;
    for _ in 0..count {
        for _ in 0..2 {
            let size = bytes
                .get(at..at + 4)
                .ok_or_else(|| invalid("Truncated SSH identity"))?;
            let size = u32::from_be_bytes(size.try_into().unwrap()) as usize;
            at += 4;
            at = at
                .checked_add(size)
                .filter(|at| *at <= bytes.len())
                .ok_or_else(|| invalid("Truncated SSH identity payload"))?;
        }
    }
    if at != bytes.len() {
        return Err(invalid("Trailing SSH agent payload"));
    }
    Ok(())
}

pub fn probe_gpg_agent(path: &Path) -> io::Result<u32> {
    let mut reader = BufReader::new(connect(path)?);
    let line = |reader: &mut BufReader<UnixStream>| -> io::Result<String> {
        let mut bytes = vec![];
        Read::by_ref(reader)
            .take(MAX_ASSUAN_LINE as u64 + 1)
            .read_until(b'\n', &mut bytes)?;
        if bytes.len() > MAX_ASSUAN_LINE || !bytes.ends_with(b"\n") {
            return Err(invalid("Assuan response bound"));
        }
        String::from_utf8(bytes).map_err(other)
    };
    let mut greeting = false;
    for _ in 0..MAX_ASSUAN_LINES {
        let value = line(&mut reader)?;
        if value.starts_with("OK") {
            greeting = true;
            break;
        }
        if !value.starts_with('#') {
            return Err(invalid("Incompatible Assuan greeting"));
        }
    }
    if !greeting {
        return Err(invalid("Assuan greeting limit"));
    }
    reader.get_mut().write_all(b"GETINFO pid\n")?;
    let mut pid = None;
    for _ in 0..MAX_ASSUAN_LINES {
        let value = line(&mut reader)?;
        if value.starts_with("OK") {
            return pid.ok_or_else(|| invalid("Missing Assuan PID result"));
        }
        if let Some(value) = value.strip_prefix("D ") {
            if pid.is_some() {
                return Err(invalid("Duplicate Assuan PID result"));
            }
            pid = Some(parse_pid(value.trim_end())?);
        } else if !value.starts_with('#') && !value.starts_with("S ") {
            return Err(invalid("Invalid Assuan PID result"));
        }
    }
    Err(invalid("Assuan result line limit"))
}

pub fn decode_agent_path(output: &str) -> io::Result<PathBuf> {
    let value = output.trim_end_matches(['\n', '\r']);
    if value.is_empty() || value.len() > MAX_AGENT_OUTPUT || value.chars().any(char::is_control) {
        return Err(invalid("GPG socket discovery output"));
    }
    let mut bytes = Vec::new();
    let raw = value.as_bytes();
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'%' {
            let hex = raw
                .get(at + 1..at + 3)
                .ok_or_else(|| invalid("Truncated socket escape"))?;
            let hex = std::str::from_utf8(hex).map_err(other)?;
            bytes.push(u8::from_str_radix(hex, 16).map_err(other)?);
            at += 3;
        } else {
            bytes.push(raw[at]);
            at += 1;
        }
    }
    let value = String::from_utf8(bytes).map_err(other)?;
    let path = PathBuf::from(&value);
    if !path.is_absolute() || value.chars().any(char::is_control) {
        return Err(invalid("Invalid discovered socket path"));
    }
    Ok(path)
}

pub struct AgentServices {
    ssh: Option<HelperProcess>,
    gpg: Option<HelperProcess>,
    scratch: Option<crate::platform_command::Scratch>,
    status: BTreeMap<String, Value>,
    gpg_sockets: Vec<(PathBuf, u64, u64)>,
}

impl AgentServices {
    pub fn start(
        enabled: bool,
        values: &BTreeMap<String, XfconfValue>,
        environment: &mut SessionEnvironment,
    ) -> io::Result<Self> {
        let mut services = Self {
            ssh: None,
            gpg: None,
            scratch: None,
            status: BTreeMap::new(),
            gpg_sockets: Vec::new(),
        };
        if !enabled {
            services
                .status
                .insert("agents".into(), json!({"state":"disabled"}));
            return Ok(services);
        }
        let options = AgentOptions::from_values(values)?;
        if options.gpg {
            let before = environment.clone();
            match services.gpg(&options, environment) {
                Ok(state) => {
                    services.status.insert("gpg".into(), state);
                }
                Err(error) => {
                    services.gpg.take();
                    services.clean_sockets();
                    *environment = before;
                    services.status.insert(
                        "gpg".into(),
                        json!({"state":"unavailable","error":error.to_string()}),
                    );
                }
            }
        } else {
            services
                .status
                .insert("gpg".into(), json!({"state":"disabled"}));
        }
        if options.ssh {
            let before = environment.clone();
            match services.ssh(&options, environment) {
                Ok(state) => {
                    services.status.insert("ssh".into(), state);
                }
                Err(error) => {
                    services.ssh.take();
                    *environment = before;
                    services.status.insert(
                        "ssh".into(),
                        json!({"state":"unavailable","error":error.to_string()}),
                    );
                }
            }
        } else {
            services
                .status
                .insert("ssh".into(), json!({"state":"disabled"}));
        }
        Ok(services)
    }

    fn helper(
        environment: &SessionEnvironment,
        name: &str,
        args: &[&str],
    ) -> io::Result<(PathBuf, String)> {
        let path = resolve_program(name, environment)
            .ok_or_else(|| invalid(format!("Missing {name} helper")))?;
        let mut command = Command::new(&path);
        environment.apply(&mut command);
        command.args(args);
        let (_, output) = helper_probe(&mut command)?;
        Ok((path, output))
    }

    fn gpg(
        &mut self,
        options: &AgentOptions,
        environment: &mut SessionEnvironment,
    ) -> io::Result<Value> {
        if let Some(info) = environment.get("GPG_AGENT_INFO").and_then(|v| v.to_str()) {
            if let Ok((path, pid)) = legacy_info(info) {
                if probe_gpg_agent(&path).ok() == Some(pid) {
                    return Ok(
                        json!({"state":"borrowed","protocol":"legacy-assuan","reported_pid_is_cleanup_authority":false}),
                    );
                }
            }
        }
        environment.remove("GPG_AGENT_INFO");
        let home = environment
            .get("GNUPGHOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(environment.get("HOME").unwrap_or_default()).join(".gnupg")
            });
        if !home.is_absolute() || home.to_str().is_none() {
            return Err(invalid("GNUPGHOME must be absolute UTF-8"));
        }
        let gpgconf = resolve_program("gpgconf", environment)
            .ok_or_else(|| invalid("Missing modern GPG socket discovery helper"))?;
        let discover = |key: &str| -> io::Result<PathBuf> {
            let mut command = Command::new(&gpgconf);
            environment.apply(&mut command);
            command
                .arg("--homedir")
                .arg(&home)
                .args(["--list-dirs", key]);
            let (ok, out) = helper_probe(&mut command)?;
            if !ok {
                return Err(invalid("GPG socket discovery failed"));
            }
            decode_agent_path(&out)
        };
        let socket = discover("agent-socket")?;
        if probe_gpg_agent(&socket).is_ok() {
            return Ok(
                json!({"state":"borrowed","protocol":"standard-assuan","reported_pid_is_cleanup_authority":false}),
            );
        }
        if fs::symlink_metadata(&socket).is_ok() {
            return Err(invalid("Unverified existing GPG socket preserved"));
        }
        let (program, capabilities) = Self::helper(environment, "gpg-agent", &["--dump-options"])?;
        for option in ["--supervised", "--homedir", "--options"] {
            if !capabilities.lines().any(|line| line == option) {
                return Err(invalid("GPG foreground capability unavailable"));
            }
        }
        if options.ssh
            && options.ssh_kind == SshAgentKind::Gpg
            && !capabilities
                .lines()
                .any(|line| line == "--enable-ssh-support")
        {
            return Err(invalid("GPG SSH support unavailable"));
        }
        match fs::symlink_metadata(&home) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&home)?;
            }
            _ => return Err(invalid("Unverified GPG home preserved")),
        }
        let (activation, capabilities) =
            Self::helper(environment, "systemd-socket-activate", &["--help"])?;
        for option in ["--listen", "--fdname", "--now", "--setenv"] {
            if !capabilities.contains(option) {
                return Err(invalid("GPG supervised socket activation unavailable"));
            }
        }
        let mut prepare = Command::new(&gpgconf);
        environment.apply(&mut prepare);
        prepare
            .arg("--homedir")
            .arg(&home)
            .arg("--create-socketdir");
        let (ok, _) = helper_probe(&mut prepare)?;
        if !ok {
            return Err(invalid("GPG private socket directory unavailable"));
        }
        let mut sockets = vec![socket.clone()];
        let ssh = options.ssh && options.ssh_kind == SshAgentKind::Gpg;
        if ssh {
            let path = discover("agent-ssh-socket")?;
            if fs::symlink_metadata(&path).is_ok() {
                return Err(invalid("Unverified existing GPG SSH socket preserved"));
            }
            sockets.push(path);
        }
        let mut command = Command::new(activation);
        environment.apply(&mut command);
        for key in ["LISTEN_FDS", "LISTEN_PID", "LISTEN_FDNAMES"] {
            command.env_remove(key);
        }
        for path in &sockets {
            command.arg(format!(
                "--listen={}",
                path.to_str()
                    .ok_or_else(|| invalid("GPG socket encoding"))?
            ));
        }
        for key in [
            "HOME",
            "GNUPGHOME",
            "DISPLAY",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
            "PATH",
            "LANG",
            "LC_ALL",
            "TERM",
            "XDG_RUNTIME_DIR",
            "GPG_TTY",
        ] {
            if let Some(value) = environment.get(key) {
                let value = value
                    .to_str()
                    .ok_or_else(|| invalid("GPG service environment encoding"))?;
                command.arg(format!("--setenv={key}={value}"));
            }
        }
        command
            .arg(if ssh {
                "--fdname=std:ssh"
            } else {
                "--fdname=std"
            })
            .arg("--now")
            .arg(program)
            .args(["--options", "/dev/null", "--homedir"])
            .arg(&home)
            .arg("--supervised");
        if ssh {
            command.arg("--enable-ssh-support");
        }
        let mut child = HelperProcess::spawn(&mut command)?;
        let end = Instant::now() + HELPER_TIMEOUT;
        loop {
            if !child.running()? {
                return Err(invalid("GPG foreground helper exited before readiness"));
            }
            if probe_gpg_agent(&socket).ok() == Some(child.id()) {
                break;
            }
            if Instant::now() >= end {
                return Err(invalid("GPG foreground readiness deadline"));
            }
            std::thread::sleep(READY_STEP);
        }
        use std::os::unix::fs::MetadataExt;
        for path in sockets {
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_socket() {
                return Err(invalid("GPG supervised endpoint is not a socket"));
            }
            self.gpg_sockets
                .push((path, metadata.dev(), metadata.ino()));
        }
        let output = child.output()?;
        if !output.trim().is_empty() {
            let _ = AgentEnvironment::parse(&output)?;
        }
        environment.set("GNUPGHOME", &home)?;
        let pid = child.id();
        self.gpg = Some(child);
        Ok(
            json!({"state":"owned","pid":pid,"protocol":"supervised-standard-assuan","cleanup":"direct-child-handle"}),
        )
    }

    fn ssh(
        &mut self,
        options: &AgentOptions,
        environment: &mut SessionEnvironment,
    ) -> io::Result<Value> {
        if let Some(socket) = environment.get("SSH_AUTH_SOCK").map(PathBuf::from) {
            if probe_ssh_agent(&socket).is_ok() {
                return Ok(
                    json!({"state":"borrowed","protocol":"ssh-agent","pid_is_cleanup_authority":false}),
                );
            }
        }
        if options.ssh_kind == SshAgentKind::Gpg {
            if !options.gpg {
                return Err(invalid("Selected GPG SSH provider is disabled"));
            }
            let home = environment
                .get("GNUPGHOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(environment.get("HOME").unwrap_or_default()).join(".gnupg")
                });
            let helper = resolve_program("gpgconf", environment)
                .ok_or_else(|| invalid("Missing GPG SSH discovery helper"))?;
            let mut command = Command::new(helper);
            environment.apply(&mut command);
            command
                .arg("--homedir")
                .arg(home)
                .args(["--list-dirs", "agent-ssh-socket"]);
            let (ok, out) = helper_probe(&mut command)?;
            if !ok {
                return Err(invalid("GPG SSH discovery failed"));
            }
            let path = decode_agent_path(&out)?;
            probe_ssh_agent(&path)?;
            environment.set("SSH_AUTH_SOCK", path)?;
            environment.remove("SSH_AGENT_PID");
            return Ok(json!({"state":"reused-selected-gpg","cleanup":"none"}));
        }
        let (program, capabilities) = Self::helper(environment, "ssh-agent", &["-h"])?;
        if !capabilities.contains("-D") || !capabilities.contains("-a") {
            return Err(invalid("SSH foreground/socket options unavailable"));
        }
        let scratch = crate::platform_command::Scratch::new()?;
        let path = scratch.0.join("ssh.sock");
        let mut command = Command::new(program);
        environment.apply(&mut command);
        command.args(["-D", "-a"]).arg(&path);
        let mut child = HelperProcess::spawn(&mut command)?;
        let end = Instant::now() + HELPER_TIMEOUT;
        loop {
            if !child.running()? {
                return Err(invalid("SSH foreground helper exited before readiness"));
            }
            if probe_ssh_agent(&path).is_ok() {
                break;
            }
            if Instant::now() >= end {
                return Err(invalid("SSH readiness deadline"));
            }
            std::thread::sleep(READY_STEP);
        }
        environment.set("SSH_AUTH_SOCK", &path)?;
        environment.set("SSH_AGENT_PID", child.id().to_string())?;
        let pid = child.id();
        self.scratch = Some(scratch);
        self.ssh = Some(child);
        Ok(json!({"state":"owned","pid":pid,"cleanup":"direct-child-handle"}))
    }

    pub fn poll(&mut self) -> io::Result<()> {
        for (name, child) in [("ssh", &mut self.ssh), ("gpg", &mut self.gpg)] {
            if let Some(child) = child {
                if !child.running()? {
                    self.status.insert(
                        name.into(),
                        json!({"state":"owned-exited","pid":child.id()}),
                    );
                }
            }
        }
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!(self.status)
    }
}

impl AgentServices {
    fn clean_sockets(&mut self) {
        use std::os::unix::fs::MetadataExt;
        for (path, device, inode) in &self.gpg_sockets {
            if fs::symlink_metadata(path).is_ok_and(|metadata| {
                metadata.file_type().is_socket()
                    && metadata.dev() == *device
                    && metadata.ino() == *inode
            }) {
                let _ = fs::remove_file(path);
            }
        }
        self.gpg_sockets.clear();
    }
}

impl Drop for AgentServices {
    fn drop(&mut self) {
        self.ssh.take();
        self.gpg.take();
        self.clean_sockets();
        self.scratch.take();
    }
}

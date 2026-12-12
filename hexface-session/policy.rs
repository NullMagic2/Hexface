//! Module: hexface.session_manager.policy
//! Purpose: Own live session settings, kiosk permissions and revision-fenced operation admission.
//! Created: 2026-12-08
//! Architecture: Xfconf remains the external settings authority. Rust reads the pinned kiosk
//! format and current process identity; future action providers consume fresh decisions, not hints.
use super::*;
use std::process::Command;

const KIOSK_DIRECTORY: &str = "/etc/xdg/xfce4/kiosk";
const MAX_POLICY_BYTES: usize = 64 * 1024;
const MAX_POLICY_ENTRIES: usize = 512;
const MAX_IDENTITY_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyIdentity {
    pub user: String,
    pub groups: BTreeSet<String>,
}

impl PolicyIdentity {
    pub fn current() -> io::Result<Self> {
        let query = |option: &str| {
            let output = crate::platform_command::run(Command::new("/usr/bin/id").arg(option))?;
            if output.len() > MAX_IDENTITY_BYTES {
                return Err(invalid("Session identity exceeds budget"));
            }
            Ok(output.trim_end().to_owned())
        };
        let user = query("-un")?;
        let status = std::fs::read_to_string("/proc/self/status")?;
        let ids = status
            .lines()
            .find_map(|line| line.strip_prefix("Groups:"))
            .ok_or_else(|| invalid("Missing kernel group identity"))?
            .split_whitespace()
            .map(|id| id.parse::<u32>().map(|id| id.to_string()).map_err(other))
            .collect::<io::Result<Vec<_>>>()?;
        if ids.len() > MAX_POLICY_ENTRIES {
            return Err(invalid("Too many supplementary groups"));
        }
        let mut groups = BTreeSet::new();
        if !ids.is_empty() {
            let output = crate::platform_command::run(
                Command::new("/usr/bin/getent").arg("group").args(&ids),
            )?;
            if output.len() > MAX_IDENTITY_BYTES {
                return Err(invalid("Group identity byte budget"));
            }
            for line in output.lines() {
                let name = line
                    .split(':')
                    .next()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("Invalid NSS group record"))?;
                groups.insert(name.into());
            }
        }
        if user.is_empty() || user.chars().any(char::is_control) {
            return Err(invalid("Cannot determine kiosk user identity"));
        }
        Ok(Self { user, groups })
    }
}

#[derive(Clone)]
pub struct KioskSource {
    directory: PathBuf,
    identity: PolicyIdentity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KioskPermissions {
    pub shutdown: bool,
    pub save_session: bool,
}

fn read_policy(path: &Path) -> io::Result<String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid("Kiosk policy must be a regular file"));
    }
    let mut data = String::new();
    file.take((MAX_POLICY_BYTES + 1) as u64)
        .read_to_string(&mut data)?;
    if data.len() > MAX_POLICY_BYTES {
        return Err(invalid("Kiosk policy byte budget"));
    }
    Ok(data)
}

fn entries(text: &str) -> io::Result<BTreeMap<(String, String), String>> {
    let mut result = BTreeMap::new();
    let mut group = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            group = name.into();
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| invalid("Malformed kiosk policy entry"))?;
        if key.trim().is_empty() || result.len() >= MAX_POLICY_ENTRIES {
            return Err(invalid("Invalid or excessive kiosk entries"));
        }
        let key = (group.clone(), key.trim().into());
        if result.insert(key, value.trim().into()).is_some() {
            return Err(invalid("Duplicate kiosk policy entry"));
        }
    }
    Ok(result)
}

impl KioskSource {
    pub fn system() -> io::Result<Self> {
        Ok(Self::new(
            PathBuf::from(KIOSK_DIRECTORY),
            PolicyIdentity::current()?,
        ))
    }

    /// Explicit sources support embedded/private sessions. The production CLI always uses the
    /// system kiosk directory and OS-derived identity, never USER/LOGNAME or a user config path.
    pub fn new(directory: PathBuf, identity: PolicyIdentity) -> Self {
        Self {
            directory,
            identity,
        }
    }

    pub fn read(&self) -> io::Result<KioskPermissions> {
        let global = read_policy(&self.directory.join("kioskrc"))?;
        let module = read_policy(&self.directory.join("xfce4-session.kioskrc"))?;
        let result = Self::parse(&global, &module, &self.identity)?;
        if global != read_policy(&self.directory.join("kioskrc"))?
            || module != read_policy(&self.directory.join("xfce4-session.kioskrc"))?
        {
            return Err(invalid("Kiosk policy changed during observation"));
        }
        Ok(result)
    }

    // Precedence and exact comma/user/%group tokens follow the reviewed libxfce4util 4.20.1
    // kiosk reader. Malformed/duplicate files fail closed; unsafe ALL-prefix quirks are excluded.
    pub fn parse(
        global: &str,
        module: &str,
        identity: &PolicyIdentity,
    ) -> io::Result<KioskPermissions> {
        let global = entries(global)?;
        let module = entries(module)?;
        let allowed = |capability: &str| {
            let default = global
                .get(&("General".into(), "Default".into()))
                .map(String::as_str)
                .unwrap_or("ALL");
            let rule = module
                .get(&(String::new(), capability.into()))
                .or_else(|| global.get(&("xfce4-session".into(), capability.into())))
                .map(String::as_str)
                .unwrap_or(default);
            !identity.user.is_empty()
                && match rule {
                    "ALL" => true,
                    "NONE" => false,
                    value => value.split(',').any(|name| {
                        name == identity.user
                            || name
                                .strip_prefix('%')
                                .is_some_and(|g| identity.groups.contains(g))
                    }),
                }
        };
        Ok(KioskPermissions {
            shutdown: allowed("Shutdown"),
            save_session: allowed("SaveSession"),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyOperation {
    Checkpoint,
    Logout,
    Shutdown,
    Restart,
    Suspend,
    Hibernate,
    HybridSleep,
    SwitchUser,
    Lock,
}

impl PolicyOperation {
    pub fn parse(name: &str) -> io::Result<Self> {
        Ok(match name {
            "Checkpoint" => Self::Checkpoint,
            "Logout" => Self::Logout,
            "Shutdown" => Self::Shutdown,
            "Restart" => Self::Restart,
            "Suspend" => Self::Suspend,
            "Hibernate" => Self::Hibernate,
            "HybridSleep" => Self::HybridSleep,
            "SwitchUser" => Self::SwitchUser,
            "Lock" => Self::Lock,
            _ => return Err(invalid("Unknown session policy operation")),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyDecision {
    pub revision: u64,
    pub session_name: String,
    pub save_session: bool,
    pub lock_before_sleep: bool,
}

pub struct SessionPolicy {
    channel: XfconfChannel,
    canonical: Option<XfconfChannel>,
    kiosk: KioskSource,
    settings: SessionSettings,
    permissions: KioskPermissions,
    revision: u64,
    error: Option<String>,
}

impl SessionPolicy {
    pub(super) fn edit_preference(
        &mut self,
        path: &str,
        value: Option<bool>,
        revision: u64,
    ) -> io::Result<Value> {
        if !GENERAL_PREFERENCES.iter().any(|(key, _, _)| *key == path) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported session preference",
            ));
        }
        self.refresh()?;
        if self.revision != revision {
            return Err(invalid("Session policy changed; reload before applying"));
        }
        if self.channel.is_locked(path).map_err(other)?
            || (path == "/general/SaveOnExit" && !self.permissions.save_session)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session preference is locked",
            ));
        }
        match value {
            Some(value) => self
                .channel
                .set(path, XfconfValue::Bool(value))
                .map_err(other)?,
            None => self.channel.reset(path, false).map_err(other)?,
        }
        self.refresh()
            .map_err(|e| invalid(format!("Write may have applied; reload: {e}")))?;
        if value.is_some_and(|v| self.settings.booleans.get(path) != Some(&v)) {
            return Err(invalid(
                "Preference changed during publication; write may have applied, reload",
            ));
        }
        Ok(self.general_preferences())
    }

    pub(super) fn choose_saved(&mut self, name: &str, revision: u64) -> io::Result<()> {
        self.refresh()?;
        if self.revision != revision
            || self
                .channel
                .is_locked("/general/SessionName")
                .map_err(other)?
        {
            return Err(invalid(
                "Session name or policy changed or is locked; reload",
            ));
        }
        self.channel
            .set("/general/SessionName", XfconfValue::String(name.into()))
            .map_err(other)?;
        self.refresh()
            .map_err(|e| invalid(format!("Session choice may have applied; reload: {e}")))?;
        if self.settings.session_name != name {
            return Err(invalid("Session choice changed during publication; reload"));
        }
        Ok(())
    }

    pub(super) fn general_preferences(&self) -> Value {
        let rows = GENERAL_PREFERENCES.iter().map(|(path, label, scope)| json!({
            "path":path,"label":label,"scope":scope,"supported":true,
            "value":self.settings.booleans.get(*path).copied().unwrap_or(false),
            "locked":self.error.is_some() || self.settings.locked.contains(*path)
                || (*path == "/general/SaveOnExit" && !self.permissions.save_session)
        })).chain([
            json!({"path":"/general/PromptOnLogout","label":"Legacy logout prompting","scope":"Unavailable: use the native confirmed logout dialog.","supported":false,"value":false,"locked":true}),
            json!({"path":"/security/EnableTcp","label":"Remote session transport","scope":"Unavailable: authenticated local Unix transport only.","supported":false,"value":self.settings.booleans["/security/EnableTcp"],"locked":true})
        ]).collect::<Vec<_>>();
        json!({"policy":self.value(),"rows":rows})
    }
    pub fn connect(address: &str, channel_name: &str, kiosk: KioskSource) -> io::Result<Self> {
        let connect = |name| XfconfChannel::connect_address(address, name).map_err(other);
        let mut channel = connect(channel_name)?;
        let canonical = if channel_name != DEFAULT_CHANNEL {
            Some(connect(DEFAULT_CHANNEL)?)
        } else {
            None
        };
        let settings = SessionSettings::read(&mut channel)?;
        let permissions = kiosk.read()?;
        let mut policy = Self {
            channel,
            canonical,
            kiosk,
            settings,
            permissions,
            revision: 0,
            error: None,
        };
        policy.refresh()?;
        Ok(policy)
    }

    pub fn settings(&self) -> &SessionSettings {
        &self.settings
    }

    pub fn available(&self) -> bool {
        self.error.is_none()
    }

    pub fn refresh(&mut self) -> io::Result<bool> {
        let owner = self.channel.owner().to_owned();
        let observed = (|| {
            let mut settings = SessionSettings::read(&mut self.channel)?;
            if let Some(canonical) = &mut self.canonical {
                let admin = SessionSettings::read(canonical)?;
                for key in &admin.locked {
                    match key.as_str() {
                        "/general/SessionName" => {
                            settings.session_name = admin.session_name.clone()
                        }
                        "/general/FailsafeSessionName" => {
                            settings.failsafe_name = admin.failsafe_name.clone()
                        }
                        _ => {
                            settings.booleans.insert(key.clone(), admin.booleans[key]);
                        }
                    }
                    settings.locked.insert(key.clone());
                }
            }
            if self.channel.owner() != owner
                || self.canonical.as_ref().is_some_and(|c| c.owner() != owner)
            {
                return Err(invalid(
                    "Session settings provider changed during policy read",
                ));
            }
            Ok::<_, io::Error>((settings, self.kiosk.read()?))
        })();
        match observed {
            Ok((settings, permissions)) => {
                let changed = self.revision == 0
                    || self.error.is_some()
                    || self.settings != settings
                    || self.permissions != permissions;
                if changed {
                    self.revision = self
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| invalid("Policy revision exhausted"))?;
                }
                self.settings = settings;
                self.permissions = permissions;
                self.error = None;
                Ok(changed)
            }
            Err(error) => {
                if self.error.is_none() {
                    self.revision = self
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| invalid("Policy revision exhausted"))?;
                }
                self.error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Capture startup records from the same pinned settings authority. Canonical locked
    /// session leaves override a custom channel, and values/locks must survive a second read.
    pub fn startup_snapshot(
        &mut self,
    ) -> io::Result<(SessionSettings, BTreeMap<String, XfconfValue>)> {
        self.refresh()?;
        let owner = self.channel.owner().to_owned();
        let selected = self.channel.cached_properties().clone();
        let mut result = selected.clone();
        let mut locks = BTreeMap::new();
        let mut canonical_before = None;
        if let Some(canonical) = &mut self.canonical {
            let admin = canonical.cached_properties().clone();
            let keys = admin
                .keys()
                .chain(selected.keys())
                .filter(|k| k.starts_with("/sessions/") || k.starts_with("/startup/"))
                .cloned()
                .collect::<BTreeSet<_>>();
            for key in keys {
                let locked = canonical.is_locked(&key).map_err(other)?;
                locks.insert(key.clone(), locked);
                if locked {
                    if let Some(value) = admin.get(&key) {
                        result.insert(key, value.clone());
                    } else {
                        result.remove(&key);
                    }
                }
            }
            canonical_before = Some(admin);
        }
        self.channel.refresh().map_err(other)?;
        if selected != *self.channel.cached_properties() {
            return Err(invalid("Startup settings changed during selection"));
        }
        if let Some(canonical) = &mut self.canonical {
            canonical.refresh().map_err(other)?;
            if canonical_before.as_ref() != Some(canonical.cached_properties()) {
                return Err(invalid(
                    "Canonical startup settings changed during selection",
                ));
            }
            for (key, locked) in locks {
                if canonical.is_locked(&key).map_err(other)? != locked {
                    return Err(invalid("Startup locks changed during selection"));
                }
            }
        }
        if self.channel.owner() != owner
            || self.canonical.as_ref().is_some_and(|c| c.owner() != owner)
        {
            return Err(invalid(
                "Session settings provider changed during selection",
            ));
        }
        Ok((self.settings.clone(), result))
    }

    pub fn value(&self) -> Value {
        json!({"revision":self.revision,"available":self.error.is_none(),"error":self.error,
            "session_name":self.settings.session_name,"failsafe_name":self.settings.failsafe_name,
            "preferences":self.settings.booleans,"locked":self.settings.locked,
            "kiosk_shutdown":self.error.is_none() && self.permissions.shutdown,
            "kiosk_save_session":self.error.is_none() && self.permissions.save_session})
    }

    /// A query is only a hint. Every operation re-observes settings, locks and kiosk files and
    /// rejects an old revision; returned admission does not execute or implement the operation.
    pub fn authorize(
        &mut self,
        operation: PolicyOperation,
        allow_save: bool,
        expected: Option<u64>,
    ) -> io::Result<PolicyDecision> {
        self.refresh()?;
        if expected.is_some_and(|revision| revision != self.revision) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Session policy changed; query again",
            ));
        }
        if (matches!(
            operation,
            PolicyOperation::Shutdown
                | PolicyOperation::Restart
                | PolicyOperation::Suspend
                | PolicyOperation::Hibernate
                | PolicyOperation::HybridSleep
        ) && !self.permissions.shutdown)
            || (operation == PolicyOperation::Checkpoint && !self.permissions.save_session)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session operation denied by kiosk policy",
            ));
        }
        let save_session = operation == PolicyOperation::Checkpoint
            || (matches!(
                operation,
                PolicyOperation::Logout | PolicyOperation::Shutdown | PolicyOperation::Restart
            ) && allow_save
                && self.settings.booleans["/general/SaveOnExit"]
                && self.permissions.save_session);
        Ok(PolicyDecision {
            revision: self.revision,
            session_name: self.settings.session_name.clone(),
            save_session,
            lock_before_sleep: matches!(
                operation,
                PolicyOperation::Suspend
                    | PolicyOperation::Hibernate
                    | PolicyOperation::HybridSleep
            ) && self.settings.booleans["/shutdown/LockScreen"],
        })
    }
}

//! Module: hexface.session_manager
//! Purpose: Admit typed session configuration and coordinate the manager's public state model.
//! Created: 2026-12-08
//! Architecture: Application-owned policy uses installed SDK X11/Xfconf/D-Bus services. The
//! native adapter owns authority and publication; startup, client protocols and saving are separate.

mod accessibility;
mod agents;
mod autostart;
pub(crate) use autostart::LaunchNotification;
mod autostart_editor;
pub use autostart_editor::{AutostartEditor, AutostartFields, AutostartObservation};
pub(crate) use autostart_editor::{
    directory as open_data_directory, rewrite as rewrite_desktop_entry,
};
mod chooser;
mod client_editor;
mod clients;
pub use chooser::{ChooserModel, SessionChoice, SessionChooser};
pub use client_editor::{MAX_CLIENT_EDITOR_BYTES, RunningClientEditor, RunningObservation};
mod capabilities;
mod compatibility;
pub use capabilities::{
    CAPABILITY_SCHEMA_VERSION, SessionCapabilities, SessionCapability, SessionCapabilityRecord,
};
mod end_session;
mod end_session_prompt;
pub use end_session::{
    END_SESSION_DIALOG_TIMEOUT, EndSessionAction, EndSessionCoordinator, EndSessionIntent,
    EndSessionPhase, INHIBIT_FLAGS, INHIBIT_IDLE, INHIBIT_LOGOUT, INHIBIT_SUSPEND, INHIBIT_SWITCH,
    InhibitorRegistry, MAX_INHIBITOR_REASON_BYTES, MAX_INHIBITORS, MAX_OWNER_INHIBITORS,
};
pub use end_session_prompt::{EndSessionPrompt, EndSessionPromptResult};
mod ice;
mod installation;
pub use installation::{
    ManagedSessionInstallation, ManagedSessionLease, SessionBackend, initialize_managed_profile,
    initialize_profile,
};
mod legacy;
mod lifecycle;
mod logout;
pub use lifecycle::{LIFECYCLE_TIMEOUT, LifecycleCommand, LifecycleKind, LifecycleRunner};
pub use logout::{LogoutChoice, LogoutDialog, LogoutOptions, action_key, logout_command};
mod native;
mod policy;
mod preferences;
pub use preferences::{
    AutostartPreferences, RunningPreferences, SessionPreferences, preferences_command,
};
mod restart;
mod runtime;
mod saving;
mod settings_editor;
pub use settings_editor::{
    GeneralObservation, GeneralPreference, SavedObservation, SessionSettingsEditor,
};
mod settings_preferences;
pub use settings_preferences::{GeneralPreferences, SavedPreferences};
mod shutdown;
mod system;
mod ui;
pub use shutdown::{CLIENT_EXIT_TIMEOUT, SLEEP_RESUME_TIMEOUT, ShutdownProgress, SleepProgress};
pub use system::{
    DISPLAY_MANAGER_PREFIX, DISPLAY_MANAGER_SEAT, DISPLAY_MANAGER_SERVICE, LOCK_PATH, LOCK_SERVICE,
    LOGIND_INTERFACE, LOGIND_PATH, LOGIND_SERVICE, OfflineObservation, PACKAGEKIT_OFFLINE,
    PACKAGEKIT_PATH, PACKAGEKIT_SERVICE, SYSTEM_TIMEOUT, SwitchObservation, SystemAction,
    SystemBackend, SystemCapability, SystemObservation, lock_before_sleep, lock_capability,
};
mod startup;
mod store;
use crate::x11::{X11Connection, X11Display};
use crate::xfconf::{XfconfChannel, XfconfValue};
pub use accessibility::{ACCESSIBILITY_TIMEOUT, AccessibilityGate, AccessibilityState};
pub use agents::{
    AgentEnvironment, AgentOptions, AgentServices, SshAgentKind, decode_agent_path,
    probe_gpg_agent, probe_ssh_agent,
};
pub use autostart::{AutostartEntry, AutostartInventory, AutostartRunner, RunHook};
pub use clients::{
    CLIENT_INTERFACE, ClientEvent, ClientPhase, ClientRegistry, ClientTransport, DEFAULT_PRIORITY,
    DEFAULT_RESTART_STYLE, MAX_PROPERTIES, MAX_PROPERTY_LIST, MAX_PROPERTY_STRING, ProcessIdentity,
    RestoreProvenance, SessionClient, SmProperties, SmValue,
};
pub use compatibility::CompatibilityServices;
pub use ice::{IceEvent, IceOrder, IceServer, XsmpRequest, encode_properties};
pub use legacy::{LEGACY_SAVE_TIMEOUT, LegacyCapture, LegacyRecord, decode_legacy_command};
pub use native::{ManagerService, client_introspection, command, introspection};
pub use policy::{
    KioskPermissions, KioskSource, PolicyDecision, PolicyIdentity, PolicyOperation, SessionPolicy,
};
pub use restart::{
    MAX_RESTART_ATTEMPTS, RESTART_RESET, RestartDecision, RestartPolicy, RestartStyle,
};
pub use runtime::SessionExit;
pub use runtime::{
    ChildSpec, SessionEnvironment, SessionSupervisor, start_native_session,
    start_native_session_for,
};
pub use saving::{
    CheckpointClient, CheckpointResult, CheckpointTarget, SAVE_RECOVERY_TIMEOUT, SAVE_TIMEOUT,
    SaveAction, SaveCoordinator, SaveParameters, SaveSignal, SaveToken,
};
use serde_json::{Value, json};
pub use startup::{
    LaunchTicket, StartupClient, StartupConfig, StartupExecutor, StartupPhase, StartupPlan,
    StartupScheduler, session_cache_path,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
pub use store::{
    MAX_PREVIEW_BYTES, MAX_SAVED_SESSIONS, MAX_STORE_BYTES, STORE_VERSION, SavedClient,
    SavedSession, SessionCatalog, SessionStore, preview_options, session_timestamp, valid_preview,
};

pub const SERVICE: &str = crate::session_actions::SERVICE;
pub const PATH: &str = crate::session_actions::PATH;
pub const INTERFACE: &str = crate::session_actions::INTERFACE;
pub const CONFIG_VERSION: u32 = 7;
pub const MAX_CONFIG_BYTES: usize = 16 * 1024;
pub const MAX_CLIENTS: usize = crate::wm_session::MAX_WINDOWS;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_REQUESTS_PER_TICK: usize = 16;
pub const MAX_NAME_BYTES: usize = 255;
pub const MAX_OBJECT_PATH_BYTES: usize = 1024;
pub const CLIENT_PREFIX: &str = "/org/xfce/SessionClients/";
pub const NATIVE_INTERFACE: &str = "org.hexface.Session.Manager";
pub const LOGIN_CHANNEL: &str = "hexface-session";
const DEFAULT_CHANNEL: &str = "xfce4-session";
const DEFAULT_SESSION: &str = "Default";
const MAX_CHANNEL_BYTES: usize = 255;
const MAX_ENVIRONMENT_BYTES: usize = 4096;
const MAX_POLL_MS: u64 = 1000;
// Incoming D-Bus requests interrupt the wait immediately.
const DEFAULT_POLL_MS: u64 = 50;
const O_NOFOLLOW: i32 = 0o400000;
const O_NONBLOCK: i32 = 0o4000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

fn invalid(text: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text.into())
}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(error)
}

fn fields(value: &Value, names: &[&str]) -> io::Result<()> {
    let map = value
        .as_object()
        .ok_or_else(|| invalid("Expected session configuration object"))?;
    if map.len() != names.len() || map.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(invalid("Missing or unknown session configuration field"));
    }
    Ok(())
}

fn bounded(value: &Value, maximum: usize) -> io::Result<usize> {
    value
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v > 0 && *v <= maximum)
        .ok_or_else(|| invalid("Session resource limit is outside supported bounds"))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionLimits {
    pub clients: usize,
    pub request_bytes: usize,
    pub requests_per_tick: usize,
    pub poll_interval: Duration,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            clients: MAX_CLIENTS,
            request_bytes: MAX_REQUEST_BYTES,
            requests_per_tick: MAX_REQUESTS_PER_TICK,
            poll_interval: Duration::from_millis(DEFAULT_POLL_MS),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionFeatures {
    pub xsmp: bool,
    pub legacy_save: bool,
    pub command_lifecycle: bool,
    pub autostart: bool,
    pub agents: bool,
    pub restore: bool,
    pub system_actions: bool,
}

/// Requested features are admitted before authority is acquired. An unsupported request is
/// rejected rather than recorded as active; saved Xfconf preferences are separate intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionConfig {
    pub settings_channel: String,
    pub limits: SessionLimits,
    pub features: SessionFeatures,
    pub children: Vec<ChildSpec>,
    pub startup: StartupConfig,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            settings_channel: DEFAULT_CHANNEL.into(),
            limits: SessionLimits::default(),
            features: SessionFeatures::default(),
            children: Vec::new(),
            startup: StartupConfig::default(),
        }
    }
}

impl SessionConfig {
    pub fn path_for(shared_config: &Path) -> PathBuf {
        shared_config.with_extension("session-manager.json")
    }

    pub fn value(&self) -> Value {
        json!({"version":CONFIG_VERSION,"backend":"x11","settings_channel":self.settings_channel,
            "limits":{"clients":self.limits.clients,"request_bytes":self.limits.request_bytes,
            "requests_per_tick":self.limits.requests_per_tick,"poll_ms":self.limits.poll_interval.as_millis()},
            "features":{"xsmp":self.features.xsmp,"legacy_save":self.features.legacy_save,"command_lifecycle":self.features.command_lifecycle,"autostart":self.features.autostart,"agents":self.features.agents,
            "restore":self.features.restore,"system_actions":self.features.system_actions},
            "children":self.children.iter().map(ChildSpec::value).collect::<Vec<_>>(), "startup":self.startup.value()})
    }

    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(invalid("Session configuration byte limit"));
        }
        let value: Value = serde_json::from_slice(bytes).map_err(other)?;
        SessionCapabilities::select_platform(value["backend"].as_str().unwrap_or_default())?;
        let legacy = value["version"].as_u64() == Some(1);
        let version_two = value["version"].as_u64() == Some(2);
        let version_three = value["version"].as_u64() == Some(3);
        let version_four = value["version"].as_u64() == Some(4);
        let version_five = value["version"].as_u64() == Some(5);
        let version_six = value["version"].as_u64() == Some(6);
        fields(
            &value,
            if legacy {
                &[
                    "version",
                    "backend",
                    "settings_channel",
                    "limits",
                    "features",
                ]
            } else if version_two {
                &[
                    "version",
                    "backend",
                    "settings_channel",
                    "limits",
                    "features",
                    "children",
                ]
            } else {
                &[
                    "version",
                    "backend",
                    "settings_channel",
                    "limits",
                    "features",
                    "children",
                    "startup",
                ]
            },
        )?;
        if (!legacy
            && !version_two
            && !version_three
            && !version_four
            && !version_five
            && !version_six
            && value["version"].as_u64() != Some(CONFIG_VERSION.into()))
            || value["backend"] != "x11"
        {
            return Err(invalid(
                "Unsupported session schema or backend; this manager requires Linux/X11",
            ));
        }
        fields(
            &value["limits"],
            &["clients", "request_bytes", "requests_per_tick", "poll_ms"],
        )?;
        fields(
            &value["features"],
            if legacy || version_two || version_three {
                &["xsmp", "autostart", "restore", "system_actions"]
            } else if version_four {
                &["xsmp", "autostart", "agents", "restore", "system_actions"]
            } else if version_five {
                &[
                    "xsmp",
                    "legacy_save",
                    "autostart",
                    "agents",
                    "restore",
                    "system_actions",
                ]
            } else {
                &[
                    "command_lifecycle",
                    "xsmp",
                    "legacy_save",
                    "autostart",
                    "agents",
                    "restore",
                    "system_actions",
                ]
            },
        )?;
        let boolean = |key: &str| {
            value["features"][key]
                .as_bool()
                .ok_or_else(|| invalid("Session feature requires a boolean"))
        };
        let result = Self {
            settings_channel: value["settings_channel"]
                .as_str()
                .ok_or_else(|| invalid("Missing session channel"))?
                .into(),
            limits: SessionLimits {
                clients: bounded(&value["limits"]["clients"], MAX_CLIENTS)?,
                request_bytes: bounded(&value["limits"]["request_bytes"], MAX_REQUEST_BYTES)?,
                requests_per_tick: bounded(
                    &value["limits"]["requests_per_tick"],
                    MAX_REQUESTS_PER_TICK,
                )?,
                poll_interval: Duration::from_millis(bounded(
                    &value["limits"]["poll_ms"],
                    MAX_POLL_MS as usize,
                )? as u64),
            },
            features: SessionFeatures {
                xsmp: boolean("xsmp")?,
                command_lifecycle: if legacy
                    || version_two
                    || version_three
                    || version_four
                    || version_five
                {
                    false
                } else {
                    boolean("command_lifecycle")?
                },
                legacy_save: if legacy || version_two || version_three || version_four {
                    false
                } else {
                    boolean("legacy_save")?
                },
                autostart: boolean("autostart")?,
                agents: if legacy || version_two || version_three {
                    false
                } else {
                    boolean("agents")?
                },
                restore: boolean("restore")?,
                system_actions: if value["version"].as_u64() == Some(CONFIG_VERSION.into()) {
                    boolean("system_actions")?
                } else {
                    let _ = boolean("system_actions")?;
                    false
                },
            },
            children: if legacy {
                Vec::new()
            } else {
                runtime::parse_children(&value["children"])?
            },
            startup: if legacy || version_two {
                StartupConfig::default()
            } else {
                StartupConfig::parse(&value["startup"])?
            },
        };
        result.validate()?;
        Ok(result)
    }

    pub fn validate(&self) -> io::Result<()> {
        runtime::validate_children(&self.children)?;
        self.startup.validate()?;
        if self.settings_channel.is_empty()
            || self.settings_channel.len() > MAX_CHANNEL_BYTES
            || !self
                .settings_channel
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err(invalid("Invalid session settings channel"));
        }
        if self.limits.clients == 0
            || self.limits.clients > MAX_CLIENTS
            || self.limits.request_bytes == 0
            || self.limits.request_bytes > MAX_REQUEST_BYTES
            || self.limits.requests_per_tick == 0
            || self.limits.requests_per_tick > MAX_REQUESTS_PER_TICK
            || self.limits.poll_interval < Duration::from_millis(1)
            || self.limits.poll_interval > Duration::from_millis(MAX_POLL_MS)
        {
            return Err(invalid("Invalid session resource bounds"));
        }
        SessionCapabilities::validate_configuration(self)?;
        Ok(())
    }

    /// Read only a bounded regular file. Missing files select defaults without creating paths;
    /// nonblocking/no-follow opens prevent FIFO or final-symlink replacement from redirecting IO.
    pub fn load(path: &Path) -> io::Result<Self> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if !file.metadata()?.is_file() {
            return Err(invalid("Session configuration must be a regular file"));
        }
        let mut bytes = Vec::new();
        file.take((MAX_CONFIG_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }
}

const SETTINGS: &[(&str, bool)] = &[
    ("/general/SessionName", false),
    ("/general/FailsafeSessionName", false),
    ("/general/SaveOnExit", true),
    ("/chooser/AlwaysDisplay", true),
    ("/compat/LaunchGNOME", true),
    ("/compat/LaunchKDE", true),
    ("/general/StartAssistiveTechnologies", true),
    ("/shutdown/LockScreen", true),
    ("/security/EnableTcp", true),
];

pub const GENERAL_PREFERENCES: &[(&str, &str, &str)] = &[
    (
        "/general/SaveOnExit",
        "Save session on exit",
        "Applies to authorized logout, restart and shutdown when saving is allowed.",
    ),
    (
        "/chooser/AlwaysDisplay",
        "Show the session chooser",
        "Takes effect at the next login with saved-session restore enabled.",
    ),
    (
        "/compat/LaunchGNOME",
        "Start GNOME compatibility services",
        "Takes effect at the next login; missing optional services are reported by startup.",
    ),
    (
        "/compat/LaunchKDE",
        "Start KDE compatibility services",
        "Takes effect at the next login; missing optional services are reported by startup.",
    ),
    (
        "/general/StartAssistiveTechnologies",
        "Start assistive technologies",
        "Takes effect at the next login; requires the configured accessibility bus and AT-SPI services.",
    ),
    (
        "/shutdown/LockScreen",
        "Lock before sleep",
        "Requires an available, acknowledged locker and system-action support.",
    ),
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSettings {
    pub session_name: String,
    pub failsafe_name: Option<String>,
    pub booleans: BTreeMap<String, bool>,
    pub locked: BTreeSet<String>,
    pub owner: String,
}

impl SessionSettings {
    pub fn from_values(
        values: &BTreeMap<String, XfconfValue>,
        locked: BTreeSet<String>,
        owner: String,
    ) -> io::Result<Self> {
        let name = |key: &str| match values.get(key) {
            Some(XfconfValue::String(value))
                if value.len() <= MAX_NAME_BYTES && !value.chars().any(char::is_control) =>
            {
                Ok(Some(value.clone()))
            }
            None => Ok(None),
            _ => Err(invalid(format!("Invalid session setting {key}"))),
        };
        let session_name = name("/general/SessionName")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SESSION.into());
        let failsafe_name = name("/general/FailsafeSessionName")?.filter(|s| !s.is_empty());
        let mut booleans = BTreeMap::new();
        for (key, boolean) in SETTINGS {
            if *boolean {
                let value = match values.get(*key) {
                    Some(XfconfValue::Bool(v)) => *v,
                    None => false,
                    _ => return Err(invalid(format!("Invalid session setting {key}"))),
                };
                booleans.insert((*key).into(), value);
            }
        }
        if locked
            .iter()
            .any(|key| !SETTINGS.iter().any(|(name, _)| key == name))
        {
            return Err(invalid("Unknown session lock observation"));
        }
        Ok(Self {
            session_name,
            failsafe_name,
            booleans,
            locked,
            owner,
        })
    }

    pub fn read(channel: &mut XfconfChannel) -> io::Result<Self> {
        channel.refresh().map_err(other)?;
        let before = channel.cached_properties().clone();
        let mut locked = BTreeSet::new();
        for (key, _) in SETTINGS {
            if channel.is_locked(key).map_err(other)? {
                locked.insert((*key).into());
            }
        }
        channel.refresh().map_err(other)?;
        if SETTINGS
            .iter()
            .any(|(key, _)| before.get(*key) != channel.cached_properties().get(*key))
        {
            return Err(invalid("Session settings changed during admission; retry"));
        }
        for (key, _) in SETTINGS {
            if channel.is_locked(key).map_err(other)? != locked.contains(*key) {
                return Err(invalid("Session setting locks changed during observation"));
            }
        }
        Self::from_values(&before, locked, channel.owner().into())
    }
}

/// Bootstrap admission owns a live policy source. Xfconf is read without writes, locked values
/// remain authoritative, and the selected display is checked before manager-name acquisition.
pub struct SessionAdmission {
    config: SessionConfig,
    policy: SessionPolicy,
    display: String,
    configuration: PathBuf,
    screens: usize,
}

impl SessionAdmission {
    pub fn load(path: &Path, display: &str, address: &str) -> io::Result<Self> {
        Self::load_with_kiosk(path, display, address, KioskSource::system()?)
    }

    pub fn load_with_kiosk(
        path: &Path,
        display: &str,
        address: &str,
        kiosk: KioskSource,
    ) -> io::Result<Self> {
        let config = SessionConfig::load(path)?;
        config.validate()?;
        let selected = X11Display::parse(display).map_err(other)?;
        let connection = X11Connection::connect(
            selected,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            CONNECT_TIMEOUT,
        )
        .map_err(other)?;
        let screens = connection.setup().screens.len();
        drop(connection);
        let policy = SessionPolicy::connect(address, &config.settings_channel, kiosk)?;
        let configuration = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir()?.join(path)
        };
        if configuration.to_str().is_none() {
            return Err(invalid("Session configuration path is not UTF-8"));
        }
        Ok(Self {
            config,
            policy,
            display: display.into(),
            configuration,
            screens,
        })
    }

    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    pub fn settings(&self) -> &SessionSettings {
        self.policy.settings()
    }

    pub fn value(&self) -> Value {
        let settings = self.policy.settings();
        json!({"configuration":self.configuration,"display":self.display,"config":self.config.value(),
            "settings":{"session_name":settings.session_name,"failsafe_name":settings.failsafe_name,
            "preferences":settings.booleans,"locked":settings.locked,"owner":settings.owner}})
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InheritedManager {
    Absent,
    StaleLocalEndpoints,
    UnverifiedEndpoints,
}

impl InheritedManager {
    /// Filesystem absence distinguishes clearly stale local endpoints without connecting to
    /// or authenticating with an ICE server. Every nonempty inherited value still blocks takeover.
    pub fn inspect(value: Option<&str>) -> io::Result<Self> {
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            return Ok(Self::Absent);
        };
        if value.len() > MAX_ENVIRONMENT_BYTES || value.chars().any(char::is_control) {
            return Err(invalid("Invalid inherited SESSION_MANAGER"));
        }
        for endpoint in value.split(',') {
            let Some((protocol, rest)) = endpoint.split_once('/') else {
                return Ok(Self::UnverifiedEndpoints);
            };
            let Some((host, path)) = rest.split_once(':') else {
                return Ok(Self::UnverifiedEndpoints);
            };
            if host.is_empty()
                || !matches!(protocol, "local" | "unix")
                || !Path::new(path).is_absolute()
            {
                return Ok(Self::UnverifiedEndpoints);
            }
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Ok(metadata) if metadata.file_type().is_socket() => {
                    return Ok(Self::UnverifiedEndpoints);
                }
                _ => return Ok(Self::UnverifiedEndpoints),
            }
        }
        Ok(Self::StaleLocalEndpoints)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u32)]
pub enum ManagerState {
    #[default]
    Startup = 0,
    Idle = 1,
    Checkpoint = 2,
    Shutdown = 3,
    ShutdownPhase2 = 4,
}

impl ManagerState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Idle => "idle",
            Self::Checkpoint => "checkpoint",
            Self::Shutdown => "shutdown",
            Self::ShutdownPhase2 => "shutdown-phase-two",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ManagerEvent {
    StateChanged {
        old: ManagerState,
        new: ManagerState,
    },
    ClientRegistered(String),
    ShutdownCancelled,
}

#[derive(Clone)]
pub struct ManagerCore {
    state: ManagerState,
    registry: ClientRegistry,
}

impl ManagerCore {
    pub fn new(limits: &SessionLimits) -> io::Result<Self> {
        let config = SessionConfig {
            limits: limits.clone(),
            ..SessionConfig::default()
        };
        config.validate()?;
        Ok(Self {
            state: ManagerState::Startup,
            registry: ClientRegistry::new(limits.clients)?,
        })
    }

    pub fn state(&self) -> ManagerState {
        self.state
    }

    pub fn clients(&self) -> &[String] {
        self.registry.paths()
    }

    /// Future startup/save coordinators call this after doing the corresponding work. No public
    /// D-Bus method may fabricate completion while startup and save milestones are unavailable.
    pub fn transition(&mut self, new: ManagerState) -> io::Result<Vec<ManagerEvent>> {
        use ManagerState::*;
        let old = self.state;
        if old == new {
            return Ok(Vec::new());
        }
        if !matches!(
            (old, new),
            (Startup, Idle)
                | (Idle, Checkpoint | Shutdown)
                | (Checkpoint, Idle)
                | (Shutdown, Checkpoint | ShutdownPhase2)
                | (ShutdownPhase2, Checkpoint)
        ) {
            return Err(invalid("Invalid session manager state transition"));
        }
        self.state = new;
        let mut events = vec![ManagerEvent::StateChanged { old, new }];
        if matches!(old, Shutdown | ShutdownPhase2) && new == Checkpoint {
            events.push(ManagerEvent::ShutdownCancelled);
        }
        Ok(events)
    }

    pub fn registry(&self) -> &ClientRegistry {
        &self.registry
    }

    /// Internal coordinators admit pre-exported objects through the shared registry. Public
    /// transports instead validate their credentials and restore provenance before admission.
    pub fn client_registered(&mut self, path: &str) -> io::Result<Vec<ManagerEvent>> {
        self.registry.admit_object(path)?;
        Ok(vec![ManagerEvent::ClientRegistered(path.into())])
    }

    pub fn client_disconnected(&mut self, path: &str) -> io::Result<()> {
        self.registry.disconnect(path)?;
        Ok(())
    }
}

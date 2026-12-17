//! Module: hexface.session_manager.native
//! Purpose: Own an exclusive manager bus lease and publish the typed session-manager contract.
//! Created: 2026-12-08
//! Architecture: The installed SDK owns D-Bus framing/authentication. One blocking owner loop
//! validates public signatures and emits coordinator events; unavailable session actions stay explicit.

use super::*;
use crate::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind, BusValue, DesktopBusConnection,
};
use std::os::unix::fs::MetadataExt;
use std::time::Instant;

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
const IO_TIMEOUT: Duration = Duration::from_millis(500);
const MANAGER_NAME: &str = "Hexface Session Manager";
const VENDOR: &str = "Hexface";
const VERSION: &str = env!("CARGO_PKG_VERSION");
// Authorization and capability requests always re-read policy synchronously.
// This fallback checks for unattended policy/provider changes.
const POLICY_REFRESH: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum MethodAction {
    Info,
    State,
    Clients,
    Checkpoint,
    EndSession(EndSessionAction),
    Inhibit,
    Uninhibit,
    IsInhibited,
    Register,
    Unregister,
    Capability(SystemAction),
    Sleep(SystemAction),
    Lock,
    SwitchUser,
}

#[derive(Clone)]
struct ClientTermination {
    transport: ClientTransport,
    provenance: Option<RestoreProvenance>,
    deadline: Instant,
}

struct Method {
    name: &'static str,
    input: &'static [&'static str],
    output: &'static [&'static str],
    action: MethodAction,
}

// Public method/signature vocabulary follows xfce4-session 4.20.4 manager XML. This table owns
// both introspection and dispatch admission; an advertised later milestone returns NotSupported.
const METHODS: &[Method] = &[
    Method {
        name: "GetInfo",
        input: &[],
        output: &["s", "s", "s"],
        action: MethodAction::Info,
    },
    Method {
        name: "ListClients",
        input: &[],
        output: &["ao"],
        action: MethodAction::Clients,
    },
    Method {
        name: "GetState",
        input: &[],
        output: &["u"],
        action: MethodAction::State,
    },
    Method {
        name: "Checkpoint",
        input: &["s"],
        output: &[],
        action: MethodAction::Checkpoint,
    },
    Method {
        name: "Logout",
        input: &["b", "b"],
        output: &[],
        action: MethodAction::EndSession(EndSessionAction::Logout),
    },
    Method {
        name: "Shutdown",
        input: &["b"],
        output: &[],
        action: MethodAction::EndSession(EndSessionAction::Shutdown),
    },
    Method {
        name: "CanShutdown",
        input: &[],
        output: &["b"],
        action: MethodAction::Capability(SystemAction::Shutdown),
    },
    Method {
        name: "Restart",
        input: &["b"],
        output: &[],
        action: MethodAction::EndSession(EndSessionAction::Restart),
    },
    Method {
        name: "CanRestart",
        input: &[],
        output: &["b"],
        action: MethodAction::Capability(SystemAction::Restart),
    },
    Method {
        name: "Suspend",
        input: &[],
        output: &[],
        action: MethodAction::Sleep(SystemAction::Suspend),
    },
    Method {
        name: "CanSuspend",
        input: &[],
        output: &["b"],
        action: MethodAction::Capability(SystemAction::Suspend),
    },
    Method {
        name: "Hibernate",
        input: &[],
        output: &[],
        action: MethodAction::Sleep(SystemAction::Hibernate),
    },
    Method {
        name: "CanHibernate",
        input: &[],
        output: &["b"],
        action: MethodAction::Capability(SystemAction::Hibernate),
    },
    Method {
        name: "HybridSleep",
        input: &[],
        output: &[],
        action: MethodAction::Sleep(SystemAction::HybridSleep),
    },
    Method {
        name: "CanHybridSleep",
        input: &[],
        output: &["b"],
        action: MethodAction::Capability(SystemAction::HybridSleep),
    },
    Method {
        name: "SwitchUser",
        input: &[],
        output: &[],
        action: MethodAction::SwitchUser,
    },
    Method {
        name: "RegisterClient",
        input: &["s", "s"],
        output: &["o"],
        action: MethodAction::Register,
    },
    Method {
        name: "UnregisterClient",
        input: &["o"],
        output: &[],
        action: MethodAction::Unregister,
    },
    Method {
        name: "Inhibit",
        input: &["s", "u", "s", "u"],
        output: &["u"],
        action: MethodAction::Inhibit,
    },
    Method {
        name: "Uninhibit",
        input: &["u"],
        output: &[],
        action: MethodAction::Uninhibit,
    },
    Method {
        name: "IsInhibited",
        input: &["u"],
        output: &["b"],
        action: MethodAction::IsInhibited,
    },
    Method {
        name: "Lock",
        input: &[],
        output: &["b"],
        action: MethodAction::Lock,
    },
];

pub fn introspection() -> String {
    let mut xml = format!("<node name=\"{PATH}\"><interface name=\"{INTERFACE}\">");
    for method in METHODS {
        xml.push_str(&format!("<method name=\"{}\">", method.name));
        for (direction, arguments) in [("in", method.input), ("out", method.output)] {
            for signature in arguments {
                xml.push_str(&format!(
                    "<arg direction=\"{direction}\" type=\"{signature}\"/>"
                ));
            }
        }
        let implemented = true;
        xml.push_str(&format!("<annotation name=\"org.hexface.Session.Implemented\" value=\"{implemented}\"/></method>"));
    }
    for (name, signatures) in [
        ("StateChanged", &["u", "u"][..]),
        ("ClientRegistered", &["o"][..]),
        ("ShutdownCancelled", &[][..]),
    ] {
        xml.push_str(&format!("<signal name=\"{name}\">"));
        for signature in signatures {
            xml.push_str(&format!("<arg type=\"{signature}\"/>"));
        }
        xml.push_str("</signal>");
    }
    xml.push_str(&format!("</interface><interface name=\"{INTROSPECTABLE}\"><method name=\"Introspect\"><arg direction=\"out\" type=\"s\"/></method></interface><interface name=\"{PEER}\"><method name=\"Ping\"/></interface><interface name=\"{NATIVE_INTERFACE}\"><method name=\"GetCapabilities\"><arg direction=\"out\" type=\"s\"/></method><method name=\"GetStatus\"><arg direction=\"out\" type=\"s\"/></method><method name=\"GetRunningClients\"><arg direction=\"out\" type=\"s\"/></method><method name=\"SetClientPreferences\"><arg direction=\"in\" type=\"s\"/><arg direction=\"in\" type=\"y\"/><arg direction=\"in\" type=\"y\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"TerminateClient\"><arg direction=\"in\" type=\"s\"/><arg direction=\"in\" type=\"b\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"GetActionCapabilities\"><arg direction=\"out\" type=\"s\"/></method><method name=\"GetPolicy\"><arg direction=\"out\" type=\"s\"/></method><method name=\"Authorize\"><arg direction=\"in\" type=\"s\"/><arg direction=\"in\" type=\"b\"/><arg direction=\"in\" type=\"t\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"GetSavedSessions\"><arg direction=\"out\" type=\"s\"/></method><method name=\"RemoveSavedSessions\"><arg direction=\"in\" type=\"t\"/><arg direction=\"in\" type=\"s\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"ChooseSavedSession\"><arg direction=\"in\" type=\"t\"/><arg direction=\"in\" type=\"s\"/><arg direction=\"in\" type=\"t\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"SaveCurrentSession\"><arg direction=\"in\" type=\"s\"/><arg direction=\"out\" type=\"s\"/></method><method name=\"GetSessionPreferences\"><arg direction=\"out\" type=\"s\"/></method><method name=\"SetSessionPreference\"><arg direction=\"in\" type=\"s\"/><arg direction=\"in\" type=\"b\"/><arg direction=\"in\" type=\"b\"/><arg direction=\"in\" type=\"t\"/><arg direction=\"out\" type=\"s\"/></method></interface></node>"));
    xml
}

const CLIENT_METHODS: &[(&str, &str, &str)] = &[
    ("GetID", "", "s"),
    ("GetState", "", "u"),
    ("GetAllSmProperties", "", "a{sv}"),
    ("GetSmProperties", "as", "a{sv}"),
    ("SetSmProperties", "a{sv}", ""),
    ("DeleteSmProperties", "as", ""),
    ("Terminate", "", ""),
    ("EndSessionResponse", "bs", ""),
];

pub fn client_introspection(path: &str) -> String {
    let mut xml = format!("<node name=\"{path}\"><interface name=\"{CLIENT_INTERFACE}\">");
    for (name, input, output) in CLIENT_METHODS {
        xml.push_str(&format!("<method name=\"{name}\">"));
        for (direction, signature) in [("in", *input), ("out", *output)] {
            if signature == "bs" {
                xml.push_str(
                    "<arg direction=\"in\" type=\"b\"/><arg direction=\"in\" type=\"s\"/>",
                );
            } else if !signature.is_empty() {
                xml.push_str(&format!(
                    "<arg direction=\"{direction}\" type=\"{signature}\"/>"
                ));
            }
        }
        let implemented = true;
        xml.push_str(&format!("<annotation name=\"org.hexface.Session.Implemented\" value=\"{implemented}\"/></method>"));
    }
    for (name, arguments) in [
        ("StateChanged", &["u", "u"][..]),
        ("SmPropertyChanged", &["s", "v"][..]),
        ("SmPropertyDeleted", &["s"][..]),
        ("QueryEndSession", &["u"][..]),
        ("EndSession", &["u"][..]),
        ("CancelEndSession", &[][..]),
        ("Stop", &[][..]),
    ] {
        xml.push_str(&format!("<signal name=\"{name}\">"));
        for argument in arguments {
            xml.push_str(&format!("<arg type=\"{argument}\"/>"));
        }
        xml.push_str("</signal>");
    }
    xml.push_str(&format!("</interface><interface name=\"{INTROSPECTABLE}\"><method name=\"Introspect\"><arg direction=\"out\" type=\"s\"/></method></interface><interface name=\"{PEER}\"><method name=\"Ping\"/></interface></node>"));
    xml
}

fn owner(bus: &mut DesktopBusConnection) -> io::Result<Option<String>> {
    let reply = bus
        .call_timeout(
            BUS,
            BUS_PATH,
            BUS,
            "GetNameOwner",
            vec![BusValue::String(SERVICE.into())],
            IO_TIMEOUT,
        )
        .map_err(other)?;
    match (reply.kind, reply.body.as_slice()) {
        (BusMessageKind::MethodReturn, [BusValue::String(name)]) if name.starts_with(':') => {
            Ok(Some(name.clone()))
        }
        (BusMessageKind::Error, _) if reply.error_name.as_deref() == Some(NO_OWNER) => Ok(None),
        _ => Err(io::Error::other("Session manager authority query failed")),
    }
}

struct PendingCheckpoint {
    generation: u64,
    target: CheckpointTarget,
    shutdown: bool,
    members: Vec<(String, ClientTransport)>,
    saved: BTreeMap<String, CheckpointClient>,
}

/// The D-Bus daemon leases the name to this connection's unique identity, without replacement
/// or queueing. Closing only this connection cannot release a later owner's name or delete files.
pub struct ManagerService {
    bus: Option<DesktopBusConnection>,
    unique: String,
    admission: SessionAdmission,
    core: ManagerCore,
    next_policy: Instant,
    activation: Option<Value>,
    supervision: Value,
    startup: Option<StartupExecutor>,
    managed_power: bool,
    packaged_login: bool,
    autostart: Option<AutostartInventory>,
    hooks: Option<AutostartRunner>,
    accessibility: Option<AccessibilityGate>,
    agents: Option<AgentServices>,
    compatibility: Option<CompatibilityServices>,
    services_environment: Option<SessionEnvironment>,
    services_activation: bool,
    ice: Option<IceServer>,
    saves: SaveCoordinator,
    legacy: Option<LegacyCapture>,
    legacy_barrier: Option<u64>,
    checkpoint: Option<PendingCheckpoint>,
    completed_checkpoint: Option<CheckpointResult>,
    checkpoint_storage: Value,
    restore_selection: Option<SavedSession>,
    lifecycle: LifecycleRunner,
    lifecycle_pending: BTreeMap<String, LifecycleCommand>,
    lifecycle_error: Option<String>,
    wm_bridge: Value,
    pending_layout: Option<(Instant, Instant, u64, crate::wm_session::SessionBook)>,
    inhibitors: InhibitorRegistry,
    end_sessions: EndSessionCoordinator,
    system_backend: Option<SystemBackend>,
    power_observation: Option<SystemObservation>,
    offline_observation: Option<OfflineObservation>,
    update_status: Value,
    hook_status: Value,
    end_hook_save: Option<u64>,
    system_status: Value,
    capability_status: Value,
    shutdown_progress: Option<ShutdownProgress>,
    sleep_progress: Option<SleepProgress>,
    next_sleep: u64,
    exit_requested: bool,
    bootstrap_alive: bool,
    client_terminations: BTreeMap<String, ClientTermination>,
    client_editor_result: Value,
    saved_editor_sequence: u64,
    saved_editor_observation: Option<(u64, SessionCatalog)>,
}

impl ManagerService {
    pub fn acquire(
        admission: SessionAdmission,
        mut bus: DesktopBusConnection,
        inherited: Option<&str>,
    ) -> io::Result<Self> {
        let core = ManagerCore::new(&admission.config.limits)?;
        if owner(&mut bus)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Another session manager owns this bus",
            ));
        }
        match InheritedManager::inspect(inherited)? {
            InheritedManager::Absent => (),
            InheritedManager::StaleLocalEndpoints => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Inherited SESSION_MANAGER has missing local endpoints; explicit environment handoff is required",
                ));
            }
            InheritedManager::UnverifiedEndpoints => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Inherited SESSION_MANAGER may identify a live ICE manager; refusing implicit takeover",
                ));
            }
        }
        bus.add_match(&format!("type='signal',sender='{BUS}',interface='{BUS}',path='{BUS_PATH}',member='NameOwnerChanged'")).map_err(other)?;
        if bus.request_name(SERVICE, DO_NOT_QUEUE).map_err(other)? != PRIMARY_OWNER {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Another manager acquired the session name",
            ));
        }
        let unique = bus.unique_name().to_owned();
        let mut service = Self {
            bus: Some(bus),
            unique,
            admission,
            core,
            next_policy: Instant::now(),
            activation: None,
            supervision: json!([]),
            startup: None,
            managed_power: false,
            packaged_login: false,
            autostart: None,
            hooks: None,
            accessibility: None,
            agents: None,
            compatibility: None,
            services_environment: None,
            services_activation: false,
            ice: None,
            saves: SaveCoordinator::default(),
            legacy: None,
            legacy_barrier: None,
            checkpoint: None,
            completed_checkpoint: None,
            checkpoint_storage: json!({"persisted":false,"error":null}),
            restore_selection: None,
            lifecycle: LifecycleRunner::default(),
            lifecycle_pending: BTreeMap::new(),
            lifecycle_error: None,
            wm_bridge: json!({"available":false,"state":"not-requested"}),
            pending_layout: None,
            inhibitors: InhibitorRegistry::new()?,
            end_sessions: EndSessionCoordinator::default(),
            system_backend: None,
            power_observation: None,
            offline_observation: None,
            update_status: json!({"state":"not-requested","queued":false}),
            hook_status: json!({"state":"not-requested"}),
            end_hook_save: None,
            capability_status: json!({"state":"not-requested"}),
            system_status: json!({"backend":"logind","state":"not-requested","fallbacks":false}),
            shutdown_progress: None,
            sleep_progress: None,
            next_sleep: 0,
            exit_requested: false,
            bootstrap_alive: false,
            client_terminations: BTreeMap::new(),
            client_editor_result: json!({"state":"not-requested"}),
            saved_editor_sequence: 0,
            saved_editor_observation: None,
        };
        service.ensure_authority()?;
        Ok(service)
    }

    fn ensure_authority(&mut self) -> io::Result<()> {
        let result = match self.bus.as_mut() {
            Some(bus) => owner(bus).and_then(|current| {
                if current.as_deref() == Some(&self.unique) {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Session manager authority lost",
                    ))
                }
            }),
            None => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Session manager is retired",
            )),
        };
        if result.is_err() {
            self.retire();
        }
        result
    }

    pub fn retire(&mut self) {
        self.legacy.take();
        self.ice.take();
        self.startup.take();
        self.hooks.take();
        self.accessibility.take();
        self.compatibility.take();
        self.agents.take();
        self.services_environment.take();
        self.bus.take();
    }

    pub fn state(&self) -> ManagerState {
        self.core.state()
    }

    pub fn status(&self) -> Value {
        json!({"version":CONFIG_VERSION,"owner":self.bus.as_ref().map(|_| &self.unique),
            "capabilities":SessionCapabilities::for_configuration(&self.admission.config).value(),"state":self.core.state() as u32,"state_name":self.core.state().name(),"admission":self.admission.value(),
            "clients":self.core.clients(),"stage":"native startup, shared protocols, durable checkpoint/restore and layout; explicit system-action policy adds bounded Stop/Die cleanup, manager exit and authorized logind power/sleep","client_registry":self.core.registry.value(),"client_editor_result":self.client_editor_result,
            "inhibitors":self.inhibitors.value(),"end_session":self.end_sessions.value(),"implemented_methods":METHODS.iter().map(|m|m.name).collect::<Vec<_>>(),
            "application_launches":self.supervision.as_array().is_some_and(|children|!children.is_empty()) || self.startup.as_ref().is_some_and(StartupExecutor::has_children) || self.hooks.as_ref().is_some_and(AutostartRunner::has_launches),"xsmp_server":self.ice.is_some(),"ice":self.ice.as_ref().map(IceServer::value),"save_callbacks":self.saves.value(),"checkpoint":self.checkpoint.as_ref().map(|c| json!({"generation":c.generation,"name":c.target.name,"explicit":c.target.explicit,"policy_revision":c.target.policy_revision})),"last_checkpoint":self.completed_checkpoint.as_ref().map(|c|json!({"generation":c.generation,"name":c.target.name,"explicit":c.target.explicit,"policy_revision":c.target.policy_revision,"success":c.success,"persisted":self.checkpoint_storage["persisted"],"storage_error":self.checkpoint_storage["error"],"legacy_clients":c.legacy.len(),"clients":c.clients.iter().map(|client|json!({"id":client.id,"path":client.path})).collect::<Vec<_>>()})),"legacy_save":self.legacy.as_ref().map(LegacyCapture::value),"session_store":SessionStore::for_configuration(&self.admission.configuration),"restore_selection":self.restore_selection.as_ref().map(|s|json!({"name":s.name,"revision":s.revision,"last_access":s.last_access})),"wm_bridge":self.wm_bridge,"command_lifecycle":{"enabled":self.admission.config.features.command_lifecycle,"runner":self.lifecycle.value(),"pending":self.lifecycle_pending.len(),"error":self.lifecycle_error},"system_actions":self.admission.config.features.system_actions,"system_backend":self.system_status,"capability_observation":self.capability_status,"offline_updates":self.update_status,"action_hooks":self.hook_status,"termination":self.shutdown_progress.as_ref().map(ShutdownProgress::value),"sleep":self.sleep_progress.as_ref().map(SleepProgress::value),"exit_requested":self.exit_requested,
            "policy":self.admission.policy.value(),"activation":self.activation,"supervised_children":self.supervision,"startup":self.startup.as_ref().map(StartupExecutor::value),"autostart":self.autostart.as_ref().map(AutostartInventory::value),"autostart_execution":self.hooks.as_ref().map(AutostartRunner::value),"accessibility":self.accessibility.as_ref().map(AccessibilityGate::value),"agents":self.agents.as_ref().map(AgentServices::value),"compatibility":self.compatibility.as_ref().map(CompatibilityServices::value)})
    }

    /// Prepare optional session services once, before environment publication and child launch.
    /// Returned values belong only to this session plan; inherited process state is unchanged.
    pub fn prepare_services(
        &mut self,
        mut environment: SessionEnvironment,
    ) -> io::Result<SessionEnvironment> {
        self.ensure_authority()?;
        if self.admission.config.features.restore {
            environment.set("HEXFACE_SESSION_MANAGED", "1")?;
        }
        if environment.get("DISPLAY").and_then(|value| value.to_str())
            != Some(self.admission.display.as_str())
        {
            return Err(invalid("Service environment differs from admitted display"));
        }
        if !self.admission.config.startup.enabled && !self.admission.config.features.xsmp {
            return Ok(environment);
        }
        if let Some(prepared) = &self.services_environment {
            return Ok(prepared.clone());
        }
        if self.state() != ManagerState::Startup {
            return Err(invalid("Session services require startup state"));
        }
        let (settings, properties) = self.admission.policy.startup_snapshot()?;
        let ice = if self.admission.config.features.xsmp {
            if settings.booleans.get("/security/EnableTcp") == Some(&true) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Native ICE supports authenticated local Unix transport only",
                ));
            }
            Some(IceServer::start(
                &mut environment,
                self.admission.config.limits.clients,
                self.admission.config.limits.requests_per_tick,
            )?)
        } else {
            None
        };
        let agents = AgentServices::start(
            self.admission.config.features.agents,
            &properties,
            &mut environment,
        )?;
        let compatibility = CompatibilityServices::start(
            &settings,
            &mut environment,
            &self.admission.display,
            self.admission.screens,
        )?;
        self.services_activation =
            self.admission.config.features.agents || settings.booleans["/compat/LaunchGNOME"];
        self.ice = ice;
        self.agents = Some(agents);
        self.compatibility = Some(compatibility);
        self.services_environment = Some(environment.clone());
        Ok(environment)
    }

    pub fn begin_startup(
        &mut self,
        environment: SessionEnvironment,
        shared_config: &std::path::Path,
    ) -> io::Result<()> {
        self.ensure_authority()?;
        if !self.admission.config.startup.enabled
            || self.startup.is_some()
            || self.state() != ManagerState::Startup
        {
            return Err(invalid("Startup disabled or already begun"));
        }
        let environment = self.prepare_services(environment)?;
        let (settings, properties) = self.admission.policy.startup_snapshot()?;
        let executable = std::env::current_exe()?;
        let use_native_defaults = self.packaged_login
            && !settings.locked.contains("/general/FailsafeSessionName");
        let mut plan = if self.admission.config.features.restore {
            let store = self.session_store()?;
            let catalog = store.catalog()?;
            let selected = if let Some(observed) = self.restore_selection.take() {
                self.validate_restore_target(&observed)?;
                Some(store.select(&observed, session_timestamp()?)?)
            } else if !catalog.sessions.is_empty() && settings.booleans["/chooser/AlwaysDisplay"] {
                self.choose_session(&store, &catalog)?
            } else {
                catalog
                    .sessions
                    .iter()
                    .find(|session| session.name == settings.session_name)
                    .map(|session| store.select(session, session_timestamp()?))
                    .transpose()?
            };
            if let Some(selected) = selected {
                self.restore_layout(&selected)?;
                let plan =
                    selected.startup_plan(&self.local_hostname()?, self.admission.screens)?;
                self.restore_selection = Some(selected);
                plan
            } else {
                self.arm_layout(None, catalog.revision.max(1))?;
                let (settings, properties) = self.admission.policy.startup_snapshot()?;
                if self.packaged_login && !settings.locked.contains("/general/FailsafeSessionName") {
                    StartupPlan::hexface(&executable, shared_config)?
                } else {
                    StartupPlan::select(None, &settings, &properties, self.admission.screens)?
                }
            }
        } else if use_native_defaults {
            StartupPlan::hexface(&executable, shared_config)?
        } else {
            startup::load_plan(
                &self.admission.config.startup,
                &settings,
                &properties,
                &environment,
                &self.admission.display,
                self.admission.screens,
                &executable,
                shared_config,
                &self.admission.config.children,
            )?
        };
        if self.admission.config.features.restore || use_native_defaults {
            plan.prepare(
                &executable,
                shared_config,
                &environment,
                &self.admission.config.children,
            )?;
        }
        if plan.clients.len() > self.admission.config.limits.clients {
            return Err(invalid("Startup exceeds configured client limit"));
        }
        let mut hooks = AutostartRunner::new(environment.clone(), self.admission.display.clone())?;
        let assistive = settings.booleans["/general/StartAssistiveTechnologies"];
        let launches = if assistive {
            hooks.dispatch(1, RunHook::Login, true)?
        } else {
            json!({"enabled":false})
        };
        self.accessibility = Some(AccessibilityGate::new(
            assistive,
            &environment,
            &self.admission.display,
            launches,
            Instant::now(),
        )?);
        self.hooks = Some(hooks);
        self.startup = Some(StartupExecutor::new(
            plan,
            1,
            self.admission.config.startup.timeout,
            environment,
            self.admission.display.clone(),
            Instant::now(),
        )?);
        self.poll_startup()
    }

    /// Authenticated future D-Bus/XSMP providers forward only a live owned child identity.
    /// This hook releases a startup barrier without inventing a public registered client object.
    pub fn startup_registered(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        self.ensure_authority()?;
        self.startup
            .as_mut()
            .ok_or_else(|| invalid("Startup is not active"))?
            .registered(ticket, pid)
    }

    fn poll_startup(&mut self) -> io::Result<()> {
        // A managed login starts the WM as its first startup client. A saved
        // layout can arrive before the manager has advertised its X11 owner.
        if self
            .pending_layout
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.0)
            && let Some((_, deadline, generation, book)) = self.pending_layout.take()
        {
            match crate::wm_session::transfer_layout(
                &self.admission.display,
                generation,
                crate::wm_session::RESTORE,
                Some(book.clone()),
            ) {
                Ok(Some(_)) => {
                    self.wm_bridge = json!({"available":true,"state":"armed-after-wm-start","generation":generation,"windows":book.windows.len()})
                }
                Ok(None) if Instant::now() < deadline => {
                    self.pending_layout = Some((
                        Instant::now() + Duration::from_millis(150),
                        deadline,
                        generation,
                        book,
                    ))
                }
                Ok(None) => {
                    self.wm_bridge = json!({"available":false,"state":"restore-unavailable"})
                }
                Err(e) => {
                    self.wm_bridge =
                        json!({"available":true,"state":"restore-failed","error":e.to_string()})
                }
            }
        }
        if self.startup.is_none() {
            return Ok(());
        }
        if !self.admission.policy.available() {
            return Err(io::Error::other("Required session policy unavailable"));
        }
        if let Some(agents) = &mut self.agents {
            agents.poll()?;
        }
        if let Some(compatibility) = &mut self.compatibility {
            compatibility.poll()?;
        }
        if let Some(hooks) = &mut self.hooks {
            hooks.poll()?;
        }
        if let Some(accessibility) = &mut self.accessibility {
            if !accessibility.poll(Instant::now())? {
                return Ok(());
            }
        }
        if let Some(startup) = &mut self.startup {
            if startup.poll(Instant::now())? {
                let mut inventory = startup.inventory()?;
                if self.managed_power {
                    for entry in &mut inventory.entries {
                        if matches!(
                            entry.basename.as_str(),
                            "xfce4-power-manager.desktop"
                                | "xfce4-screensaver.desktop"
                                | "hex-power-manager.desktop"
                                | "hex-screensaver.desktop"
                        ) {
                            entry.eligible = false;
                            entry.reason = "managed-power-provider".into();
                        }
                    }
                }
                if self.admission.config.features.autostart {
                    self.hooks.as_mut().unwrap().dispatch_inventory(
                        1,
                        RunHook::Login,
                        false,
                        inventory.clone(),
                    )?;
                }
                self.autostart = Some(inventory);
                self.transition(ManagerState::Idle)?;
            }
        }
        self.sync_registry()?;
        Ok(())
    }

    /// Accepted future action coordinators allocate a monotonically increasing generation.
    /// This API authorizes hooks only; it does not execute an OS action or client shutdown.
    pub fn run_action_hooks(
        &mut self,
        generation: u64,
        operation: PolicyOperation,
        allow_save: bool,
        revision: Option<u64>,
    ) -> io::Result<Value> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle || !self.admission.config.features.autostart {
            return Err(invalid(
                "Action hooks require an idle enabled startup session",
            ));
        }
        let hook = RunHook::for_operation(operation)?;
        self.admission
            .policy
            .authorize(operation, allow_save, revision)?;
        self.hooks
            .as_mut()
            .ok_or_else(|| invalid("Autostart runner unavailable"))?
            .dispatch(generation, hook, false)
    }

    pub fn cancel_action_hooks(&mut self, generation: u64) -> io::Result<()> {
        self.ensure_authority()?;
        self.hooks
            .as_mut()
            .ok_or_else(|| invalid("Autostart runner unavailable"))?
            .cancel(generation)
    }

    pub fn update_startup_restart_hint(
        &mut self,
        ticket: LaunchTicket,
        pid: u32,
        style: RestartStyle,
    ) -> io::Result<()> {
        self.ensure_authority()?;
        self.startup
            .as_mut()
            .ok_or_else(|| invalid("Startup is not active"))?
            .update_restart_hint(ticket, pid, style)
    }

    pub fn terminate_startup_client(&mut self, ticket: LaunchTicket, pid: u32) -> io::Result<()> {
        self.ensure_authority()?;
        self.startup
            .as_mut()
            .ok_or_else(|| invalid("Startup is not active"))?
            .terminate(ticket, pid)
    }

    pub fn capabilities(&mut self) -> io::Result<SessionCapabilities> {
        self.refresh_policy()?;
        Ok(self.observed_capabilities())
    }

    fn observed_capabilities(&mut self) -> SessionCapabilities {
        use SessionCapability as F;
        let mut manifest = SessionCapabilities::for_configuration(&self.admission.config);
        let settings = self.admission.policy.settings().clone();
        let ready = |value: &Value| {
            value["state"]
                .as_str()
                .is_some_and(|s| matches!(s, "owned" | "borrowed" | "reused-selected-gpg"))
        };
        manifest.observe(
            F::Dbus,
            true,
            Some(self.bus.is_some()),
            "Current native manager bus authority",
        );
        manifest.observe(
            F::Settings,
            true,
            Some(self.admission.policy.value()["available"] == true),
            "Native settings use the current Xfconf policy authority",
        );
        manifest.observe(
            F::Xsmp,
            self.admission.config.features.xsmp,
            Some(self.ice.is_some()),
            "Authenticated local Unix ICE server must be running",
        );
        manifest.observe(
            F::LegacySave,
            self.admission.config.features.legacy_save,
            Some(self.legacy.is_some()),
            "Legacy X11 capture must be prepared",
        );
        manifest.observe(
            F::Store,
            true,
            None,
            "Store paths and write permission are validated when requested",
        );
        manifest.observe(
            F::Restore,
            self.admission.config.features.restore,
            Some(self.admission.config.features.restore && self.admission.config.startup.enabled),
            "Restore coordinator validates selected data before launch",
        );
        manifest.observe(
            F::Autostart,
            self.admission.config.features.autostart,
            Some(self.hooks.is_some()),
            "Current owned autostart runner",
        );
        manifest.observe(
            F::CommandLifecycle,
            self.admission.config.features.command_lifecycle,
            Some(self.admission.config.features.command_lifecycle),
            "Only explicitly admitted owned lifecycle jobs",
        );
        let agents = self
            .agents
            .as_ref()
            .map(AgentServices::value)
            .unwrap_or(Value::Null);
        for (feature, key) in [(F::SshAgent, "ssh"), (F::GpgAgent, "gpg")] {
            let selected =
                self.admission.config.features.agents && agents[key]["state"] != "disabled";
            manifest.observe(feature,selected,Some(ready(&agents[key])),"Requires the selected, validated agent socket/helper; unknown helpers are not assumed compatible");
        }
        let compatibility = self
            .compatibility
            .as_ref()
            .map(CompatibilityServices::value)
            .unwrap_or(Value::Null);
        manifest.observe(
            F::Gnome,
            settings.booleans["/compat/LaunchGNOME"],
            Some(ready(&compatibility["gnome"]["keyring"])),
            "Selected GNOME keyring adapter; unavailable helpers remain unavailable",
        );
        manifest.observe(
            F::Kde,
            settings.booleans["/compat/LaunchKDE"],
            Some(ready(&compatibility["kde"])),
            "Source adapter requires kdeinit4; other helper versions are not substituted",
        );
        let accessibility = self
            .accessibility
            .as_ref()
            .map(AccessibilityGate::value)
            .unwrap_or(Value::Null);
        manifest.observe(
            F::Accessibility,
            settings.booleans["/general/StartAssistiveTechnologies"],
            Some(accessibility["state"] == "Ready"),
            "Requires the acknowledged accessibility startup gate",
        );
        let actions = self.action_capabilities();
        let enabled = self.admission.config.features.system_actions;
        let power = [
            "restart",
            "shutdown",
            "suspend",
            "hibernate",
            "hybrid_sleep",
        ]
        .iter()
        .any(|key| actions[*key]["available"] == true);
        manifest.observe(
            F::Logind,
            enabled,
            Some(power),
            "Current logind capabilities, permissions and inhibitors; actions recheck them",
        );
        manifest.observe(
            F::ScreenLock,
            enabled,
            Some(actions["lock"]["available"] == true),
            "Requires a current acknowledged locker and policy permission",
        );
        manifest.observe(
            F::UserSwitch,
            enabled,
            Some(actions["switch_user"]["available"] == true),
            "Requires the selected display-manager seat and policy permission",
        );
        manifest.observe(
            F::OfflineUpdates,
            enabled,
            Some(actions["offline_backend_available"] == true),
            "Requires current PackageKit authority; prepared updates are separate state",
        );
        manifest
    }

    fn session_preferences(&mut self) -> io::Result<Value> {
        self.refresh_policy()?;
        let mut value = self.admission.policy.general_preferences();
        let compatibility = self
            .compatibility
            .as_ref()
            .map(CompatibilityServices::value)
            .unwrap_or(Value::Null);
        let accessibility = self
            .accessibility
            .as_ref()
            .map(AccessibilityGate::value)
            .unwrap_or(Value::Null);
        if let Some(rows) = value["rows"].as_array_mut() {
            for row in rows {
                let current = match row["path"].as_str().unwrap_or_default() {
                    "/chooser/AlwaysDisplay" if !self.admission.config.features.restore => {
                        "Saved-session restore is not enabled in this session."
                    }
                    "/shutdown/LockScreen" if !self.admission.config.features.system_actions => {
                        "Sleep actions are not enabled in this session."
                    }
                    "/compat/LaunchGNOME" => {
                        match compatibility["gnome"]["keyring"]["state"].as_str() {
                            Some("unavailable" | "failed" | "exited") => {
                                "GNOME keyring is currently unavailable."
                            }
                            Some(_) => {
                                "GNOME compatibility was started; optional service status is checked at use."
                            }
                            None => "GNOME compatibility was not started in this session.",
                        }
                    }
                    "/compat/LaunchKDE" => match compatibility["kde"]["state"].as_str() {
                        Some("unavailable" | "failed" | "exited") => {
                            "KDE compatibility is currently unavailable."
                        }
                        Some("disabled") | None => {
                            "KDE compatibility was not started in this session."
                        }
                        Some(_) => "KDE compatibility is available in this session.",
                    },
                    "/general/StartAssistiveTechnologies" => {
                        match accessibility["state"].as_str() {
                            Some("Ready") => "The accessibility startup gate is ready.",
                            Some("Waiting") => "Waiting for the accessibility startup gate.",
                            Some("TimedOut") => {
                                "Accessibility startup services are currently unavailable."
                            }
                            _ => "Accessibility startup was not enabled in this session.",
                        }
                    }
                    _ => "",
                };
                if !current.is_empty() {
                    row["scope"] = json!(format!(
                        "{} {current}",
                        row["scope"].as_str().unwrap_or_default()
                    ));
                }
            }
        }
        value["features"] = self.admission.config.value()["features"].clone();
        value["capabilities"] = self.observed_capabilities().value();
        value["runtime"] = json!({"compatibility":self.compatibility.as_ref().map(CompatibilityServices::value),
            "accessibility":self.accessibility.as_ref().map(AccessibilityGate::value),
            "system":self.system_status});
        Ok(value)
    }

    fn observe_saved_sessions(&mut self) -> io::Result<Value> {
        self.refresh_policy()?;
        let catalog = self.session_store()?.catalog()?;
        self.saved_editor_sequence = self
            .saved_editor_sequence
            .checked_add(1)
            .ok_or_else(|| invalid("Editor observation exhausted"))?;
        self.saved_editor_observation = Some((self.saved_editor_sequence, catalog.clone()));
        Ok(
            json!({"receipt":self.saved_editor_sequence,"catalog":serde_json::from_slice::<Value>(&catalog.bytes()?).map_err(other)?,
            "policy":self.admission.policy.value(),"owner":self.unique}),
        )
    }

    fn saved_editor_catalog(&self, receipt: u64) -> io::Result<SessionCatalog> {
        self.saved_editor_observation
            .as_ref()
            .filter(|(generation, _)| *generation == receipt)
            .map(|(_, catalog)| catalog.clone())
            .ok_or_else(|| invalid("Saved editor observation expired; reload"))
    }

    fn remove_editor_sessions(&mut self, receipt: u64, names: &str) -> io::Result<Value> {
        self.authorize(PolicyOperation::Checkpoint, false, None)?;
        if self.state() != ManagerState::Idle || self.saves.busy() {
            return Err(invalid(
                "Cannot remove saved sessions during a session operation",
            ));
        }
        let names: Vec<String> = serde_json::from_str(names).map_err(other)?;
        let catalog = self.saved_editor_catalog(receipt)?;
        self.session_store()?.remove_selected(&catalog, &names)?;
        self.saved_editor_observation = None;
        self.observe_saved_sessions()
    }

    fn choose_editor_session(
        &mut self,
        receipt: u64,
        name: &str,
        revision: u64,
    ) -> io::Result<Value> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle || self.saves.busy() {
            return Err(invalid(
                "Cannot change saved selection during a session operation",
            ));
        }
        let catalog = self.saved_editor_catalog(receipt)?;
        self.session_store()?.admit_selection(&catalog, name, || {
            self.admission.policy.choose_saved(name, revision)
        })?;
        self.observe_saved_sessions()
            .map_err(|e| invalid(format!("Session choice may have applied; reload: {e}")))
    }

    pub fn refresh_policy(&mut self) -> io::Result<Value> {
        self.ensure_authority()?;
        self.next_policy = Instant::now() + POLICY_REFRESH;
        self.admission.policy.refresh()?;
        Ok(self.admission.policy.value())
    }

    pub fn authorize(
        &mut self,
        operation: PolicyOperation,
        allow_save: bool,
        expected: Option<u64>,
    ) -> io::Result<PolicyDecision> {
        self.ensure_authority()?;
        let decision = self
            .admission
            .policy
            .authorize(operation, allow_save, expected)?;
        if !self.inhibitors.permits(operation) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session action is inhibited",
            ));
        }
        Ok(decision)
    }

    fn publish(&mut self, candidate: ManagerCore, events: Vec<ManagerEvent>) -> io::Result<()> {
        self.ensure_authority()?;
        for event in events {
            let (member, body) = match event {
                ManagerEvent::StateChanged { old, new } => (
                    "StateChanged",
                    vec![BusValue::U32(old as u32), BusValue::U32(new as u32)],
                ),
                ManagerEvent::ClientRegistered(path) => {
                    ("ClientRegistered", vec![BusValue::ObjectPath(path)])
                }
                ManagerEvent::ShutdownCancelled => ("ShutdownCancelled", vec![]),
            };
            if let Err(error) = self
                .bus
                .as_mut()
                .unwrap()
                .signal(PATH, INTERFACE, member, body)
            {
                self.retire();
                return Err(other(error));
            }
        }
        self.core = candidate;
        Ok(())
    }

    pub fn transition(&mut self, state: ManagerState) -> io::Result<()> {
        let mut next = self.core.clone();
        let events = next.transition(state)?;
        self.publish(next, events)?;
        if let Some(startup) = &mut self.startup {
            startup.quiesce(!matches!(state, ManagerState::Startup | ManagerState::Idle));
        }
        Ok(())
    }

    pub fn client_registered(&mut self, path: &str) -> io::Result<()> {
        let mut next = self.core.clone();
        let events = next.client_registered(path)?;
        self.publish(next, events)
    }

    pub fn client_disconnected(&mut self, path: &str) -> io::Result<()> {
        self.ensure_authority()?;
        self.remove_client(path)
    }

    fn sync_registry(&mut self) -> io::Result<()> {
        let Some(startup) = &self.startup else {
            return Ok(());
        };
        let slots = startup.registration_slots();
        for (client, ticket, pid, source) in slots {
            let process = pid.and_then(|pid| {
                std::fs::metadata(format!("/proc/{pid}"))
                    .ok()
                    .and_then(|metadata| {
                        use std::os::unix::fs::MetadataExt;
                        ProcessIdentity::read(pid, metadata.uid()).ok()
                    })
            });
            let id = client.previous_id.as_deref().unwrap_or(&client.id);
            let mut properties = self
                .restore_selection
                .as_ref()
                .and_then(|session| session.clients.iter().find(|saved| saved.id == id))
                .map(|saved| saved.properties.clone())
                .unwrap_or_default();
            let mut values = vec![
                (
                    "RestartCommand".into(),
                    SmValue::Strings(client.command.clone()),
                ),
                ("Program".into(), SmValue::String(client.command[0].clone())),
                ("_GSM_Priority".into(), SmValue::Byte(client.priority)),
                (
                    "RestartStyleHint".into(),
                    SmValue::Byte(client.restart_hint),
                ),
            ];
            if let Some(directory) = client.directory {
                values.push((
                    "CurrentDirectory".into(),
                    SmValue::String(directory.to_string_lossy().into_owned()),
                ));
            }
            properties.set(values)?;
            self.core.registry.reserve(
                id,
                RestoreProvenance {
                    ticket,
                    source,
                    process,
                },
                properties,
            )?;
        }
        Ok(())
    }

    fn client_observation(&self, client: &SessionClient) -> Value {
        let properties = client
            .properties
            .entries()
            .map(|(name, value)| {
                let value = match value {
                    SmValue::String(s) => json!(s),
                    SmValue::Strings(v) => json!(v),
                    SmValue::Byte(n) => json!(n),
                };
                (name.clone(), value)
            })
            .collect::<serde_json::Map<_, _>>();
        let receipt=json!({"manager":self.unique,"path":client.path,"id":client.id,"transport":format!("{:?}",client.transport),"priority":client.properties.priority(),"restart_style":client.properties.restart_style()}).to_string();
        let name = match client.properties.get("Program") {
            Some(SmValue::String(s)) => s.as_str(),
            _ => client.app_id.as_str(),
        };
        json!({"path":client.path,"id":client.id,"name":name,"priority":client.properties.priority(),"restart_style":client.properties.restart_style(),"properties":properties,"receipt":receipt,"terminating":self.client_terminations.contains_key(&client.path),"force_supported":client.provenance.as_ref().is_some_and(|p|p.process.is_some())})
    }

    pub fn running_clients(&mut self) -> io::Result<Value> {
        self.ensure_authority()?;
        let value = json!({"owner":self.unique,"state":self.state() as u32,"clients":self.core.registry.clients().iter().filter(|c|c.phase==ClientPhase::Running).map(|c|self.client_observation(c)).collect::<Vec<_>>()});
        if value.to_string().len() > MAX_CLIENT_EDITOR_BYTES {
            return Err(invalid("Client editor inventory byte bound"));
        }
        Ok(value)
    }

    fn observed_client(&mut self, receipt: &str) -> io::Result<SessionClient> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle
            || self.saves.busy()
            || self.end_sessions.current().is_some()
            || self
                .sleep_progress
                .as_ref()
                .is_some_and(|s| s.result.is_none())
        {
            return Err(invalid("Client edit requires an available idle manager"));
        }
        if receipt.len() > MAX_REQUEST_BYTES / 2 {
            return Err(invalid("Client receipt bound"));
        }
        let observed: Value = serde_json::from_str(receipt).map_err(other)?;
        let path = observed["path"]
            .as_str()
            .ok_or_else(|| invalid("Client receipt path"))?;
        let client = self
            .core
            .registry
            .running(path)
            .ok_or_else(|| invalid("Selected client disappeared"))?;
        if self.client_observation(client)["receipt"] != receipt {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Selected client generation or preferences changed",
            ));
        }
        Ok(client.clone())
    }

    pub fn edit_client(&mut self, receipt: &str, priority: u8, restart: u8) -> io::Result<Value> {
        self.authorize(PolicyOperation::Checkpoint, true, None)?;
        let current = self.observed_client(receipt)?;
        if self.client_terminations.contains_key(&current.path) {
            return Err(invalid("Client is terminating"));
        }
        let mut properties = current.properties.clone();
        let events = properties.set(vec![
            ("_GSM_Priority".into(), SmValue::Byte(priority)),
            ("RestartStyleHint".into(), SmValue::Byte(restart)),
        ])?;
        if let Some(p) = &current.provenance {
            self.startup
                .as_mut()
                .ok_or_else(|| invalid("Owned startup unavailable"))?
                .update_properties(
                    p.ticket,
                    p.process
                        .ok_or_else(|| invalid("Owned process receipt missing"))?
                        .pid,
                    &properties,
                )?;
        }
        self.client_events(&current.path, events)?;
        self.core
            .registry
            .running_mut(&current.path)
            .unwrap()
            .properties = properties;
        let value = self.client_observation(self.core.registry.running(&current.path).unwrap());
        self.client_editor_result = json!({"state":"edited","path":current.path});
        Ok(value)
    }

    pub fn terminate_client(&mut self, receipt: &str, force: bool) -> io::Result<Value> {
        if !self.admission.config.features.system_actions {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Client termination requires system_actions opt-in",
            ));
        }
        self.authorize(PolicyOperation::Logout, false, None)?;
        let client = self.observed_client(receipt)?;
        if force {
            let p = client.provenance.as_ref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Cannot force a borrowed process",
                )
            })?;
            self.startup
                .as_mut()
                .ok_or_else(|| invalid("Owned startup unavailable"))?
                .terminate(
                    p.ticket,
                    p.process
                        .ok_or_else(|| invalid("Owned process receipt missing"))?
                        .pid,
                )?;
            self.remove_client(&client.path)?;
            self.client_terminations.remove(&client.path);
        } else {
            if self.client_terminations.contains_key(&client.path) {
                return Err(invalid("Client termination already admitted"));
            }
            let transport = client
                .transport
                .clone()
                .ok_or_else(|| invalid("Client has no protocol transport"))?;
            if let Some(p) = &client.provenance {
                self.startup
                    .as_mut()
                    .ok_or_else(|| invalid("Owned startup unavailable"))?
                    .suppress_restart(
                        p.ticket,
                        p.process
                            .ok_or_else(|| invalid("Owned process receipt missing"))?
                            .pid,
                    )?;
            }
            match &transport {
                ClientTransport::Dbus { .. } => {
                    self.bus
                        .as_mut()
                        .unwrap()
                        .signal(&client.path, CLIENT_INTERFACE, "Stop", vec![])
                        .map_err(other)?;
                }
                ClientTransport::Xsmp { connection, .. } => {
                    self.ice
                        .as_mut()
                        .ok_or_else(|| invalid("ICE endpoint missing"))?
                        .send(*connection, ice::SM_DIE, [0, 0], vec![])?;
                }
                _ => return Err(invalid("Unsupported client transport")),
            }
            self.client_terminations.insert(
                client.path.clone(),
                ClientTermination {
                    transport,
                    provenance: client.provenance,
                    deadline: Instant::now() + CLIENT_EXIT_TIMEOUT,
                },
            );
        }
        self.client_editor_result = json!({"state":if force{"owned-child-reaped"}else{"friendly-termination-requested"},"path":client.path,"force":force});
        Ok(self.client_editor_result.clone())
    }

    fn poll_client_terminations(&mut self) -> io::Result<()> {
        let now = Instant::now();
        for (
            path,
            ClientTermination {
                transport,
                provenance,
                deadline,
            },
        ) in self.client_terminations.clone()
        {
            let current = self.core.registry.running(&path);
            if current.is_some_and(|c| c.transport.as_ref() != Some(&transport)) {
                self.client_terminations.remove(&path);
                continue;
            }
            if current.is_none() && provenance.is_none() {
                self.client_editor_result = json!({"state":"client-disconnected","path":path});
                self.client_terminations.remove(&path);
                continue;
            }
            if now < deadline {
                continue;
            }
            let owned = provenance.is_some();
            let mut failed = false;
            if let Some(p) = provenance {
                if let (Some(startup), Some(process)) = (&mut self.startup, p.process) {
                    if let Err(error) = startup.terminate(p.ticket, process.pid) {
                        failed = true;
                        self.client_editor_result = json!({"state":"termination-cleanup-failed","path":path,"error":error.to_string()});
                    }
                }
            }
            if let Some(ClientTransport::Xsmp { connection, .. }) = self
                .core
                .registry
                .running(&path)
                .and_then(|c| c.transport.as_ref())
            {
                if let Some(ice) = &mut self.ice {
                    ice.close(*connection);
                }
            }
            if self.core.registry.running(&path).is_some() {
                self.remove_client(&path)?;
            }
            if !failed {
                self.client_editor_result = json!({"state":if owned{"owned-child-reaped"}else{"borrowed-protocol-retired"},"path":path});
            }
            self.client_terminations.remove(&path);
        }
        Ok(())
    }

    fn editor_caller(&mut self, request: &BusMessage) -> Result<(), (&'static str, &'static str)> {
        let (_, process) = self.credentials(request).map_err(|_| {
            (
                "org.freedesktop.DBus.Error.AccessDenied",
                "Current editor credentials required",
            )
        })?;
        let uid = std::fs::metadata("/proc/self")
            .map_err(|_| {
                (
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "Manager user unavailable",
                )
            })?
            .uid();
        if process.uid != uid {
            return Err((
                "org.freedesktop.DBus.Error.AccessDenied",
                "Editor must belong to the session user",
            ));
        }
        Ok(())
    }

    fn credentials(&mut self, request: &BusMessage) -> io::Result<(String, ProcessIdentity)> {
        let sender = request
            .sender
            .as_deref()
            .filter(|sender| sender.starts_with(':'))
            .ok_or_else(|| invalid("Missing unique sender"))?;
        let bus = self
            .bus
            .as_mut()
            .ok_or_else(|| invalid("Retired manager"))?;
        let mut credential = |method| -> io::Result<u32> {
            let reply = bus
                .call_timeout(
                    BUS,
                    BUS_PATH,
                    BUS,
                    method,
                    vec![BusValue::String(sender.into())],
                    IO_TIMEOUT,
                )
                .map_err(other)?;
            match (reply.kind, reply.body.as_slice()) {
                (BusMessageKind::MethodReturn, [BusValue::U32(value)]) => Ok(*value),
                _ => Err(invalid("Caller credentials unavailable")),
            }
        };
        let pid = credential("GetConnectionUnixProcessID")?;
        let uid = credential("GetConnectionUnixUser")?;
        let process = ProcessIdentity::read(pid, uid)?;
        if bus.get_name_owner(sender).map_err(other)? != sender || !process.is_current() {
            return Err(invalid("Caller disappeared during registration"));
        }
        Ok((sender.into(), process))
    }

    fn client_owner(
        &mut self,
        request: &BusMessage,
        path: &str,
    ) -> Result<ProcessIdentity, (&'static str, &'static str)> {
        if self.core.registry.running(path).is_none() {
            return Err((UNKNOWN_OBJECT, "Unknown session client"));
        }
        let (sender, process) = self.credentials(request).map_err(|_| {
            (
                "org.freedesktop.DBus.Error.AccessDenied",
                "Current caller credentials required",
            )
        })?;
        if !self
            .core
            .registry
            .running(path)
            .is_some_and(|client| client.owned_by(&sender, process))
        {
            return Err((
                "org.freedesktop.DBus.Error.AccessDenied",
                "Caller does not own this client generation",
            ));
        }
        Ok(process)
    }

    fn register_client(
        &mut self,
        request: &BusMessage,
    ) -> Result<Vec<BusValue>, (&'static str, &'static str)> {
        if !matches!(self.state(), ManagerState::Startup | ManagerState::Idle)
            || self.saves.global_active()
        {
            return Err((
                "org.xfce.Session.Error.BadState",
                "Registration requires startup or idle state",
            ));
        }
        let [BusValue::String(app_id), BusValue::String(startup_id)] = request.body.as_slice()
        else {
            unreachable!()
        };
        let (sender, process) = self.credentials(request).map_err(|_| {
            (
                "org.freedesktop.DBus.Error.AccessDenied",
                "Authenticated live sender required",
            )
        })?;
        self.sync_registry()
            .map_err(|_| (LIMITS_EXCEEDED, "Startup registry admission failed"))?;
        let mut next = self.core.clone();
        let path = next
            .registry
            .register(
                app_id,
                startup_id,
                ClientTransport::Dbus { sender, process },
            )
            .map_err(|_| {
                (
                    INVALID_ARGS,
                    "Duplicate, stale, ambiguous or over-budget registration",
                )
            })?;
        if let Some(provenance) = &next.registry.running(&path).unwrap().provenance {
            self.startup
                .as_mut()
                .ok_or((INVALID_ARGS, "Restore coordinator unavailable"))?
                .registered(provenance.ticket, process.pid)
                .map_err(|_| {
                    (
                        INVALID_ARGS,
                        "Owned startup generation is no longer eligible",
                    )
                })?;
        }
        self.publish(next, vec![ManagerEvent::ClientRegistered(path.clone())])
            .map_err(|_| (NOT_SUPPORTED, "Registration publication failed"))?;
        Ok(vec![BusValue::ObjectPath(path)])
    }

    fn client_events(&mut self, path: &str, events: Vec<ClientEvent>) -> io::Result<()> {
        for event in events {
            let (name, body) = match event {
                ClientEvent::StateChanged { old, new } => {
                    ("StateChanged", vec![BusValue::U32(old), BusValue::U32(new)])
                }
                ClientEvent::PropertyChanged { name, value } => (
                    "SmPropertyChanged",
                    vec![
                        BusValue::String(name),
                        BusValue::Variant(Box::new(value.to_bus())),
                    ],
                ),
                ClientEvent::PropertyDeleted(name) => {
                    ("SmPropertyDeleted", vec![BusValue::String(name)])
                }
            };
            if let Err(error) =
                self.bus
                    .as_mut()
                    .unwrap()
                    .signal(path, CLIENT_INTERFACE, name, body)
            {
                self.retire();
                return Err(other(error));
            }
        }
        Ok(())
    }

    fn remove_client(&mut self, path: &str) -> io::Result<()> {
        let retired = self
            .core
            .registry
            .running(path)
            .map(|c| c.properties.clone());
        let abandoned = self.saves.disconnected(path)?;
        let mut next = self.core.clone();
        let event = next.registry.disconnect(path)?;
        self.client_events(path, vec![event])?;
        self.core = next;
        self.save_actions(abandoned)?;
        if let Some(properties) = retired {
            if matches!(properties.restart_style(), 0 | 3) {
                self.stage_discard(&properties);
                if self.state() == ManagerState::Idle {
                    self.flush_lifecycle();
                }
            }
        }
        Ok(())
    }

    fn xsmp_path(&self, connection: u64) -> Option<String> {
        self.core.registry.clients().iter().find(|client| client.phase == ClientPhase::Running && matches!(client.transport,Some(ClientTransport::Xsmp { connection: id, .. }) if id==connection)).map(|client|client.path.clone())
    }

    fn xsmp_connection(&self, path: &str) -> Option<u64> {
        match &self.core.registry.running(path)?.transport {
            Some(ClientTransport::Xsmp { connection, .. }) => Some(*connection),
            _ => None,
        }
    }

    fn save_actions(&mut self, actions: Vec<SaveAction>) -> io::Result<()> {
        for action in actions {
            match action {
                SaveAction::State { path, old: _, new } => {
                    if !self.saves.admits_state(&path, new) {
                        continue;
                    }
                    if new == 2 {
                        if let Some(checkpoint) = &mut self.checkpoint {
                            if self.saves.saved_successfully(checkpoint.generation, &path) {
                                if let Some(client) = self.core.registry.running(&path) {
                                    if checkpoint.members.iter().any(|(member, transport)| {
                                        member == &path
                                            && client.transport.as_ref() == Some(transport)
                                    }) {
                                        checkpoint.saved.entry(path.clone()).or_insert_with(|| {
                                            CheckpointClient {
                                                id: client.id.clone(),
                                                path: path.clone(),
                                                properties: client.properties.clone(),
                                            }
                                        });
                                    }
                                }
                            }
                        }
                    }
                    if let Some(client) = self.core.registry.running_mut(&path) {
                        let old = client.protocol_state;
                        if old != new {
                            client.protocol_state = new;
                            self.client_events(
                                &path,
                                vec![ClientEvent::StateChanged { old, new }],
                            )?;
                        }
                    }
                }
                SaveAction::Send { path, signal } => {
                    // A failed peer can cancel a fanout while it is being published. Remaining
                    // positive protocol actions must still belong to the current coordinator.
                    if !self.saves.admits_signal(&path, signal) {
                        continue;
                    }
                    let Some(client) = self.core.registry.running(&path) else {
                        continue;
                    };
                    match client.transport.clone() {
                        Some(ClientTransport::Xsmp { connection, .. }) => {
                            let (minor, body) = match signal {
                                SaveSignal::Save(parameters) => (
                                    ice::SM_SAVE,
                                    vec![
                                        parameters.save_type,
                                        u8::from(parameters.shutdown),
                                        parameters.interaction,
                                        u8::from(parameters.fast),
                                        0,
                                        0,
                                        0,
                                        0,
                                    ],
                                ),
                                SaveSignal::Interact => (ice::SM_INTERACT, Vec::new()),
                                SaveSignal::PhaseTwo => (ice::SM_PHASE_TWO, Vec::new()),
                                SaveSignal::Complete => (ice::SM_COMPLETE, Vec::new()),
                                SaveSignal::Cancelled => (ice::SM_CANCELLED, Vec::new()),
                                SaveSignal::Die => (ice::SM_DIE, Vec::new()),
                                SaveSignal::EndSession | SaveSignal::Stop => continue,
                            };
                            if self.ice.as_mut().is_some_and(|server| {
                                server.send(connection, minor, [0, 0], body).is_err()
                            }) {
                                self.ice.as_mut().unwrap().close(connection);
                                if self.core.registry.running(&path).is_some() {
                                    self.remove_client(&path)?;
                                }
                            }
                        }
                        Some(ClientTransport::Dbus { .. }) => {
                            let (member, body) = match signal {
                                SaveSignal::Save(parameters) if parameters.shutdown => {
                                    ("QueryEndSession", vec![BusValue::U32(1)])
                                }
                                SaveSignal::Cancelled => ("CancelEndSession", Vec::new()),
                                SaveSignal::EndSession => ("EndSession", vec![BusValue::U32(1)]),
                                SaveSignal::Stop => ("Stop", Vec::new()),
                                _ => continue,
                            };
                            self.bus
                                .as_mut()
                                .unwrap()
                                .signal(&path, CLIENT_INTERFACE, member, body)
                                .map_err(other)?;
                        }
                        _ => (),
                    }
                }
                SaveAction::Retire(path) => {
                    if let Some(connection) = self.xsmp_connection(&path) {
                        if let Some(server) = &mut self.ice {
                            server.close(connection);
                        }
                    }
                    if self.core.registry.running(&path).is_some() {
                        self.remove_client(&path)?;
                    }
                }
                SaveAction::Finished {
                    generation,
                    global,
                    prepared,
                    success,
                    ..
                } => {
                    self.end_sessions
                        .save_finished(generation, success, prepared);
                    if self.end_hook_save == Some(generation) {
                        self.hook_result(
                            if prepared { "prepared" } else { "cancelled" },
                            !prepared,
                        );
                        if !prepared {
                            self.end_hook_save = None;
                        }
                    }
                    if self
                        .checkpoint
                        .as_ref()
                        .is_some_and(|checkpoint| checkpoint.generation == generation)
                    {
                        let checkpoint = self.checkpoint.take().unwrap();
                        let legacy = self
                            .legacy
                            .as_ref()
                            .filter(|capture| {
                                capture.generation() == generation
                                    && capture.complete()
                                    && capture.success()
                            })
                            .map(|capture| capture.records().to_vec())
                            .unwrap_or_default();
                        self.completed_checkpoint = Some(CheckpointResult {
                            generation,
                            target: checkpoint.target,
                            success,
                            clients: checkpoint.saved.into_values().collect(),
                            legacy,
                        });
                        self.persist_checkpoint(checkpoint.shutdown);
                        if prepared
                            && self.end_sessions.current().is_some_and(|intent| {
                                intent.save_generation == Some(generation) && intent.save_session
                            })
                            && self.checkpoint_storage["persisted"] != true
                        {
                            let cancelled = self.saves.cancel(generation)?;
                            self.save_actions(cancelled)?;
                            continue;
                        }
                    }
                    if !success {
                        self.lifecycle_pending.clear();
                    }
                    if !prepared && self.legacy_barrier == Some(generation) {
                        if let Some(legacy) = &mut self.legacy {
                            legacy.cancel();
                        }
                        self.legacy_barrier = None;
                    }
                    if global && !prepared {
                        if matches!(
                            self.state(),
                            ManagerState::Shutdown | ManagerState::ShutdownPhase2
                        ) {
                            self.transition(ManagerState::Checkpoint)?;
                        }
                        if self.state() == ManagerState::Checkpoint {
                            self.transition(ManagerState::Idle)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn stage_discard(&mut self, properties: &SmProperties) {
        if !self.admission.config.features.command_lifecycle {
            return;
        }
        match LifecycleCommand::from_properties(LifecycleKind::Discard, properties) {
            Ok(Some(command)) if self.lifecycle_pending.len() < MAX_CLIENTS => {
                self.lifecycle_pending.insert(command.resource(), command);
            }
            Ok(_) => (),
            Err(error) => self.lifecycle_error = Some(error.to_string()),
        }
    }

    fn discard_changed(&mut self, before: &SmProperties, after: &SmProperties) {
        if before.get("DiscardCommand") != after.get("DiscardCommand") {
            self.stage_discard(before);
            if self.state() == ManagerState::Idle {
                self.flush_lifecycle();
            }
        }
    }

    fn flush_lifecycle(&mut self) {
        if !self.admission.config.features.command_lifecycle {
            return;
        }
        let result = (|| -> io::Result<()> {
            self.authorize(PolicyOperation::Checkpoint, true, None)?;
            let store = self.session_store()?;
            let catalog = store.catalog()?;
            let environment = self
                .services_environment
                .clone()
                .map(Ok)
                .unwrap_or_else(|| {
                    SessionEnvironment::capture_for_config(
                        &self.admission.display,
                        &self.admission.configuration,
                    )
                })?;
            for (key, command) in self.lifecycle_pending.clone() {
                let live = self
                    .core
                    .registry
                    .clients()
                    .iter()
                    .filter(|c| {
                        matches!(c.phase, ClientPhase::Running | ClientPhase::RestartPending)
                    })
                    .any(|c| {
                        LifecycleCommand::from_properties(LifecycleKind::Discard, &c.properties)
                            .ok()
                            .flatten()
                            .as_ref()
                            == Some(&command)
                    });
                let saved = catalog.sessions.iter().flat_map(|s| &s.clients).any(|c| {
                    LifecycleCommand::from_properties(LifecycleKind::Discard, &c.properties)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(&command)
                });
                if live || saved {
                    continue;
                }
                self.lifecycle
                    .admit(&store, "discard", command, &environment, Instant::now())?;
                self.lifecycle_pending.remove(&key);
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.lifecycle_error = Some(error.to_string());
        }
    }

    pub fn retire_saved_session(&mut self, observed: &SavedSession) -> io::Result<()> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle {
            return Err(invalid("Session retirement requires idle state"));
        }
        self.authorize(PolicyOperation::Checkpoint, true, None)?;
        let retired = self.session_store()?.retire(observed)?;
        for client in retired {
            self.stage_discard(&client.properties);
        }
        self.flush_lifecycle();
        Ok(())
    }

    pub fn resign_retained_client(&mut self, path: &str) -> io::Result<()> {
        self.ensure_authority()?;
        self.authorize(PolicyOperation::Checkpoint, true, None)?;
        if self.state() != ManagerState::Idle || !self.admission.config.features.command_lifecycle {
            return Err(invalid("Resign requires enabled idle lifecycle policy"));
        }
        let client = self
            .core
            .registry
            .clients()
            .iter()
            .find(|c| {
                c.path == path
                    && matches!(
                        c.phase,
                        ClientPhase::Disconnected | ClientPhase::RestartPending
                    )
                    && c.properties.restart_style() == RestartStyle::Anyway as u8
            })
            .ok_or_else(|| invalid("Resign requires exited RestartAnyway client"))?;
        let properties = client.properties.clone();
        let command = LifecycleCommand::from_properties(LifecycleKind::Resign, &properties)?
            .ok_or_else(|| invalid("ResignCommand unavailable"))?;
        if self
            .session_store()?
            .catalog()?
            .sessions
            .iter()
            .any(|s| s.clients.iter().any(|c| c.id == client.id))
        {
            return Err(invalid(
                "Retire saved references before resigning current retained state",
            ));
        }
        let environment = self
            .services_environment
            .clone()
            .map(Ok)
            .unwrap_or_else(|| {
                SessionEnvironment::capture_for_config(
                    &self.admission.display,
                    &self.admission.configuration,
                )
            })?;
        let admitted = self.lifecycle.admit(
            &self.session_store()?,
            path,
            command,
            &environment,
            Instant::now(),
        )?;
        if admitted {
            self.core.registry.resign_retained(path)?;
        }
        Ok(())
    }

    fn run_shutdown_commands(&mut self, generation: u64) {
        if !self.admission.config.features.command_lifecycle {
            return;
        }
        let result = (|| -> io::Result<()> {
            let environment = self
                .services_environment
                .clone()
                .map(Ok)
                .unwrap_or_else(|| {
                    SessionEnvironment::capture_for_config(
                        &self.admission.display,
                        &self.admission.configuration,
                    )
                })?;
            let store = self.session_store()?;
            let candidates = self
                .core
                .registry
                .clients()
                .iter()
                .filter(|c| {
                    matches!(
                        c.phase,
                        ClientPhase::Disconnected | ClientPhase::RestartPending
                    ) && c.properties.restart_style() == RestartStyle::Anyway as u8
                })
                .map(|c| (c.path.clone(), c.properties.clone()))
                .collect::<Vec<_>>();
            for (path, properties) in candidates {
                if let Some(command) =
                    LifecycleCommand::from_properties(LifecycleKind::Shutdown, &properties)?
                {
                    self.lifecycle.admit(
                        &store,
                        &format!("{}:{generation}:{path}", self.unique),
                        command,
                        &environment,
                        Instant::now(),
                    )?;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.lifecycle_error = Some(error.to_string());
        }
    }

    fn dialog_available(&self, dialog: Option<u64>) -> bool {
        self.end_sessions
            .current()
            .is_none_or(|i| Some(i.id) == dialog && i.phase == EndSessionPhase::AwaitingDialog)
    }

    fn live_action(&mut self, operation: PolicyOperation) -> io::Result<()> {
        self.live_action_in(operation, None)
    }

    fn live_action_in(
        &mut self,
        operation: PolicyOperation,
        dialog: Option<u64>,
    ) -> io::Result<()> {
        self.ensure_authority()?;
        SessionCapabilities::for_configuration(&self.admission.config)
            .require_enabled(SessionCapability::Logind)?;
        if self.state() != ManagerState::Idle
            || self.saves.busy()
            || !self.dialog_available(dialog)
            || self
                .sleep_progress
                .as_ref()
                .is_some_and(|s| s.result.is_none())
        {
            return Err(invalid("Action requires an available live session"));
        }
        self.authorize(operation, false, None)?;
        Ok(())
    }

    fn coordinated_hooks(&mut self, operation: PolicyOperation) -> io::Result<()> {
        self.authorize(operation, false, None)?;
        if !self.admission.config.features.autostart {
            self.hook_status = json!({"enabled":false,"operation":format!("{:?}",operation)});
            return Ok(());
        }
        let hook = RunHook::for_operation(operation)?;
        let hooks = self
            .hooks
            .as_mut()
            .ok_or_else(|| invalid("Action hook runner unavailable"))?;
        let generation = hooks.next_generation()?;
        let result = hooks.dispatch(generation, hook, false);
        self.hook_status = match &result {
            Ok(receipt) => {
                json!({"enabled":true,"operation":format!("{:?}",operation),"receipt":receipt})
            }
            Err(error) => {
                json!({"enabled":true,"operation":format!("{:?}",operation),"error":error.to_string(),"reversible":false})
            }
        };
        result.map(|_| ())
    }

    fn hook_result(&mut self, result: &str, cancelled: bool) {
        self.hook_status["result"] = result.into();
        if cancelled {
            if let Some(generation) = self.hook_status["receipt"]["generation"].as_u64() {
                if let Some(hooks) = &mut self.hooks {
                    let _ = hooks.cancel(generation);
                }
            }
        }
    }

    fn seat_path(&self) -> io::Result<String> {
        self.services_environment
            .as_ref()
            .and_then(|e| e.get("XDG_SEAT_PATH"))
            .and_then(|v| v.to_str())
            .map(str::to_owned)
            .ok_or_else(|| invalid("Session has no display-manager seat path"))
    }

    pub fn lock(&mut self) -> io::Result<()> {
        let result: io::Result<()> = (|| {
            self.live_action(PolicyOperation::Lock)?;
            lock_before_sleep(
                self.bus
                    .as_mut()
                    .ok_or_else(|| invalid("Session bus unavailable"))?,
            )?;
            Ok(())
        })();
        self.system_status = match &result {
            Ok(()) => {
                json!({"state":"locked","clients_preserved":true,"optical_lock_certification":false})
            }
            Err(error) => {
                json!({"state":"lock-failed","error":error.to_string(),"clients_preserved":true})
            }
        };
        result
    }

    pub fn switch_user(&mut self) -> io::Result<()> {
        let previous_hook = self.hook_status["receipt"]["generation"].as_u64();
        let result = (|| {
            self.live_action(PolicyOperation::SwitchUser)?;
            let seat = self.seat_path()?;
            let observation = self.backend()?.observe_switch(&seat)?;
            if !observation.can_switch {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Seat cannot switch users",
                ));
            }
            self.coordinated_hooks(PolicyOperation::SwitchUser)?;
            self.authorize(PolicyOperation::SwitchUser, false, None)?;
            self.backend()?.switch_user(&observation)
        })();
        if self.hook_status["receipt"]["generation"].as_u64() != previous_hook {
            self.hook_result(
                if result.is_ok() {
                    "switch-acknowledged"
                } else {
                    "switch-failed"
                },
                result.is_err(),
            );
        }
        self.system_status = match &result {
            Ok(()) => json!({"state":"switch-acknowledged","clients_preserved":true}),
            Err(error) => {
                json!({"state":"switch-failed","error":error.to_string(),"clients_preserved":true})
            }
        };
        result
    }

    pub fn action_capabilities(&mut self) -> Value {
        self.action_capabilities_in(None)
    }

    pub fn logout_capabilities(&mut self, id: u64) -> io::Result<Value> {
        if self.pending_end_dialog().is_none_or(|i| i.id != id) {
            return Err(invalid("Stale logout dialog"));
        }
        Ok(self.action_capabilities_in(Some(id)))
    }

    fn action_capabilities_in(&mut self, dialog: Option<u64>) -> Value {
        let lock = self
            .live_action_in(PolicyOperation::Lock, dialog)
            .and_then(|_| lock_capability(self.bus.as_mut().unwrap()))
            .is_ok();
        let switch = (|| -> io::Result<bool> {
            self.live_action_in(PolicyOperation::SwitchUser, dialog)?;
            let seat = self.seat_path()?;
            Ok(self.backend()?.observe_switch(&seat)?.can_switch)
        })()
        .unwrap_or(false);
        let offline = if self.admission.config.features.system_actions {
            self.backend().and_then(SystemBackend::offline).ok()
        } else {
            None
        };
        let mut result = json!({"lock":{"available":lock,"label":"Lock"},"switch_user":{"available":switch,"label":"Switch user"},"offline_backend_available":offline.as_ref().is_some_and(|o|o.owner.is_some()),"offline_prepared":offline.as_ref().is_some_and(|o|o.prepared)});
        for (name, action) in [
            ("restart", EndSessionAction::Restart),
            ("shutdown", EndSessionAction::Shutdown),
        ] {
            let label = offline
                .as_ref()
                .map_or(action.caption(), |o| o.caption(action));
            let available = self.system_capability_in(Self::power_action(action).unwrap(), dialog);
            result[name] = json!({"available":available,"label":label});
        }
        result["ending"] = json!(self.end_sessions.current()
            .filter(|intent| intent.save_generation.is_some())
            .map(|intent| intent.action.caption()));
        result["logout"] = json!({"available":self.state()==ManagerState::Idle && !self.saves.busy() && self.dialog_available(dialog) && self.authorize(PolicyOperation::Logout,false,None).is_ok(),"label":"Log out"});
        for (key, action, label) in [
            ("suspend", SystemAction::Suspend, "Suspend"),
            ("hibernate", SystemAction::Hibernate, "Hibernate"),
            ("hybrid_sleep", SystemAction::HybridSleep, "Hybrid sleep"),
        ] {
            result[key] =
                json!({"available":self.system_capability_in(action,dialog),"label":label});
        }
        result
    }

    fn power_preflight(&mut self) -> io::Result<()> {
        if let Some(offline) = self.offline_observation.clone() {
            self.backend()?.validate_offline(&offline)?;
        }
        if let Some(expected) = self.power_observation.clone() {
            let current = self.observe_system(expected.action)?;
            if current.owner != expected.owner {
                return Err(invalid(
                    "Power backend owner changed before client termination",
                ));
            }
        }
        Ok(())
    }

    pub fn set_system_backend(&mut self, backend: SystemBackend) -> io::Result<()> {
        self.ensure_authority()?;
        if !self.admission.config.features.system_actions
            || self.saves.busy()
            || self.end_sessions.current().is_some()
            || self
                .sleep_progress
                .as_ref()
                .is_some_and(|s| s.result.is_none())
        {
            return Err(invalid("Backend injection requires enabled idle authority"));
        }
        self.system_backend = Some(backend);
        Ok(())
    }

    fn backend(&mut self) -> io::Result<&mut SystemBackend> {
        if !self.admission.config.features.system_actions {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "System actions disabled",
            ));
        }
        if self.system_backend.is_none() {
            self.system_backend = Some(SystemBackend::connect()?);
        }
        Ok(self.system_backend.as_mut().unwrap())
    }

    fn power_action(action: EndSessionAction) -> Option<SystemAction> {
        match action {
            EndSessionAction::Logout => None,
            EndSessionAction::Restart => Some(SystemAction::Restart),
            EndSessionAction::Shutdown => Some(SystemAction::Shutdown),
        }
    }

    fn observe_system(&mut self, action: SystemAction) -> io::Result<SystemObservation> {
        let observation = self.backend()?.observe(action)?;
        self.system_status = json!({"backend":"logind","action":action.method(),"owner":observation.owner,"capability":format!("{:?}",observation.capability),"state":"observed","fallbacks":false});
        if !observation.capability.permits() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Backend does not authorize this action",
            ));
        }
        Ok(observation)
    }

    fn system_capability(&mut self, action: SystemAction) -> bool {
        self.system_capability_in(action, None)
    }

    fn system_capability_in(&mut self, action: SystemAction, dialog: Option<u64>) -> bool {
        let previous_status = self.system_status.clone();
        let result = (|| -> io::Result<()> {
            if self.state() != ManagerState::Idle
                || self.saves.busy()
                || !self.dialog_available(dialog)
                || self
                    .sleep_progress
                    .as_ref()
                    .is_some_and(|s| s.result.is_none())
            {
                return Err(invalid("Session is busy"));
            }
            self.authorize(action.operation(), false, None)?;
            if !self.inhibitors.permits(action.operation()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Action inhibited",
                ));
            }
            let effective = if matches!(action, SystemAction::Restart | SystemAction::Shutdown)
                && self.backend()?.offline()?.prepared
            {
                SystemAction::Restart
            } else {
                action
            };
            self.observe_system(effective)?;
            Ok(())
        })();
        self.system_status = previous_status;
        self.capability_status = json!({"action":action.method(),"available":result.is_ok(),"error":result.as_ref().err().map(ToString::to_string),"fallbacks":false});
        result.is_ok()
    }

    pub fn sleep(&mut self, action: SystemAction) -> io::Result<()> {
        let previous_hook = self.hook_status["receipt"]["generation"].as_u64();
        let result = (|| -> io::Result<()> {
            self.ensure_authority()?;
            if !action.sleep()
                || self.state() != ManagerState::Idle
                || self.saves.busy()
                || self.end_sessions.current().is_some()
                || self
                    .sleep_progress
                    .as_ref()
                    .is_some_and(|s| s.result.is_none())
            {
                return Err(invalid("Sleep requires idle live session"));
            }
            let decision = self.authorize(action.operation(), false, None)?;
            if !self.inhibitors.permits(action.operation()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Sleep inhibited",
                ));
            }
            let observation = self.observe_system(action)?;
            let _ = self.backend()?.sleep_signals(&observation.owner)?;
            self.coordinated_hooks(action.operation())?;
            let mut native_locker = None;
            let locked = if decision.lock_before_sleep
                || (self.managed_power && self.admission.policy.power_lock()?)
            {
                let bus = self
                    .bus
                    .as_mut()
                    .ok_or_else(|| invalid("Session bus unavailable"))?;
                if self.managed_power || hex_power_management::manager::sleep::native_required(bus)?
                {
                    native_locker = Some(hex_power_management::manager::sleep::confirm_lock(bus)?);
                } else {
                    lock_before_sleep(bus)?;
                }
                true
            } else {
                false
            };
            let fresh = self.authorize(action.operation(), false, None)?;
            if !locked
                && (fresh.lock_before_sleep
                    || (self.managed_power && self.admission.policy.power_lock()?))
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Lock policy changed; retry sleep",
                ));
            }
            if !self.inhibitors.permits(action.operation()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Sleep became inhibited",
                ));
            }
            self.authorize(action.operation(), false, None)?;
            self.next_sleep = self
                .next_sleep
                .checked_add(1)
                .ok_or_else(|| invalid("Sleep generation exhausted"))?;
            if let Some(id) = native_locker {
                hex_power_management::manager::sleep::verify_lock(
                    self.bus
                        .as_mut()
                        .ok_or_else(|| invalid("Session bus unavailable"))?,
                    &id,
                )?;
            }
            self.backend()?.dispatch(&observation)?;
            self.sleep_progress = Some(SleepProgress {
                generation: self.next_sleep,
                observation,
                deadline: Instant::now() + SLEEP_RESUME_TIMEOUT,
                entered: false,
                result: None,
            });
            self.system_status = json!({"backend":"logind","state":"sleep-accepted-awaiting-signals","action":action.method(),"generation":self.next_sleep,"locked":locked,"optical_lock_certification":false});
            Ok(())
        })();
        if let Err(error) = &result {
            if self.hook_status["receipt"]["generation"].as_u64() != previous_hook {
                self.hook_result("sleep-failed", true);
            }
            self.system_status = json!({"backend":"logind","state":"sleep-failed","error":error.to_string(),"clients_preserved":true});
        }
        result
    }

    fn poll_sleep(&mut self) {
        let Some(progress) = self.sleep_progress.as_ref().filter(|s| s.result.is_none()) else {
            return;
        };
        let owner = progress.observation.owner.clone();
        let signals = self
            .backend()
            .and_then(|backend| backend.sleep_signals(&owner));
        let progress = self.sleep_progress.as_mut().unwrap();
        match signals {
            Ok(signals) => {
                for sleeping in signals {
                    progress.signal(sleeping);
                }
            }
            Err(error) => progress.result = Some(format!("backend-lost-or-changed: {error}")),
        }
        if progress.result.is_none() && Instant::now() >= progress.deadline {
            progress.result = Some("resume-observation-timeout; session remains live".into());
        }
        if let Some(result) = progress.result.clone() {
            self.system_status = json!({"backend":"logind","state":result,"generation":progress.generation,"clients_preserved":true});
            self.hook_result(&result, false);
        }
    }

    fn poll_shutdown(&mut self) -> io::Result<()> {
        if !self.admission.config.features.system_actions {
            return Ok(());
        }
        let Some(intent) = self.end_sessions.current().cloned() else {
            return Ok(());
        };
        let Some(generation) = intent.save_generation else {
            return Ok(());
        };
        if intent.phase == EndSessionPhase::Prepared {
            let admitted = (|| -> io::Result<()> {
                self.power_preflight()?;
                self.commit_client_end_session(generation)
            })();
            if let Err(error) = admitted {
                self.system_status =
                    json!({"state":"end-preflight-failed","error":error.to_string()});
                self.cancel_client_save(generation)?;
                return Ok(());
            }
        }
        if self.shutdown_progress.is_none() {
            if let Some(tokens) = self.saves.stop_tokens(generation) {
                self.shutdown_progress = Some(ShutdownProgress::new(
                    generation,
                    intent.action,
                    tokens,
                    Instant::now(),
                )?);
            }
        }
        let current = self
            .core
            .registry
            .clients()
            .iter()
            .filter(|c| c.phase == ClientPhase::Running)
            .filter_map(|c| c.transport.clone().map(|t| (c.path.clone(), t)))
            .collect::<Vec<_>>();
        // The packaged shell, WM and settings daemon stay up until the
        // cleanup below. Waiting for them here always exhausts the grace
        // period. Preserve that grace for applications and shutdown hooks.
        let owned = self.hooks.as_ref().is_some_and(AutostartRunner::has_active_exit_hook)
            || (self.bootstrap_alive && !self.packaged_login)
            || self.startup.as_ref().is_some_and(|startup| {
                if self.packaged_login {
                    startup.applications_alive()
                } else {
                    startup.owned_alive()
                }
            });
        let retired = if let Some(progress) = &mut self.shutdown_progress {
            progress.observe(&current, owned, Instant::now())
        } else {
            Vec::new()
        };
        for path in retired {
            if let Some(connection) = self.xsmp_connection(&path) {
                if let Some(server) = &mut self.ice {
                    server.close(connection);
                }
            }
            if self.core.registry.running(&path).is_some() {
                self.remove_client(&path)?;
            }
        }
        if self
            .shutdown_progress
            .as_ref()
            .is_some_and(|s| s.cleanup_ready)
        {
            if let Some(startup) = &mut self.startup {
                startup.finish_shutdown()?;
            }
        }
        Ok(())
    }

    /// The trusted host supplies liveness from its owned bootstrap Child handles.
    pub fn set_bootstrap_alive(&mut self, alive: bool) {
        self.bootstrap_alive = alive;
    }

    pub fn shutdown_ready(&self) -> bool {
        self.shutdown_progress
            .as_ref()
            .is_some_and(|s| s.cleanup_ready && !s.attempted)
            && self.lifecycle.active() == 0
    }
    pub fn exit_requested(&self) -> bool {
        self.exit_requested
    }
    pub fn ending(&self) -> bool {
        matches!(
            self.state(),
            ManagerState::Shutdown | ManagerState::ShutdownPhase2
        )
    }

    /// The host first cleans up its separately owned bootstrap Child handles. This final method
    /// never signals a borrowed PID and never retries an uncertain backend action.
    pub fn finalize_end_session(&mut self) -> io::Result<()> {
        self.ensure_authority()?;
        if !self.shutdown_ready() {
            return Err(invalid(
                "Shutdown cleanup is not ready or was already attempted",
            ));
        }
        let progress = self.shutdown_progress.as_mut().unwrap();
        progress.attempted = true;
        let generation = progress.generation;
        let action = progress.action;
        let result = (|| -> io::Result<()> {
            self.authorize(action.operation(), false, None)?;
            if !self.inhibitors.permits(action.operation()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Final action became inhibited",
                ));
            }
            self.power_preflight()?;
            if let Some(offline) = self.offline_observation.clone().filter(|o| o.prepared) {
                self.update_status = json!({"state":"trigger-attempted-uncertain","queued":null});
                self.backend()?.trigger_offline(&offline, action)?;
                self.update_status = json!({"state":"queued-awaiting-reboot","queued":true,"action":format!("{:?}",action)});
                self.authorize(action.operation(), false, None)?;
            }
            if let Some(expected) = self.power_observation.clone() {
                self.backend()?.dispatch(&expected)?;
            }
            self.saves.finish_end(generation)?;
            self.end_sessions.complete(generation, "completed")?;
            self.legacy.take();
            self.ice.take();
            self.hooks.take();
            self.accessibility.take();
            self.compatibility.take();
            self.agents.take();
            self.startup.take();
            self.exit_requested = true;
            Ok(())
        })();
        self.shutdown_progress.as_mut().unwrap().result = Some(match &result {
            Ok(()) => "completed".into(),
            Err(error) => format!("failed-or-uncertain: {error}"),
        });
        self.hook_result(
            if result.is_ok() {
                "completed"
            } else {
                "failed-or-uncertain"
            },
            result.is_err(),
        );
        self.end_hook_save = None;
        if result.is_err() {
            self.saves.finish_end(generation)?;
            self.end_sessions.complete(
                generation,
                "failed-or-uncertain; stopped applications are not restored",
            )?;
            self.transition(ManagerState::Checkpoint)?;
            self.transition(ManagerState::Idle)?;
        }
        self.system_status = json!({"backend":if action==EndSessionAction::Logout{"none"}else{"logind"},"state":if result.is_ok(){"completed"}else{"failed-or-uncertain"},"generation":generation,"error":result.as_ref().err().map(ToString::to_string)});
        result
    }

    fn local_hostname(&self) -> io::Result<String> {
        startup::read_text(Path::new("/proc/sys/kernel/hostname"), MAX_NAME_BYTES)
            .map(|s| s.trim().into())
    }

    pub fn session_store(&self) -> io::Result<SessionStore> {
        SessionStore::open(&SessionStore::for_configuration(
            &self.admission.configuration,
        ))
    }

    fn persist_checkpoint(&mut self, shutdown: bool) {
        let result = (|| -> io::Result<(SavedSession, Vec<SavedClient>)> {
            let intent = self
                .end_sessions
                .current()
                .filter(|intent| {
                    shutdown
                        && intent.save_generation
                            == self.completed_checkpoint.as_ref().map(|c| c.generation)
                })
                .cloned();
            let decision = self.authorize(
                intent.as_ref().map_or(
                    if shutdown {
                        PolicyOperation::Logout
                    } else {
                        PolicyOperation::Checkpoint
                    },
                    |intent| intent.action.operation(),
                ),
                intent.as_ref().is_none_or(|intent| intent.requested_save),
                None,
            )?;
            if !decision.save_session {
                return Err(invalid("Checkpoint storage no longer permitted"));
            }
            let checkpoint = self
                .completed_checkpoint
                .as_ref()
                .ok_or_else(|| invalid("Checkpoint result missing"))?;
            let generation = checkpoint.generation;
            let mut session = SavedSession::from_checkpoint(
                checkpoint,
                &self.local_hostname()?,
                store::snapshot_workspaces(&self.admission.display)?,
                session_timestamp()?,
            )?;
            self.capture_layout(&mut session, generation);
            self.session_store()?.save_retiring(session)
        })();
        self.checkpoint_storage = match result {
            Ok((session, retired)) => {
                for client in retired {
                    self.stage_discard(&client.properties);
                }
                self.flush_lifecycle();
                json!({"persisted":true,"revision":session.revision,"error":null})
            }
            Err(error) => json!({"persisted":false,"error":error.to_string()}),
        };
    }

    fn capture_layout(&mut self, session: &mut SavedSession, generation: u64) {
        match crate::wm_session::transfer_layout(
            &self.admission.display,
            generation,
            crate::wm_session::SNAPSHOT,
            None,
        ) {
            Ok(Some(transfer)) => {
                if let Some(mut book) = transfer.book {
                    book.windows
                        .retain(|window| session.admits_window(&window.identity));
                    self.wm_bridge = json!({"available":true,"state":"captured","generation":generation,"windows":book.windows.len()});
                    session.wm_layout = Some(book.value());
                }
            }
            Ok(None) => self.wm_bridge = json!({"available":false,"state":"snapshot-unavailable"}),
            Err(error) => {
                self.wm_bridge =
                    json!({"available":true,"state":"snapshot-failed","error":error.to_string()})
            }
        }
    }

    fn restore_layout(&mut self, session: &SavedSession) -> io::Result<()> {
        let mut book = session
            .wm_layout
            .as_ref()
            .map(|value| crate::wm_session::SessionBook::from_value(value.clone()))
            .transpose()?
            .unwrap_or_default();
        if session.wm_layout.is_none() {
            let screen = usize::from(
                X11Display::parse(&self.admission.display)
                    .map_err(other)?
                    .screen,
            );
            book.current = session.workspaces.get(screen).copied().unwrap_or(0);
        }
        self.arm_layout(Some(book), session.revision)
    }

    fn arm_layout(
        &mut self,
        book: Option<crate::wm_session::SessionBook>,
        generation: u64,
    ) -> io::Result<()> {
        match crate::wm_session::transfer_layout(
            &self.admission.display,
            generation,
            crate::wm_session::RESTORE,
            book.clone(),
        ) {
            Ok(Some(transfer)) => {
                self.wm_bridge = json!({"available":true,"state":"armed-before-launch","generation":generation,"windows":transfer.book.map_or(0,|book|book.windows.len())});
                Ok(())
            }
            Ok(None) => {
                if let Some(book) = book {
                    let now = Instant::now();
                    self.pending_layout =
                        Some((now, now + Duration::from_secs(12), generation, book));
                    self.wm_bridge = json!({"available":false,"state":"waiting-for-managed-wm"});
                } else {
                    self.wm_bridge = json!({"available":false,"state":"no-saved-layout"});
                }
                Ok(())
            }
            Err(error) => {
                self.wm_bridge =
                    json!({"available":true,"state":"restore-failed","error":error.to_string()});
                Err(error)
            }
        }
    }

    fn validate_restore_target(&mut self, observed: &SavedSession) -> io::Result<()> {
        let (settings, _) = self.admission.policy.startup_snapshot()?;
        if settings.locked.contains("/general/SessionName")
            && settings.session_name != observed.name
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The configured session name is locked",
            ));
        }
        Ok(())
    }

    /// Trusted login code supplies the exact observed record, never just a row index/name.
    /// Selection is revalidated and marked accessed inside begin_startup before any child launch.
    pub fn select_saved_session(&mut self, observed: SavedSession) -> io::Result<()> {
        self.ensure_authority()?;
        if !self.admission.config.features.restore
            || self.state() != ManagerState::Startup
            || self.startup.is_some()
        {
            return Err(invalid("Saved selection requires admitted restore startup"));
        }
        self.validate_restore_target(&observed)?;
        if !self
            .session_store()?
            .catalog()?
            .sessions
            .iter()
            .any(|s| s == &observed)
        {
            return Err(invalid("Saved selection changed or disappeared"));
        }
        self.restore_selection = Some(observed);
        Ok(())
    }

    fn choose_session(
        &mut self,
        store: &SessionStore,
        catalog: &SessionCatalog,
    ) -> io::Result<Option<SavedSession>> {
        use crate::application::ApplicationRuntime;
        use crate::toolkit_init::GtkInitialization;
        let runtime = ApplicationRuntime::default();
        let initialization = GtkInitialization::new(&runtime);
        let mut args = vec![
            "hexface-session-chooser".into(),
            "--display".into(),
            self.admission.display.clone(),
        ];
        if !runtime
            .context()
            .wait_future(initialization.init_check(&mut args), Duration::from_secs(5))
            .map_err(other)?
        {
            return Err(invalid("Session chooser display unavailable"));
        }
        let chooser = SessionChooser::new(&runtime, catalog).map_err(|e| invalid(e.to_string()))?;
        chooser.show().map_err(|e| invalid(e.to_string()))?;
        let result = loop {
            runtime
                .main_loop()
                .main_iteration_do(false)
                .map_err(other)?;
            self.poll()?;
            if let Some(choice) = chooser.take_choice() {
                match choice {
                    SessionChoice::Saved(observed) => {
                        match self
                            .validate_restore_target(&observed)
                            .and_then(|_| store.select(&observed, session_timestamp()?))
                        {
                            Ok(selected) => break Ok(Some(selected)),
                            Err(error) => chooser
                                .selection_error(&error.to_string())
                                .map_err(|e| invalid(e.to_string()))?,
                        }
                    }
                    SessionChoice::Fresh => break Ok(None),
                    SessionChoice::Cancel => {
                        break Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "Session selection cancelled",
                        ));
                    }
                }
            }
            if let Some(error) = chooser.window.take_native_error() {
                break Err(invalid(error.to_string()));
            }
        };
        chooser.window.widget().destroy();
        result
    }

    pub fn request_end_session(
        &mut self,
        action: EndSessionAction,
        show_dialog: bool,
        allow_save: bool,
        owner: &str,
    ) -> io::Result<u64> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle
            || self.saves.busy()
            || self
                .sleep_progress
                .as_ref()
                .is_some_and(|s| s.result.is_none())
        {
            return Err(invalid(
                "End-session request requires idle available manager",
            ));
        }
        let decision = self.authorize(action.operation(), allow_save, None)?;
        let offline = if self.admission.config.features.system_actions
            && Self::power_action(action).is_some()
        {
            Some(self.backend()?.offline()?)
        } else {
            None
        };
        let power = if self.admission.config.features.system_actions {
            Self::power_action(action)
                .map(|requested| {
                    self.observe_system(if offline.as_ref().is_some_and(|o| o.prepared) {
                        SystemAction::Restart
                    } else {
                        requested
                    })
                })
                .transpose()?
        } else {
            None
        };
        let id = self.end_sessions.request(
            action,
            show_dialog,
            allow_save,
            owner,
            &decision,
            &self.inhibitors,
            Instant::now(),
        )?;
        if let Some(offline) = &offline {
            self.end_sessions.set_caption(id, offline.caption(action))?;
        }
        self.power_observation = power;
        self.offline_observation = offline;
        self.update_status = json!({"state":"admitted","prepared":self.offline_observation.as_ref().is_some_and(|o|o.prepared),"queued":false});
        self.shutdown_progress = None;
        if !show_dialog {
            if let Err(error) = self.start_end_session(id) {
                let _ = self.end_sessions.cancel(id);
                return Err(error);
            }
        }
        Ok(id)
    }

    fn start_end_session(&mut self, id: u64) -> io::Result<u64> {
        self.power_preflight()?;
        let intent = self
            .end_sessions
            .current()
            .filter(|intent| intent.id == id && intent.phase == EndSessionPhase::Ready)
            .ok_or_else(|| invalid("End-session request is not ready"))?;
        self.begin_save_admitted(
            None,
            SaveParameters {
                save_type: 2,
                shutdown: true,
                interaction: 2,
                fast: false,
            },
            true,
            None,
            Some(intent.id),
        )
    }

    pub fn pending_end_dialog(&self) -> Option<EndSessionIntent> {
        self.end_sessions
            .current()
            .filter(|intent| intent.phase == EndSessionPhase::AwaitingDialog)
            .cloned()
    }

    pub fn resolve_end_dialog(
        &mut self,
        id: u64,
        confirmed: bool,
        allow_save: bool,
    ) -> io::Result<Option<u64>> {
        self.ensure_authority()?;
        let intent = self
            .pending_end_dialog()
            .filter(|intent| intent.id == id)
            .ok_or_else(|| invalid("Stale end-session dialog"))?;
        if !confirmed {
            self.end_sessions.cancel(id)?;
            return Ok(None);
        }
        let decision = self.authorize(
            intent.action.operation(),
            intent.requested_save && allow_save,
            None,
        )?;
        self.end_sessions.resolve_dialog(
            id,
            true,
            allow_save,
            &decision,
            &self.inhibitors,
            Instant::now(),
        )?;
        match self.start_end_session(id) {
            Ok(generation) => Ok(Some(generation)),
            Err(error) => {
                let _ = self.end_sessions.cancel(id);
                Err(error)
            }
        }
    }

    pub fn resolve_logout_choice(&mut self, choice: LogoutChoice) -> io::Result<()> {
        use crate::session_actions::SessionAction;
        let intent = self
            .pending_end_dialog()
            .filter(|i| i.id == choice.request_id)
            .ok_or_else(|| invalid("Stale logout choice"))?;
        let Some(action) = choice.action else {
            self.end_sessions.cancel(intent.id)?;
            return Ok(());
        };
        let caps = self.logout_capabilities(intent.id)?;
        let cap = &caps[action_key(action)];
        if cap["available"] != true || cap["label"] != choice.caption {
            return Err(invalid("Selected action changed; choose again"));
        }
        if action == SessionAction::Logout {
            self.resolve_end_dialog(intent.id, true, choice.allow_save)?;
            return Ok(());
        }
        self.end_sessions.cancel(intent.id)?;
        match action {
            SessionAction::Restart | SessionAction::Shutdown => {
                let action = if action == SessionAction::Restart {
                    EndSessionAction::Restart
                } else {
                    EndSessionAction::Shutdown
                };
                let id = self.request_end_session(
                    action,
                    true,
                    intent.requested_save && choice.allow_save,
                    &intent.owner,
                )?;
                if self
                    .pending_end_dialog()
                    .is_none_or(|i| i.caption != choice.caption)
                {
                    let _ = self.end_sessions.cancel(id);
                    return Err(invalid("Prepared updates changed; choose again"));
                }
                self.resolve_end_dialog(id, true, choice.allow_save)?;
            }
            SessionAction::Suspend => self.sleep(SystemAction::Suspend)?,
            SessionAction::Hibernate => self.sleep(SystemAction::Hibernate)?,
            SessionAction::HybridSleep => self.sleep(SystemAction::HybridSleep)?,
            SessionAction::SwitchUser => self.switch_user()?,
            SessionAction::Lock => self.lock()?,
            SessionAction::Logout => unreachable!(),
        }
        Ok(())
    }

    fn process_end_dialog(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        use crate::application::ApplicationRuntime;
        use crate::toolkit_init::GtkInitialization;
        let Some(intent) = self.pending_end_dialog() else {
            return Ok(());
        };
        let runtime = ApplicationRuntime::default();
        let initialization = GtkInitialization::new(&runtime);
        let mut args = vec![
            "hexface-end-session".into(),
            "--display".into(),
            self.admission.display.clone(),
        ];
        if !runtime
            .context()
            .wait_future(initialization.init_check(&mut args), Duration::from_secs(5))
            .map_err(other)?
        {
            let _ = self.end_sessions.cancel(intent.id);
            return Ok(());
        }
        let prompt = LogoutDialog::new(&runtime, &intent, self.logout_capabilities(intent.id)?)
            .map_err(|e| invalid(e.to_string()))?;
        prompt.show().map_err(|e| invalid(e.to_string()))?;
        let mut refresh = Instant::now();
        loop {
            runtime
                .main_loop()
                .main_iteration_do(false)
                .map_err(other)?;
            self.poll()?;
            if deadline.is_some_and(|end| Instant::now() >= end) {
                let _ = self.end_sessions.cancel(intent.id);
                return Ok(());
            }
            if self.pending_end_dialog().is_none_or(|i| i.id != intent.id) {
                return Ok(());
            }
            if Instant::now() >= refresh {
                prompt
                    .refresh(self.logout_capabilities(intent.id)?)
                    .map_err(|e| invalid(e.to_string()))?;
                refresh = Instant::now() + Duration::from_millis(250);
            }
            if let Some(choice) = prompt.take_choice() {
                if let Err(error) = self.resolve_logout_choice(choice) {
                    if self.pending_end_dialog().is_some_and(|i| i.id == intent.id) {
                        prompt
                            .selection_error(&error.to_string())
                            .map_err(|e| invalid(e.to_string()))?;
                        continue;
                    }
                    self.system_status = json!({"state":"logout-selection-failed","error":error.to_string(),"clients_preserved":self.state()==ManagerState::Idle});
                }
                return Ok(());
            }
            if prompt.window.take_native_error().is_some() {
                let _ = self.end_sessions.cancel(intent.id);
                return Ok(());
            }
        }
    }

    pub fn last_checkpoint(&self) -> Option<&CheckpointResult> {
        self.completed_checkpoint.as_ref()
    }

    /// Named/current intent is frozen with fresh policy and participant receipts. Completed data
    /// is committed to the private store without changing the configured current session name.
    pub fn checkpoint(&mut self, requested: &str) -> io::Result<u64> {
        self.begin_save(
            None,
            SaveParameters {
                save_type: 2,
                shutdown: false,
                interaction: 0,
                fast: false,
            },
            true,
            Some(requested),
        )
    }

    /// System-action opt-in binds global XSMP shutdown to the typed logout coordinator.
    /// Otherwise saving stops at Prepared until an explicit trusted protocol commit.
    pub fn begin_client_save(
        &mut self,
        requester: Option<&str>,
        parameters: SaveParameters,
        global: bool,
    ) -> io::Result<u64> {
        if self.admission.config.features.system_actions && global && parameters.shutdown {
            self.ensure_authority()?;
            if self.state() != ManagerState::Idle
                || self.saves.busy()
                || self
                    .sleep_progress
                    .as_ref()
                    .is_some_and(|s| s.result.is_none())
            {
                return Err(invalid("Shutdown requires idle available manager"));
            }
            let decision = self.authorize(PolicyOperation::Logout, true, None)?;
            let id = self.end_sessions.request(
                EndSessionAction::Logout,
                false,
                true,
                &self.unique,
                &decision,
                &self.inhibitors,
                Instant::now(),
            )?;
            self.power_observation = None;
            self.offline_observation = None;
            self.shutdown_progress = None;
            match self.begin_save_admitted(requester, parameters, global, None, Some(id)) {
                Ok(generation) => Ok(generation),
                Err(error) => {
                    let _ = self.end_sessions.cancel(id);
                    Err(error)
                }
            }
        } else {
            self.begin_save(requester, parameters, global, None)
        }
    }

    fn begin_save(
        &mut self,
        requester: Option<&str>,
        parameters: SaveParameters,
        global: bool,
        requested: Option<&str>,
    ) -> io::Result<u64> {
        self.begin_save_admitted(requester, parameters, global, requested, None)
    }

    fn begin_save_admitted(
        &mut self,
        requester: Option<&str>,
        mut parameters: SaveParameters,
        global: bool,
        requested: Option<&str>,
        end_request: Option<u64>,
    ) -> io::Result<u64> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Idle
            || self
                .sleep_progress
                .as_ref()
                .is_some_and(|s| s.result.is_none())
            || (self.end_sessions.current().is_some() && end_request.is_none())
        {
            return Err(invalid(
                "Save request requires idle manager and available end-session coordinator",
            ));
        }
        let ending = match end_request {
            Some(id) => Some(
                self.end_sessions
                    .current()
                    .filter(|intent| {
                        intent.id == id
                            && intent.phase == EndSessionPhase::Ready
                            && global
                            && parameters.shutdown
                    })
                    .cloned()
                    .ok_or_else(|| invalid("Stale end-session request"))?,
            ),
            None => None,
        };
        let mut save_decision = None;
        let target = if global {
            let decision = self.authorize(
                ending.as_ref().map_or(
                    if parameters.shutdown {
                        PolicyOperation::Logout
                    } else {
                        PolicyOperation::Checkpoint
                    },
                    |intent| intent.action.operation(),
                ),
                ending.as_ref().is_none_or(|intent| intent.requested_save),
                None,
            )?;
            save_decision = Some(decision.clone());
            if decision.save_session {
                Some(CheckpointTarget::new(
                    requested.unwrap_or(""),
                    &decision.session_name,
                    decision.revision,
                )?)
            } else {
                None
            }
        } else {
            parameters.shutdown = false;
            None
        };
        let clients = self
            .core
            .registry
            .clients()
            .iter()
            .filter(|client| {
                client.phase == ClientPhase::Running
                    && (global || requester == Some(client.path.as_str()))
            })
            .filter_map(|client| {
                client
                    .transport
                    .clone()
                    .filter(|transport| !matches!(transport, ClientTransport::Coordinator))
                    .map(|transport| (client.path.clone(), transport))
            })
            .collect::<Vec<_>>();
        if !global && clients.len() != 1 {
            return Err(invalid("Local save requires one registered requester"));
        }
        // WM_COMMAND is restart metadata. When policy declines to save a
        // session there is no legacy checkpoint to collect or validate.
        // Registered clients still get the normal shutdown query and veto.
        let legacy_enabled = global
            && self.admission.config.features.legacy_save
            && (end_request.is_none() || target.is_some());
        let mut saves = self.saves.clone();
        let (generation, actions) = saves.begin_with_external(
            parameters,
            global,
            false,
            clients.clone(),
            Instant::now(),
            legacy_enabled,
        )?;
        let legacy = if legacy_enabled {
            Some(LegacyCapture::begin(
                &self.admission.display,
                generation,
                self.admission.config.limits.clients,
                Instant::now(),
            )?)
        } else {
            None
        };
        if let Some(intent) = ending {
            self.power_preflight()?;
            self.coordinated_hooks(intent.action.operation())?;
            self.end_hook_save = Some(generation);
            self.end_sessions.start(
                intent.id,
                generation,
                save_decision.as_ref().unwrap(),
                &self.inhibitors,
            )?;
        }
        self.saves = saves;
        self.checkpoint = target.map(|target| PendingCheckpoint {
            generation,
            target,
            shutdown: parameters.shutdown,
            members: clients,
            saved: self
                .core
                .registry
                .clients()
                .iter()
                .filter(|client| {
                    (client.phase == ClientPhase::Running
                        && !parameters.shutdown
                        && matches!(client.transport, Some(ClientTransport::Dbus { .. })))
                        || (matches!(
                            client.phase,
                            ClientPhase::Disconnected | ClientPhase::RestartPending
                        ) && matches!(client.properties.restart_style(), 1 | 2))
                })
                .map(|client| {
                    (
                        client.path.clone(),
                        CheckpointClient {
                            id: client.id.clone(),
                            path: client.path.clone(),
                            properties: client.properties.clone(),
                        },
                    )
                })
                .collect(),
        });
        self.legacy = legacy;
        self.legacy_barrier = legacy_enabled.then_some(generation);
        if global {
            self.transition(if parameters.shutdown {
                ManagerState::Shutdown
            } else {
                ManagerState::Checkpoint
            })?;
        }
        self.save_actions(actions)?;
        Ok(generation)
    }

    fn managed_legacy_processes(&self) -> Vec<ProcessIdentity> {
        self.core
            .registry
            .clients()
            .iter()
            .filter(|client| client.phase == ClientPhase::Running)
            .filter_map(|client| match client.transport {
                Some(ClientTransport::Dbus { process, .. }) => Some(process),
                _ => client
                    .provenance
                    .as_ref()
                    .and_then(|provenance| provenance.process),
            })
            .collect()
    }

    fn poll_legacy(&mut self) -> io::Result<()> {
        let Some(generation) = self.legacy_barrier else {
            return Ok(());
        };
        let processes = self.managed_legacy_processes();
        if let Some(legacy) = &mut self.legacy {
            let complete = match legacy.poll(Instant::now(), &processes) {
                Ok(complete) => complete,
                Err(_) => {
                    legacy.cancel();
                    true
                }
            };
            if complete {
                let success = match legacy.revalidate(&processes) {
                    Ok(valid) => valid && legacy.success(),
                    Err(_) => {
                        legacy.cancel();
                        false
                    }
                };
                self.legacy_barrier = None;
                let actions = self.saves.external_ready(generation, success)?;
                self.save_actions(actions)?;
            }
        }
        Ok(())
    }

    /// Commit only the prepared protocol handshake after fresh policy and legacy revalidation.
    /// Persistence, XSMP Die, forced termination and ending this manager are separate milestones.
    pub fn commit_client_end_session(&mut self, generation: u64) -> io::Result<()> {
        self.ensure_authority()?;
        if self.state() != ManagerState::Shutdown || self.legacy_barrier.is_some() {
            return Err(invalid("End-session is not prepared"));
        }
        let ending = self
            .end_sessions
            .current()
            .filter(|intent| intent.save_generation == Some(generation))
            .cloned();
        let decision = self.authorize(
            ending
                .as_ref()
                .map_or(PolicyOperation::Logout, |intent| intent.action.operation()),
            ending.as_ref().is_none_or(|intent| intent.requested_save),
            None,
        )?;
        if ending
            .as_ref()
            .is_some_and(|intent| intent.save_session && decision.save_session)
            && (self.completed_checkpoint.as_ref().map(|c| c.generation) != Some(generation)
                || self.checkpoint_storage["persisted"] != true)
        {
            return Err(invalid("Requested session save was not durably committed"));
        }
        let processes = self.managed_legacy_processes();
        if let Some(legacy) = &mut self.legacy {
            if legacy.generation() != generation || !legacy.revalidate(&processes)? {
                return Err(invalid("Legacy snapshot no longer admits this commit"));
            }
        }
        let mut saves = self.saves.clone();
        let actions = saves.commit_end(generation, Instant::now())?;
        let mut ending_candidate = self.end_sessions.clone();
        if ending.is_some() {
            ending_candidate.commit(generation, &decision, &self.inhibitors)?;
        }
        self.transition(ManagerState::ShutdownPhase2)?;
        self.end_sessions = ending_candidate;
        self.saves = saves;
        self.run_shutdown_commands(generation);
        self.save_actions(actions)
    }

    pub fn cancel_client_save(&mut self, generation: u64) -> io::Result<()> {
        self.ensure_authority()?;
        let actions = self.saves.cancel(generation)?;
        self.save_actions(actions)
    }

    fn xsmp_request(&mut self, connection: u64, request: XsmpRequest) -> io::Result<()> {
        if let XsmpRequest::Register(previous) = request {
            if self.xsmp_path(connection).is_some()
                || !matches!(self.state(), ManagerState::Startup | ManagerState::Idle)
            {
                return Err(invalid("XSMP registration is not valid now"));
            }
            self.sync_registry()?;
            let mut next = self.core.clone();
            let path = if previous.is_empty() {
                next.registry.register(
                    "",
                    "",
                    ClientTransport::Xsmp {
                        connection,
                        generation: connection,
                    },
                )?
            } else {
                let ticket = next
                    .registry
                    .clients()
                    .iter()
                    .find(|client| client.id == previous && client.phase == ClientPhase::Pending)
                    .and_then(|client| client.provenance.as_ref())
                    .map(|p| p.ticket)
                    .ok_or_else(|| invalid("Unknown XSMP previous ID"))?;
                next.registry
                    .register_restored_xsmp("", &previous, connection, connection, ticket)?
            };
            let client = next.registry.running(&path).unwrap();
            if let Some(provenance) = &client.provenance {
                let process = provenance
                    .process
                    .ok_or_else(|| invalid("Restored XSMP generation is not launched"))?;
                self.startup
                    .as_mut()
                    .ok_or_else(|| invalid("Missing restore executor"))?
                    .registered(provenance.ticket, process.pid)?;
            }
            let mut body = Vec::new();
            ice::xsmp_array(&mut body, client.id.as_bytes());
            self.ice
                .as_mut()
                .unwrap()
                .send(connection, ice::SM_REGISTER_REPLY, [0, 0], body)?;
            self.publish(next, vec![ManagerEvent::ClientRegistered(path.clone())])?;
            if previous.is_empty() {
                let transport = ClientTransport::Xsmp {
                    connection,
                    generation: connection,
                };
                let (_, actions) = self.saves.begin(
                    SaveParameters::initial(),
                    false,
                    true,
                    vec![(path, transport)],
                    Instant::now(),
                )?;
                self.save_actions(actions)?;
            }
            return Ok(());
        }
        let path = self
            .xsmp_path(connection)
            .ok_or_else(|| invalid("XSMP client has not registered"))?;
        match request {
            XsmpRequest::Get => {
                let body =
                    ice::encode_properties(&self.core.registry.running(&path).unwrap().properties)?;
                self.ice.as_mut().unwrap().send(
                    connection,
                    ice::SM_PROPERTIES_REPLY,
                    [0, 0],
                    body,
                )?;
            }
            XsmpRequest::Set(changes) => self.edit_xsmp(&path, Some(changes), None)?,
            XsmpRequest::Delete(names) => self.edit_xsmp(&path, None, Some(names))?,
            XsmpRequest::Close(_) => {
                self.ice.as_mut().unwrap().close(connection);
                self.remove_client(&path)?;
            }
            XsmpRequest::Save { parameters, global } => {
                self.begin_client_save(Some(&path), parameters, global)?;
            }
            callback => {
                let token = self
                    .saves
                    .token(&path)
                    .ok_or_else(|| invalid("No outstanding XSMP save receipt"))?;
                if token.transport
                    != (ClientTransport::Xsmp {
                        connection,
                        generation: connection,
                    })
                {
                    return Err(invalid("Stale XSMP connection generation"));
                }
                let actions = match callback {
                    XsmpRequest::Interact(dialog) => self.saves.interact(&token, dialog)?,
                    XsmpRequest::InteractDone(cancel) => {
                        self.saves.interact_done(&token, cancel)?
                    }
                    XsmpRequest::PhaseTwo => self.saves.phase_two(&token)?,
                    XsmpRequest::Done(success) => self.saves.done(&token, success)?,
                    _ => return Err(invalid("Invalid XSMP callback")),
                };
                self.save_actions(actions)?;
            }
        }
        Ok(())
    }

    fn edit_xsmp(
        &mut self,
        path: &str,
        changes: Option<Vec<(String, SmValue)>>,
        names: Option<Vec<String>>,
    ) -> io::Result<()> {
        let before = self
            .core
            .registry
            .running(path)
            .map(|c| c.properties.clone());
        let mut next = self.core.clone();
        let client = next
            .registry
            .running_mut(path)
            .ok_or_else(|| invalid("Disconnected XSMP client"))?;
        let events = if let Some(changes) = changes {
            client.properties.set_xsmp(changes)?
        } else {
            client
                .properties
                .delete_xsmp(names.as_deref().unwrap_or_default())?
        };
        if let Some(provenance) = &client.provenance {
            let pid = provenance
                .process
                .ok_or_else(|| invalid("Missing owned process receipt"))?
                .pid;
            self.startup
                .as_mut()
                .ok_or_else(|| invalid("Missing startup executor"))?
                .update_properties(provenance.ticket, pid, &client.properties)?;
        }
        self.client_events(path, events)?;
        let after = client.properties.clone();
        self.core = next;
        if let Some(before) = before {
            self.discard_changed(&before, &after);
        }
        Ok(())
    }

    fn poll_ice(&mut self) -> io::Result<()> {
        let events = self
            .ice
            .as_mut()
            .map(|server| server.poll(Instant::now()))
            .unwrap_or_default();
        for event in events {
            match event {
                IceEvent::Disconnected(connection) => {
                    if let Some(path) = self.xsmp_path(connection) {
                        self.remove_client(&path)?;
                    }
                }
                IceEvent::Request {
                    connection,
                    sequence,
                    minor,
                    request,
                } => {
                    let bad_value = matches!(
                        &request,
                        XsmpRequest::Set(_) | XsmpRequest::Delete(_)
                    ) || (matches!(&request,XsmpRequest::Register(previous) if !previous.is_empty())
                        && self.xsmp_path(connection).is_none()
                        && matches!(self.state(), ManagerState::Startup | ManagerState::Idle));
                    if self.xsmp_request(connection, request).is_err() {
                        if let Some(server) = &mut self.ice {
                            let _ = server.error(connection, minor, sequence, !bad_value);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn client_response(
        &mut self,
        request: &BusMessage,
        signature: &str,
    ) -> Result<Vec<BusValue>, (&'static str, &'static str)> {
        let path = request
            .path
            .as_deref()
            .ok_or((UNKNOWN_OBJECT, "Missing client path"))?;
        let client = self
            .core
            .registry
            .running(path)
            .ok_or((UNKNOWN_OBJECT, "Unknown session client"))?;
        let interface = request.interface.as_deref();
        let member = request.member.as_deref().unwrap_or("");
        if interface == Some(INTROSPECTABLE) && member == "Introspect" {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "Introspect takes no arguments"));
            }
            return Ok(vec![BusValue::String(client_introspection(path))]);
        }
        if interface == Some(PEER) && member == "Ping" {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "Ping takes no arguments"));
            }
            return Ok(vec![]);
        }
        if !matches!(interface, None | Some(CLIENT_INTERFACE)) {
            return Err((UNKNOWN_INTERFACE, "Unknown client interface"));
        }
        let method = CLIENT_METHODS
            .iter()
            .find(|method| method.0 == member)
            .ok_or((UNKNOWN_METHOD, "Unknown client method"))?;
        if signature != method.1 {
            return Err((INVALID_ARGS, "Incorrect client method arguments"));
        }
        match member {
            "GetID" => Ok(vec![BusValue::String(client.id.clone())]),
            "GetState" => Ok(vec![BusValue::U32(client.state())]),
            "GetAllSmProperties" => Ok(vec![client.properties.to_bus(None)]),
            "GetSmProperties" => {
                let names = SmProperties::names(&request.body[0])
                    .map_err(|_| (INVALID_ARGS, "Invalid property names"))?;
                Ok(vec![client.properties.to_bus(Some(&names))])
            }
            "SetSmProperties" | "DeleteSmProperties" => {
                let process = self.client_owner(request, path)?;
                let before = self.core.registry.running(path).unwrap().properties.clone();
                let mut next = self.core.clone();
                let client = next.registry.running_mut(path).unwrap();
                let events = if member == "SetSmProperties" {
                    let changes = SmProperties::from_bus(&request.body[0])
                        .map_err(|_| (INVALID_ARGS, "Invalid typed property dictionary"))?;
                    client.properties.set(changes)
                } else {
                    let names = SmProperties::names(&request.body[0])
                        .map_err(|_| (INVALID_ARGS, "Invalid property names"))?;
                    client.properties.delete(&names)
                }
                .map_err(|_| (INVALID_ARGS, "Invalid property edit; no properties changed"))?;
                if let Some(provenance) = &client.provenance {
                    self.startup
                        .as_mut()
                        .ok_or((INVALID_ARGS, "Startup coordinator unavailable"))?
                        .update_properties(provenance.ticket, process.pid, &client.properties)
                        .map_err(|_| {
                            (
                                INVALID_ARGS,
                                "Invalid owned launch properties or stale startup generation",
                            )
                        })?;
                }
                let after = client.properties.clone();
                self.client_events(path, events)
                    .map_err(|_| (NOT_SUPPORTED, "Property event publication failed"))?;
                self.core = next;
                self.discard_changed(&before, &after);
                Ok(vec![])
            }
            "Terminate" => {
                self.client_owner(request, path)?;
                let receipt =
                    self.client_observation(self.core.registry.running(path).unwrap())["receipt"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                self.terminate_client(&receipt, false).map_err(|_| {
                    (
                        NOT_SUPPORTED,
                        "Friendly client termination was not admitted",
                    )
                })?;
                Ok(vec![])
            }
            "EndSessionResponse" => {
                self.client_owner(request, path)?;
                let token = self.saves.token(path).ok_or((
                    "org.xfce.SessionManager.Error.Failed",
                    "No outstanding end-session response receipt",
                ))?;
                let [BusValue::Bool(success), BusValue::String(reason)] = request.body.as_slice()
                else {
                    unreachable!()
                };
                if reason.len() > saving::MAX_RESPONSE_REASON_BYTES || reason.contains('\0') {
                    return Err((INVALID_ARGS, "Invalid end-session reason"));
                }
                let actions = self.saves.response(&token, *success, reason).map_err(|_| {
                    (
                        "org.xfce.SessionManager.Error.Failed",
                        "Late or invalid end-session response",
                    )
                })?;
                self.save_actions(actions)
                    .map_err(|_| (NOT_SUPPORTED, "Save response publication failed"))?;
                Ok(vec![])
            }
            _ => {
                self.client_owner(request, path)?;
                Err((
                    NOT_SUPPORTED,
                    "This method requires the later save/termination coordinator",
                ))
            }
        }
    }

    fn response(
        &mut self,
        request: &BusMessage,
    ) -> Result<Vec<BusValue>, (&'static str, &'static str)> {
        let signature = request
            .body_signature()
            .map_err(|_| (INVALID_ARGS, "Invalid method signature"))?;
        if request
            .encode()
            .map_err(|_| (INVALID_ARGS, "Invalid session-manager request"))?
            .len()
            > self.admission.config.limits.request_bytes
        {
            return Err((
                LIMITS_EXCEEDED,
                "Session-manager request byte budget exceeded",
            ));
        }
        if request.path.as_deref() != Some(PATH) {
            return self.client_response(request, &signature);
        }
        let interface = request.interface.as_deref();
        let member = request.member.as_deref();
        if interface == Some(INTROSPECTABLE) && member == Some("Introspect") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "Introspect takes no arguments"));
            }
            return Ok(vec![BusValue::String(introspection())]);
        }
        if interface == Some(PEER) && member == Some("Ping") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "Ping takes no arguments"));
            }
            return Ok(vec![]);
        }
        if interface == Some(NATIVE_INTERFACE)
            && matches!(
                member,
                Some(
                    "GetRunningClients"
                        | "SetClientPreferences"
                        | "TerminateClient"
                        | "GetSavedSessions"
                        | "RemoveSavedSessions"
                        | "ChooseSavedSession"
                        | "SaveCurrentSession"
                        | "GetSessionPreferences"
                        | "SetSessionPreference"
                )
            )
        {
            self.editor_caller(request)?;
            let result = match (member, request.body.as_slice()) {
                (Some("GetRunningClients"), []) => self.running_clients(),
                (Some("GetSavedSessions"), []) => self.observe_saved_sessions(),
                (
                    Some("RemoveSavedSessions"),
                    [BusValue::U64(receipt), BusValue::String(names)],
                ) => self.remove_editor_sessions(*receipt, names),
                (
                    Some("ChooseSavedSession"),
                    [
                        BusValue::U64(receipt),
                        BusValue::String(name),
                        BusValue::U64(revision),
                    ],
                ) => self.choose_editor_session(*receipt, name, *revision),
                (Some("SaveCurrentSession"), [BusValue::String(name)]) => self
                    .checkpoint(name)
                    .map(|generation| json!({"generation":generation,"state":"saving"})),
                (Some("GetSessionPreferences"), []) => self.session_preferences(),
                (
                    Some("SetSessionPreference"),
                    [
                        BusValue::String(path),
                        BusValue::Bool(value),
                        BusValue::Bool(reset),
                        BusValue::U64(revision),
                    ],
                ) => self.ensure_authority().and_then(|_| {
                    self.admission.policy.edit_preference(
                        path,
                        (!reset).then_some(*value),
                        *revision,
                    )
                }),
                (
                    Some("SetClientPreferences"),
                    [
                        BusValue::String(receipt),
                        BusValue::Byte(priority),
                        BusValue::Byte(restart),
                    ],
                ) => self.edit_client(receipt, *priority, *restart),
                (Some("TerminateClient"), [BusValue::String(receipt), BusValue::Bool(force)]) => {
                    self.terminate_client(receipt, *force)
                }
                _ => return Err((INVALID_ARGS, "Invalid client editor arguments")),
            }
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => (
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "Session policy denies editor operation",
                ),
                io::ErrorKind::Unsupported => (
                    NOT_SUPPORTED,
                    "Operation needs owned authority or explicit opt-in",
                ),
                _ => (
                    "org.hexface.Session.Error.Conflict",
                    "Editor observation changed or operation unavailable; refresh. Submitted writes may have applied",
                ),
            })?;
            return Ok(vec![BusValue::String(result.to_string())]);
        }
        if interface == Some(NATIVE_INTERFACE) && member == Some("GetCapabilities") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "GetCapabilities takes no arguments"));
            }
            let value = self.capabilities().map_err(|_| {
                (
                    "org.hexface.Session.Error.Unavailable",
                    "Current session capabilities unavailable",
                )
            })?;
            return Ok(vec![BusValue::String(value.value().to_string())]);
        }
        if interface == Some(NATIVE_INTERFACE) && member == Some("GetStatus") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "GetStatus takes no arguments"));
            }
            let _ = self.refresh_policy();
            return Ok(vec![BusValue::String(self.status().to_string())]);
        }
        if interface == Some(NATIVE_INTERFACE) && member == Some("GetActionCapabilities") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "GetActionCapabilities takes no arguments"));
            }
            return Ok(vec![BusValue::String(
                self.action_capabilities().to_string(),
            )]);
        }
        if interface == Some(NATIVE_INTERFACE) && member == Some("GetPolicy") {
            if !signature.is_empty() {
                return Err((INVALID_ARGS, "GetPolicy takes no arguments"));
            }
            let policy = self.refresh_policy().map_err(|_| {
                (
                    "org.hexface.Session.Error.PolicyUnavailable",
                    "Session policy is unavailable",
                )
            })?;
            return Ok(vec![BusValue::String(policy.to_string())]);
        }
        if interface == Some(NATIVE_INTERFACE) && member == Some("Authorize") {
            let [
                BusValue::String(operation),
                BusValue::Bool(save),
                BusValue::U64(revision),
            ] = request.body.as_slice()
            else {
                return Err((
                    INVALID_ARGS,
                    "Authorize requires operation, allow-save and revision",
                ));
            };
            let operation = PolicyOperation::parse(operation)
                .map_err(|_| (INVALID_ARGS, "Unknown operation"))?;
            let decision =
                self.authorize(operation, *save, Some(*revision))
                    .map_err(|e| match e.kind() {
                        io::ErrorKind::WouldBlock => (
                            "org.hexface.Session.Error.Conflict",
                            "Session policy changed; query again",
                        ),
                        io::ErrorKind::PermissionDenied => (
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Session policy denies this operation",
                        ),
                        _ => (
                            "org.hexface.Session.Error.PolicyUnavailable",
                            "Session policy is unavailable",
                        ),
                    })?;
            return Ok(vec![BusValue::String(json!({"revision":decision.revision,"session_name":decision.session_name,"save_session":decision.save_session,
                "lock_before_sleep":decision.lock_before_sleep,"operation_implemented":false,"admission_implemented":matches!(operation,PolicyOperation::Checkpoint|PolicyOperation::Logout|PolicyOperation::Restart|PolicyOperation::Shutdown),"os_action_completed":false}).to_string())]);
        }
        if matches!(interface, Some(INTROSPECTABLE | PEER | NATIVE_INTERFACE)) {
            return Err((
                UNKNOWN_METHOD,
                "Unknown method on the selected session-manager interface",
            ));
        }
        if !matches!(interface, None | Some(INTERFACE)) {
            return Err((UNKNOWN_INTERFACE, "Unknown session-manager interface"));
        }
        let method = METHODS
            .iter()
            .find(|m| Some(m.name) == member)
            .ok_or((UNKNOWN_METHOD, "Unknown session-manager method"))?;
        if signature != method.input.concat() {
            return Err((INVALID_ARGS, "Incorrect session-manager method arguments"));
        }
        if let Ok(operation) = PolicyOperation::parse(method.name) {
            let save = match request.body.as_slice() {
                [BusValue::Bool(_), BusValue::Bool(save)] | [BusValue::Bool(save)] => *save,
                _ => false,
            };
            self.authorize(operation, save, None).map_err(|error| {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Session policy denies this operation",
                    )
                } else {
                    (
                        "org.hexface.Session.Error.PolicyUnavailable",
                        "Session policy is unavailable",
                    )
                }
            })?;
        }
        Ok(match method.action {
            MethodAction::Info => vec![
                BusValue::String(MANAGER_NAME.into()),
                BusValue::String(VERSION.into()),
                BusValue::String(VENDOR.into()),
            ],
            MethodAction::State => vec![BusValue::U32(self.core.state() as u32)],
            MethodAction::Clients => vec![BusValue::Array {
                element_signature: "o".into(),
                values: self
                    .core
                    .clients()
                    .iter()
                    .cloned()
                    .map(BusValue::ObjectPath)
                    .collect(),
            }],
            MethodAction::Checkpoint => {
                let [BusValue::String(name)] = request.body.as_slice() else {
                    unreachable!()
                };
                if name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
                    return Err((INVALID_ARGS, "Invalid checkpoint session name"));
                }
                self.checkpoint(name).map_err(|error| {
                    if error.kind() == io::ErrorKind::PermissionDenied {
                        (
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Session policy denies checkpoint",
                        )
                    } else {
                        (
                            "org.xfce.SessionManager.Error.Failed",
                            "Checkpoint requires idle, available save coordinator",
                        )
                    }
                })?;
                vec![]
            }
            MethodAction::EndSession(action) => {
                let (show_dialog, allow_save) = match request.body.as_slice() {
                    [BusValue::Bool(dialog), BusValue::Bool(save)] => (*dialog, *save),
                    [BusValue::Bool(save)] => (false, *save),
                    _ => unreachable!(),
                };
                let (owner, _) = self.credentials(request).map_err(|_| {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "End-session caller is unavailable",
                    )
                })?;
                self.request_end_session(action, show_dialog, allow_save, &owner)
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::PermissionDenied {
                            (
                                "org.freedesktop.DBus.Error.AccessDenied",
                                "Session action denied or inhibited",
                            )
                        } else {
                            (
                                "org.xfce.SessionManager.Error.Failed",
                                "Session action requires idle available manager",
                            )
                        }
                    })?;
                vec![]
            }
            MethodAction::Inhibit => {
                let [
                    BusValue::String(app),
                    BusValue::U32(window),
                    BusValue::String(reason),
                    BusValue::U32(flags),
                ] = request.body.as_slice()
                else {
                    unreachable!()
                };
                let (owner, _) = self.credentials(request).map_err(|_| {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Inhibitor caller is unavailable",
                    )
                })?;
                let cookie = self
                    .inhibitors
                    .inhibit(&owner, app, *window, reason, *flags)
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::OutOfMemory {
                            (LIMITS_EXCEEDED, "Session inhibitor quota exceeded")
                        } else {
                            (INVALID_ARGS, "Invalid session inhibitor flags or metadata")
                        }
                    })?;
                vec![BusValue::U32(cookie)]
            }
            MethodAction::Uninhibit => {
                let [BusValue::U32(cookie)] = request.body.as_slice() else {
                    unreachable!()
                };
                let (owner, _) = self.credentials(request).map_err(|_| {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Inhibitor caller is unavailable",
                    )
                })?;
                self.inhibitors
                    .uninhibit(&owner, *cookie)
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::PermissionDenied {
                            (
                                "org.freedesktop.DBus.Error.AccessDenied",
                                "Inhibitor belongs to another caller",
                            )
                        } else {
                            (INVALID_ARGS, "Unknown session inhibitor cookie")
                        }
                    })?;
                vec![]
            }
            MethodAction::IsInhibited => {
                let [BusValue::U32(flags)] = request.body.as_slice() else {
                    unreachable!()
                };
                vec![BusValue::Bool(
                    self.inhibitors
                        .is_inhibited(*flags)
                        .map_err(|_| (INVALID_ARGS, "Invalid session inhibition flags"))?,
                )]
            }
            MethodAction::Register => return self.register_client(request),
            MethodAction::Unregister => {
                let [BusValue::ObjectPath(path)] = request.body.as_slice() else {
                    unreachable!()
                };
                self.client_owner(request, path)?;
                self.remove_client(path)
                    .map_err(|_| (NOT_SUPPORTED, "Client disconnection publication failed"))?;
                vec![]
            }
            MethodAction::Capability(action) => {
                vec![BusValue::Bool(self.system_capability(action))]
            }
            MethodAction::Sleep(action) => {
                if !self.admission.config.features.system_actions {
                    return Err((NOT_SUPPORTED, "System actions are disabled"));
                }
                self.credentials(request).map_err(|_| {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Sleep caller is unavailable",
                    )
                })?;
                self.sleep(action).map_err(|error| {
                    if error.kind() == io::ErrorKind::PermissionDenied {
                        (
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Sleep denied by policy, inhibitor or backend",
                        )
                    } else {
                        (
                            "org.xfce.SessionManager.Error.Failed",
                            "Required locker or sleep backend failed; inspect system status",
                        )
                    }
                })?;
                vec![]
            }
            MethodAction::Lock | MethodAction::SwitchUser => {
                if !self.admission.config.features.system_actions {
                    return Err((NOT_SUPPORTED, "System actions disabled"));
                }
                self.credentials(request).map_err(|_| {
                    (
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Unqualified action caller",
                    )
                })?;
                if matches!(method.action, MethodAction::Lock) {
                    vec![BusValue::Bool(self.lock().is_ok())]
                } else {
                    self.switch_user().map_err(|e| {
                        if e.kind() == io::ErrorKind::PermissionDenied {
                            (
                                "org.freedesktop.DBus.Error.AccessDenied",
                                "User switch denied",
                            )
                        } else {
                            (
                                "org.xfce.SessionManager.Error.Failed",
                                "Display manager switch failed; session remains live",
                            )
                        }
                    })?;
                    vec![]
                }
            }
        })
    }

    /// Bound each dispatch batch. SDK framing also bounds decoded messages and its pending queue.
    /// A failed authority check or reply retires this lease; there is no reconnect/takeover loop.
    pub fn poll(&mut self) -> io::Result<()> {
        // The bus reports name loss below. Dispatch and privileged operations
        // still verify ownership synchronously before performing any work.
        if self.bus.is_none() || self.state() != ManagerState::Idle {
            self.ensure_authority()?;
        }
        if Instant::now() >= self.next_policy {
            self.next_policy = Instant::now() + POLICY_REFRESH;
            if self.admission.policy.changed() {
                let _ = self.refresh_policy();
            }
        }
        self.poll_client_terminations()?;
        self.end_sessions.expire(Instant::now());
        self.poll_sleep();
        self.poll_shutdown()?;
        let active = self.lifecycle.active();
        if let Err(error) = self.lifecycle.poll(Instant::now()) {
            self.lifecycle_error = Some(error.to_string());
        }
        if self.lifecycle.active() < active && self.state() == ManagerState::Idle {
            self.flush_lifecycle();
        }
        self.poll_startup()?;
        let expired = self.saves.expire(Instant::now())?;
        self.save_actions(expired)?;
        self.poll_ice()?;
        self.poll_legacy()?;
        let expired = self.saves.expire(Instant::now())?;
        self.save_actions(expired)?;
        for index in 0..self.admission.config.limits.requests_per_tick {
            let timeout = if index == 0 {
                self.admission.config.limits.poll_interval
            } else {
                Duration::ZERO
            };
            let received = self.bus.as_mut().unwrap().receive(timeout);
            let request = match received {
                Ok(Some(request)) => request,
                Ok(None) => return Ok(()),
                Err(error) => {
                    self.retire();
                    return Err(other(error));
                }
            };
            if request.kind == BusMessageKind::Signal
                && request.sender.as_deref() == Some(BUS)
                && request.path.as_deref() == Some(BUS_PATH)
                && request.interface.as_deref() == Some(BUS)
                && request.member.as_deref() == Some("NameOwnerChanged")
            {
                if let [BusValue::String(name), _, BusValue::String(new)] = request.body.as_slice()
                {
                    if name.starts_with(':') && new.is_empty() {
                        self.inhibitors.owner_gone(name);
                        for path in self.core.registry.owner_paths(name) {
                            self.remove_client(&path)?;
                        }
                    }
                    if name == SERVICE && new != &self.unique {
                        self.retire();
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "Session-manager name changed",
                        ));
                    }
                }
            }
            if request.kind != BusMessageKind::MethodCall {
                continue;
            }
            self.ensure_authority()?;
            let response = self.response(&request);
            if request.flags & BUS_NO_REPLY_EXPECTED != 0 {
                continue;
            }
            let bus = self.bus.as_mut().unwrap();
            let result = match response {
                Ok(body) => bus.reply(&request, body),
                Err((name, message)) => {
                    bus.reply_error(&request, name, vec![BusValue::String(message.into())])
                }
            };
            if let Err(error) = result {
                self.retire();
                return Err(other(error));
            }
        }
        Ok(())
    }
}

impl Drop for ManagerService {
    fn drop(&mut self) {
        self.retire();
    }
}

pub fn command(arguments: impl Iterator<Item = String>) -> Result<(), Box<dyn std::error::Error>> {
    let original = arguments.collect::<Vec<_>>();
    let mut arguments = original.clone().into_iter();
    let mut action = None;
    let mut shared = None;
    let mut configuration = None;
    let mut managed_prefix = None;
    let mut display = None;
    let mut duration = None;
    let mut saved_session = None;
    let mut import_file = None;
    let mut seen = BTreeSet::new();
    while let Some(argument) = arguments.next() {
        if !seen.insert(argument.clone()) {
            return Err(invalid("Duplicate session-manager argument").into());
        }
        match argument.as_str() {
            "--session-manager"
            | "--session-manager-status"
            | "--session-manager-list-sessions"
            | "--session-capabilities"
            | "--session-manager-capabilities" => {
                if action.replace(argument).is_some() {
                    return Err(invalid("Select one session-manager action").into());
                }
            }
            "--managed-prefix" => {
                managed_prefix = Some(PathBuf::from(
                    arguments
                        .next()
                        .ok_or_else(|| invalid("Missing managed prefix"))?,
                ));
            }
            "--saved-session" => {
                saved_session = Some(
                    arguments
                        .next()
                        .ok_or_else(|| invalid("Missing saved session name"))?,
                );
            }
            "--import-session-file" => {
                import_file = Some(PathBuf::from(
                    arguments
                        .next()
                        .ok_or_else(|| invalid("Missing import file"))?,
                ));
            }
            "--config" => {
                shared =
                    Some(PathBuf::from(arguments.next().ok_or_else(|| {
                        invalid("Missing shared configuration path")
                    })?))
            }
            "--session-manager-config" => {
                configuration =
                    Some(PathBuf::from(arguments.next().ok_or_else(|| {
                        invalid("Missing session-manager configuration")
                    })?))
            }
            "--display" => {
                display = Some(
                    arguments
                        .next()
                        .ok_or_else(|| invalid("Missing session-manager display"))?,
                )
            }
            "--duration" => {
                let seconds: u64 = arguments
                    .next()
                    .ok_or_else(|| invalid("Missing session-manager duration"))?
                    .parse()?;
                duration = Some(Duration::from_secs(seconds));
            }
            _ => {
                return Err(invalid(format!("Unknown session-manager argument {argument}")).into());
            }
        }
    }
    let action = action.ok_or_else(|| invalid("Missing session-manager action"))?;
    if action == "--session-capabilities" {
        if display.is_some()
            || duration.is_some()
            || saved_session.is_some()
            || import_file.is_some()
            || managed_prefix.is_some()
        {
            return Err(invalid("Static capability query accepts configuration paths only").into());
        }
        let config = if let Some(path) = configuration {
            SessionConfig::load(&path)?
        } else if let Some(path) = shared {
            SessionConfig::load(&SessionConfig::path_for(&path))?
        } else {
            SessionConfig::default()
        };
        config.validate()?;
        println!(
            "{}",
            SessionCapabilities::for_configuration(&config).value()
        );
        return Ok(());
    }
    if managed_prefix.is_some() && action != "--session-manager" {
        return Err(invalid("Managed prefix is only valid for manager startup").into());
    }
    let address = std::env::var_os("DBUS_SESSION_BUS_ADDRESS")
        .map(|v| {
            v.into_string()
                .map_err(|_| invalid("Session bus address is not UTF-8"))
        })
        .transpose()?;
    if matches!(
        action.as_str(),
        "--session-manager-status" | "--session-manager-capabilities"
    ) {
        if shared.is_some() || configuration.is_some() || display.is_some() || duration.is_some() {
            return Err(invalid(
                "Session-manager status accepts no configuration/display/duration options",
            )
            .into());
        }
        let mut bus = DesktopBusConnection::connect_address(
            address
                .as_deref()
                .ok_or_else(|| invalid("Missing session bus address"))?,
        )?;
        let owner = bus.get_name_owner(SERVICE)?;
        let reply = bus.call_timeout(
            &owner,
            PATH,
            NATIVE_INTERFACE,
            if action == "--session-manager-capabilities" {
                "GetCapabilities"
            } else {
                "GetStatus"
            },
            vec![],
            IO_TIMEOUT,
        )?;
        let (BusMessageKind::MethodReturn, [BusValue::String(value)]) =
            (reply.kind, reply.body.as_slice())
        else {
            return Err(io::Error::other("No native session-manager status is available").into());
        };
        if reply.sender.as_deref() != Some(&owner) || bus.get_name_owner(SERVICE)? != owner {
            return Err(invalid("Manager authority changed during capability/status query").into());
        }
        let value: Value = serde_json::from_str(value)?;
        if action == "--session-manager-capabilities" {
            SessionCapabilities::from_value(&value)?;
        }
        println!("{value}");
        return Ok(());
    }
    let configuration = match configuration {
        Some(path) => path,
        None => {
            let shared = match shared.clone() {
                Some(path) => path,
                None => crate::display_scaling::OutputScaleConfig::user_path()?,
            };
            SessionConfig::path_for(&shared)
        }
    };
    let shared = shared.unwrap_or_else(|| configuration.with_file_name("scales.json"));
    if action == "--session-manager-list-sessions" {
        if saved_session.is_some() || import_file.is_some() {
            return Err(
                invalid("Listing sessions does not accept executable/import intent").into(),
            );
        }
        SessionConfig::load(&configuration)?.validate()?;
        let path = SessionStore::for_configuration(&configuration);
        let catalog = if !path.exists() {
            SessionCatalog::default()
        } else {
            SessionStore::open(&path)?.catalog()?
        };
        println!(
            "{}",
            json!({"sessions":catalog.ordered().iter().map(|s|json!({"name":s.name,"revision":s.revision,"last_access":s.last_access,"clients":s.clients.len()+s.legacy.len(),"preview_available":s.preview.as_ref().is_some_and(|p|valid_preview(p))})).collect::<Vec<_>>(),"execution":false})
        );
        return Ok(());
    }

    let display = display
        .or_else(|| std::env::var("DISPLAY").ok())
        .ok_or_else(|| invalid("Missing session-manager X11 display"))?;
    let deadline = duration
        .map(|d| {
            Instant::now()
                .checked_add(d)
                .ok_or_else(|| invalid("Session-manager duration overflow"))
        })
        .transpose()?;
    let mut environment = SessionEnvironment::capture_for_config(&display, &configuration)?;
    let managed = managed_prefix
        .as_ref()
        .map(|prefix| {
            ManagedSessionInstallation::from_prefix(prefix)
                .map_err(other)?
                .ok_or_else(|| invalid("No managed installation"))
        })
        .transpose()?;
    if let Some(install) = &managed {
        if shared != install.desktop().preferences_path() {
            return Err(invalid("Alias configuration differs from managed preferences").into());
        }
        environment.apply_installation(install.desktop())?;
        let mut paths = vec![install.desktop().executable().parent().unwrap().to_owned()];
        paths.extend(
            environment
                .get("PATH")
                .map(std::env::split_paths)
                .into_iter()
                .flatten(),
        );
        environment.set("PATH", std::env::join_paths(paths)?)?;
    }

    let Some(address) = address else {
        SessionConfig::load(&configuration)?.validate()?;
        return runtime::bootstrap_bus(&original, &environment);
    };
    let _managed_lease = managed
        .as_ref()
        .map(ManagedSessionInstallation::acquire_session)
        .transpose()?;
    let admission = SessionAdmission::load(&configuration, &display, &address)?;
    let inherited = std::env::var_os("SESSION_MANAGER")
        .map(|value| {
            value
                .into_string()
                .map_err(|_| invalid("Inherited SESSION_MANAGER is not UTF-8"))
        })
        .transpose()?;
    let bus = DesktopBusConnection::connect_address(&address)?;
    let mut service = ManagerService::acquire(admission, bus, inherited.as_deref())?;
    service.refresh_policy()?;
    if let Some(path) = import_file {
        service.authorize(PolicyOperation::Checkpoint, true, None)?;
        service.session_store()?.import_key_file(&path, None)?;
    }
    if let Some(name) = saved_session {
        let catalog = service.session_store()?.catalog()?;
        let observed = catalog
            .sessions
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| invalid("Named saved session missing"))?;
        service.select_saved_session(observed)?;
    }
    environment = service.prepare_services(environment)?;
    service.activation = Some(if service.services_activation {
        environment.publish_with_services(service.bus.as_mut().unwrap())?
    } else {
        environment.publish(service.bus.as_mut().unwrap())?
    });
    let mut power = managed_prefix.as_deref().and_then(|prefix| {
        hex_power_management::manager::deployment::Supervisor::open(prefix, &address)
            .unwrap_or_else(|e| {
                eprintln!("Keeping session autostart for power services: {e}");
                None
            })
    });
    service.managed_power = power.is_some();
    service.packaged_login = managed.as_ref().is_some_and(|m| m.desktop().is_packaged());
    // The autostart runner deliberately rejects recursive session commands.
    // Supervise the installed shell directly so the startup plan also knows
    // that the desktop and panel are already owned.
    if let Some(install) = &managed
        && service.admission.config.children.is_empty()
        && service.admission.config.startup.enabled
        && install.desktop_deployment().selected()?
            == crate::hex_desktop::installation::DesktopBackend::Native
    {
        service.admission.config.children.push(ChildSpec {
            program: install.desktop().executable().to_owned(),
            arguments: vec![
                "--session".into(),
                "--config".into(),
                shared.to_str().ok_or("Invalid config path")?.into(),
            ],
            required: true,
        });
    }
    let mut children = SessionSupervisor::start(&service.admission.config.children, &environment)?;
    service.supervision = children.value();
    if service.admission.config.startup.enabled {
        service.begin_startup(environment.clone(), &shared)?;
    } else if service.admission.config.features.xsmp {
        service.transition(ManagerState::Idle)?;
    }
    println!("{}", service.status());
    let mut outcome = None;
    while deadline.is_none_or(|end| Instant::now() < end) {
        if !service.ending() {
            if let Some(roles) = &mut power {
                roles.poll(|command| {
                    environment.apply(command);
                    command
                        .env_remove("WAYLAND_DISPLAY")
                        .env_remove("WAYLAND_SOCKET");
                })
            }
        }
        service.set_bootstrap_alive(children.owned_alive());
        service.poll()?;
        service.process_end_dialog(deadline)?;
        if service.shutdown_ready() {
            children.finish_shutdown()?;
            if let Err(error) = service.finalize_end_session() {
                eprintln!("Hexface final action failed; manager remains idle: {error}");
            }
        }
        if service.exit_requested() {
            break;
        }
        if !service.admission.policy.available() {
            return Err(io::Error::other("Required session policy became unavailable").into());
        }
        if let Some(status) = children.poll()? {
            if !service.ending() {
                outcome = Some(status);
                break;
            }
        }
        service.supervision = children.value();
    }
    drop(power);
    drop(children);
    service.retire();
    outcome.map(runtime::status_result).unwrap_or(Ok(()))
}

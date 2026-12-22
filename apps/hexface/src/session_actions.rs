//! Module: hexface.session_actions
//! Purpose: Discover session capabilities and dispatch confirmed, owner-fenced actions.
//! Created: 2026-12-07
//! Architecture: A bounded worker uses installed SDK D-Bus transport; immutable observations
//! feed native controls. Capabilities and inhibitors are rechecked immediately before dispatch.

use crate::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

pub const SERVICE: &str = "org.xfce.SessionManager";
/// Answers the same calls in a Wayland login, which has no session manager.
pub const WAYLAND_SERVICE: &str = "org.hexface.Wayland.Session";
pub const PATH: &str = "/org/xfce/SessionManager";
pub const INTERFACE: &str = "org.xfce.Session.Manager";
const XFCE_SCREEN_SERVICE: &str = "org.xfce.ScreenSaver";
const XFCE_SCREEN_PATH: &str = "/";
const SCREEN_SERVICE: &str = "org.freedesktop.ScreenSaver";
const SCREEN_PATH: &str = "/org/freedesktop/ScreenSaver";
const TIMEOUT: Duration = Duration::from_millis(350);
const LIVE_REPLY_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_CAPABILITY_BYTES: usize = 8192;
const REFRESH: Duration = Duration::from_secs(2);
const QUEUE: usize = 1;
const HELPER_TIMEOUT: Duration = Duration::from_secs(5);
const HELPER_POLL: Duration = Duration::from_millis(20);
const POLICY_BYTES: u64 = 4096;
const POLICY_VERSION: u64 = 1;
const POLICY_FIELDS: &[&str] = &["version", "confirm", "allow_save"];
const LOGOUT_INHIBIT: u32 = crate::application::ApplicationInhibitFlags::LOGOUT.bits();
const SWITCH_INHIBIT: u32 = crate::application::ApplicationInhibitFlags::SWITCH.bits();
const SLEEP_INHIBIT: u32 = crate::application::ApplicationInhibitFlags::SUSPEND.bits();

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SessionAction {
    Logout,
    Restart,
    Shutdown,
    Lock,
    Suspend,
    Hibernate,
    HybridSleep,
    SwitchUser,
}
impl SessionAction {
    pub const ALL: [Self; 8] = [
        Self::Lock,
        Self::SwitchUser,
        Self::Suspend,
        Self::Hibernate,
        Self::HybridSleep,
        Self::Logout,
        Self::Restart,
        Self::Shutdown,
    ];
    pub fn method(self) -> &'static str {
        match self {
            Self::Logout => "Logout",
            Self::Restart => "Restart",
            Self::Shutdown => "Shutdown",
            Self::Lock => "Lock",
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::HybridSleep => "HybridSleep",
            Self::SwitchUser => "SwitchUser",
        }
    }
    pub fn caption(self) -> &'static str {
        match self {
            Self::Logout => "Log out",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut down",
            Self::Lock => "Lock screen",
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::HybridSleep => "Hybrid sleep",
            Self::SwitchUser => "Switch user",
        }
    }
    pub fn confirmation(self) -> bool {
        !matches!(self, Self::Lock | Self::SwitchUser)
    }
    fn capability(self) -> Option<&'static str> {
        match self {
            Self::Restart => Some("CanRestart"),
            Self::Shutdown => Some("CanShutdown"),
            Self::Suspend => Some("CanSuspend"),
            Self::Hibernate => Some("CanHibernate"),
            Self::HybridSleep => Some("CanHybridSleep"),
            _ => None,
        }
    }
    fn inhibitor(self) -> u32 {
        match self {
            Self::Logout | Self::Restart | Self::Shutdown => LOGOUT_INHIBIT,
            Self::SwitchUser => SWITCH_INHIBIT,
            Self::Suspend | Self::Hibernate | Self::HybridSleep => SLEEP_INHIBIT,
            Self::Lock => 0,
        }
    }
    pub fn arguments(self, allow_save: bool) -> Vec<BusValue> {
        match self {
            Self::Logout => vec![BusValue::Bool(false), BusValue::Bool(allow_save)],
            Self::Restart | Self::Shutdown => vec![BusValue::Bool(allow_save)],
            _ => vec![],
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionPolicy {
    pub confirm: bool,
    pub allow_save: bool,
}
impl Default for ActionPolicy {
    fn default() -> Self {
        Self {
            confirm: true,
            allow_save: true,
        }
    }
}
impl ActionPolicy {
    pub fn path_for(config: &Path) -> PathBuf {
        config.with_extension("session-actions.json")
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        let bytes = match std::fs::File::open(path) {
            Ok(v) => {
                let mut bytes = Vec::new();
                v.take(POLICY_BYTES + 1).read_to_end(&mut bytes)?;
                bytes
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if bytes.len() as u64 > POLICY_BYTES {
            return Err(invalid("session policy bound"));
        }
        let v: Value = serde_json::from_slice(&bytes)?;
        if v.as_object().is_none_or(|o| {
            o.len() != POLICY_FIELDS.len() || o.keys().any(|k| !POLICY_FIELDS.contains(&k.as_str()))
        }) || v["version"] != POLICY_VERSION
        {
            return Err(invalid("session policy schema"));
        }
        Ok(Self {
            confirm: v["confirm"]
                .as_bool()
                .ok_or_else(|| invalid("confirmation policy"))?,
            allow_save: v["allow_save"]
                .as_bool()
                .ok_or_else(|| invalid("session save policy"))?,
        })
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        crate::display_scaling::replace_private_file(
            path,
            &serde_json::to_vec(
                &json!({"version":POLICY_VERSION,"confirm":self.confirm,"allow_save":self.allow_save}),
            )?,
        )
        .map_err(io::Error::other)
    }
}
#[derive(Clone, Debug, Default)]
pub struct ActionSnapshot {
    pub owner: Option<String>,
    pub native_manager: bool,
    pub dialog_accepted: bool,
    pub captions: BTreeMap<SessionAction, String>,
    pub lock_owner: Option<String>,
    pub lock_helper: Option<PathBuf>,
    pub allowed: BTreeMap<SessionAction, bool>,
    pub reasons: BTreeMap<SessionAction, String>,
    pub busy: bool,
    pub result: Option<String>,
}
impl ActionSnapshot {
    pub fn caption(&self, action: SessionAction) -> &str {
        self.captions
            .get(&action)
            .map(String::as_str)
            .unwrap_or(action.caption())
    }

    pub fn permits(&self, action: SessionAction) -> bool {
        !self.busy && self.allowed.get(&action) == Some(&true)
    }
}

fn call(
    bus: &mut DesktopBusConnection,
    owner: &str,
    member: &str,
    body: Vec<BusValue>,
) -> io::Result<crate::desktop_bus::BusMessage> {
    bus.call_timeout(owner, PATH, INTERFACE, member, body, TIMEOUT)
        .map_err(io::Error::other)
}
fn boolean(
    bus: &mut DesktopBusConnection,
    owner: &str,
    member: &str,
    body: Vec<BusValue>,
) -> io::Result<bool> {
    let reply = call(bus, owner, member, body)?;
    if reply.kind == BusMessageKind::MethodReturn {
        if let [BusValue::Bool(b)] = reply.body.as_slice() {
            return Ok(*b);
        }
    }
    Err(invalid(&format!(
        "{member}: {}",
        reply
            .error_name
            .unwrap_or_else(|| "invalid boolean reply".into())
    )))
}
pub fn find_lock_helper(paths: &[PathBuf]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &Path| {
        p.is_absolute()
            && std::fs::metadata(p)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("hex-screensaver-command");
        if executable(&sibling) {
            return Some(sibling);
        }
    }
    paths
        .iter()
        .flat_map(|p| [p.join("hex-screensaver-command"), p.join("xflock4")])
        .find(|p| executable(p))
}
pub fn discover(bus: &mut DesktopBusConnection, helper: Option<PathBuf>) -> ActionSnapshot {
    let owner = bus
        .get_name_owner(SERVICE)
        .or_else(|_| bus.get_name_owner(WAYLAND_SERVICE))
        .ok();
    let lock_owner = bus
        .get_name_owner(XFCE_SCREEN_SERVICE)
        .ok()
        .or_else(|| bus.get_name_owner(SCREEN_SERVICE).ok());
    let mut snapshot = ActionSnapshot {
        owner: owner.clone(),
        lock_owner,
        lock_helper: helper.filter(|p| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }),
        ..Default::default()
    };
    let native = owner.as_ref().and_then(|owner| {
        let reply = bus.call_timeout(
            owner,
            PATH,
            crate::session_manager::NATIVE_INTERFACE,
            "GetActionCapabilities",
            vec![],
            TIMEOUT,
        );
        let reply = match reply {
            Ok(reply) => reply,
            Err(_) => {
                snapshot.native_manager = true;
                return None;
            }
        };
        if reply.kind == BusMessageKind::Error
            && reply
                .error_name
                .as_deref()
                .is_some_and(|e| e.ends_with("UnknownMethod") || e.ends_with("UnknownInterface"))
        {
            return None;
        }
        snapshot.native_manager = true;
        if reply.kind != BusMessageKind::MethodReturn || reply.sender.as_deref() != Some(owner) {
            return None;
        }
        let [BusValue::String(value)] = reply.body.as_slice() else {
            return None;
        };
        if value.len() > MAX_CAPABILITY_BYTES {
            return None;
        }
        let value: Value = serde_json::from_str(value).ok()?;
        for (action, key) in [
            (SessionAction::Lock, "lock"),
            (SessionAction::SwitchUser, "switch_user"),
            (SessionAction::Restart, "restart"),
            (SessionAction::Shutdown, "shutdown"),
        ] {
            let caption = value[key]["label"].as_str()?;
            let known_caption = caption == action.caption()
                || match action {
                    SessionAction::Lock => caption == "Lock",
                    SessionAction::Restart => caption == "Restart and update",
                    SessionAction::Shutdown => caption == "Update and shut down",
                    _ => false,
                };
            if value[key]["available"].as_bool().is_none() || !known_caption {
                return None;
            }
            snapshot.captions.insert(action, caption.into());
        }
        if let Some(message) = match value["ending"].as_str() {
            Some("Log out") => Some("Logging out…"),
            Some("Restart") => Some("Restarting…"),
            Some("Shut down") => Some("Shutting down…"),
            _ => None,
        } {
            snapshot.busy = true;
            snapshot.result = Some(message.into());
        }
        Some(value)
    });
    let mut inhibitors = BTreeMap::new();
    if let Some(owner) = &owner {
        for flags in [LOGOUT_INHIBIT, SWITCH_INHIBIT, SLEEP_INHIBIT] {
            inhibitors.insert(
                flags,
                boolean(bus, owner, "IsInhibited", vec![BusValue::U32(flags)]),
            );
        }
    }
    for action in SessionAction::ALL {
        let native_key = match action {
            SessionAction::Lock => Some("lock"),
            SessionAction::Logout => Some("logout"),
            SessionAction::SwitchUser => Some("switch_user"),
            SessionAction::Restart => Some("restart"),
            SessionAction::Shutdown => Some("shutdown"),
            _ => None,
        };
        let permitted = if snapshot.native_manager && native_key.is_some() {
            native
                .as_ref()
                .and_then(|v| v[native_key.unwrap()]["available"].as_bool())
                .unwrap_or(false)
        } else if action == SessionAction::Lock {
            snapshot.lock_owner.is_some() || snapshot.lock_helper.is_some()
        } else if let Some(owner) = &owner {
            let can = action
                .capability()
                .map(|m| boolean(bus, owner, m, vec![]))
                .unwrap_or(Ok(true));
            match can {
                Ok(true) => match inhibitors.get(&action.inhibitor()) {
                    Some(Ok(true)) => {
                        snapshot
                            .reasons
                            .insert(action, "An application inhibits this action".into());
                        false
                    }
                    Some(Err(e)) if !e.to_string().contains("UnknownMethod") => {
                        snapshot.reasons.insert(action, e.to_string());
                        false
                    }
                    _ => true,
                },
                Ok(false) => {
                    snapshot
                        .reasons
                        .insert(action, "Session service denied this capability".into());
                    false
                }
                Err(e) => {
                    snapshot.reasons.insert(action, e.to_string());
                    false
                }
            }
        } else {
            false
        };
        snapshot.allowed.insert(action, permitted);
        if !permitted {
            snapshot
                .reasons
                .entry(action)
                .or_insert_with(|| "Required session or lock service is unavailable".into());
        }
    }
    snapshot
}
pub fn dispatch(
    bus: &mut DesktopBusConnection,
    observed: &ActionSnapshot,
    action: SessionAction,
    policy: &ActionPolicy,
    confirmed: bool,
) -> io::Result<()> {
    if policy.confirm && action.confirmation() && !confirmed {
        return Err(invalid("Confirmation is required"));
    }
    let current = discover(bus, observed.lock_helper.clone());
    if !current.permits(action) {
        return Err(invalid(
            current
                .reasons
                .get(&action)
                .map(String::as_str)
                .unwrap_or("Action is unavailable"),
        ));
    }
    if current.native_manager != observed.native_manager || current.owner != observed.owner {
        return Err(invalid("Session service changed; choose the action again"));
    }
    if matches!(action, SessionAction::Restart | SessionAction::Shutdown)
        && current.caption(action) != observed.caption(action)
    {
        return Err(invalid(
            "Prepared updates changed; confirm the current action again",
        ));
    }
    if action == SessionAction::Lock {
        if current.native_manager {
            let owner = current
                .owner
                .as_deref()
                .ok_or_else(|| invalid("Native manager unavailable"))?;
            let reply = bus
                .call_timeout(owner, PATH, INTERFACE, "Lock", vec![], LIVE_REPLY_TIMEOUT)
                .map_err(io::Error::other)?;
            return if reply.kind == BusMessageKind::MethodReturn
                && reply.sender.as_deref() == Some(owner)
                && reply.body == vec![BusValue::Bool(true)]
            {
                Ok(())
            } else {
                Err(invalid("Manager could not acknowledge locking"))
            };
        }
        if let Some(owner) = current.lock_owner {
            if observed.lock_owner.as_ref() != Some(&owner) {
                return Err(invalid("Lock service changed; choose the action again"));
            }
            let (path, iface) = if bus.get_name_owner(XFCE_SCREEN_SERVICE).ok().as_deref()
                == Some(owner.as_str())
            {
                (XFCE_SCREEN_PATH, XFCE_SCREEN_SERVICE)
            } else {
                (SCREEN_PATH, SCREEN_SERVICE)
            };
            let reply = bus
                .call_timeout(&owner, path, iface, "Lock", vec![], LIVE_REPLY_TIMEOUT)
                .map_err(io::Error::other)?;
            return returned(reply);
        }
        let helper = current
            .lock_helper
            .ok_or_else(|| invalid("Lock helper is missing"))?;
        let mut cmd = std::process::Command::new(&helper);
        if helper.file_name().and_then(|s| s.to_str()) == Some("hex-screensaver-command") {
            cmd.arg("--lock");
        }
        let mut child = cmd.stdin(std::process::Stdio::null()).spawn()?;
        let deadline = std::time::Instant::now() + HELPER_TIMEOUT;
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(invalid("Lock helper failed"))
                };
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(invalid("Lock helper timed out"));
            }
            std::thread::sleep(HELPER_POLL);
        }
    }
    if current.owner != observed.owner {
        return Err(invalid("Session service changed; choose the action again"));
    }
    if current.native_manager && action == SessionAction::SwitchUser {
        return returned(
            bus.call_timeout(
                current.owner.as_deref().unwrap(),
                PATH,
                INTERFACE,
                action.method(),
                vec![],
                LIVE_REPLY_TIMEOUT,
            )
            .map_err(io::Error::other)?,
        );
    }
    returned(call(
        bus,
        current.owner.as_deref().unwrap(),
        action.method(),
        action.arguments(policy.allow_save),
    )?)
}
fn returned(reply: crate::desktop_bus::BusMessage) -> io::Result<()> {
    if reply.kind == BusMessageKind::MethodReturn && reply.body.is_empty() {
        Ok(())
    } else {
        Err(invalid(&format!(
            "Session action rejected: {}",
            reply.error_name.unwrap_or_else(|| "invalid reply".into())
        )))
    }
}

enum Command {
    Run(ActionSnapshot, SessionAction, ActionPolicy, bool),
    Dialog(ActionSnapshot, ActionPolicy),
}
pub struct SessionActions {
    state: Arc<Mutex<ActionSnapshot>>,
    sender: mpsc::SyncSender<Command>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl SessionActions {
    pub fn connect(address: Option<String>, helper: Option<PathBuf>) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(ActionSnapshot::default()));
        let shared = state.clone();
        let (stop, s) = (Arc::new(AtomicBool::new(false)), mpsc::sync_channel(QUEUE));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("hexface-session-actions".into())
            .spawn(move || {
                while !stopping.load(Ordering::Relaxed) {
                    let bus = match &address {
                        Some(a) => DesktopBusConnection::connect_address(a),
                        None => DesktopBusConnection::connect_session(),
                    };
                    if let Ok(mut bus) = bus {
                        let mut result = None;
                        let mut dialog_accepted = false;
                        let mut pending_end = None;
                        loop {
                            if bus
                                .call_timeout(
                                    "org.freedesktop.DBus",
                                    "/org/freedesktop/DBus",
                                    "org.freedesktop.DBus",
                                    "GetId",
                                    vec![],
                                    TIMEOUT,
                                )
                                .is_err()
                            {
                                *shared.lock().unwrap() = ActionSnapshot::default();
                                break;
                            }
                            let mut observed = discover(&mut bus, helper.clone());
                            // Native end-session replies acknowledge admission only.
                            // Show live progress until the manager exits or returns idle.
                            if let Some((owner, action)) = pending_end.as_ref() {
                                if &observed.owner != owner {
                                    pending_end = None;
                                } else if !observed.busy
                                    && observed.native_manager
                                    && observed.captions.contains_key(&SessionAction::Shutdown)
                                {
                                    result = Some(format!("{} was cancelled or failed", observed.caption(*action)));
                                    pending_end = None;
                                }
                            }
                            if observed.result.is_none() {
                                observed.result = result.clone();
                            }
                            observed.dialog_accepted = dialog_accepted;
                            *shared.lock().unwrap() = observed;
                            match s.1.recv_timeout(REFRESH) {
                                Ok(Command::Run(observed, action, policy, confirmed)) => {
                                    dialog_accepted = false;
                                    shared.lock().unwrap().busy = true;
                                    result = match dispatch(
                                        &mut bus, &observed, action, &policy, confirmed,
                                    ) {
                                        Ok(()) if observed.native_manager && matches!(
                                            action, SessionAction::Logout | SessionAction::Restart | SessionAction::Shutdown
                                        ) => {
                                            pending_end = Some((observed.owner, action));
                                            None
                                        }
                                        Ok(()) => Some(format!("{} requested", observed.caption(action))),
                                        Err(e) => Some(e.to_string()),
                                    };
                                }
                                Ok(Command::Dialog(observed, policy)) => {
                                    shared.lock().unwrap().busy = true;
                                    let outcome = (|| -> io::Result<()> {
                                        let current = discover(&mut bus, None);
                                        if !current.native_manager
                                            || current.owner != observed.owner
                                        {
                                            return Err(invalid(
                                                "Native manager changed; open the dialog again",
                                            ));
                                        }
                                        let owner = current
                                            .owner
                                            .as_deref()
                                            .ok_or_else(|| invalid("Native manager unavailable"))?;
                                        let reply = call(
                                            &mut bus,
                                            owner,
                                            "Logout",
                                            vec![
                                                BusValue::Bool(true),
                                                BusValue::Bool(policy.allow_save),
                                            ],
                                        )?;
                                        if reply.sender.as_deref() != Some(owner) {
                                            return Err(invalid("Manager dialog reply changed"));
                                        }
                                        returned(reply)
                                    })();
                                    dialog_accepted = outcome.is_ok();
                                    result = Some(match outcome {
                                        Ok(()) => "Manager session dialog opened".into(),
                                        Err(e) => e.to_string(),
                                    });
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                                Err(mpsc::RecvTimeoutError::Timeout) => (),
                            }
                            if stopping.load(Ordering::Relaxed) {
                                return;
                            }
                        }
                    }
                    std::thread::park_timeout(REFRESH);
                }
            })?;
        Ok(Self {
            state,
            sender: s.0,
            stop,
            thread: Some(thread),
        })
    }
    pub fn snapshot(&self) -> ActionSnapshot {
        self.state.lock().unwrap().clone()
    }
    pub fn request_dialog(&self, policy: ActionPolicy) -> io::Result<()> {
        let observed = {
            let mut state = self.state.lock().unwrap();
            if state.busy || !state.native_manager || state.owner.is_none() {
                return Err(invalid("Native dialog unavailable or busy"));
            }
            let observed = state.clone();
            state.busy = true;
            state.result = None;
            state.dialog_accepted = false;
            observed
        };
        if let Err(error) = self.sender.try_send(Command::Dialog(observed, policy)) {
            self.state.lock().unwrap().busy = false;
            return Err(io::Error::other(error));
        }
        Ok(())
    }

    pub fn run(
        &self,
        action: SessionAction,
        policy: ActionPolicy,
        confirmed: bool,
    ) -> io::Result<()> {
        let observed = {
            let mut state = self.state.lock().unwrap();
            if !state.permits(action) {
                return Err(invalid("Action is unavailable or busy"));
            }
            let observed = state.clone();
            state.busy = true;
            state.result = None;
            observed
        };
        if let Err(error) = self
            .sender
            .try_send(Command::Run(observed, action, policy, confirmed))
        {
            self.state.lock().unwrap().busy = false;
            return Err(io::Error::other(error));
        }
        Ok(())
    }
}
impl Drop for SessionActions {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark(); /* Calls retain their bounded deadlines; worker owns no widgets. */
            drop(thread);
        }
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Other, message)
}

//! Qualified frozen file-manager clients. Backend owns MIME/trust, dialogs and operation I/O.
//! Unique owners, current file receipts and typed methods fence every admitted request.
use super::icon_metadata::{Item, Stamp};
use crate::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
#[path = "file_actions_policy.rs"]
pub mod policy;
pub use hexface_thunar::protocol::{PATH, SERVICE};
pub use policy::{Classification, Operation, WireCall};
const WAIT: Duration = Duration::from_millis(750);
fn bad(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: u64,
    pub uri: String,
    pub path: Option<PathBuf>,
    pub stamp: Option<Stamp>,
    pub target: Option<Stamp>,
    pub directory: bool,
}
impl Target {
    pub fn directory(path: PathBuf) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(bad("Directory path must be absolute"));
        }
        let metadata = std::fs::metadata(&path)?;
        if !metadata.is_dir() {
            return Err(bad("Open target is not a directory"));
        }
        Ok(Self {
            id: 0,
            uri: super::policy::file_uri(&path).map_err(bad)?,
            stamp: Stamp::at(&path),
            target: Some(Stamp::of(&metadata)),
            path: Some(path),
            directory: true,
        })
    }
    pub fn capture(item: &Item) -> io::Result<Self> {
        if !item.available
            || !(item.uri.starts_with("file://") || item.uri == "trash:///")
            || item.uri.len() > 16384
            || item.uri.contains('\0')
            || matches!(
                item.kind,
                super::icon_policy::Kind::Volume { .. } | super::icon_policy::Kind::Window
            )
        {
            return Err(bad("Selected item has no admitted open operation"));
        }
        Ok(Self {
            id: item.id,
            uri: item.uri.clone(),
            path: item.path.clone(),
            stamp: item.stamp.clone(),
            target: item.target_stamp.clone(),
            directory: item.directory,
        })
    }
    pub fn current(&self) -> io::Result<()> {
        if let Some(path) = &self.path {
            if super::policy::file_uri(path).map_err(bad)? != self.uri {
                return Err(bad("File URI/target mismatch"));
            }
            if let Some(stamp) = &self.stamp {
                let now = Stamp::at(path)
                    .ok_or_else(|| bad("Selected file disappeared before activation"))?;
                // Content churn changes a directory's length/mtime/ctime without
                // changing its identity. A symlink's own receipt remains strict.
                if !same_receipt(stamp, &now, self.directory) {
                    return Err(bad("Selected file changed before activation"));
                }
            }
            let metadata = std::fs::metadata(path)?;
            if self
                .target
                .as_ref()
                .is_some_and(|stamp| !same_receipt(stamp, &Stamp::of(&metadata), self.directory))
            {
                return Err(bad("Selected link target changed before activation"));
            }
            if metadata.is_dir() != self.directory {
                return Err(bad("Selected file type changed"));
            }
        } else if self.uri != "trash:///" {
            return Err(bad("File target has no literal path"));
        }
        Ok(())
    }
}
fn same_receipt(expected: &Stamp, actual: &Stamp, directory: bool) -> bool {
    const TYPE_MASK: u32 = 0o170000;
    const DIRECTORY: u32 = 0o040000;
    if directory && expected.3 & TYPE_MASK == DIRECTORY && actual.3 & TYPE_MASK == DIRECTORY {
        expected.0 == actual.0 && expected.1 == actual.1 && expected.3 == actual.3
    } else {
        expected == actual
    }
}
#[derive(Clone, Debug)]
pub struct Request {
    pub serial: u64,
    pub epoch: u64,
    pub expected_owner: Option<String>,
    pub targets: Vec<Target>,
    pub display: String,
    pub time: u32,
}
#[derive(Clone, Debug)]
pub struct Outcome {
    pub serial: u64,
    pub accepted: usize,
    pub error: Option<String>,
    pub uncertain: bool,
    pub trash_full: Option<bool>,
}
#[derive(Clone, Default)]
pub struct Status {
    pub owner: Option<String>,
    pub activatable: bool,
    pub accels: Option<Vec<u8>>,
    pub error: Option<String>,
    pub revision: u64,
    pub fdo_owner: Option<String>,
    pub fdo_activatable: bool,
    pub preferred_available: bool,
}
impl Status {
    pub fn fdo_available(&self) -> bool {
        self.fdo_owner.is_some() || self.fdo_activatable
    }
    pub fn xfce_available(&self) -> bool {
        self.owner.is_some() || self.activatable
    }
    pub fn available(&self) -> bool {
        self.owner.is_some() || self.activatable || self.fdo_available() || self.preferred_available
    }
}
fn call(
    bus: &mut DesktopBusConnection,
    dest: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: Vec<B>,
) -> io::Result<Vec<B>> {
    let m = bus
        .call_timeout(dest, path, interface, member, body, WAIT)
        .map_err(bad)?;
    if m.kind != K::MethodReturn {
        return Err(bad(format!(
            "File manager rejected {member}: {:?}",
            m.error_name
        )));
    }
    Ok(m.body)
}
pub(super) fn owner(bus: &mut DesktopBusConnection) -> io::Result<Option<String>> {
    owner_for(bus, SERVICE)
}
pub fn owner_for(bus: &mut DesktopBusConnection, service: &str) -> io::Result<Option<String>> {
    let m = bus
        .call_timeout(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            vec![B::String(service.into())],
            WAIT,
        )
        .map_err(bad)?;
    match (m.kind, m.body.as_slice(), m.error_name.as_deref()) {
        (K::MethodReturn, [B::String(s)], _) if s.starts_with(':') => Ok(Some(s.clone())),
        (K::Error, _, Some("org.freedesktop.DBus.Error.NameHasNoOwner")) => Ok(None),
        _ => Err(bad("Invalid file manager owner observation")),
    }
}
fn activatable(bus: &mut DesktopBusConnection) -> io::Result<Vec<String>> {
    let values = call(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListActivatableNames",
        vec![],
    )?;
    match values.as_slice() {
        [
            B::Array {
                element_signature,
                values,
            },
        ] if element_signature == "s" => values
            .iter()
            .map(|v| {
                if let B::String(s) = v {
                    Ok(s.clone())
                } else {
                    Err(bad("Invalid activation name"))
                }
            })
            .collect(),
        _ => Err(bad("Invalid activation names")),
    }
}
pub fn acquire(bus: &mut DesktopBusConnection, service: &str) -> io::Result<Option<String>> {
    if let Some(owner) = owner_for(bus, service)? {
        return Ok(Some(owner));
    }
    if !activatable(bus)?.iter().any(|n| n == service) {
        return Ok(None);
    }
    let reply = call(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "StartServiceByName",
        vec![B::String(service.into()), B::U32(0)],
    )?;
    if !matches!(reply.as_slice(), [B::U32(1 | 2)]) {
        return Err(bad("Malformed service activation result"));
    }
    owner_for(bus, service)
}
struct Failure {
    error: io::Error,
    fallback: bool,
}
fn invoke(
    bus: &mut DesktopBusConnection,
    wire: &WireCall,
    owner: &str,
    out: &mut Outcome,
) -> Result<Vec<B>, Failure> {
    out.uncertain = true;
    let reply = bus
        .call_timeout(
            owner,
            wire.path,
            wire.interface,
            wire.member,
            wire.body.clone(),
            WAIT,
        )
        .map_err(|e| Failure {
            error: bad(format!("File-manager outcome uncertain; no retry: {e}")),
            fallback: false,
        })?;
    if reply.kind != K::MethodReturn {
        let fallback = matches!(
            reply.error_name.as_deref(),
            Some(
                "org.freedesktop.DBus.Error.UnknownMethod"
                    | "org.freedesktop.DBus.Error.UnknownInterface"
                    | "org.freedesktop.DBus.Error.ServiceUnknown"
            )
        );
        if fallback {
            out.uncertain = false;
        }
        return Err(Failure {
            error: bad(format!(
                "File manager rejected {}: {:?}",
                wire.member, reply.error_name
            )),
            fallback,
        });
    }
    if if wire.boolean_reply {
        !matches!(reply.body.as_slice(), [B::Bool(_)])
    } else {
        !reply.body.is_empty()
    } {
        return Err(Failure {
            error: bad("Malformed file manager completion"),
            fallback: false,
        });
    }
    if owner_for(bus, wire.service)
        .map_err(|e| Failure {
            error: e,
            fallback: false,
        })?
        .as_deref()
        != Some(owner)
    {
        return Err(Failure {
            error: bad("File manager owner retired after request"),
            fallback: false,
        });
    }
    out.uncertain = false;
    Ok(reply.body)
}
/// Source-style preferred FileManager fallback; fixed absolute executable, never a shell.
fn preferred(uri: &str, display: &str, time: u32, current: &impl Fn() -> bool) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::process::{Command, Stdio};
    let path = Path::new("/usr/bin/exo-open");
    let stamp =
        Stamp::at(path).ok_or_else(|| bad("Preferred FileManager helper is unavailable"))?;
    if !std::fs::metadata(path)?.is_file()
        || std::fs::metadata(path)?.mode() & 0o111 == 0
        || !current()
    {
        return Err(bad(
            "Preferred FileManager helper is not executable or receipt retired",
        ));
    }
    if Stamp::at(path) != Some(stamp) {
        return Err(bad("Preferred FileManager helper changed"));
    }
    let mut child = Command::new(path)
        .args(["--launch", "FileManager", uri])
        .env("DISPLAY", display)
        .env("DESKTOP_STARTUP_ID", format!("_TIME{time}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(bad(
                    "Preferred FileManager launch failed; outcome may be uncertain",
                ))
            };
        }
        if !current() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(bad(
                "Preferred FileManager helper retired or timed out; launch outcome uncertain",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
pub fn execute(
    bus: &mut DesktopBusConnection,
    request: &Request,
    current: impl Fn() -> bool,
) -> Outcome {
    execute_operation(bus, request, &Operation::Open, None, current)
}
/// Qualified desktop client, not a file-manager operation engine. Never retry an issued operation.
pub fn execute_operation(
    bus: &mut DesktopBusConnection,
    request: &Request,
    operation: &Operation,
    expected_fdo_owner: Option<&str>,
    current: impl Fn() -> bool,
) -> Outcome {
    let mut out = Outcome {
        serial: request.serial,
        accepted: 0,
        error: None,
        uncertain: false,
        trash_full: None,
    };
    let result = (|| -> io::Result<()> {
        if request.targets.len() > 512
            || request.display.len() > 1024
            || request.display.contains('\0')
            || !current()
        {
            return Err(bad("File request bound or generation retired"));
        }
        for target in &request.targets {
            if matches!(
                operation,
                Operation::Rename | Operation::BulkRename | Operation::Trash | Operation::Delete
            ) {
                super::rename::current(target)?;
            } else {
                target.current()?;
            }
        }
        // Only qualify services that can handle this operation. A stale or
        // unavailable FileManager1 must not veto an unrelated Xfce chooser, nor
        // may an unrelated Xfce owner veto FDO multi-file properties.
        let prefer_legacy_properties = *operation == Operation::Properties
            && request.targets.len() == 1
            && (owner(bus)?.is_some() || activatable(bus)?.iter().any(|s| s == SERVICE));
        let needs_fdo = match operation {
            Operation::Open => request.targets.iter().any(|t| t.directory),
            Operation::Reveal => true,
            Operation::Properties => !prefer_legacy_properties,
            _ => false,
        };
        let fdo = if needs_fdo {
            let before = owner_for(bus, policy::FDO)?;
            if expected_fdo_owner.is_some() && expected_fdo_owner != before.as_deref() {
                return Err(bad("FileManager1 owner changed before request"));
            }
            acquire(bus, policy::FDO)?
        } else {
            None
        };
        if *operation == Operation::EmptyTrash {
            let (active, full) = super::special_places::query(bus)?
                .ok_or_else(|| bad("Trash service unavailable"))?;
            if request.expected_owner.as_deref() != Some(&active) || !full {
                return Err(bad("Trash owner/state changed before EmptyTrash"));
            }
        }
        let classifications = if *operation == Operation::Open {
            let dirs = crate::uri_launcher::DesktopDirectories::from_environment();
            let desktop = super::file_model::Source::environment(
                Path::new("/unused/scales.json"),
                None,
                false,
            )
            .resolve()?;
            request
                .targets
                .iter()
                .map(|t| {
                    if !current() {
                        return Err(bad("Activation generation retired during classification"));
                    }
                    policy::classify(t, &dirs, &desktop)
                })
                .collect::<io::Result<Vec<_>>>()?
        } else {
            vec![]
        };
        let mut wires = policy::wire(
            operation,
            &request.targets,
            &request.display,
            request.time,
            fdo.is_some(),
            &classifications,
        )?;
        // Single-item properties prefer the Xfce interface, but FDO is the source fallback when it is absent.
        if *operation == Operation::Properties
            && request.targets.len() == 1
            && !prefer_legacy_properties
            && fdo.is_some()
        {
            wires[0] = WireCall {
                service: policy::FDO,
                path: policy::FDO_PATH,
                interface: policy::FDO,
                member: "ShowItemProperties",
                body: vec![
                    B::Array {
                        element_signature: "s".into(),
                        values: request
                            .targets
                            .iter()
                            .map(|t| B::String(t.uri.clone()))
                            .collect(),
                    },
                    B::String(format!("_TIME{}", request.time)),
                ],
                boolean_reply: false,
            };
        }
        for (index, wire) in wires.iter().enumerate() {
            if !current() {
                return Err(bad("File request generation retired"));
            }
            for target in &request.targets {
                if matches!(
                    operation,
                    Operation::Rename
                        | Operation::BulkRename
                        | Operation::Trash
                        | Operation::Delete
                ) {
                    super::rename::current(target)?;
                } else {
                    target.current()?;
                }
            }
            let active = if wire.service == policy::FDO {
                fdo.clone()
            } else {
                acquire(bus, wire.service)?
            };
            if wire.service == SERVICE
                && request.expected_owner.is_some()
                && active != request.expected_owner
            {
                return Err(bad("File manager owner changed before request"));
            }
            if let Some(active) = active {
                if owner_for(bus, wire.service)?.as_deref() != Some(active.as_str()) {
                    return Err(bad("File manager owner changed before dispatch"));
                }
                match invoke(bus, wire, &active, &mut out) {
                    Ok(body) => {
                        if wire.boolean_reply {
                            if let [B::Bool(full)] = body.as_slice() {
                                out.trash_full = Some(*full);
                            }
                        }
                        out.accepted +=
                            if (matches!(operation, Operation::Properties | Operation::Reveal)
                                || (*operation == Operation::Open && wire.member == "ShowFolders"))
                                && wires.len() == 1
                            {
                                request.targets.len()
                            } else {
                                1
                            };
                        continue;
                    }
                    Err(error) => {
                        if wire.service != policy::FDO
                            || wire.member != "ShowFolders"
                            || !error.fallback
                        {
                            return Err(error.error);
                        }
                        if owner_for(bus, policy::FDO)?.as_deref() != Some(active.as_str())
                            || !current()
                        {
                            return Err(bad("Folder fallback receipt retired"));
                        }
                    }
                }
            } else if !(*operation == Operation::Open
                && classifications.get(index) == Some(&Classification::Directory))
            {
                return Err(bad("Requested file-manager service is unavailable"));
            }
            // A missing/unsupported FDO folder call may use the Xfce compatibility method.
            // A batched ShowFolders fallback still preserves every selected directory.
            let fallback_targets = if *operation == Operation::Open
                && wire.member == "ShowFolders"
                && wires.len() == 1
            {
                request.targets.as_slice()
            } else {
                std::slice::from_ref(
                    request
                        .targets
                        .get(index)
                        .ok_or_else(|| bad("Folder fallback target"))?,
                )
            };
            for target in fallback_targets {
                if !current() {
                    return Err(bad("Folder fallback generation retired"));
                }
                if matches!(
                    operation,
                    Operation::Rename
                        | Operation::BulkRename
                        | Operation::Trash
                        | Operation::Delete
                ) {
                    super::rename::current(target)?;
                } else {
                    target.current()?;
                }
                if let Some(active) = acquire(bus, SERVICE)? {
                    if request.expected_owner.is_some()
                        && request.expected_owner.as_deref() != Some(active.as_str())
                    {
                        return Err(bad("Folder fallback owner changed"));
                    }
                    let fallback = policy::wire(
                        &Operation::Open,
                        &[target.clone()],
                        &request.display,
                        request.time,
                        false,
                        &[Classification::Directory],
                    )?
                    .remove(0);
                    invoke(bus, &fallback, &active, &mut out).map_err(|e| e.error)?;
                } else {
                    out.uncertain = true;
                    preferred(&target.uri, &request.display, request.time, &current)?;
                    out.uncertain = false;
                }
                out.accepted += 1;
            }
        }
        Ok(())
    })();
    out.error = result.err().map(|e| e.to_string());
    out
}

struct Pending {
    request: Request,
    operation: Operation,
    fdo_owner: Option<String>,
}
struct State {
    pending: VecDeque<Pending>,
    outcomes: VecDeque<Outcome>,
    status: Status,
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
    epoch: AtomicU64,
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new(accels: PathBuf) -> Self {
        Self::with_address(accels, None)
    }
    pub fn with_address(accels: PathBuf, address: Option<String>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: VecDeque::new(),
                outcomes: VecDeque::new(),
                status: Status::default(),
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
        });
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-file-actions".into())
            .spawn(move || {
                let mut observed = None;
                let mut refreshed = Instant::now();
                let mut watch = None::<crate::file_watch::FileWatch>;
                let mut bus: Option<DesktopBusConnection> = None;
                loop {
                    if s.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    // Subscribe before reading the initial owners so replacements
                    // cannot slip between discovery and notification.
                    let changed = bus.as_mut().is_some_and(|b| {
                        !matches!(b.receive(Duration::ZERO), Ok(None))
                    });
                    if changed || refreshed.elapsed() >= Duration::from_secs(60)
                        || (bus.is_none() && refreshed.elapsed() >= Duration::from_secs(2))
                        || watch.as_ref().is_none_or(|w| w.changed())
                    {
                        watch = crate::file_watch::FileWatch::new().and_then(|mut w| {
                            w.add(&accels, false)?;
                            w.add(Path::new("/usr/bin/exo-open"), false)?;
                            Some(w)
                        });
                        let mut status = s.state.lock().unwrap().status.clone();
                        let result = (|| -> io::Result<()> {
                            if bus.is_none() {
                                let mut connected = match &address {
                                        Some(a) => DesktopBusConnection::connect_address(a),
                                        None => DesktopBusConnection::connect_session(),
                                    }
                                    .map_err(bad)?;
                                for name in [SERVICE, policy::FDO] {
                                    connected.add_match(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{name}'")).map_err(bad)?;
                                }
                                connected.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='ActivatableServicesChanged'").map_err(bad)?;
                                bus = Some(connected);
                            }
                            let b = bus.as_mut().unwrap();
                            status.owner = owner(b)?;
                            status.fdo_owner = owner_for(b, policy::FDO)?;
                            let names = activatable(b)?;
                            status.activatable = names.iter().any(|n| n == SERVICE);
                            status.fdo_activatable = names.iter().any(|n| n == policy::FDO);
                            status.preferred_available =
                                std::fs::metadata("/usr/bin/exo-open").is_ok();
                            Ok(())
                        })();
                        status.error = result.err().map(|e| e.to_string());
                        if status.error.is_some() {
                            status.owner = None;
                            status.activatable = false;
                            status.fdo_owner = None;
                            status.fdo_activatable = false;
                            status.preferred_available = false;
                            bus = None;
                        }
                        let stamp = Stamp::at(&accels);
                        if observed != Some(stamp.clone()) {
                            match super::icon_metadata::read(&accels, 256 * 1024) {
                                Ok(bytes) => {
                                    status.accels = Some(bytes);
                                }
                                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                                    status.accels = None
                                }
                                Err(e) => status.error = Some(e.to_string()),
                            };
                            observed = Some(stamp);
                        }
                        let mut state = s.state.lock().unwrap();
                        status.revision = state.status.revision.wrapping_add(1);
                        state.status = status;
                        refreshed = Instant::now();
                    }
                    let request = s.state.lock().unwrap().pending.pop_front();
                    if let Some(pending) = request {
                        let request = pending.request;
                        let current = || {
                            !s.stop.load(Ordering::SeqCst)
                                && s.epoch.load(Ordering::SeqCst) == request.epoch
                        };
                        let outcome = if let Some(bus) = bus.as_mut() {
                            execute_operation(
                                bus,
                                &request,
                                &pending.operation,
                                pending.fdo_owner.as_deref(),
                                current,
                            )
                        } else {
                            Outcome {
                                serial: request.serial,
                                accepted: 0,
                                error: Some("File manager service is unavailable".into()),
                                uncertain: false,
                                trash_full: None,
                            }
                        };
                        let mut state = s.state.lock().unwrap();
                        if state.outcomes.len() >= 64 {
                            state.outcomes.pop_front();
                        }
                        state.outcomes.push_back(outcome);
                        continue;
                    }
                    let state = s.state.lock().unwrap();
                    if state.pending.is_empty() && !s.stop.load(Ordering::SeqCst) {
                        drop(s.wake.wait_timeout(state, Duration::from_millis(250)).unwrap());
                    }
                }
            })
            .expect("file action worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn status(&self) -> Status {
        self.shared.state.lock().unwrap().status.clone()
    }
    pub fn submit(&self, request: Request) -> io::Result<()> {
        self.submit_operation(request, Operation::Open)
    }
    pub fn submit_operation(&self, mut request: Request, operation: Operation) -> io::Result<()> {
        let mut state = self.shared.state.lock().map_err(bad)?;
        if state.pending.len() >= 16 || self.shared.stop.load(Ordering::SeqCst) {
            return Err(bad("File action queue is busy or stopped"));
        }
        request.epoch = self.shared.epoch.load(Ordering::SeqCst);
        let fdo_owner = state.status.fdo_owner.clone();
        state.pending.push_back(Pending {
            request,
            operation,
            fdo_owner,
        });
        self.shared.wake.notify_one();
        Ok(())
    }
    pub fn poll(&self) -> Vec<Outcome> {
        self.shared
            .state
            .lock()
            .unwrap()
            .outcomes
            .drain(..)
            .collect()
    }
    pub fn cancel(&self) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        self.shared.state.lock().unwrap().pending.clear();
        self.shared.wake.notify_one();
    }
    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

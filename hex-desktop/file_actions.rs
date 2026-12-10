//! Minimal qualified file activation client. Backend owns MIME/executable trust and dialogs.
//! Other file-manager operations remain independently capability-gated milestones.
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
pub const SERVICE: &str = "org.xfce.FileManager";
pub const PATH: &str = "/org/xfce/FileManager";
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
                if Stamp::at(path).as_ref() != Some(stamp) {
                    return Err(bad("Selected file changed before activation"));
                }
            }
            let metadata = std::fs::metadata(path)?;
            if self.target.is_some() && self.target.as_ref() != Some(&Stamp::of(&metadata)) {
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
}
#[derive(Clone, Default)]
pub struct Status {
    pub owner: Option<String>,
    pub activatable: bool,
    pub accels: Option<Vec<u8>>,
    pub error: Option<String>,
    pub revision: u64,
}
impl Status {
    pub fn available(&self) -> bool {
        self.owner.is_some() || self.activatable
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
    let m = bus
        .call_timeout(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            vec![B::String(SERVICE.into())],
            WAIT,
        )
        .map_err(bad)?;
    match (m.kind, m.body.as_slice(), m.error_name.as_deref()) {
        (K::MethodReturn, [B::String(s)], _) if s.starts_with(':') => Ok(Some(s.clone())),
        (K::Error, _, Some("org.freedesktop.DBus.Error.NameHasNoOwner")) => Ok(None),
        _ => Err(bad("Invalid file manager owner observation")),
    }
}

pub fn execute(
    bus: &mut DesktopBusConnection,
    request: &Request,
    current: impl Fn() -> bool,
) -> Outcome {
    let mut out = Outcome {
        serial: request.serial,
        accepted: 0,
        error: None,
        uncertain: false,
    };
    let result = (|| -> io::Result<()> {
        if request.targets.is_empty()
            || request.targets.len() > 512
            || request.display.len() > 1024
            || request.display.contains('\0')
        {
            return Err(bad("Activation request bound"));
        }
        if !current() {
            return Err(bad("Activation generation retired"));
        }
        for target in &request.targets {
            target.current()?;
        }
        let mut active = owner(bus)?;
        if request.expected_owner.is_some() && request.expected_owner != active {
            return Err(bad("File manager owner changed before activation"));
        }
        if active.is_none() {
            call(
                bus,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "StartServiceByName",
                vec![B::String(SERVICE.into()), B::U32(0)],
            )?;
            active = owner(bus)?;
        }
        let active = active.ok_or_else(|| bad("No file manager service is available"))?;
        for target in &request.targets {
            if !current() || owner(bus)?.as_deref() != Some(active.as_str()) {
                return Err(bad("Activation owner or generation retired"));
            }
            target.current()?;
            let startup = format!("_TIME{}", request.time);
            let (method, body) = if target.directory {
                (
                    "DisplayFolder",
                    vec![
                        B::String(target.uri.clone()),
                        B::String(request.display.clone()),
                        B::String(startup),
                    ],
                )
            } else {
                let cwd = target
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .and_then(Path::to_str)
                    .ok_or_else(|| bad("Activation working-directory encoding"))?;
                (
                    "LaunchFiles",
                    vec![
                        B::String(cwd.into()),
                        B::Array {
                            element_signature: "s".into(),
                            values: vec![B::String(target.uri.clone())],
                        },
                        B::String(request.display.clone()),
                        B::String(startup),
                    ],
                )
            };
            out.uncertain = true;
            let reply = call(bus, &active, PATH, SERVICE, method, body)?;
            if !reply.is_empty() {
                return Err(bad("Malformed file manager completion"));
            }
            out.accepted += 1;
            out.uncertain = false;
            if owner(bus)?.as_deref() != Some(active.as_str()) {
                out.uncertain = true;
                return Err(bad("File manager owner retired after request"));
            }
        }
        Ok(())
    })();
    out.error = result.err().map(|e| e.to_string());
    out
}
struct State {
    pending: VecDeque<Request>,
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
        let thread=thread::Builder::new().name("hex-desktop-file-actions".into()).spawn(move||{
   let mut bus=None;let mut observed=None;let mut refreshed=Instant::now()-Duration::from_secs(1);
   loop {
    if s.stop.load(Ordering::SeqCst){break;}
    if refreshed.elapsed()>=Duration::from_millis(500) {
     let mut status=s.state.lock().unwrap().status.clone();
     let result=(||->io::Result<()>{if bus.is_none(){bus=Some(match &address{Some(a)=>DesktopBusConnection::connect_address(a),None=>DesktopBusConnection::connect_session()}.map_err(bad)?);}let b=bus.as_mut().unwrap();status.owner=owner(b)?;let names=call(b,"org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus","ListActivatableNames",vec![])?;
      status.activatable=matches!(names.as_slice(),[B::Array{element_signature,values}] if element_signature=="s" && values.iter().any(|v|matches!(v,B::String(n) if n==SERVICE)));Ok(())})();
     status.error=result.err().map(|e|e.to_string());if status.error.is_some(){status.owner=None;status.activatable=false;bus=None;}
     let stamp=Stamp::at(&accels);if observed!=Some(stamp.clone()) {
      match super::icon_metadata::read(&accels,256*1024) {Ok(bytes)=>{status.accels=Some(bytes);},Err(e) if e.kind()==io::ErrorKind::NotFound=>status.accels=None,Err(e)=>status.error=Some(e.to_string())};observed=Some(stamp);
     }
     let mut state=s.state.lock().unwrap();status.revision=state.status.revision.wrapping_add(1);state.status=status;refreshed=Instant::now();
    }
    let request=s.state.lock().unwrap().pending.pop_front();
    if let Some(request)=request {
     let current=||!s.stop.load(Ordering::SeqCst)&&s.epoch.load(Ordering::SeqCst)==request.epoch;
     let outcome=if let Some(bus)=bus.as_mut(){execute(bus,&request,current)}else{Outcome{serial:request.serial,accepted:0,error:Some("File manager service is unavailable".into()),uncertain:false}};
     let mut state=s.state.lock().unwrap();if state.outcomes.len()>=64 {state.outcomes.pop_front();}state.outcomes.push_back(outcome);continue;
    }
    let state=s.state.lock().unwrap();drop(s.wake.wait_timeout(state,Duration::from_millis(50)).unwrap());
   }
  }).expect("file action worker");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    pub fn status(&self) -> Status {
        self.shared.state.lock().unwrap().status.clone()
    }
    pub fn submit(&self, mut request: Request) -> io::Result<()> {
        let mut state = self.shared.state.lock().map_err(bad)?;
        if state.pending.len() >= 16 || self.shared.stop.load(Ordering::SeqCst) {
            return Err(bad("File activation queue is busy or stopped"));
        }
        request.epoch = self.shared.epoch.load(Ordering::SeqCst);
        state.pending.push_back(request);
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

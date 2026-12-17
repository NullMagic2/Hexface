//! Module: hexface.hex_desktop.session
//! Purpose: Register the desktop role with the native Hexface session authority.
//! Created: 2026-12-09
//! Architecture: A worker uses the existing typed SM property vocabulary over installed-SDK
//! D-Bus. The unique manager owner/path qualify every command and signal. No manager name is
//! claimed, no foreign/XSMP manager is taken over, and failed registration stays diagnostic.
use super::Result;
use crate::desktop_bus::{BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection};
use crate::session_manager::{self as sm, RestartStyle, SmProperties, SmValue};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_millis(400);
const PRIORITY: u8 = 35;
pub(super) struct Client {
    stop: Arc<AtomicBool>,
    normal: Arc<AtomicBool>,
    die: Arc<AtomicBool>,
    state: Arc<Mutex<Value>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
struct Lease {
    next_check: Instant,
    bus: DesktopBusConnection,
    owner: String,
    path: String,
    pending: VecDeque<BusMessage>,
}
fn checked(reply: BusMessage) -> Result<Vec<B>> {
    if reply.kind != K::MethodReturn {
        return Err(format!("Session client request rejected: {:?}", reply.error_name).into());
    }
    Ok(reply.body)
}
impl Lease {
    fn current(&mut self) -> Result<()> {
        if self.bus.get_name_owner(sm::SERVICE)? != self.owner {
            return Err("Native session owner changed".into());
        }
        Ok(())
    }
    fn call(&mut self, interface: &str, member: &str, body: Vec<B>) -> Result<Vec<B>> {
        self.current()?;
        let result = checked(self.bus.call_timeout(
            &self.owner,
            &self.path,
            interface,
            member,
            body,
            WAIT,
        )?)?;
        self.current()?;
        Ok(result)
    }
    fn properties(&mut self, properties: &SmProperties) -> Result<()> {
        let reply = self.call(
            sm::CLIENT_INTERFACE,
            "SetSmProperties",
            vec![properties.to_bus(None)],
        )?;
        if !reply.is_empty() {
            return Err("Malformed session property acknowledgement".into());
        }
        let readback = self.call(sm::CLIENT_INTERFACE, "GetAllSmProperties", vec![])?;
        let [value] = readback.as_slice() else {
            return Err("Malformed session property readback".into());
        };
        let actual = SmProperties::from_bus(value)?;
        let expected = SmProperties::from_bus(&properties.to_bus(None))?;
        if !expected.iter().all(|p| actual.contains(p)) {
            return Err("Session property readback changed".into());
        }
        Ok(())
    }
    fn register(command: Vec<String>, stop: &AtomicBool) -> Result<Self> {
        let mut bus = DesktopBusConnection::connect_session()?;
        let owner = bus.get_name_owner(sm::SERVICE)?;
        let info =
            checked(bus.call_timeout(&owner, sm::PATH, sm::INTERFACE, "GetInfo", vec![], WAIT)?)?;
        if !matches!(info.as_slice(),[B::String(name),B::String(_version),B::String(vendor)]if name=="Hexface Session Manager"&&vendor=="Hexface")
        {
            return Err(
                "Session client requires the native Hexface manager; foreign authority retained"
                    .into(),
            );
        }
        if stop.load(Ordering::SeqCst) || super::signals::pending().is_some() {
            return Err("Desktop registration cancelled".into());
        }
        bus.add_match(&format!(
            "type='signal',sender='{owner}',interface='{}'",
            sm::CLIENT_INTERFACE
        ))?;
        if bus.get_name_owner(sm::SERVICE)? != owner {
            return Err("Native session owner changed during admission".into());
        }
        let body = checked(bus.call_timeout(
            &owner,
            sm::PATH,
            sm::INTERFACE,
            "RegisterClient",
            vec![
                B::String("org.hexface.hex_desktop".into()),
                B::String(String::new()),
            ],
            WAIT,
        )?)?;
        let [B::ObjectPath(path)] = body.as_slice() else {
            return Err("Malformed desktop session registration".into());
        };
        if !path.starts_with(sm::CLIENT_PREFIX) || path.len() > sm::MAX_OBJECT_PATH_BYTES {
            return Err("Invalid desktop session client path".into());
        }
        let mut lease = Self {
            next_check: Instant::now(),
            bus,
            owner,
            path: path.clone(),
            pending: VecDeque::new(),
        };
        let result = (|| -> Result<()> {
            if stop.load(Ordering::SeqCst) || super::signals::pending().is_some() {
                return Err("Desktop registration cancelled".into());
            }
            let mut properties = SmProperties::default();
            properties.set(vec![
                ("Program".into(), SmValue::String("hex-desktop".into())),
                ("RestartCommand".into(), SmValue::Strings(command)),
                (
                    "RestartStyleHint".into(),
                    SmValue::Byte(RestartStyle::Immediately as u8),
                ),
                ("_GSM_Priority".into(), SmValue::Byte(PRIORITY)),
                ("_Hexface_Role".into(), SmValue::String("desktop".into())),
                (
                    "CurrentDirectory".into(),
                    SmValue::String(
                        std::env::current_dir()?
                            .to_str()
                            .ok_or("Session directory is not UTF-8")?
                            .into(),
                    ),
                ),
            ])?;
            lease.properties(&properties)?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = lease.unregister(true);
            return Err(error);
        }
        Ok(lease)
    }
    fn unregister(&mut self, normal: bool) -> Result<()> {
        let mut result = Ok(());
        if normal {
            let mut properties = SmProperties::default();
            properties.set(vec![(
                "RestartStyleHint".into(),
                SmValue::Byte(RestartStyle::IfRunning as u8),
            )])?;
            result = self.properties(&properties);
        }
        self.current()?;
        checked(self.bus.call_timeout(
            &self.owner,
            sm::PATH,
            sm::INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(self.path.clone())],
            WAIT,
        )?)?;
        result
    }
    fn poll(&mut self) -> Result<bool> {
        // The bus wakes us on session signals. Revalidate the sender before
        // acting on each signal below, and check for silent loss periodically.
        if Instant::now() >= self.next_check {
            self.current()?;
            self.next_check = Instant::now() + Duration::from_millis(500);
        }
        self.pending.extend(self.bus.take_pending());
        if self.pending.len() > 64 {
            return Err("Session client signal queue exceeded its budget".into());
        }
        for index in 0..16 {
            let message = match self.pending.pop_front() {
                Some(m) => Some(m),
                None if index == 0 => self.bus.receive(Duration::from_millis(100))?,
                None => self.bus.receive(Duration::ZERO)?,
            };
            let Some(message) = message else {
                break;
            };
            if message.kind != K::Signal
                || message.sender.as_deref() != Some(&self.owner)
                || message.path.as_deref() != Some(&self.path)
                || message.interface.as_deref() != Some(sm::CLIENT_INTERFACE)
            {
                continue;
            }
            self.current()?;
            match (message.member.as_deref(), message.body.as_slice()) {
                (Some("Stop"), []) => return Ok(true),
                (Some("QueryEndSession" | "EndSession"), [B::U32(_)]) => {
                    // The desktop has no unsaved user document to inhibit logout.
                    self.call(
                        sm::CLIENT_INTERFACE,
                        "EndSessionResponse",
                        vec![B::Bool(true), B::String(String::new())],
                    )?;
                }
                (Some("CancelEndSession"), []) => (),
                _ => (),
            }
        }
        Ok(false)
    }
}
impl Client {
    pub(super) fn start(command: Vec<String>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let normal = Arc::new(AtomicBool::new(false));
        let die = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(
            json!({"registered":false,"role":"desktop","restart_style":2,"priority":PRIORITY}),
        ));
        let (s, n, d, status) = (stop.clone(), normal.clone(), die.clone(), state.clone());
        let thread = std::thread::spawn(move || {
            let mut lease: Option<Lease> = None;
            let mut retry = Instant::now();
            let mut generation = 0u64;
            while !s.load(Ordering::SeqCst) && super::signals::pending().is_none() {
                if lease.is_none() && Instant::now() >= retry {
                    match Lease::register(command.clone(), &s) {
                        Ok(current) => {
                            generation += 1;
                            *status.lock().unwrap() = json!({"registered":true,"role":"desktop","owner":current.owner,"path":current.path,"generation":generation,"restart_style":2,"priority":PRIORITY});
                            lease = Some(current);
                        }
                        Err(error) => {
                            *status.lock().unwrap() = json!({"registered":false,"role":"desktop","error":error.to_string(),"restart_style":2,"priority":PRIORITY});
                            retry = Instant::now() + Duration::from_secs(1);
                        }
                    }
                }
                if s.load(Ordering::SeqCst) {
                    break;
                }
                if let Some(current) = &mut lease {
                    match current.poll() {
                        Ok(true) => {
                            d.store(true, Ordering::SeqCst);
                            break;
                        }
                        Ok(false) => (),
                        Err(error) => {
                            *status.lock().unwrap() = json!({"registered":false,"role":"desktop","error":error.to_string(),"restart_style":2,"priority":PRIORITY});
                            lease = None;
                            retry = Instant::now() + Duration::from_secs(1);
                        }
                    }
                }
                if lease.is_none() {
                    std::thread::park_timeout(retry.saturating_duration_since(Instant::now()));
                }
            }
            let mut error = None;
            if let Some(mut current) = lease {
                if let Err(failure) = current.unregister(n.load(Ordering::SeqCst)) {
                    error = Some(failure.to_string());
                }
            }
            let mut snapshot = status.lock().unwrap();
            snapshot["registered"] = json!(false);
            snapshot["stopped"] = json!(true);
            if n.load(Ordering::SeqCst) && error.is_none() {
                snapshot["restart_style"] = json!(0);
            }
            if let Some(error) = error {
                snapshot["cleanup_error"] = json!(error);
            }
        });
        Self {
            stop,
            normal,
            die,
            state,
            thread: Some(thread),
        }
    }
    pub(super) fn exit_flag(&self) -> Arc<AtomicBool> {
        self.die.clone()
    }
    pub(super) fn requested_exit(&self) -> bool {
        self.die.load(Ordering::SeqCst)
    }
    pub(super) fn status(&self) -> Value {
        self.state.lock().unwrap().clone()
    }
    pub(super) fn cancel(&self, normal: bool) {
        if normal {
            self.normal.store(true, Ordering::SeqCst);
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }
    pub(super) fn shutdown(&mut self, normal: bool) -> Result<()> {
        self.cancel(normal);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            thread
                .join()
                .map_err(|_| "Desktop session worker panicked")?;
        }
        if let Some(error) = self.status().get("cleanup_error").and_then(Value::as_str) {
            return Err(error.to_owned().into());
        }
        Ok(())
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.shutdown(false);
    }
}

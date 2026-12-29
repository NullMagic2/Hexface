//! Module: hexface.native_plugins
//! Purpose: Isolate native panel extensions behind a bounded versioned process protocol.
//! Created: 2026-12-06
//! Architecture: A worker owns each child and timed Unix stream. UI callers submit bounded
//! commands and read owned snapshots; failed generations lose their views before bounded restart.

use crate::desktop_bus::{BusMessage, BusMessageKind, BusValue};
use crate::panel_plugins::{PluginSettings, SeparatorStyle};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const PROTOCOL_VERSION: u64 = 1;
pub const MAX_FRAME: usize = 16 * 1024;
pub const MAX_LABEL: usize = 256;
pub const MAX_INSTANCES: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_millis(400);
const UPDATE_INTERVAL: Duration = Duration::from_millis(250);
const MAX_RESTARTS: u32 = 3;
const QUEUE_CAPACITY: usize = 8;
const MAX_HEIGHT: u64 = 512;
const MAX_ROWS: u64 = 16;
const MAX_SCALE_COMPONENT: u64 = u32::MAX as u64;
const MAX_OUTPUT: usize = 256;
const MAX_EVENT_WIRE: usize = 4096;
const MAX_EVENT_NAME: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginConfiguration {
    pub output: String,
    pub height: u32,
    pub mode: String,
    pub rows: u32,
    pub scale_numerator: u32,
    pub scale_denominator: u32,
}

impl PluginConfiguration {
    fn value(&self) -> Value {
        json!({"output":self.output,"height":self.height,"mode":self.mode,"rows":self.rows,
            "scale_numerator":self.scale_numerator,"scale_denominator":self.scale_denominator})
    }

    fn parse(value: &Value) -> io::Result<Self> {
        let output = string(value, "output", MAX_OUTPUT)?;
        if output.is_empty() {
            return Err(invalid("missing plugin output"));
        }
        let mode = string(value, "mode", MAX_OUTPUT)?;
        if !matches!(mode.as_str(), "horizontal" | "vertical" | "deskbar") {
            return Err(invalid("invalid plugin mode"));
        }
        Ok(Self {
            output,
            mode,
            height: number(value, "height", MAX_HEIGHT)? as u32,
            rows: number(value, "rows", MAX_ROWS)? as u32,
            scale_numerator: number(value, "scale_numerator", MAX_SCALE_COMPONENT)? as u32,
            scale_denominator: number(value, "scale_denominator", MAX_SCALE_COMPONENT)? as u32,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct PluginSnapshot {
    pub generation: u64,
    pub retired_generation: Option<u64>,
    pub sequence: u64,
    pub pid: Option<u32>,
    pub label: Option<String>,
    pub error: Option<String>,
    pub failed: bool,
    pub configuration: Option<PluginConfiguration>,
    pub settings: Option<PluginSettings>,
    pub last_event: Option<(String, String)>,
}

enum Request {
    Configure(PluginConfiguration),
    Settings(PluginSettings),
    Event {
        name: String,
        value: String,
        generation: u64,
        deadline: Instant,
        reply: mpsc::SyncSender<io::Result<bool>>,
    },
    Stop,
}

pub struct NativePluginHost {
    sender: mpsc::SyncSender<Request>,
    state: Arc<Mutex<PluginSnapshot>>,
    worker: Option<std::thread::JoinHandle<()>>,
    kind: String,
}

impl NativePluginHost {
    pub fn spawn(
        executable: &Path,
        kind: &str,
        configuration: PluginConfiguration,
    ) -> io::Result<Self> {
        Self::spawn_with_settings(
            executable,
            kind,
            configuration,
            PluginSettings::defaults(kind)?,
        )
    }

    pub fn spawn_with_settings(
        executable: &Path,
        kind: &str,
        configuration: PluginConfiguration,
        settings: PluginSettings,
    ) -> io::Result<Self> {
        let settings = PluginSettings::parse(kind, &settings.value())?;
        settings.validate()?;
        if !supported(kind) {
            return Err(invalid("unavailable native plugin"));
        }
        PluginConfiguration::parse(&configuration.value())?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let state = Arc::new(Mutex::new(PluginSnapshot::default()));
        let shared = state.clone();
        let executable = executable.to_owned();
        let kind = kind.to_owned();
        let host_kind = kind.clone();
        let worker = std::thread::Builder::new()
            .name("hexface-extension".into())
            .spawn(move || {
                supervise(
                    &executable,
                    &kind,
                    configuration,
                    settings,
                    receiver,
                    shared,
                );
            })?;
        Ok(Self {
            sender,
            state,
            worker: Some(worker),
            kind: host_kind,
        })
    }

    pub fn configure(&self, configuration: PluginConfiguration) -> io::Result<()> {
        PluginConfiguration::parse(&configuration.value())?;
        self.sender
            .try_send(Request::Configure(configuration))
            .map_err(|_| invalid("plugin queue unavailable"))
    }

    pub fn configure_settings(&self, settings: PluginSettings) -> io::Result<()> {
        let settings = PluginSettings::parse(&self.kind, &settings.value())?;
        settings.validate()?;
        self.sender
            .try_send(Request::Settings(settings))
            .map_err(|_| invalid("plugin queue unavailable"))
    }

    pub fn snapshot(&self) -> PluginSnapshot {
        self.state.lock().unwrap().clone()
    }

    pub fn event(&self, name: &str) -> io::Result<bool> {
        self.event_value(name, &BusValue::Bool(false))
    }

    /// The observation generation is pinned before enqueueing: queued events never replay into
    /// a replacement provider. All D-Bus value types use the installed SDK's checked wire codec.
    pub fn event_value(&self, name: &str, value: &BusValue) -> io::Result<bool> {
        let Some(receiver) = self.submit_event_value(name, value)? else {
            return Ok(false);
        };
        receiver
            .recv_timeout(IO_TIMEOUT * 2)
            .map_err(|_| invalid("plugin event acknowledgement expired"))?
    }

    /// Fan-out callers enqueue every receiver before waiting under one shared deadline.
    pub fn submit_event_value(
        &self,
        name: &str,
        value: &BusValue,
    ) -> io::Result<Option<mpsc::Receiver<io::Result<bool>>>> {
        if name.is_empty() || name.len() > MAX_EVENT_NAME || name.chars().any(char::is_control) {
            return Err(invalid("invalid plugin event name"));
        }
        let value = encode_event_value(value)?;
        let observed = self.snapshot();
        if observed.pid.is_none() {
            return Ok(None);
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        self.sender
            .try_send(Request::Event {
                name: name.into(),
                value,
                generation: observed.generation,
                deadline: Instant::now() + IO_TIMEOUT * 2,
                reply: sender,
            })
            .map_err(|_| invalid("plugin queue unavailable"))?;
        Ok(Some(receiver))
    }
}

impl Drop for NativePluginHost {
    fn drop(&mut self) {
        let _ = self.sender.send(Request::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Instance {
    child: Child,
    stream: UnixStream,
    generation: u64,
    sequence: u64,
}

impl Instance {
    fn spawn(executable: &Path, kind: &str, generation: u64) -> io::Result<Self> {
        let (stream, child_stream) = UnixStream::pair()?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let input: OwnedFd = child_stream.try_clone()?.into();
        let output: OwnedFd = child_stream.into();
        let child = Command::new(executable)
            .args(["--native-plugin", kind])
            .stdin(Stdio::from(input))
            .stdout(Stdio::from(output))
            .stderr(Stdio::null())
            .spawn()?;
        let mut instance = Self {
            child,
            stream,
            generation,
            sequence: 0,
        };
        instance.exchange("hello", json!({"kind":kind}))?;
        Ok(instance)
    }

    fn exchange(&mut self, method: &str, payload: Value) -> io::Result<Value> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| invalid("plugin sequence overflow"))?;
        write_frame(
            &mut DeadlineStream::new(&mut self.stream),
            &json!({"version":PROTOCOL_VERSION,"generation":self.generation,
            "sequence":self.sequence,"method":method,"payload":payload}),
        )?;
        let response = read_frame(&mut DeadlineStream::new(&mut self.stream))?;
        if response["version"] != PROTOCOL_VERSION
            || response["generation"] != self.generation
            || response["sequence"] != self.sequence
            || response["ok"] != true
        {
            return Err(invalid(
                "invalid plugin generation, version or acknowledgement",
            ));
        }
        Ok(response)
    }

    fn update(&mut self, method: &str, payload: Value) -> io::Result<(String, bool)> {
        let response = self.exchange(method, payload)?;
        let label = string(&response, "label", MAX_LABEL)?;
        let handled = response["handled"]
            .as_bool()
            .ok_or_else(|| invalid("missing plugin result"))?;
        Ok((label, handled))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn supervise(
    executable: &Path,
    kind: &str,
    mut configuration: PluginConfiguration,
    mut settings: PluginSettings,
    receiver: mpsc::Receiver<Request>,
    state: Arc<Mutex<PluginSnapshot>>,
) {
    let mut instance: Option<Instance> = None;
    let mut generation = 0;
    let mut last_event = None;
    let mut failures = 0;
    let mut retry = Instant::now();
    loop {
        let request = match receiver.recv_timeout(UPDATE_INTERVAL) {
            Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(request) => Some(request),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        let mut event = None;
        if let Some(request) = request {
            match request {
                Request::Configure(value) => configuration = value,
                Request::Settings(value) => settings = value,
                Request::Event {
                    name,
                    value,
                    generation,
                    deadline,
                    reply,
                } => event = Some((name, value, generation, deadline, reply)),
                Request::Stop => unreachable!(),
            }
        }
        if instance.is_none() && failures <= MAX_RESTARTS && Instant::now() >= retry {
            generation += 1;
            last_event = None;
            match Instance::spawn(executable, kind, generation) {
                Ok(child) => instance = Some(child),
                Err(error) => {
                    record_failure(&state, &error, generation, &mut failures, &mut retry);
                }
            }
        }
        let result = if let Some(child) = instance.as_mut() {
            let mut payload = configuration.value();
            payload["settings"] = settings.value();
            child.update("configure", payload).and_then(|(label, _)| {
                if let Some((name, value, expected, deadline, _)) = &event {
                    if *expected != child.generation || Instant::now() >= *deadline {
                        return Ok((label, false));
                    }
                    let response = child.exchange("event", json!({"name":name,"value":value}))?;
                    if response["event_value"] != value.as_str() {
                        return Err(invalid("event value acknowledgement mismatch"));
                    }
                    let handled = response["handled"]
                        .as_bool()
                        .ok_or_else(|| invalid("event result"))?;
                    let label = string(&response, "label", MAX_LABEL)?;
                    last_event = Some((
                        name.clone(),
                        decode_event_value(value)?
                            .signature()
                            .map_err(|e| invalid(&e.to_string()))?,
                    ));
                    Ok((label, handled))
                } else {
                    Ok((label, false))
                }
            })
        } else {
            Err(invalid("native plugin is unavailable"))
        };
        match result {
            Ok((label, handled)) => {
                let child = instance.as_ref().unwrap();
                let retired_generation = state.lock().unwrap().retired_generation;
                *state.lock().unwrap() = PluginSnapshot {
                    generation,
                    retired_generation,
                    sequence: child.sequence,
                    pid: Some(child.child.id()),
                    label: Some(label),
                    error: None,
                    failed: false,
                    configuration: Some(configuration.clone()),
                    settings: Some(settings.clone()),
                    last_event: last_event.clone(),
                };
                if let Some((_, _, _, _, reply)) = event {
                    let _ = reply.send(Ok(handled));
                }
            }
            Err(error) => {
                if instance.take().is_some() {
                    record_failure(&state, &error, generation, &mut failures, &mut retry);
                }
                if let Some((_, _, _, _, reply)) = event {
                    let _ = reply.send(Err(error));
                }
            }
        }
    }
}

fn record_failure(
    state: &Mutex<PluginSnapshot>,
    error: &io::Error,
    generation: u64,
    failures: &mut u32,
    retry: &mut Instant,
) {
    *failures += 1;
    *retry = Instant::now() + UPDATE_INTERVAL * (1 << (*failures).min(MAX_RESTARTS));
    *state.lock().unwrap() = PluginSnapshot {
        generation,
        retired_generation: Some(generation),
        error: Some(error.to_string()),
        failed: *failures > MAX_RESTARTS,
        ..Default::default()
    };
}

pub fn supported(kind: &str) -> bool {
    matches!(
        kind,
        "clock"
            | "separator"
            | "systray"
            | "directorymenu"
            | "windowmenu"
            | "notification-plugin"
            | "pulseaudio"
    )
}

pub fn run_child(kind: &str) -> io::Result<()> {
    if !supported(kind) {
        return Err(invalid("unavailable native plugin"));
    }
    let locale = crate::local_time::LocaleTime::from_environment();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut generation = None;
    let mut sequence = 0;
    let mut configuration = None;
    let mut settings = PluginSettings::defaults(kind)?;
    loop {
        let request = read_frame(&mut input)?;
        let current = request["generation"]
            .as_u64()
            .filter(|value| *value > 0)
            .ok_or_else(|| invalid("invalid generation"))?;
        let next = request["sequence"]
            .as_u64()
            .ok_or_else(|| invalid("missing sequence"))?;
        if request["version"] != PROTOCOL_VERSION
            || next != sequence + 1
            || generation.is_some_and(|value| value != current)
        {
            return Err(invalid("stale or incompatible request"));
        }
        let method = request["method"]
            .as_str()
            .ok_or_else(|| invalid("missing method"))?;
        let mut handled = false;
        let mut event_value = None;
        match method {
            "hello" if sequence == 0 && request["payload"]["kind"] == kind => {
                generation = Some(current)
            }
            "configure" if generation.is_some() => {
                configuration = Some(PluginConfiguration::parse(&request["payload"])?);
                settings = match request["payload"].get("settings") {
                    Some(value) => PluginSettings::parse(kind, value)?,
                    None => PluginSettings::defaults(kind)?,
                };
                settings.validate()?;
            }
            "event" if configuration.is_some() => {
                let name = string(&request["payload"], "name", MAX_EVENT_NAME)?;
                let value = match request["payload"].get("value") {
                    Some(Value::String(wire)) => decode_event_value(wire)?,
                    None => BusValue::Bool(false),
                    _ => return Err(invalid("invalid plugin event value")),
                };
                event_value = Some(encode_event_value(&value)?);
                handled = name == "refresh";
            }
            _ => return Err(invalid("invalid plugin lifecycle transition")),
        }
        sequence = next;
        let label = match &settings {
            PluginSettings::Clock(clock) if configuration.is_some() => {
                clock.label_at(crate::local_time::unix_now(), &locale)?
            }
            PluginSettings::Separator(separator) => match separator.style {
                SeparatorStyle::Transparent => String::new(),
                SeparatorStyle::Dots => "···".into(),
                SeparatorStyle::Handle => "⋮⋮".into(),
                SeparatorStyle::Line
                    if configuration
                        .as_ref()
                        .is_some_and(|value| value.mode != "horizontal") =>
                {
                    "─".into()
                }
                SeparatorStyle::Line => "│".into(),
            },
            PluginSettings::Notifications => "Notifications".into(),
            PluginSettings::Tray(_) => "Tray".into(),
            PluginSettings::Directory(_) => "Directories".into(),
            PluginSettings::Windows(_) => "Windows".into(),
            _ => String::new(),
        };
        write_frame(
            &mut output,
            &json!({"version":PROTOCOL_VERSION,"generation":current,
            "sequence":sequence,"ok":true,"label":label,"handled":handled,"event_value":event_value}),
        )?;
    }
}

struct DeadlineStream<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
}

impl<'a> DeadlineStream<'a> {
    fn new(stream: &'a mut UnixStream) -> Self {
        Self {
            stream,
            deadline: Instant::now() + IO_TIMEOUT,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "plugin frame deadline exceeded")
            })
    }
}

impl Read for DeadlineStream<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(bytes)
    }
}

impl Write for DeadlineStream<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub fn read_frame(reader: &mut impl Read) -> io::Result<Value> {
    let mut length = [0; size_of::<u32>()];
    reader.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME {
        return Err(invalid("plugin frame exceeds bound"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|error| invalid(&error.to_string()))
}

pub fn write_frame(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)?;
    if body.is_empty() || body.len() > MAX_FRAME {
        return Err(invalid("plugin frame exceeds bound"));
    }
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

fn string(value: &Value, key: &str, maximum: usize) -> io::Result<String> {
    let text = value[key]
        .as_str()
        .filter(|value| value.len() <= maximum && !value.contains('\0'))
        .ok_or_else(|| invalid("invalid plugin string"))?;
    Ok(text.into())
}

fn number(value: &Value, key: &str, maximum: u64) -> io::Result<u64> {
    value[key]
        .as_u64()
        .filter(|number| *number > 0 && *number <= maximum)
        .ok_or_else(|| invalid("invalid plugin configuration number"))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Hex framing keeps binary D-Bus values exact, including 64-bit integers and variants.
/// The provider protocol bounds the complete wire envelope before allocating its payload.
pub fn encode_event_value(value: &BusValue) -> io::Result<String> {
    let mut message = BusMessage::new(
        BusMessageKind::MethodReturn,
        vec![BusValue::Variant(Box::new(value.clone()))],
    );
    message.serial = 1;
    message.reply_serial = Some(1);
    let bytes = message.encode().map_err(|e| invalid(&e.to_string()))?;
    if bytes.len() > MAX_EVENT_WIRE {
        return Err(invalid("plugin event value exceeds wire limit"));
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn decode_event_value(wire: &str) -> io::Result<BusValue> {
    if wire.len() > MAX_EVENT_WIRE * 2 || wire.len() % 2 != 0 || !wire.is_ascii() {
        return Err(invalid("invalid plugin event wire length"));
    }
    let bytes: Vec<u8> = wire
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).map_err(|_| invalid("event hex"))?;
            u8::from_str_radix(text, 16).map_err(|_| invalid("event hex"))
        })
        .collect::<io::Result<_>>()?;
    let message = BusMessage::decode(&bytes).map_err(|e| invalid(&e.to_string()))?;
    if message.kind != BusMessageKind::MethodReturn || message.reply_serial != Some(1) {
        return Err(invalid("invalid event envelope"));
    }
    match message.body.as_slice() {
        [BusValue::Variant(value)] => Ok(*value.clone()),
        _ => Err(invalid("event must contain one typed value")),
    }
}

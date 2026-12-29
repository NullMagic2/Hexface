//! Module: hexface.mixer.client
//! Purpose: Follow and change the volumes of the sound server without holding up the panel.
//! Created: 2026-12-22
//! Architecture: One thread owns the connection and sleeps until the server or the panel has
//! something for it. The panel reads the latest state and sends commands. Level meters exist
//! only while the popup is open. After a lost connection the thread connects again.
use super::server::{self, Device, Server, Strip, Target, scaled};
use hex_toolkit::pulse_native::{
    PULSE_NATIVE_COOKIE_BYTES, PulseNativeBufferAttributes, PulseNativeConnection,
    PulseNativeCookie, PulseNativeDirection::*, PulseNativeError, PulseNativeEvent,
    PulseNativeQuery, PulseNativeSampleFormat, PulseNativeSampleSpec, PulseNativeState,
    PulseNativeStream, PulseNativeStreamConfig, PulseNativeStreamControl,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

const CLIENT_NAME: &str = "Hexface";
/// Changes of outputs, playing streams and the default output.
const CHANGES: u32 = 0x01 | 0x04 | 0x80;
const RETRY: Duration = Duration::from_secs(3);
/// How often a request without an answer yet is looked at.
const PENDING: Duration = Duration::from_millis(100);
/// Even a silent server is looked at now and then, for its time limits.
const IDLE: Duration = Duration::from_secs(20);

/// Peaks for each second and channel, as 32-bit numbers for left and right.
const METER_RATE: u32 = 25;
const METER_CHANNELS: [u8; 2] = [1, 2];
const METER_FRAME: u32 = 8;
const METER_FRAMES: u32 = 16;
const MOST_METERS: usize = 32;

type Level = [f32; 2];
type Failure = Box<dyn std::error::Error>;

pub enum Command {
    Volume(Target, u32),
    Mute(Target, bool),
    /// The output that programs use from now on.
    Use(String),
    /// Whether to measure levels.
    Meters(bool),
}

#[derive(Clone, Default)]
pub struct State {
    pub available: bool,
    pub strips: Vec<Strip>,
    pub devices: Vec<Device>,
    /// The latest peaks and when they were measured.
    pub levels: BTreeMap<Target, (Level, Instant)>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            stirred: AtomicBool::new(false),
        }
    }
}

struct Shared {
    state: Mutex<State>,
    stirred: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, available: bool, strips: Vec<Strip>, devices: Vec<Device>) {
        let mut state = self.state();
        if state.available != available || state.strips != strips || state.devices != devices {
            state.available = available;
            state.strips = strips;
            state.devices = devices;
            self.stirred.store(true, Ordering::Release);
        }
    }
}

/// Dropping it ends the thread, which sees the other side of `wake` close.
pub struct Client {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    wake: UnixStream,
}

impl Client {
    pub fn start() -> std::io::Result<Self> {
        let (wake, sleeper) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        sleeper.set_nonblocking(true)?;
        let (commands, received) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let worker = Worker {
            shared: shared.clone(),
            commands: received,
            wake: sleeper,
            measure: false,
        };
        std::thread::Builder::new()
            .name("sound-mixer".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            shared,
            commands,
            wake,
        })
    }

    pub fn state(&self) -> State {
        self.shared.state().clone()
    }

    /// Whether the state changed since the last call. Levels do not count.
    pub fn stirred(&self) -> bool {
        self.shared.stirred.swap(false, Ordering::AcqRel)
    }

    pub fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            // A full pipe already has a byte that wakes the thread.
            let _ = (&self.wake).write(&[0]);
        }
    }
}

fn socket_path() -> PathBuf {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let server = set("PULSE_SERVER").and_then(|server| server.into_string().ok());
    let server = server.map(|server| server.trim_start_matches("unix:").to_owned());
    if let Some(path) = server.filter(|path| path.starts_with('/')) {
        return path.into();
    }
    if let Some(folder) = set("PULSE_RUNTIME_PATH") {
        return PathBuf::from(folder).join("native");
    }
    let folder = set("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let user = rustix::process::getuid().as_raw();
            format!("/run/user/{user}").into()
        });
    folder.join("pulse/native")
}

/// The key that older servers ask for. Others also accept an empty one.
fn cookie() -> PulseNativeCookie {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let files = [".config/pulse/cookie", ".pulse-cookie"];
    let mut files = files.iter().map(|file| home.join(file));
    files
        .find_map(|file| PulseNativeCookie::read_from(file).ok())
        .unwrap_or_else(|| PulseNativeCookie::from_bytes([0; PULSE_NATIVE_COOKIE_BYTES]))
}

/// The class of the windows of a Steam game, from the number in its environment.
fn game(process: u32) -> Option<String> {
    let environment = std::fs::read(format!("/proc/{process}/environ")).ok()?;
    let mut variables = environment.split(|byte| *byte == 0);
    let number = variables.find_map(|variable| variable.strip_prefix(b"SteamAppId="))?;
    let number: u64 = std::str::from_utf8(number).ok()?.parse().ok()?;
    (number != 0).then(|| format!("steam_app_{number}"))
}

/// Why a wait ended.
#[derive(PartialEq)]
enum Woken {
    Ready,
    /// The panel no longer needs the thread.
    Finished,
}

struct Worker {
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    wake: UnixStream,
    measure: bool,
}

impl Worker {
    fn run(mut self) {
        loop {
            // Without a server there is nothing to report but its absence.
            let finished = matches!(self.serve(), Ok(Woken::Finished));
            self.shared.publish(false, Vec::new(), Vec::new());
            if finished || self.rest() == Woken::Finished {
                return;
            }
        }
    }

    /// Wait before the next attempt. Commands meanwhile have no server to go to.
    fn rest(&mut self) -> Woken {
        let until = Instant::now() + RETRY;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if self.wait(None, left) == Woken::Finished {
                return Woken::Finished;
            }
            while let Ok(command) = self.commands.try_recv() {
                if let Command::Meters(on) = command {
                    self.measure = on;
                }
            }
        }
        Woken::Ready
    }

    fn wait(&self, socket: Option<&UnixStream>, longest: Duration) -> Woken {
        let mut sources = vec![PollFd::new(&self.wake, PollFlags::IN)];
        sources.extend(socket.map(|socket| PollFd::new(socket, PollFlags::IN)));
        let _ = poll(&mut sources, Timespec::try_from(longest).ok().as_ref());
        match (&self.wake).read(&mut [0; 64]) {
            Ok(0) => Woken::Finished,
            _ => Woken::Ready,
        }
    }

    fn serve(&mut self) -> Result<Woken, Failure> {
        let socket = UnixStream::connect(socket_path())?;
        let watched = socket.try_clone()?;
        let connection = PulseNativeConnection::from_stream(socket, cookie(), CLIENT_NAME)?;
        let mut session = Session::new(connection, self.shared.clone());
        loop {
            session.exchange()?;
            if session.connection.state() == PulseNativeState::Ready {
                let mut volumes = BTreeMap::new();
                while let Ok(command) = self.commands.try_recv() {
                    match command {
                        // Only the last position of a moving slider matters.
                        Command::Volume(target, percent) => {
                            volumes.insert(target, percent);
                        }
                        Command::Mute(target, muted) => session.mute(&target, muted)?,
                        Command::Use(device) => session.use_device(device)?,
                        Command::Meters(on) => self.measure = on,
                    }
                }
                for (target, percent) in volumes {
                    session.set_volume(&target, percent)?;
                }
                session.ask()?;
                session.measure(self.measure)?;
                session.exchange()?;
            }
            let longest = if session.waiting() { PENDING } else { IDLE };
            if self.wait(Some(&watched), longest) == Woken::Finished {
                return Ok(Woken::Finished);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Question {
    Default,
    Sinks,
    Inputs,
    Saved,
}

/// Measures the whole output or one stream of it.
struct Meter {
    target: Target,
    tag: u32,
    stream: Option<PulseNativeStream>,
    level: Level,
}

struct Session {
    connection: PulseNativeConnection,
    shared: Arc<Shared>,
    server: Server,
    questions: BTreeMap<u32, Question>,
    /// Something changed after the last question.
    stale: bool,
    subscribed: bool,
    /// By the number of the stream, if any, and the monitor that hears it.
    meters: BTreeMap<(Option<u32>, String), Meter>,
    games: BTreeMap<u32, Option<String>>,
}

impl Session {
    fn new(connection: PulseNativeConnection, shared: Arc<Shared>) -> Self {
        Self {
            connection,
            shared,
            server: Server::default(),
            questions: BTreeMap::new(),
            stale: true,
            subscribed: false,
            meters: BTreeMap::new(),
            games: BTreeMap::new(),
        }
    }

    fn waiting(&self) -> bool {
        !self.questions.is_empty() || self.connection.state() != PulseNativeState::Ready
    }

    /// Send and receive until the server has nothing more to say for now.
    fn exchange(&mut self) -> Result<(), Failure> {
        loop {
            let report = self.connection.pump()?;
            while let Some(event) = self.connection.next_event() {
                self.receive(event)?;
            }
            if report.read_bytes == 0 && report.written_bytes == 0 {
                return Ok(());
            }
        }
    }

    fn receive(&mut self, event: PulseNativeEvent) -> Result<(), Failure> {
        match event {
            PulseNativeEvent::Subscription { .. } => self.stale = true,
            PulseNativeEvent::Reply { tag, result, .. } => {
                if let Some(question) = self.questions.remove(&tag) {
                    self.answer(question, result.ok().as_deref())?;
                }
            }
            PulseNativeEvent::StreamCreated { tag, state } => {
                match self.meters.values_mut().find(|meter| meter.tag == tag) {
                    Some(meter) => meter.stream = Some(state.stream),
                    None => self.remove(&state.stream)?,
                }
            }
            PulseNativeEvent::Captured { stream, bytes } => self.hear(&stream, &bytes),
            _ => (),
        }
        Ok(())
    }

    fn answer(&mut self, question: Question, reply: Option<&[u8]>) -> Result<(), Failure> {
        const UNREADABLE: &str = "unreadable answer of the sound server";
        match (question, reply) {
            // This part of the server is optional.
            (Question::Saved, reply) => self.server.saved = reply.and_then(server::saved),
            // Something disappeared meanwhile, which its own event reports.
            (_, None) => (),
            (Question::Default, Some(reply)) => {
                self.server.default = server::default_sink(reply).ok_or(UNREADABLE)?;
            }
            (Question::Sinks, Some(reply)) => {
                self.server.sinks = server::sinks(reply).ok_or(UNREADABLE)?;
            }
            (Question::Inputs, Some(reply)) => {
                let mut inputs = server::inputs(reply).ok_or(UNREADABLE)?;
                let current = |index: &u32| inputs.iter().any(|input| input.index == *index);
                self.games.retain(|index, _| current(index));
                for input in &mut inputs {
                    let found = self.games.entry(input.index);
                    let game = found.or_insert_with(|| input.process.and_then(game));
                    input.game = game.clone();
                }
                self.server.inputs = inputs;
            }
        }
        if self.questions.is_empty() {
            self.publish();
        }
        Ok(())
    }

    fn publish(&self) {
        self.shared
            .publish(true, self.server.strips(), self.server.devices());
    }

    /// Ask for everything again after a change. Changes meanwhile wait for the answers.
    fn ask(&mut self) -> Result<(), PulseNativeError> {
        if !std::mem::replace(&mut self.subscribed, true) {
            self.connection.subscribe(CHANGES)?;
        }
        if !self.stale || !self.questions.is_empty() {
            return Ok(());
        }
        self.stale = false;
        let queries = [
            (Question::Default, PulseNativeQuery::Server),
            (Question::Sinks, PulseNativeQuery::Sinks),
            (Question::Inputs, PulseNativeQuery::SinkInputs),
        ];
        for (question, query) in queries {
            let tag = self.connection.query(query)?;
            self.questions.insert(tag, question);
        }
        let tag = self.connection.query_saved_volumes()?;
        self.questions.insert(tag, Question::Saved);
        Ok(())
    }

    /// The server moves the programs that play to the new output.
    fn use_device(&mut self, device: String) -> Result<(), PulseNativeError> {
        self.connection.set_default(Playback, &device)?;
        self.server.default = device;
        self.stale = true;
        self.publish();
        Ok(())
    }

    fn set_volume(&mut self, target: &Target, percent: u32) -> Result<(), PulseNativeError> {
        self.change(target, |volume, _| *volume = scaled(volume, percent), true)
    }

    fn mute(&mut self, target: &Target, muted: bool) -> Result<(), PulseNativeError> {
        self.change(target, |_, old| *old = muted, false)
    }

    /// Change the known volumes and mutes of a target, and send either kind to the server.
    fn change(
        &mut self,
        target: &Target,
        change: impl Fn(&mut Vec<u32>, &mut bool),
        volume: bool,
    ) -> Result<(), PulseNativeError> {
        let connection = &mut self.connection;
        if *target == Target::Output {
            let chosen = self.server.output().map(|sink| sink.index);
            let mut sinks = self.server.sinks.iter_mut();
            if let Some(sink) = sinks.find(|sink| Some(sink.index) == chosen) {
                change(&mut sink.volume, &mut sink.muted);
                if volume {
                    connection.set_volume(Playback, &sink.name, &sink.volume)?;
                } else {
                    connection.set_muted(Playback, &sink.name, sink.muted)?;
                }
            }
        }
        let saved = self.server.saved.as_mut();
        if let Some(saved) = saved.filter(|_| *target == Target::System) {
            change(&mut saved.volume, &mut saved.muted);
            connection.set_saved_volume(
                &saved.name,
                &saved.positions,
                &saved.volume,
                saved.muted,
            )?;
            // The server does not report changes of a saved volume.
            self.stale = true;
        } else {
            let inputs = self.server.inputs.iter_mut();
            for input in inputs.filter(|input| input.target() == *target) {
                change(&mut input.volume, &mut input.muted);
                if volume {
                    connection.set_application_volume(Playback, input.index, &input.volume)?;
                } else {
                    connection.set_application_muted(Playback, input.index, input.muted)?;
                }
            }
        }
        self.publish();
        Ok(())
    }

    /// Keep one meter for the output and each stream, or none.
    fn measure(&mut self, wanted: bool) -> Result<(), PulseNativeError> {
        let mut sources = BTreeMap::new();
        if wanted {
            if let Some(sink) = self.server.output() {
                sources.insert((None, sink.monitor.clone()), Target::Output);
            }
            for input in &self.server.inputs {
                let mut sinks = self.server.sinks.iter();
                if let Some(sink) = sinks.find(|sink| sink.index == input.sink) {
                    let source = (Some(input.index), sink.monitor.clone());
                    sources.insert(source, input.target());
                }
            }
        }
        let old: Vec<_> = self.meters.keys().cloned().collect();
        for source in old {
            if !sources.contains_key(&source)
                && let Some(Meter { stream, .. }) = self.meters.remove(&source)
                && let Some(stream) = stream
            {
                self.remove(&stream)?;
            }
        }
        if !wanted {
            self.shared.state().levels.clear();
        }
        for (source, target) in sources.into_iter().take(MOST_METERS) {
            if self.meters.contains_key(&source) {
                continue;
            }
            let config = PulseNativeStreamConfig {
                direction: Capture,
                endpoint_name: Some(source.1.clone()),
                media_name: "Level".into(),
                sample: PulseNativeSampleSpec {
                    format: PulseNativeSampleFormat::Float32LittleEndian,
                    rate: METER_RATE,
                    positions: METER_CHANNELS.to_vec(),
                },
                buffer: PulseNativeBufferAttributes {
                    maximum_bytes: METER_FRAME * METER_FRAMES,
                    target_bytes: 0,
                    prebuffer_bytes: 0,
                    minimum_request_bytes: 0,
                    capture_fragment_bytes: METER_FRAME,
                },
                start_corked: false,
            };
            let meter = Meter {
                tag: self.connection.create_peak_meter(&config, source.0)?,
                target,
                stream: None,
                level: Level::default(),
            };
            self.meters.insert(source, meter);
        }
        Ok(())
    }

    /// A stream that the server already ended needs no removal.
    fn remove(&mut self, stream: &PulseNativeStream) -> Result<(), PulseNativeError> {
        let delete = PulseNativeStreamControl::Delete;
        match self.connection.control_stream(stream, delete) {
            Ok(_) => Ok(()),
            Err(ref err) if err.has_tag("pulse native: unknown stream") => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn hear(&mut self, stream: &PulseNativeStream, bytes: &[u8]) {
        let mut meters = self.meters.values_mut();
        let Some(meter) = meters.find(|meter| meter.stream.as_ref() == Some(stream)) else {
            return;
        };
        meter.level = Level::default();
        for (place, sample) in bytes.chunks_exact(size_of::<f32>()).enumerate() {
            let sample = f32::from_le_bytes(sample.try_into().unwrap_or_default()).abs();
            let side = &mut meter.level[place % METER_CHANNELS.len()];
            *side = side.max(sample);
        }
        let target = meter.target.clone();
        let meters = self.meters.values();
        let same = meters.filter(|meter| meter.target == target);
        let level = same.fold(Level::default(), |most, meter| {
            [0, 1].map(|side| most[side].max(meter.level[side]))
        });
        let levels = &mut self.shared.state().levels;
        levels.insert(target, (level, Instant::now()));
    }
}

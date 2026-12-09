//! Module: hexface.display_transaction
//! Purpose: Guard interactive RandR changes with an independent ten-second rollback process.
//! Created: 2026-12-07
//! Architecture: A private bounded socket arms a guardian before mutation. Durable recovery
//! records are scoped to the X server nonce; editor EOF, cancellation and timeout restore safely.

use crate::display_modes::{Choice, Randr, Snapshot, plan, recovery_choices};
use crate::display_profiles::{DisplayProfile, DisplayProfiles, NewDisplay};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
const FRAME_LIMIT: usize = 128 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);
pub const CONFIRM_SECONDS: u64 = 10;
const JOURNAL_VERSION: u64 = 1;
const NONCE_BYTES: usize = 16;
static NEXT: AtomicU64 = AtomicU64::new(0);
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn journal_path(config: &Path) -> PathBuf {
    config.with_extension("display-pending.json")
}

fn send(stream: &mut UnixStream, value: &Value) -> io::Result<()> {
    let data = serde_json::to_vec(value)?;
    if data.len() > FRAME_LIMIT {
        return Err(invalid("Display transaction frame bound"));
    }
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(&data)
}

fn receive(stream: &mut UnixStream) -> io::Result<Value> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > FRAME_LIMIT {
        return Err(invalid("Display transaction frame bound"));
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    serde_json::from_slice(&data).map_err(io::Error::other)
}

fn choices(value: &Value) -> io::Result<Vec<Choice>> {
    value
        .as_array()
        .filter(|v| v.len() <= crate::display_modes::MAX_OUTPUTS)
        .ok_or_else(|| invalid("Display choices capacity"))?
        .iter()
        .map(Choice::parse)
        .collect()
}

fn nonce(display: &str) -> io::Result<Vec<u8>> {
    use crate::x11::*;
    let native = X11Display::parse(display).map_err(io::Error::other)?;
    let cookie = crate::toolkit_init::xauthority_cookie(display);
    let mut x =
        X11Connection::connect(native, cookie.as_ref(), IO_TIMEOUT).map_err(io::Error::other)?;
    let property = x
        .intern_atom(
            &X11AtomName::new(b"_HEXFACE_DISPLAY_SERVER_NONCE".to_vec())
                .map_err(io::Error::other)?,
            false,
        )
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Display nonce atom"))?;
    let root = x.peer_window(x.screen().root).map_err(io::Error::other)?;
    let data = x
        .get_property(root, property, None, 0, NONCE_BYTES as u32, false)
        .map_err(io::Error::other)?;
    if data.bytes_after == 0 {
        if let Some(data) = data.data {
            if data.format() == 8 && data.encoded().len() == NONCE_BYTES {
                return Ok(data.encoded().to_vec());
            }
        }
    }
    let mut value = vec![0; NONCE_BYTES];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut value)?;
    let string = x
        .intern_atom(
            &X11AtomName::new(b"STRING".to_vec()).map_err(io::Error::other)?,
            false,
        )
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Display nonce type"))?;
    x.change_peer_property(
        root,
        property,
        string,
        &X11PropertyData::from_bytes(value.clone()).map_err(io::Error::other)?,
    )
    .map_err(io::Error::other)?;
    x.synchronize().map_err(io::Error::other)?;
    Ok(value)
}

fn write_record(path: &Path, record: &Value) -> io::Result<()> {
    crate::display_scaling::replace_private_file(path, &serde_json::to_vec(record)?)
        .map_err(io::Error::other)
}

fn load_record(path: &Path) -> io::Result<Option<Value>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut data = Vec::new();
    f.take(FRAME_LIMIT as u64 + 1).read_to_end(&mut data)?;
    if data.len() > FRAME_LIMIT {
        return Err(invalid("Display recovery record bound"));
    }
    Ok(Some(serde_json::from_slice(&data)?))
}

fn restore(display: &str, old: &[Choice], screen: Option<[u32; 4]>) -> io::Result<Snapshot> {
    let mut randr = Randr::connect(display)?;
    randr.acquire()?;
    let current = randr.snapshot()?;
    let options = recovery_choices(old, &current);
    let mut target = plan(&current, &options)?;
    if let Some(screen) = screen {
        let same_set =
            options.len() == old.len() && options.iter().all(|c| old.iter().any(|o| o == c));
        if same_set {
            target.width = u16::try_from(screen[0]).map_err(io::Error::other)?;
            target.height = u16::try_from(screen[1]).map_err(io::Error::other)?;
            if !old.iter().any(|c| c.primary) {
                target.primary = 0;
            }
            return randr.apply(&current, &target, Some([screen[2], screen[3]]));
        }
    }
    randr.apply(&current, &target, None)
}

struct Rollback {
    display: String,
    path: PathBuf,
    old: Vec<Choice>,
    screen: [u32; 4],
    armed: bool,
    randr: Option<Randr>,
}

impl Rollback {
    fn revert(&mut self) -> io::Result<Snapshot> {
        drop(self.randr.take());
        let result = restore(&self.display, &self.old, Some(self.screen))?;
        std::fs::remove_file(&self.path)?;
        self.armed = false;
        Ok(result)
    }
}

impl Drop for Rollback {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.revert();
        }
    }
}

pub fn guardian(socket: &Path, display: &str, config: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(START_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        guardian_work(&mut stream, display, config)
    }));
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            let _ = send(
                &mut stream,
                &json!({"phase":"error","message":e.to_string()}),
            );
            Err(e)
        }
        Err(_) => {
            let _ = send(
                &mut stream,
                &json!({"phase":"error","message":"Display guardian failed; recovery was attempted"}),
            );
            Err(invalid("Display guardian panic"))
        }
    }
}

fn server_key(display: &str) -> io::Result<String> {
    let d = crate::x11::X11Display::parse(display).map_err(io::Error::other)?;
    Ok(format!(":{}.{}", d.display, d.screen))
}

fn parent_connected(stream: &mut UnixStream) -> io::Result<()> {
    stream.set_nonblocking(true)?;
    let mut byte = [0];
    let result = match stream.read(&mut byte) {
        Ok(0) => Err(invalid("Display editor closed before apply")),
        Ok(_) => Err(invalid("Unexpected early display command")),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(e) => Err(e),
    };
    stream.set_nonblocking(false)?;
    result
}

fn guardian_work(stream: &mut UnixStream, display: &str, config: &Path) -> io::Result<()> {
    let request = receive(stream)?;
    let options = choices(&request["choices"])?;
    let expected = request["expected"]
        .as_u64()
        .ok_or_else(|| invalid("Display snapshot token"))?;
    let path = journal_path(config);
    let mut randr = Randr::connect(display)?;
    randr.acquire()?;
    let nonce = nonce(display)?;
    if let Some(record) = load_record(&path)? {
        if record["version"] != JOURNAL_VERSION {
            return Err(invalid("Unknown display recovery record"));
        }
        let same = record["server"] == server_key(display)? && record["nonce"] == json!(nonce);
        if same {
            let old = choices(&record["before"])?;
            let screen = parse_screen(&record["screen"])?;
            drop(randr);
            let recovered = restore(display, &old, Some(screen))?;
            std::fs::remove_file(&path)?;
            send(
                stream,
                &json!({"phase":"reverted","message":"Recovered an interrupted display change; refresh before applying","snapshot":recovered.value()}),
            )?;
            return Ok(());
        }
        std::fs::remove_file(&path)?;
    }
    let before = randr.snapshot()?;
    if before.fingerprint() != expected {
        return Err(invalid(
            "Outputs changed before the transaction started; refresh",
        ));
    }
    let target = plan(&before, &options)?;
    parent_connected(stream)?;
    let screen = [
        u32::from(before.width),
        u32::from(before.height),
        before.width_mm,
        before.height_mm,
    ];
    let old = before.choices();
    write_record(
        &path,
        &json!({"version":JOURNAL_VERSION,"display":display,"server":server_key(display)?,"nonce":nonce,"before":old.iter().map(Choice::value).collect::<Vec<_>>(),"screen":screen}),
    )?;
    let mut rollback = Rollback {
        display: display.into(),
        path,
        old,
        screen,
        armed: true,
        randr: Some(randr),
    };
    let applied = match rollback
        .randr
        .as_mut()
        .unwrap()
        .apply(&before, &target, None)
    {
        Ok(v) => v,
        Err(error) => {
            let recovery = rollback.revert();
            return Err(invalid(&format!(
                "Apply failed: {error}; rollback: {}",
                if recovery.is_ok() {
                    "restored".into()
                } else {
                    recovery.unwrap_err().to_string()
                }
            )));
        }
    };
    // The guardian retains only an observation connection during confirmation. Its lease
    // stays owned until recovery starts; recovery acquires that same screen after release.
    let deadline = Instant::now() + Duration::from_secs(CONFIRM_SECONDS);
    send(
        stream,
        &json!({"phase":"pending","message":"Keep these display settings?","snapshot":applied.value()}),
    )?;
    stream.set_read_timeout(Some(POLL))?;
    let mut buffer = Vec::new();
    let mut reason = "Display change timed out";
    loop {
        if Instant::now() >= deadline {
            break;
        }
        match poll_frame(stream, &mut buffer) {
            Ok(Some(command)) => {
                if Instant::now() >= deadline {
                    break;
                }
                if command["keep"] == true {
                    let current = rollback.randr.as_mut().unwrap().snapshot()?;
                    if current.topology() != applied.topology() || !current.matches(&target) {
                        reason = "Outputs changed before confirmation";
                        break;
                    }
                    std::fs::remove_file(&rollback.path)?;
                    rollback.armed = false;
                    send(
                        stream,
                        &json!({"phase":"kept","message":"Display settings kept","snapshot":current.value()}),
                    )?;
                    return Ok(());
                }
                reason = "Display change cancelled";
                break;
            }
            Ok(None) => (),
            Err(_) => {
                reason = "Display editor closed; restored previous settings";
                break;
            }
        }
        let current = rollback.randr.as_mut().unwrap().snapshot()?;
        if current.topology() != applied.topology() {
            reason = "Output capabilities changed; recovered available outputs";
            break;
        }
        if !current.matches(&target) {
            if current.usable() {
                std::fs::remove_file(&rollback.path)?;
                rollback.armed = false;
                send(
                    stream,
                    &json!({"phase":"superseded","message":"Another client changed the usable layout; native transaction relinquished ownership","snapshot":current.value()}),
                )?;
                return Ok(());
            }
            reason = "Applied layout became unusable";
            break;
        }
    }
    let restored = rollback.revert()?;
    let _ = send(
        stream,
        &json!({"phase":"reverted","message":reason,"snapshot":restored.value()}),
    );
    Ok(())
}

fn parse_screen(v: &Value) -> io::Result<[u32; 4]> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 4)
        .ok_or_else(|| invalid("Recovery screen geometry"))?;
    let mut out = [0; 4];
    for (i, n) in a.iter().enumerate() {
        out[i] = n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid("Recovery screen field"))?;
    }
    Ok(out)
}

fn poll_frame(stream: &mut UnixStream, buffer: &mut Vec<u8>) -> io::Result<Option<Value>> {
    if buffer.len() >= 4 {
        let size = u32::from_be_bytes(buffer[..4].try_into().unwrap()) as usize;
        if size > FRAME_LIMIT {
            return Err(invalid("Display frame bound"));
        }
        if buffer.len() >= size + 4 {
            let value = serde_json::from_slice(&buffer[4..4 + size])?;
            buffer.drain(..size + 4);
            return Ok(Some(value));
        }
    }
    let mut data = [0; 4096];
    match stream.read(&mut data) {
        Ok(0) => Err(invalid("Display guardian connection closed")),
        Ok(n) => {
            buffer.extend_from_slice(&data[..n]);
            if buffer.len() > FRAME_LIMIT + 4 {
                return Err(invalid("Display receive bound"));
            }
            if buffer.len() >= 4
                && buffer.len() >= 4 + u32::from_be_bytes(buffer[..4].try_into().unwrap()) as usize
            {
                return poll_frame(stream, buffer);
            }
            Ok(None)
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

pub struct DisplayWatchdog {
    stream: UnixStream,
    child: Option<Child>,
    directory: PathBuf,
    buffer: Vec<u8>,
    pub initial: Value,
    pub started: Instant,
}

impl DisplayWatchdog {
    pub fn start(
        executable: &Path,
        display: &str,
        config: &Path,
        snapshot: &Snapshot,
        choices: &[Choice],
    ) -> io::Result<Self> {
        plan(snapshot, choices)?;
        let directory = std::env::temp_dir().join(format!(
            "hexface-display-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let socket = directory.join("guardian.sock");
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let mut child = Command::new(executable)
            .arg("--display-transaction")
            .arg("--transaction-socket")
            .arg(&socket)
            .arg("--display")
            .arg(display)
            .arg("--config")
            .arg(config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + START_TIMEOUT;
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(v) => break v,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if child.try_wait()?.is_some() || Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_dir_all(&directory);
                        return Err(invalid("Display guardian did not start"));
                    }
                    std::thread::sleep(POLL);
                }
                Err(e) => return Err(e),
            }
        };
        stream.set_read_timeout(Some(START_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        send(
            &mut stream,
            &json!({"expected":snapshot.fingerprint(),"choices":choices.iter().map(Choice::value).collect::<Vec<_>>()}),
        )?;
        let initial = receive(&mut stream)?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            child: Some(child),
            directory,
            buffer: Vec::new(),
            initial,
            started: Instant::now(),
        })
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn keep(&mut self) -> io::Result<()> {
        send(&mut self.stream, &json!({"keep":true}))
    }

    pub fn revert(&mut self) -> io::Result<()> {
        send(&mut self.stream, &json!({"keep":false}))
    }

    pub fn poll(&mut self) -> io::Result<Option<Value>> {
        poll_frame(&mut self.stream, &mut self.buffer)
    }
}

impl Drop for DisplayWatchdog {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        if let Some(mut child) = self.child.take() {
            let directory = self.directory.clone();
            let _ = std::thread::spawn(move || {
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(directory);
            });
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DisplayState {
    pub snapshot: Option<Snapshot>,
    pub phase: String,
    pub message: String,
    pub remaining: u64,
    pub profiles: Option<DisplayProfiles>,
}

enum EditorCommand {
    Apply(Snapshot, Vec<Choice>),
    Keep,
    Revert,
    SaveProfile(String),
    DeleteProfile(String),
    ApplyProfile(Snapshot, String),
    ConfigureProfiles(bool, NewDisplay, bool),
}

pub struct DisplayController {
    state: Arc<Mutex<DisplayState>>,
    sender: mpsc::SyncSender<EditorCommand>,
    stop: Arc<AtomicBool>,
}

impl DisplayController {
    pub fn connect(executable: PathBuf, display: String, config: PathBuf) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(DisplayState {
            phase: "loading".into(),
            message: "Reading RandR capabilities…".into(),
            ..Default::default()
        }));
        let shared = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (sender, receiver) = mpsc::sync_channel(4);
        std::thread::Builder::new()
            .name("hexface-display-editor".into())
            .spawn(move || {
                editor_worker(executable, display, config, shared, stopping, receiver)
            })?;
        Ok(Self {
            state,
            sender,
            stop,
        })
    }

    pub fn validation_error(&self, message: String) {
        let mut state = self.state.lock().unwrap();
        if !matches!(state.phase.as_str(), "pending" | "applying") {
            state.phase = "error".into();
            state.message = message;
        }
    }

    pub fn state(&self) -> DisplayState {
        self.state.lock().unwrap().clone()
    }

    pub fn apply(&self, snapshot: Snapshot, choices: Vec<Choice>) -> io::Result<()> {
        plan(&snapshot, &choices)?;
        let mut state = self.state.lock().unwrap();
        if matches!(state.phase.as_str(), "pending" | "applying") {
            return Err(invalid("A display change is already pending"));
        }
        self.sender
            .try_send(EditorCommand::Apply(snapshot, choices))
            .map_err(io::Error::other)?;
        state.phase = "applying".into();
        Ok(())
    }

    pub fn save_profile(&self, name: String) -> io::Result<()> {
        self.sender
            .try_send(EditorCommand::SaveProfile(name))
            .map_err(io::Error::other)
    }

    pub fn delete_profile(&self, name: String) -> io::Result<()> {
        self.sender
            .try_send(EditorCommand::DeleteProfile(name))
            .map_err(io::Error::other)
    }

    pub fn apply_profile(&self, snapshot: Snapshot, name: String) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if matches!(state.phase.as_str(), "pending" | "applying") {
            return Err(invalid("A display change is already pending"));
        }
        self.sender
            .try_send(EditorCommand::ApplyProfile(snapshot, name))
            .map_err(io::Error::other)?;
        state.phase = "applying".into();
        Ok(())
    }

    pub fn configure_profiles(
        &self,
        automatic: bool,
        new_display: NewDisplay,
        lid: bool,
    ) -> io::Result<()> {
        self.sender
            .try_send(EditorCommand::ConfigureProfiles(
                automatic,
                new_display,
                lid,
            ))
            .map_err(io::Error::other)
    }

    pub fn keep(&self) -> io::Result<()> {
        self.sender
            .try_send(EditorCommand::Keep)
            .map_err(io::Error::other)
    }

    pub fn revert(&self) -> io::Result<()> {
        self.sender
            .try_send(EditorCommand::Revert)
            .map_err(io::Error::other)
    }
}

impl Drop for DisplayController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn editor_worker(
    executable: PathBuf,
    display: String,
    config: PathBuf,
    shared: Arc<Mutex<DisplayState>>,
    stopping: Arc<AtomicBool>,
    receiver: mpsc::Receiver<EditorCommand>,
) {
    let mut pending: Option<DisplayWatchdog> = None;
    let mut refreshed = Instant::now() - Duration::from_secs(1);
    while !stopping.load(Ordering::Relaxed) {
        if refreshed.elapsed() >= Duration::from_secs(1) {
            refreshed = Instant::now();
            match DisplayProfiles::load(&config) {
                Ok(profiles) => shared.lock().unwrap().profiles = Some(profiles),
                Err(e) => shared.lock().unwrap().message = format!("Display profiles: {e}"),
            }
            match Randr::connect(&display).and_then(|mut r| r.snapshot()) {
                Ok(snapshot) => {
                    let mut state = shared.lock().unwrap();
                    state.snapshot = Some(snapshot);
                    if state.phase == "loading" {
                        state.phase = "ready".into();
                        state.message = "Select supported modes and placement. Negative coordinates preserve relative placement and shift into the root.".into();
                    }
                }
                Err(e) => shared.lock().unwrap().message = e.to_string(),
            }
        }
        let command = match receiver.recv_timeout(POLL) {
            Ok(EditorCommand::ApplyProfile(snapshot, name)) if pending.is_none() => {
                match DisplayProfiles::load(&config).and_then(|catalog| {
                    catalog
                        .profiles
                        .iter()
                        .find(|p| p.name == name)
                        .ok_or_else(|| invalid("Saved profile was removed"))?
                        .resolve(&snapshot)
                }) {
                    Ok(choices) => Ok(EditorCommand::Apply(snapshot, choices)),
                    Err(e) => {
                        let mut state = shared.lock().unwrap();
                        state.phase = "error".into();
                        state.message = e.to_string();
                        continue;
                    }
                }
            }
            other => other,
        };
        match command {
            Ok(EditorCommand::Apply(snapshot, choices)) if pending.is_none() => {
                shared.lock().unwrap().phase = "applying".into();
                match DisplayWatchdog::start(&executable, &display, &config, &snapshot, &choices) {
                    Ok(w) => {
                        let phase = w.initial["phase"].as_str().unwrap_or("error").to_owned();
                        let actual = Randr::connect(&display).and_then(|mut r| r.snapshot()).ok();
                        let mut state = shared.lock().unwrap();
                        state.snapshot = actual;
                        state.phase = phase.clone();
                        state.message = w.initial["message"]
                            .as_str()
                            .unwrap_or("Display transaction failed")
                            .into();
                        if phase == "pending" {
                            state.remaining = CONFIRM_SECONDS;
                            pending = Some(w);
                        }
                    }
                    Err(e) => {
                        let mut state = shared.lock().unwrap();
                        state.phase = "error".into();
                        state.message = e.to_string();
                    }
                }
            }
            Ok(
                command @ (EditorCommand::SaveProfile(_)
                | EditorCommand::DeleteProfile(_)
                | EditorCommand::ConfigureProfiles(..)),
            ) => {
                let result = if pending.is_some() || journal_path(&config).exists() {
                    Err(invalid(
                        "Confirm or revert the pending display change before editing profiles",
                    ))
                } else {
                    match command {
                        EditorCommand::SaveProfile(name) => Randr::connect(&display)
                            .and_then(|mut r| r.snapshot())
                            .and_then(|snapshot| DisplayProfile::capture(&name, &snapshot))
                            .and_then(|profile| {
                                DisplayProfiles::edit(&config, |catalog| {
                                    catalog.profiles.retain(|p| p.name != name);
                                    catalog.profiles.push(profile);
                                    Ok(())
                                })
                            }),
                        EditorCommand::DeleteProfile(name) => {
                            DisplayProfiles::edit(&config, |catalog| {
                                catalog.profiles.retain(|p| p.name != name);
                                Ok(())
                            })
                        }
                        EditorCommand::ConfigureProfiles(automatic, new_display, lid) => {
                            DisplayProfiles::edit(&config, |catalog| {
                                catalog.automatic = automatic;
                                catalog.new_display = new_display;
                                catalog.lid = lid;
                                Ok(())
                            })
                        }
                        _ => unreachable!(),
                    }
                };
                let mut state = shared.lock().unwrap();
                state.message = match result {
                    Ok(()) => "Display preferences saved".into(),
                    Err(e) => e.to_string(),
                };
                state.profiles = DisplayProfiles::load(&config).ok();
            }
            Ok(EditorCommand::Keep) => {
                if let Some(w) = &mut pending {
                    if let Err(e) = w.keep() {
                        shared.lock().unwrap().message = e.to_string();
                    }
                }
            }
            Ok(EditorCommand::Revert) => {
                if let Some(w) = &mut pending {
                    let _ = w.revert();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            _ => (),
        }
        if let Some(w) = &mut pending {
            shared.lock().unwrap().remaining =
                CONFIRM_SECONDS.saturating_sub(w.started.elapsed().as_secs());
            match w.poll() {
                Ok(Some(result)) => {
                    let mut state = shared.lock().unwrap();
                    state.phase = result["phase"].as_str().unwrap_or("error").into();
                    state.message = result["message"]
                        .as_str()
                        .unwrap_or("Display transaction ended")
                        .into();
                    state.remaining = 0;
                    pending = None;
                    refreshed = Instant::now() - Duration::from_secs(1);
                }
                Ok(None) => (),
                Err(e) => {
                    let mut state = shared.lock().unwrap();
                    state.phase = "error".into();
                    state.message = format!(
                        "Guardian connection ended: {e}. Recovery record is retained if restoration failed."
                    );
                    pending = None;
                }
            }
        }
    }
}

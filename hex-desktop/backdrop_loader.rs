//! Module: hexface.hex_desktop.backdrop_loader
//! Purpose: Bound image decoding, observe file revisions and retire obsolete async jobs.
//! Created: 2026-12-09
//! Architecture: One joined worker, one newest pending request and one completion slot.
//! Filesystem observation is independent of decoding. Codec calls are cooperatively cancelled
//! before/after their bounded operation; the installed SDK has no mid-codec cancellation API.
use super::{Result, backdrop};
use crate::image::ImagePixels;
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub const MAX_BYTES: usize = crate::png::MAX_PNG_BYTES;
pub const MAX_DECODED_BYTES: usize =
    super::assets::MAX_RASTER_EDGE as usize * super::assets::MAX_RASTER_EDGE as usize * 4;
const MAX_CACHE: usize = 128 * 1024 * 1024;
const MAX_ACTIVE: usize = 256 * 1024 * 1024;
const OBSERVE: Duration = Duration::from_millis(100);
pub const CODECS: &[&str] = &[
    "PNG",
    "JPEG",
    "GIF (first frame)",
    "XPM",
    "SVG",
    "GdkPixdata",
];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
fn file_stamp(m: &std::fs::Metadata) -> Stamp {
    Stamp {
        device: m.dev(),
        inode: m.ino(),
        bytes: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Revision {
    File(Stamp),
    Unavailable(String),
}
impl Revision {
    pub fn observe(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => Self::File(file_stamp(&m)),
            Ok(_) => Self::Unavailable("Wallpaper is not a regular file".into()),
            Err(e) => Self::Unavailable(e.to_string()),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Missing,
    Unsupported,
    Malformed,
    Bounds,
    Changed,
    Io,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}
#[derive(Clone, Debug)]
pub enum LoadError {
    Cancelled,
    Failed(Failure),
}
impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Wallpaper loading cancelled"),
            Self::Failed(error) => error.fmt(f),
        }
    }
}
pub type Loaded = std::result::Result<Arc<ImagePixels>, LoadError>;
fn fail(kind: FailureKind, message: impl ToString) -> LoadError {
    LoadError::Failed(Failure {
        kind,
        message: message.to_string(),
    })
}
#[derive(Clone)]
pub struct Cancellation {
    epoch: Arc<AtomicU64>,
    generation: u64,
    stopped: Arc<AtomicBool>,
    probe: Option<Arc<AtomicBool>>,
}
impl Cancellation {
    pub fn check(&self) -> std::result::Result<(), LoadError> {
        if self.stopped.load(Ordering::SeqCst)
            || self.probe.as_ref().map_or_else(
                || self.epoch.load(Ordering::SeqCst) != self.generation,
                |p| p.load(Ordering::SeqCst),
            )
        {
            Err(LoadError::Cancelled)
        } else {
            Ok(())
        }
    }
}
fn check_file(file: &File, expected: &Stamp) -> std::result::Result<(), LoadError> {
    let metadata = file.metadata().map_err(|e| fail(FailureKind::Io, e))?;
    if !metadata.is_file() || &file_stamp(&metadata) != expected {
        return Err(fail(
            FailureKind::Changed,
            "Wallpaper revision changed while reading",
        ));
    }
    Ok(())
}
pub fn decode(path: &Path, revision: &Revision, cancel: &Cancellation) -> Loaded {
    decode_at_edge(path, revision, cancel, None)
}
fn decode_at_edge(
    path: &Path,
    revision: &Revision,
    cancel: &Cancellation,
    edge: Option<u32>,
) -> Loaded {
    cancel.check()?;
    let Revision::File(expected) = revision else {
        return Err(fail(
            FailureKind::Missing,
            format!("Wallpaper unavailable: {}", path.display()),
        ));
    };
    if expected.bytes > MAX_BYTES as u64 {
        return Err(fail(
            FailureKind::Bounds,
            "Wallpaper exceeds the installed 16 MiB read limit",
        ));
    }
    // Nonblocking open also prevents a replaced symlink/FIFO from wedging shutdown. A handle
    // and path revision check bracket the read, including ctime to detect restored mtimes.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(path)
        .map_err(|e| fail(FailureKind::Io, e))?;
    check_file(&file, expected)?;
    let mut bytes = Vec::with_capacity(expected.bytes as usize);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        cancel.check()?;
        let count = file
            .read(&mut chunk)
            .map_err(|e| fail(FailureKind::Io, e))?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_BYTES {
            return Err(fail(
                FailureKind::Bounds,
                "Wallpaper grew beyond the read limit",
            ));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    check_file(&file, expected)?;
    cancel.check()?;
    let supported = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xff, 0xd8])
        || bytes.starts_with(b"GIF8")
        || bytes.starts_with(b"GdkP")
        || crate::xpm::is_xpm(&bytes)
        || crate::svg::is_svg(&bytes);
    if !supported {
        return Err(fail(
            FailureKind::Unsupported,
            "No installed decoder for this image signature; supported: PNG, JPEG, GIF first frame, XPM, SVG, GdkPixdata",
        ));
    }
    if crate::svg::is_svg(&bytes) {
        let doc =
            crate::svg::SvgDocument::parse(&bytes).map_err(|e| fail(FailureKind::Malformed, e))?;
        let (w, h) = doc.intrinsic_size();
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err(fail(
                FailureKind::Bounds,
                "Invalid SVG intrinsic dimensions",
            ));
        }
        let dims = backdrop::dimensions(w.round().max(1.0) as u32, h.round().max(1.0) as u32)
            .map_err(|e| fail(FailureKind::Bounds, e))?;
        if dims.pixel_count() > MAX_DECODED_BYTES as u64 / 4 {
            return Err(fail(
                FailureKind::Bounds,
                "SVG raster exceeds the installed decoded-image budget",
            ));
        }
    }
    let orientation = backdrop::orientation(&bytes).map_err(|e| fail(FailureKind::Malformed, e))?;
    let pixels = super::assets::decode(
        &bytes,
        crate::png::PngDecodeOptions {
            max_bytes: MAX_BYTES,
            max_decoded_bytes: MAX_DECODED_BYTES,
            ..Default::default()
        },
        edge,
    )
    .map_err(|e| fail(FailureKind::Malformed, e))?;
    cancel.check()?;
    backdrop::dimensions(pixels.dimensions().width(), pixels.dimensions().height())
        .map_err(|e| fail(FailureKind::Bounds, e))?;
    let pixels = if orientation == 1 {
        pixels
    } else {
        Arc::new(
            backdrop::oriented(&pixels, orientation)
                .map_err(|e| fail(FailureKind::Malformed, e))?,
        )
    };
    cancel.check()?;
    check_file(&file, expected)?;
    if Revision::observe(path) != *revision {
        return Err(fail(
            FailureKind::Changed,
            "Wallpaper path replaced during decode",
        ));
    }
    Ok(pixels)
}
pub type Decoder = dyn Fn(&Path, &Revision, &Cancellation) -> Loaded + Send + Sync;
#[derive(Clone)]
pub struct ImageResult {
    pub path: PathBuf,
    pub revision: Revision,
    pub result: std::result::Result<Arc<ImagePixels>, Failure>,
}
pub struct Completion {
    pub generation: u64,
    pub images: Vec<ImageResult>,
}
struct Desired {
    edge: Option<u32>,
    paths: Vec<PathBuf>,
    revisions: Vec<Revision>,
    pending: bool,
}
struct Probe {
    paths: Vec<PathBuf>,
    expected: Vec<Option<Revision>>,
    cancel: Arc<AtomicBool>,
    reply: mpsc::SyncSender<std::result::Result<(), LoadError>>,
}
#[derive(Default)]
struct State {
    desired: Option<Desired>,
    completion: Option<Completion>,
    probe: Option<Probe>,
}
#[derive(Default)]
struct Counts {
    requested: AtomicU64,
    completed: AtomicU64,
    cancelled: AtomicU64,
    invalidated: AtomicU64,
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    epoch: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    counts: Counts,
}
pub struct ProbeTicket {
    pub result: mpsc::Receiver<std::result::Result<(), LoadError>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for ProbeTicket {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}
/// A worker-safe publication receipt. The commit lock fences revision invalidation.
#[derive(Clone)]
pub(super) struct PublicationReceipt {
    shared: Arc<Shared>,
    generation: u64,
}
impl PublicationReceipt {
    pub fn check(&self) -> std::io::Result<()> {
        if self.shared.stopped.load(Ordering::SeqCst)
            || self.shared.epoch.load(Ordering::SeqCst) != self.generation
        {
            Err(std::io::Error::other(
                "Wallpaper publication receipt retired",
            ))
        } else {
            Ok(())
        }
    }
    pub fn commit<T>(&self, operation: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
        let _state = self
            .shared
            .state
            .lock()
            .map_err(|_| std::io::Error::other("Wallpaper worker poisoned"))?;
        self.check()?;
        operation()
    }
}
pub struct Worker {
    shared: Arc<Shared>,
    thread: std::cell::RefCell<Option<JoinHandle<()>>>,
}
impl Worker {
    pub fn new() -> Self {
        Self::with_decoder(Arc::new(decode))
    }
    /// An injectable codec boundary also supports deterministic cancellation/protocol fixtures.
    pub fn with_decoder(decoder: Arc<Decoder>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            epoch: Arc::new(AtomicU64::new(0)),
            stopped: Arc::new(AtomicBool::new(false)),
            counts: Counts::default(),
        });
        let actor = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-images".into())
            .spawn(move || run(actor, decoder))
            .expect("desktop image worker");
        Self {
            shared,
            thread: std::cell::RefCell::new(Some(thread)),
        }
    }
    pub(super) fn receipt(&self, generation: u64) -> PublicationReceipt {
        PublicationReceipt {
            shared: self.shared.clone(),
            generation,
        }
    }
    pub fn submit(&self, paths: Vec<PathBuf>) -> Result<u64> {
        self.submit_at_edge(paths, None)
    }
    pub fn submit_at_edge(&self, mut paths: Vec<PathBuf>, edge: Option<u32>) -> Result<u64> {
        if edge.is_some_and(|e| e == 0 || e > super::assets::MAX_RASTER_EDGE) {
            return Err("Wallpaper raster outside budget".into());
        }
        paths.sort();
        paths.dedup();
        if paths.len() > 64 || paths.iter().any(|p| !p.is_absolute()) {
            return Err("Invalid wallpaper request paths".into());
        }
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| "Wallpaper worker poisoned")?;
        if self.shared.stopped.load(Ordering::SeqCst) {
            return Err("Wallpaper worker stopped".into());
        }
        let generation = self.shared.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        state.desired = Some(Desired {
            edge,
            paths,
            revisions: vec![],
            pending: true,
        });
        state.completion = None;
        self.shared.counts.requested.fetch_add(1, Ordering::SeqCst);
        self.shared.wake.notify_one();
        Ok(generation)
    }
    pub fn probe(&self, paths: Vec<PathBuf>) -> Result<ProbeTicket> {
        let expected = paths.iter().map(|_| None).collect();
        self.probe_revisions(paths, expected)
    }
    pub fn probe_revisions(
        &self,
        paths: Vec<PathBuf>,
        expected: Vec<Option<Revision>>,
    ) -> Result<ProbeTicket> {
        if paths.len() != expected.len() {
            return Err("Invalid wallpaper revision guards".into());
        }
        if paths.len() > 64 || paths.iter().any(|p| !p.is_absolute()) {
            return Err("Invalid wallpaper validation paths".into());
        }
        let (reply, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| "Wallpaper worker poisoned")?;
        if state.probe.is_some() || self.shared.stopped.load(Ordering::SeqCst) {
            return Err("Wallpaper validation worker is busy or stopped".into());
        }
        state.probe = Some(Probe {
            paths,
            expected,
            cancel: cancel.clone(),
            reply,
        });
        self.shared.wake.notify_one();
        Ok(ProbeTicket { result, cancel })
    }
    pub fn poll(&self) -> Option<Completion> {
        let mut state = self.shared.state.lock().ok()?;
        state
            .completion
            .take()
            .filter(|c| c.generation == self.shared.epoch.load(Ordering::SeqCst))
    }
    pub fn current(&self, generation: u64) -> bool {
        !self.shared.stopped.load(Ordering::SeqCst)
            && self.shared.epoch.load(Ordering::SeqCst) == generation
    }
    pub fn publish_if_current<T>(
        &self,
        generation: u64,
        publish: impl FnOnce() -> Result<T>,
    ) -> Result<Option<T>> {
        let _state = self
            .shared
            .state
            .lock()
            .map_err(|_| "Wallpaper worker poisoned")?;
        if self.current(generation) {
            publish().map(Some)
        } else {
            Ok(None)
        }
    }
    pub fn status(&self) -> [u64; 5] {
        let c = &self.shared.counts;
        [
            self.shared.epoch.load(Ordering::SeqCst),
            c.requested.load(Ordering::SeqCst),
            c.completed.load(Ordering::SeqCst),
            c.cancelled.load(Ordering::SeqCst),
            c.invalidated.load(Ordering::SeqCst),
        ]
    }
    pub fn cancel(&self) {
        if let Ok(mut s) = self.shared.state.lock() {
            self.shared.epoch.fetch_add(1, Ordering::SeqCst);
            s.desired = None;
            s.completion = None;
            if let Some(p) = s.probe.take() {
                p.cancel.store(true, Ordering::SeqCst);
            }
            self.shared.wake.notify_one();
        }
    }
    pub fn shutdown(&self) -> Result<()> {
        if self.shared.stopped.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.cancel();
        if let Some(thread) = self.thread.borrow_mut().take() {
            thread.join().map_err(|_| "Wallpaper worker panicked")?;
        }
        Ok(())
    }
}
impl Default for Worker {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
struct Cache {
    edge: Option<u32>,
    entries: VecDeque<ImageResult>,
    bytes: usize,
}
impl Cache {
    fn get(
        &mut self,
        path: &Path,
        revision: &Revision,
        cancel: &Cancellation,
        decoder: &Decoder,
        edge: Option<u32>,
    ) -> Loaded {
        cancel.check()?;
        if self.edge != edge {
            self.entries.clear();
            self.bytes = 0;
            self.edge = edge;
        }
        if let Some(i) = self
            .entries
            .iter()
            .position(|e| e.path == path && &e.revision == revision)
        {
            let item = self.entries.remove(i).unwrap();
            let result = item.result.clone().map_err(LoadError::Failed);
            self.entries.push_back(item);
            return result;
        }
        let result = if edge.is_some() {
            decode_at_edge(path, revision, cancel, edge)
        } else {
            decoder(path, revision, cancel)
        };
        cancel.check()?;
        let stored = match &result {
            Ok(p) => Ok(p.clone()),
            Err(LoadError::Failed(f)) => Err(f.clone()),
            Err(LoadError::Cancelled) => return result,
        };
        let cost = stored
            .as_ref()
            .map_or(0, |p| p.surface().pixels().len() * 4);
        if cost > MAX_DECODED_BYTES {
            return Err(fail(
                FailureKind::Bounds,
                "Decoded wallpaper exceeds its cache admission budget",
            ));
        }
        // Retire all prior revisions of this path, including negative cache entries.
        self.entries.retain(|e| e.path != path);
        self.bytes = self
            .entries
            .iter()
            .map(|e| {
                e.result
                    .as_ref()
                    .map_or(0, |p| p.surface().pixels().len() * 4)
            })
            .sum();
        while self.entries.len() >= 128 || self.bytes + cost > MAX_CACHE {
            if let Some(e) = self.entries.pop_front() {
                self.bytes -= e
                    .result
                    .as_ref()
                    .map_or(0, |p| p.surface().pixels().len() * 4);
            }
        }
        self.entries.push_back(ImageResult {
            path: path.into(),
            revision: revision.clone(),
            result: stored,
        });
        self.bytes += cost;
        result
    }
}
fn invalidate(shared: &Shared, state: &mut State, revisions: Vec<Revision>) {
    shared.epoch.fetch_add(1, Ordering::SeqCst);
    shared.counts.invalidated.fetch_add(1, Ordering::SeqCst);
    state.completion = None;
    if let Some(d) = &mut state.desired {
        d.revisions = revisions;
        d.pending = true;
    }
}
fn run(shared: Arc<Shared>, decoder: Arc<Decoder>) {
    let mut cache = Cache {
        edge: None,
        entries: VecDeque::new(),
        bytes: 0,
    };
    let mut last_observation = Instant::now() - OBSERVE;
    loop {
        if shared.stopped.load(Ordering::SeqCst) {
            break;
        }
        let mut state = shared.state.lock().unwrap();
        if let Some(probe) = state.probe.take() {
            drop(state);
            let cancel = Cancellation {
                epoch: shared.epoch.clone(),
                generation: 0,
                stopped: shared.stopped.clone(),
                probe: Some(probe.cancel.clone()),
            };
            let mut result = Ok(());
            for (path, expected) in probe.paths.iter().zip(&probe.expected) {
                let rev = Revision::observe(path);
                if expected.as_ref().is_some_and(|expected| expected != &rev) {
                    result = Err(fail(
                        FailureKind::Changed,
                        "Wallpaper candidate revision changed",
                    ));
                    break;
                }
                match cache.get(path, &rev, &cancel, decoder.as_ref(), None) {
                    Ok(_) => (),
                    Err(LoadError::Failed(f)) => {
                        result = Err(LoadError::Failed(f));
                        break;
                    }
                    Err(LoadError::Cancelled) => {
                        result = Err(LoadError::Cancelled);
                        break;
                    }
                }
            }
            if result.is_ok() {
                for (path, expected) in probe.paths.iter().zip(&probe.expected) {
                    if expected
                        .as_ref()
                        .is_some_and(|expected| expected != &Revision::observe(path))
                    {
                        result = Err(fail(
                            FailureKind::Changed,
                            "Wallpaper candidate changed during validation",
                        ));
                        break;
                    }
                }
            }
            let _ = probe.reply.try_send(result);
            continue;
        }
        let pending = state.desired.as_ref().is_some_and(|d| d.pending);
        if pending {
            let generation = shared.epoch.load(Ordering::SeqCst);
            let paths = state.desired.as_ref().unwrap().paths.clone();
            let edge = state.desired.as_ref().unwrap().edge;
            state.desired.as_mut().unwrap().pending = false;
            drop(state);
            let revisions = paths
                .iter()
                .map(|p| Revision::observe(p))
                .collect::<Vec<_>>();
            let cancel = Cancellation {
                epoch: shared.epoch.clone(),
                generation,
                stopped: shared.stopped.clone(),
                probe: None,
            };
            let mut images = vec![];
            let mut bytes = 0usize;
            let mut cancelled = false;
            for (path, revision) in paths.iter().zip(&revisions) {
                let result = match cache.get(path, revision, &cancel, decoder.as_ref(), edge) {
                    Ok(p) => {
                        bytes += p.surface().pixels().len() * 4;
                        if bytes > MAX_ACTIVE {
                            Err(Failure {
                                kind: FailureKind::Bounds,
                                message: "Active wallpaper images exceed their decoded-byte budget"
                                    .into(),
                            })
                        } else {
                            Ok(p)
                        }
                    }
                    Err(LoadError::Failed(f)) => Err(f),
                    Err(LoadError::Cancelled) => {
                        cancelled = true;
                        break;
                    }
                };
                images.push(ImageResult {
                    path: path.clone(),
                    revision: revision.clone(),
                    result,
                });
            }
            let after = paths
                .iter()
                .map(|p| Revision::observe(p))
                .collect::<Vec<_>>();
            let mut state = shared.state.lock().unwrap();
            if cancelled || cancel.check().is_err() {
                shared.counts.cancelled.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            if after != revisions {
                invalidate(&shared, &mut state, after);
                shared.counts.cancelled.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            if let Some(d) = &mut state.desired {
                d.revisions = revisions;
            }
            state.completion = Some(Completion { generation, images });
            shared.counts.completed.fetch_add(1, Ordering::SeqCst);
            last_observation = Instant::now();
            continue;
        }
        if last_observation.elapsed() >= OBSERVE {
            let receipt = shared.epoch.load(Ordering::SeqCst);
            let paths = state.desired.as_ref().map(|d| d.paths.clone());
            drop(state);
            let revisions = paths.map(|paths| {
                paths
                    .iter()
                    .map(|p| Revision::observe(p))
                    .collect::<Vec<_>>()
            });
            state = shared.state.lock().unwrap();
            if shared.epoch.load(Ordering::SeqCst) == receipt {
                if let (Some(d), Some(revisions)) = (&state.desired, revisions) {
                    if d.revisions != revisions {
                        invalidate(&shared, &mut state, revisions);
                    }
                }
            }
            last_observation = Instant::now();
            continue;
        }
        drop(
            shared
                .wake
                .wait_timeout(state, OBSERVE.saturating_sub(last_observation.elapsed()))
                .unwrap(),
        );
    }
}

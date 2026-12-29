//! Module: hexface.capture.stream
//! Purpose: Publish one monitor as a live PipeWire video source.
//! Created: 2026-12-22
//! Architecture: A private boundary loads the system's libpipewire at run time; its thread runs
//! the callbacks below, and one capture thread fills shared-memory buffers. Every libpipewire
//! call holds the loop lock, which is always taken before the shared state. Frames are sent
//! when the screen changes, so an idle desktop costs nothing. Layouts and names below follow
//! PipeWire 0.3's stable ABI: https://docs.pipewire.org/group__pw__stream.html
#![allow(unsafe_code)]

use super::{BYTES_PER_PIXEL, Layout, Order, Outcome, Result, Screen, shared_memory};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs::File,
    os::fd::AsRawFd,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const LIBRARY: &CStr = c"libpipewire-0.3.so.0";
const RTLD_NOW: c_int = 2;
const ANY: u32 = u32::MAX;
const OUTPUT: c_int = 1;
const DRIVER: c_int = 1 << 3;
const ALLOCATE_BUFFERS: c_int = 1 << 8;
const EVENTS_VERSION: u32 = 2;
const STATE_ERROR: c_int = -1;
const STATE_STREAMING: c_int = 3;
const MEMORY_FD: u32 = 2;
const DATA_FLAGS: u32 = 1 | 2 | 8; // readable, writable, mappable
const META_HEADER: u32 = 1;

const POD_ID: u32 = 3;
const POD_INT: u32 = 4;
const POD_RECTANGLE: u32 = 10;
const POD_FRACTION: u32 = 11;
const POD_OBJECT: u32 = 15;
const POD_CHOICE: u32 = 19;
const POD_ALIGNMENT: usize = 8;
const CHOICE_RANGE: u32 = 1;
const CHOICE_FLAGS: u32 = 4;
const OBJECT_FORMAT: u32 = 0x40003;
const OBJECT_BUFFERS: u32 = 0x40004;
const OBJECT_META: u32 = 0x40005;
const PARAM_ENUM_FORMAT: u32 = 3;
const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;
const MEDIA_TYPE: u32 = 1;
const MEDIA_SUBTYPE: u32 = 2;
const MEDIA_VIDEO: u32 = 2;
const MEDIA_RAW: u32 = 1;
const VIDEO_FORMAT: u32 = 0x20001;
const VIDEO_SIZE: u32 = 0x20003;
const VIDEO_RATE: u32 = 0x20004;
const VIDEO_MAX_RATE: u32 = 0x20005;
const VIDEO_RGBX: u32 = 7;
const VIDEO_BGRX: u32 = 8;

const BUFFERS: [u32; 3] = [4, 2, 8]; // preferred, least, most
const START: Duration = Duration::from_secs(5);
/// How long one wait for a changed screen lasts before the thread checks for a stop.
const CHANGE: Duration = Duration::from_millis(100);
const IDLE: Duration = Duration::from_millis(10);
const BUSY: Duration = Duration::from_millis(1);

#[repr(C)]
struct Chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct Data {
    kind: u32,
    flags: u32,
    fd: i64,
    map_offset: u32,
    max_size: u32,
    data: *mut c_void,
    chunk: *mut Chunk,
}

#[repr(C)]
struct Meta {
    kind: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct MetaHeader {
    flags: u32,
    offset: u32,
    time: i64,
    decode_offset: i64,
    sequence: u64,
}

#[repr(C)]
struct SpaBuffer {
    metas: u32,
    datas: u32,
    meta: *mut Meta,
    data: *mut Data,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user: *mut c_void,
    size: u64,
    requested: u64,
    time: u64,
}

type Unused = Option<unsafe extern "C" fn()>;

#[repr(C)]
struct Events {
    version: u32,
    destroy: Unused,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Unused,
    io_changed: Unused,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Unused,
    drained: Unused,
    command: Unused,
    trigger_done: Unused,
}

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// Declares the library's functions once and resolves them all or not at all.
macro_rules! library {
    ($($name:ident: $signature:ty,)*) => {
        #[allow(non_snake_case)]
        struct Library { $($name: $signature,)* }

        impl Library {
            fn open() -> Result<Self> {
                // SAFETY: the names are constant C strings, and each symbol is given the
                // signature the library's public header declares for it.
                unsafe {
                    let library = dlopen(LIBRARY.as_ptr(), RTLD_NOW);
                    if library.is_null() {
                        return Err("Screen sharing needs PipeWire (libpipewire-0.3)".into());
                    }
                    Ok(Self { $($name: {
                        let symbol = dlsym(
                            library,
                            concat!(stringify!($name), "\0").as_ptr().cast(),
                        );
                        if symbol.is_null() {
                            return Err(concat!("PipeWire lacks ", stringify!($name)).into());
                        }
                        std::mem::transmute::<*mut c_void, $signature>(symbol)
                    },)* })
                }
            }
        }
    };
}

library! {
    pw_init: unsafe extern "C" fn(*mut c_int, *mut c_void),
    pw_properties_new: unsafe extern "C" fn(*const c_char, ...) -> *mut c_void,
    pw_thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    pw_thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    pw_thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    pw_thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    pw_stream_new_simple: unsafe extern "C" fn(
        *mut c_void, *const c_char, *mut c_void, *const Events, *mut c_void,
    ) -> *mut c_void,
    pw_stream_connect: unsafe extern "C" fn(
        *mut c_void, c_int, u32, c_int, *const *const c_void, u32,
    ) -> c_int,
    pw_stream_update_params: unsafe extern "C" fn(*mut c_void, *const *const c_void, u32) -> c_int,
    pw_stream_get_node_id: unsafe extern "C" fn(*mut c_void) -> u32,
    pw_stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    pw_stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
    pw_stream_trigger_process: unsafe extern "C" fn(*mut c_void) -> c_int,
    pw_stream_destroy: unsafe extern "C" fn(*mut c_void),
}

fn library() -> Result<&'static Library> {
    static LOADED: OnceLock<Result<Library>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let library = Library::open()?;
            // SAFETY: null arguments are allowed, and this runs once before any other call.
            unsafe { (library.pw_init)(null_mut(), null_mut()) };
            Ok(library)
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// One serialized parameter object, kept 8-byte aligned as the library requires.
struct Pod(Vec<u64>);

impl Pod {
    fn object(kind: u32, id: u32, properties: &[(u32, Vec<u8>)]) -> Self {
        let mut body: Vec<u8> = [kind, id].into_iter().flat_map(u32::to_ne_bytes).collect();
        for (key, value) in properties {
            body.extend(key.to_ne_bytes());
            body.extend(0u32.to_ne_bytes());
            body.extend(value);
        }
        Self(
            Self::value(POD_OBJECT, &body)
                .chunks_exact(POD_ALIGNMENT)
                .map(|word| u64::from_ne_bytes(word.try_into().unwrap()))
                .collect(),
        )
    }

    fn value(kind: u32, body: &[u8]) -> Vec<u8> {
        let mut pod = Vec::with_capacity(body.len() + 2 * POD_ALIGNMENT);
        pod.extend((body.len() as u32).to_ne_bytes());
        pod.extend(kind.to_ne_bytes());
        pod.extend(body);
        pod.resize(pod.len().next_multiple_of(POD_ALIGNMENT), 0);
        pod
    }

    fn words(kind: u32, words: &[u32]) -> Vec<u8> {
        let body: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
        Self::value(kind, &body)
    }

    /// Alternatives of one plain type; the first one is the default.
    fn choice(choice: u32, kind: u32, size: u32, words: &[u32]) -> Vec<u8> {
        let mut all = vec![choice, 0, size, kind];
        all.extend(words);
        Self::words(POD_CHOICE, &all)
    }

    fn pointer(&self) -> *const c_void {
        self.0.as_ptr().cast()
    }
}

fn format(layout: Layout, rate: u32) -> Pod {
    let order = match layout.order {
        Order::Bgrx => VIDEO_BGRX,
        Order::Rgbx => VIDEO_RGBX,
    };
    let limits = [rate, 1, 1, 1, rate, 1];
    Pod::object(
        OBJECT_FORMAT,
        PARAM_ENUM_FORMAT,
        &[
            (MEDIA_TYPE, Pod::words(POD_ID, &[MEDIA_VIDEO])),
            (MEDIA_SUBTYPE, Pod::words(POD_ID, &[MEDIA_RAW])),
            (VIDEO_FORMAT, Pod::words(POD_ID, &[order])),
            (
                VIDEO_SIZE,
                Pod::words(POD_RECTANGLE, &[layout.width, layout.height]),
            ),
            // A zero rate means frames come when there is something new to show.
            (VIDEO_RATE, Pod::words(POD_FRACTION, &[0, 1])),
            (
                VIDEO_MAX_RATE,
                Pod::choice(CHOICE_RANGE, POD_FRACTION, 8, &limits),
            ),
        ],
    )
}

fn buffer_parameters(layout: Layout) -> [Pod; 2] {
    let header = size_of::<MetaHeader>() as u32;
    [
        Pod::object(
            OBJECT_BUFFERS,
            PARAM_BUFFERS,
            &[
                (1, Pod::choice(CHOICE_RANGE, POD_INT, 4, &BUFFERS)),
                (2, Pod::words(POD_INT, &[1])),
                (3, Pod::words(POD_INT, &[layout.bytes() as u32])),
                (4, Pod::words(POD_INT, &[layout.stride])),
                (6, Pod::choice(CHOICE_FLAGS, POD_INT, 4, &[1 << MEMORY_FD])),
            ],
        ),
        Pod::object(
            OBJECT_META,
            PARAM_META,
            &[
                (1, Pod::words(POD_ID, &[META_HEADER])),
                (2, Pod::words(POD_INT, &[header])),
            ],
        ),
    ]
}

struct Slot {
    buffer: *mut PwBuffer,
    memory: Arc<File>,
    layout: Layout,
}

struct State {
    stream: *mut c_void,
    layout: Layout,
    streaming: bool,
    slots: Vec<Slot>,
    /// Memory the library no longer uses, which the capture thread still has to release.
    retired: Vec<Arc<File>>,
    error: Option<String>,
}

struct Shared {
    library: &'static Library,
    state: Mutex<State>,
}

/// The callback's view of the state. The pointer was made from a Shared that outlives the stream.
fn shared<'a>(data: *mut c_void) -> &'a Shared {
    // SAFETY: Link keeps the allocation alive until the stream that reports here is destroyed.
    unsafe { &*data.cast::<Shared>() }
}

unsafe extern "C" fn state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    let mut shared = shared(data).state.lock().unwrap();
    shared.streaming = state == STATE_STREAMING;
    if state == STATE_ERROR {
        shared.error = Some(if error.is_null() {
            "PipeWire ended the screen stream".into()
        } else {
            // SAFETY: the library passes a valid C string for the duration of the call.
            let error = unsafe { CStr::from_ptr(error) };
            format!("PipeWire: {}", error.to_string_lossy())
        });
    }
}

unsafe extern "C" fn param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if id != PARAM_FORMAT || param.is_null() {
        return;
    }
    let shared = shared(data);
    let (stream, layout) = {
        let state = shared.state.lock().unwrap();
        (state.stream, state.layout)
    };
    if stream.is_null() {
        return;
    }
    let parameters = buffer_parameters(layout);
    let pointers = parameters.each_ref().map(Pod::pointer);
    // SAFETY: callbacks run with the loop locked; the objects outlive this copying call.
    unsafe {
        (shared.library.pw_stream_update_params)(stream, pointers.as_ptr(), pointers.len() as u32)
    };
}

unsafe extern "C" fn add_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    let mut state = shared(data).state.lock().unwrap();
    let memory = match shared_memory(state.layout.bytes()) {
        Ok(memory) => Arc::new(memory),
        Err(error) => {
            state.error = Some(format!("No memory for screen sharing: {error}"));
            return;
        }
    };
    // SAFETY: the library hands over a live buffer with the single plane that was requested;
    // with buffers allocated here, filling in the plane is this callback's documented job.
    unsafe {
        let plane = &mut *(*(*buffer).buffer).data;
        plane.kind = MEMORY_FD;
        plane.flags = DATA_FLAGS;
        plane.fd = memory.as_raw_fd().into();
        plane.map_offset = 0;
        plane.max_size = state.layout.bytes() as u32;
        plane.data = null_mut();
    }
    let layout = state.layout;
    state.slots.push(Slot {
        buffer,
        memory,
        layout,
    });
}

unsafe extern "C" fn remove_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    let mut state = shared(data).state.lock().unwrap();
    if let Some(index) = state.slots.iter().position(|slot| slot.buffer == buffer) {
        let slot = state.slots.swap_remove(index);
        state.retired.push(slot.memory);
    }
}

static EVENTS: Events = Events {
    version: EVENTS_VERSION,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(param_changed),
    add_buffer: Some(add_buffer),
    remove_buffer: Some(remove_buffer),
    process: None,
    drained: None,
    command: None,
    trigger_done: None,
};

/// Owns the library's thread and stream, and undoes both in order.
struct Link {
    library: &'static Library,
    thread: *mut c_void,
    shared: Box<Shared>,
}

impl Link {
    fn open(name: &str, layout: Layout, rate: u32) -> Result<Self> {
        let library = library()?;
        let name = CString::new(name).map_err(|e| e.to_string())?;
        // SAFETY: all strings outlive their calls and the property list ends with a null key.
        // The stream takes ownership of the properties, and is only used under the loop lock.
        unsafe {
            let thread = (library.pw_thread_loop_new)(c"hexface-screen".as_ptr(), null());
            if thread.is_null() {
                return Err("PipeWire could not start".into());
            }
            let link = Self {
                library,
                thread,
                shared: Box::new(Shared {
                    library,
                    state: Mutex::new(State {
                        stream: null_mut(),
                        layout,
                        streaming: false,
                        slots: Vec::new(),
                        retired: Vec::new(),
                        error: None,
                    }),
                }),
            };
            if (library.pw_thread_loop_start)(thread) < 0 {
                return Err("PipeWire could not start".into());
            }
            let locked = link.lock();
            let properties = (library.pw_properties_new)(
                c"media.class".as_ptr(),
                c"Video/Source".as_ptr(),
                c"node.name".as_ptr(),
                name.as_ptr(),
                null::<c_char>(),
            );
            let data: *const Shared = &*link.shared;
            let stream = (library.pw_stream_new_simple)(
                (library.pw_thread_loop_get_loop)(thread),
                name.as_ptr(),
                properties,
                &EVENTS,
                data.cast_mut().cast(),
            );
            if stream.is_null() {
                drop(locked);
                return Err("PipeWire is not running, so the screen cannot be shared".into());
            }
            link.shared.state.lock().unwrap().stream = stream;
            let offer = format(layout, rate);
            let connected = (library.pw_stream_connect)(
                stream,
                OUTPUT,
                ANY,
                DRIVER | ALLOCATE_BUFFERS,
                &offer.pointer(),
                1,
            );
            drop(locked);
            if connected < 0 {
                return Err("PipeWire refused the screen stream".into());
            }
            Ok(link)
        }
    }

    fn lock(&self) -> LoopLock<'_> {
        // SAFETY: the loop exists as long as this link; the guard unlocks exactly once.
        unsafe { (self.library.pw_thread_loop_lock)(self.thread) };
        LoopLock(self)
    }

    fn stream(&self) -> *mut c_void {
        self.shared.state.lock().unwrap().stream
    }

    fn node(&self) -> Result<u32> {
        let deadline = Instant::now() + START;
        while Instant::now() < deadline {
            {
                let _locked = self.lock();
                // SAFETY: the stream is live and the loop is locked.
                let node = unsafe { (self.library.pw_stream_get_node_id)(self.stream()) };
                if node != ANY {
                    return Ok(node);
                }
            }
            if let Some(error) = &self.shared.state.lock().unwrap().error {
                return Err(error.clone());
            }
            std::thread::sleep(IDLE);
        }
        Err("PipeWire did not accept the screen stream in time".into())
    }

    fn offer(&self, layout: Layout, rate: u32) {
        let _locked = self.lock();
        self.shared.state.lock().unwrap().layout = layout;
        let offer = format(layout, rate);
        // SAFETY: the stream is live, the loop is locked and the object is copied by the call.
        unsafe { (self.library.pw_stream_update_params)(self.stream(), &offer.pointer(), 1) };
    }

    /// A buffer nobody reads, with its memory. Buffers of an earlier layout stay unused until
    /// the library withdraws them.
    fn take(&self, layout: Layout) -> Option<(*mut PwBuffer, Arc<File>)> {
        let _locked = self.lock();
        // SAFETY: the stream is live and the loop is locked.
        let buffer = unsafe { (self.library.pw_stream_dequeue_buffer)(self.stream()) };
        self.memory(buffer, layout).map(|memory| (buffer, memory))
    }

    fn memory(&self, buffer: *mut PwBuffer, layout: Layout) -> Option<Arc<File>> {
        let state = self.shared.state.lock().unwrap();
        let slot = state
            .slots
            .iter()
            .find(|slot| slot.buffer == buffer && slot.layout == layout)?;
        Some(slot.memory.clone())
    }

    /// Hands a filled buffer to the readers, unless the library withdrew it meanwhile.
    fn give(&self, buffer: *mut PwBuffer, memory: &Arc<File>, layout: Layout, frame: Stamp) {
        let _locked = self.lock();
        if !self
            .memory(buffer, layout)
            .is_some_and(|current| Arc::ptr_eq(&current, memory))
        {
            return;
        }
        // SAFETY: the buffer is still registered, was dequeued by take, and the loop is locked
        // until it has been queued. The library allocates the metadata at the size it reports.
        unsafe {
            let contents = &*(*buffer).buffer;
            let chunk = &mut *(*contents.data).chunk;
            chunk.offset = 0;
            chunk.size = layout.bytes() as u32;
            chunk.stride = layout.stride as i32;
            chunk.flags = 0;
            for index in 0..contents.metas as usize {
                let meta = &*contents.meta.add(index);
                if meta.kind == META_HEADER && meta.size as usize >= size_of::<MetaHeader>() {
                    meta.data.cast::<MetaHeader>().write(MetaHeader {
                        flags: 0,
                        offset: 0,
                        time: frame.time,
                        decode_offset: 0,
                        sequence: frame.sequence,
                    });
                }
            }
            (self.library.pw_stream_queue_buffer)(self.stream(), buffer);
            (self.library.pw_stream_trigger_process)(self.stream());
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let locked = self.lock();
        let stream = std::mem::replace(&mut self.shared.state.lock().unwrap().stream, null_mut());
        // SAFETY: the stream goes first, under the lock; the stopped thread runs no callbacks,
        // so nothing refers to the shared state once the loop has been destroyed.
        unsafe {
            if !stream.is_null() {
                (self.library.pw_stream_destroy)(stream);
            }
            drop(locked);
            (self.library.pw_thread_loop_stop)(self.thread);
            (self.library.pw_thread_loop_destroy)(self.thread);
        }
    }
}

struct LoopLock<'a>(&'a Link);

impl Drop for LoopLock<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard exists only while its link holds the lock on this thread.
        unsafe { (self.0.library.pw_thread_loop_unlock)(self.0.thread) };
    }
}

#[derive(Clone, Copy)]
struct Stamp {
    time: i64,
    sequence: u64,
}

impl Stamp {
    fn next(sequence: u64) -> Self {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        Self {
            time: now.tv_sec * 1_000_000_000 + now.tv_nsec,
            sequence,
        }
    }
}

/// A live monitor. Dropping it ends the stream for every reader.
pub struct Stream {
    pub node: u32,
    /// Size of the picture when the stream began.
    pub size: [u32; 2],
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    /// Publishes an output at up to rate frames per second and waits for its node to exist. A
    /// lasting stream stays after an error, so that a recorder can complete its file.
    pub fn open(output: &str, pointer: bool, rate: u32, lasting: bool) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let (ready, opened) = mpsc::channel();
        let output = output.to_owned();
        let thread = {
            let (stop, error) = (stop.clone(), error.clone());
            std::thread::Builder::new()
                .name("hexface-capture".into())
                .spawn(move || {
                    let opened = publish(&output, pointer, rate.max(1), &stop, &ready);
                    if let Err((problem, link)) = opened {
                        let _ = ready.send(Err(problem.clone()));
                        *error.lock().unwrap() = Some(problem);
                        while lasting && link.is_some() && !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(IDLE);
                        }
                    }
                })
                .map_err(|e| e.to_string())?
        };
        let (node, size) = match opened.recv() {
            Ok(Ok(opened)) => opened,
            Ok(Err(problem)) => return Err(problem),
            Err(_) => return Err("The screen stream stopped unexpectedly".into()),
        };
        Ok(Self {
            node,
            size,
            stop,
            error,
            thread: Some(thread),
        })
    }

    /// Why the stream ended by itself, for example because its monitor was unplugged.
    pub fn failure(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Opened = Result<(u32, [u32; 2])>;

/// Sends pictures until it is stopped. After an error it returns the stream that was open.
fn publish(
    output: &str,
    pointer: bool,
    rate: u32,
    stop: &AtomicBool,
    ready: &mpsc::Sender<Opened>,
) -> std::result::Result<(), (String, Option<Link>)> {
    let open = || {
        let mut screen = Screen::connect()?;
        let layout = screen.layout(output)?;
        debug_assert!(layout.stride as usize >= layout.width as usize * BYTES_PER_PIXEL);
        let link = Link::open("hexface-screen", layout, rate)?;
        let node = link.node()?;
        Result::Ok((screen, layout, link, node))
    };
    let (mut screen, layout, link, node) = open().map_err(|problem| (problem, None))?;
    let _ = ready.send(Ok((node, [layout.width, layout.height])));
    let sent = send(&mut screen, layout, &link, (output, pointer, rate), stop);
    sent.map_err(|problem| (problem, Some(link)))
}

fn send(
    screen: &mut Screen,
    mut layout: Layout,
    link: &Link,
    (output, pointer, rate): (&str, bool, u32),
    stop: &AtomicBool,
) -> Result<()> {
    let interval = Duration::from_secs(1) / rate;
    let mut due = Instant::now();
    let mut held: Option<(*mut PwBuffer, Arc<File>)> = None;
    let mut fresh = true;
    let mut sequence = 0;
    while !stop.load(Ordering::Relaxed) {
        let (streaming, retired) = {
            let mut state = link.shared.state.lock().unwrap();
            if let Some(error) = &state.error {
                return Err(error.clone());
            }
            (state.streaming, std::mem::take(&mut state.retired))
        };
        for memory in retired {
            if held.as_ref().is_some_and(|(_, h)| Arc::ptr_eq(h, &memory)) {
                held = None;
            }
            screen.release(&memory);
        }
        if !streaming {
            fresh = true;
            std::thread::sleep(IDLE);
            continue;
        }
        let Some((buffer, memory)) = held.take().or_else(|| link.take(layout)) else {
            std::thread::sleep(BUSY);
            continue;
        };
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        due = Instant::now() + interval;
        match screen.frame(output, pointer, layout, &memory, fresh, CHANGE)? {
            Outcome::Ready => {
                link.give(buffer, &memory, layout, Stamp::next(sequence));
                sequence += 1;
                fresh = false;
            }
            Outcome::Unchanged => held = Some((buffer, memory)),
            Outcome::Resized => {
                layout = screen.layout(output)?;
                link.offer(layout, rate);
                fresh = true;
                std::thread::sleep(IDLE);
            }
        }
    }
    Ok(())
}

//! Module: hexface.capture.wayland
//! Purpose: Capture outputs through the compositor's screencopy protocol.
//! Created: 2026-12-22
//! Architecture: Frames are copied by the compositor straight into the caller's shared memory.
//! Rotated or unusual pixel formats pass through one private buffer and are converted here, so
//! callers only ever see upright pictures. The wire module owns the connection.
//! Protocol: wlr-screencopy-unstable-v1, https://wayland.app/protocols/wlr-screencopy-unstable-v1
use super::{
    Area, BYTES_PER_PIXEL, Layout, Order, Outcome, Output, Picture, Result, shared_memory, size_ok,
    wire::{Argument as A, Connection, DISPLAY, Message},
};
use std::{
    collections::HashMap,
    fs::File,
    os::{
        fd::{AsFd, AsRawFd, RawFd},
        unix::fs::FileExt,
    },
    time::{Duration, Instant},
};

/// Threads that convert one picture.
const WORKERS: usize = 4;
const GET_REGISTRY: u16 = 1;
const REGISTRY: u32 = 2;
const BIND: u16 = 0;
const GLOBAL: u16 = 0;
const GLOBAL_REMOVE: u16 = 1;
const CREATE_POOL: u16 = 0;
const POOL_BUFFER: u16 = 0;
const POOL_DESTROY: u16 = 1;
const BUFFER_DESTROY: u16 = 0;
const OUTPUT_GEOMETRY: u16 = 0;
const OUTPUT_MODE: u16 = 1;
const OUTPUT_SCALE: u16 = 3;
const OUTPUT_NAME: u16 = 4;
const OUTPUT_DESCRIPTION: u16 = 5;
const CURRENT_MODE: u32 = 1;
const GET_XDG_OUTPUT: u16 = 1;
const LOGICAL_POSITION: u16 = 0;
const LOGICAL_SIZE: u16 = 1;
const CAPTURE_OUTPUT: u16 = 0;
const FRAME_COPY: u16 = 0;
const FRAME_DESTROY: u16 = 1;
const FRAME_COPY_CHANGED: u16 = 2;
const FRAME_BUFFER: u16 = 0;
const FRAME_FLAGS: u16 = 1;
const FRAME_READY: u16 = 2;
const FRAME_FAILED: u16 = 3;
const FRAME_BUFFER_DONE: u16 = 6;
const INVERTED: u32 = 1;
/// Protocol versions this client was written against; copying on change needs the second and
/// the explicit end of the buffer list needs the third.
const SCREENCOPY: u32 = 3;
const OUTPUT_VERSION: u32 = 4;
const XDG_OUTPUT_VERSION: u32 = 3;
const MILLIHERTZ: u32 = 1000;
const REPLY: Duration = Duration::from_secs(5);

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}
const ARGB8888: u32 = 0;
const XRGB8888: u32 = 1;
const XBGR8888: u32 = fourcc(b"XB24");
const ABGR8888: u32 = fourcc(b"AB24");
const XRGB2101010: u32 = fourcc(b"XR30");
const ARGB2101010: u32 = fourcc(b"AR30");
const XBGR2101010: u32 = fourcc(b"XB30");
const ABGR2101010: u32 = fourcc(b"AB30");
const TEN_BITS: u32 = 0x3ff;

/// What the compositor will write: its own pixel format, before any rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Native {
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
}

impl Native {
    fn order(&self) -> Option<Order> {
        match self.format {
            ARGB8888 | XRGB8888 => Some(Order::Bgrx),
            ABGR8888 | XBGR8888 => Some(Order::Rgbx),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        self.stride as usize * self.height as usize
    }

    /// Red, green and blue of the four bytes of one native pixel.
    fn rgb(&self, pixel: [u8; BYTES_PER_PIXEL]) -> [u8; 3] {
        let word = u32::from_le_bytes(pixel);
        let ten = |shift: u32| ((word >> shift & TEN_BITS) >> 2) as u8;
        match self.format {
            ABGR8888 | XBGR8888 => [pixel[0], pixel[1], pixel[2]],
            ARGB2101010 | XRGB2101010 => [ten(20), ten(10), ten(0)],
            ABGR2101010 | XBGR2101010 => [ten(0), ten(10), ten(20)],
            _ => [pixel[2], pixel[1], pixel[0]],
        }
    }
}

/// A wl_output transform: how the compositor turned the picture for this monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Transform(u32);

impl Transform {
    fn sideways(self) -> bool {
        self.0 & 1 == 1
    }

    fn upright(self, width: u32, height: u32) -> [u32; 2] {
        if self.sideways() {
            [height, width]
        } else {
            [width, height]
        }
    }

    /// Where the pixel at an upright position is stored, for an upright picture size.
    fn stored(self, [x, y]: [u32; 2], [width, height]: [u32; 2]) -> [u32; 2] {
        let (right, below) = (width - 1 - x, height - 1 - y);
        match self.0 {
            1 => [y, right],
            2 => [right, below],
            3 => [below, x],
            4 => [right, y],
            5 => [y, x],
            6 => [x, below],
            7 => [below, right],
            _ => [x, y],
        }
    }
}

#[derive(Default)]
struct Monitor {
    global: u32,
    object: u32,
    details: u32,
    name: String,
    description: String,
    position: [i32; 2],
    mode: [u32; 2],
    refresh: u32,
    scale: i32,
    transform: Transform,
    logical: Option<[i32; 2]>,
}

struct Request {
    object: u32,
    native: Native,
}

struct Scratch {
    native: Native,
    file: File,
}

pub struct Display {
    wire: Connection,
    shm: u32,
    screencopy: u32,
    xdg: u32,
    monitors: Vec<Monitor>,
    buffers: HashMap<RawFd, u32>,
    scratch: Option<Scratch>,
}

impl Display {
    pub fn connect() -> Result<Self> {
        Self::with(Connection::connect()?)
    }

    /// Captures from the compositor that listens at `path`.
    pub fn open(path: &std::path::Path) -> Result<Self> {
        Self::with(Connection::open(path)?)
    }

    fn with(wire: Connection) -> Result<Self> {
        let mut display = Self {
            wire,
            shm: 0,
            screencopy: 0,
            xdg: 0,
            monitors: Vec::new(),
            buffers: HashMap::new(),
            scratch: None,
        };
        let registry = display.wire.allocate();
        debug_assert_eq!(registry, REGISTRY);
        display
            .wire
            .request(DISPLAY, GET_REGISTRY, &[A::Word(registry)])?;
        // The first round lists the globals, the second their properties.
        display.settle()?;
        if display.shm == 0 || display.screencopy == 0 {
            return Err("This Wayland compositor does not offer screen capture".into());
        }
        display.settle()?;
        Ok(display)
    }

    fn settle(&mut self) -> Result<()> {
        let mut events = Vec::new();
        self.wire.settle(|message| {
            events.push(message);
            Ok(())
        })?;
        for event in events {
            self.observe(event)?;
        }
        Ok(())
    }

    fn bind(&mut self, global: u32, interface: &str, version: u32) -> Result<u32> {
        let object = self.wire.allocate();
        self.wire.request(
            REGISTRY,
            BIND,
            &[
                A::Word(global),
                A::Text(interface),
                A::Word(version),
                A::Word(object),
            ],
        )?;
        Ok(object)
    }

    fn describe(&mut self, monitor: usize) -> Result<()> {
        if self.xdg == 0 || self.monitors[monitor].details != 0 {
            return Ok(());
        }
        let details = self.wire.allocate();
        let output = self.monitors[monitor].object;
        self.monitors[monitor].details = details;
        self.wire.request(
            self.xdg,
            GET_XDG_OUTPUT,
            &[A::Word(details), A::Word(output)],
        )
    }

    /// Follows monitors as they appear, change and leave. Other events are ignored.
    fn observe(&mut self, mut event: Message) -> Result<()> {
        if event.object == REGISTRY {
            let global = event.word()?;
            if event.opcode == GLOBAL_REMOVE {
                self.monitors.retain(|m| m.global != global);
            } else if event.opcode == GLOBAL {
                let interface = event.text()?;
                let version = event.word()?;
                match interface.as_str() {
                    "wl_shm" => self.shm = self.bind(global, &interface, 1)?,
                    "zwlr_screencopy_manager_v1" if version >= SCREENCOPY => {
                        self.screencopy = self.bind(global, &interface, SCREENCOPY)?;
                    }
                    "zxdg_output_manager_v1" => {
                        self.xdg =
                            self.bind(global, &interface, version.min(XDG_OUTPUT_VERSION))?;
                        for monitor in 0..self.monitors.len() {
                            self.describe(monitor)?;
                        }
                    }
                    "wl_output" if version >= OUTPUT_VERSION => {
                        let object = self.bind(global, &interface, OUTPUT_VERSION)?;
                        self.monitors.push(Monitor {
                            global,
                            object,
                            scale: 1,
                            ..Monitor::default()
                        });
                        self.describe(self.monitors.len() - 1)?;
                    }
                    _ => (),
                }
            }
            return Ok(());
        }
        for monitor in &mut self.monitors {
            if event.object == monitor.object {
                match event.opcode {
                    OUTPUT_GEOMETRY => {
                        monitor.position = [event.int()?, event.int()?];
                        for _ in 0..3 {
                            event.int()?;
                        }
                        let (maker, model) = (event.text()?, event.text()?);
                        monitor.transform = Transform(event.word()?);
                        if monitor.description.is_empty() {
                            monitor.description = format!("{maker} {model}").trim().to_owned();
                        }
                    }
                    OUTPUT_MODE => {
                        if event.word()? & CURRENT_MODE != 0 {
                            monitor.mode = [event.word()?, event.word()?];
                            monitor.refresh = event.word()?;
                        }
                    }
                    OUTPUT_SCALE => monitor.scale = event.int()?.max(1),
                    OUTPUT_NAME => monitor.name = event.text()?,
                    OUTPUT_DESCRIPTION => monitor.description = event.text()?,
                    _ => (),
                }
            } else if event.object == monitor.details {
                match event.opcode {
                    LOGICAL_POSITION => monitor.position = [event.int()?, event.int()?],
                    LOGICAL_SIZE => monitor.logical = Some([event.int()?, event.int()?]),
                    _ => (),
                }
            }
        }
        Ok(())
    }

    pub fn outputs(&mut self) -> Result<Vec<Output>> {
        // A new monitor announces itself in the first round and its details in the second.
        self.settle()?;
        self.settle()?;
        Ok(self
            .monitors
            .iter()
            .filter(|m| size_ok(m.mode[0], m.mode[1]))
            .map(|m| {
                let pixels = m.transform.upright(m.mode[0], m.mode[1]);
                let [width, height] = m
                    .logical
                    .unwrap_or_else(|| pixels.map(|edge| edge as i32 / m.scale));
                Output {
                    name: m.name.clone(),
                    description: m.description.clone(),
                    logical: Area {
                        x: m.position[0],
                        y: m.position[1],
                        width,
                        height,
                    },
                    pixels,
                    refresh: (m.refresh + MILLIHERTZ / 2) / MILLIHERTZ,
                }
            })
            .collect())
    }

    fn monitor(&self, output: &str) -> Result<(u32, Transform)> {
        self.monitors
            .iter()
            .find(|m| m.name == output)
            .map(|m| (m.object, m.transform))
            .ok_or_else(|| format!("Monitor {output} is not connected"))
    }

    /// Opens one capture and reads the buffer the compositor wants for it.
    fn begin(&mut self, output: &str, pointer: bool) -> Result<(Request, Transform)> {
        let (output, transform) = self.monitor(output)?;
        let object = self.wire.allocate();
        self.wire.request(
            self.screencopy,
            CAPTURE_OUTPUT,
            &[A::Word(object), A::Int(pointer.into()), A::Word(output)],
        )?;
        let deadline = Instant::now() + REPLY;
        let mut native = None;
        while let Some(mut event) = self.wire.next(deadline)? {
            if event.object != object {
                self.observe(event)?;
                continue;
            }
            match event.opcode {
                FRAME_BUFFER => {
                    native = Some(Native {
                        format: event.word()?,
                        width: event.word()?,
                        height: event.word()?,
                        stride: event.word()?,
                    });
                }
                FRAME_BUFFER_DONE => {
                    let native = native
                        .filter(|n| {
                            size_ok(n.width, n.height)
                                && n.stride as usize >= n.width as usize * BYTES_PER_PIXEL
                        })
                        .ok_or("The compositor offered no usable capture buffer")?;
                    return Ok((Request { object, native }, transform));
                }
                FRAME_FAILED => break,
                _ => (),
            }
        }
        self.wire.request(object, FRAME_DESTROY, &[])?;
        Err("The compositor refused the screen capture".into())
    }

    /// Copies into the buffer. False means the deadline passed without a change.
    fn copy(
        &mut self,
        request: &Request,
        buffer: u32,
        fresh: bool,
        timeout: Duration,
    ) -> Result<Option<bool>> {
        let opcode = if fresh {
            FRAME_COPY
        } else {
            FRAME_COPY_CHANGED
        };
        self.wire
            .request(request.object, opcode, &[A::Word(buffer)])?;
        let deadline = Instant::now() + timeout;
        let mut inverted = false;
        while let Some(mut event) = self.wire.next(deadline)? {
            if event.object != request.object {
                self.observe(event)?;
                continue;
            }
            match event.opcode {
                FRAME_FLAGS => inverted = event.word()? & INVERTED != 0,
                FRAME_READY => return Ok(Some(inverted)),
                FRAME_FAILED => return Err("The compositor could not copy the screen".into()),
                _ => (),
            }
        }
        Ok(None)
    }

    fn buffer(&mut self, file: &File, native: Native) -> Result<u32> {
        if let Some(buffer) = self.buffers.get(&file.as_raw_fd()) {
            return Ok(*buffer);
        }
        let bytes = i32::try_from(native.bytes()).map_err(|_| "The screen is too large")?;
        let (pool, buffer) = (self.wire.allocate(), self.wire.allocate());
        self.wire.send(
            self.shm,
            CREATE_POOL,
            &[A::Word(pool), A::Int(bytes)],
            Some(file.as_fd()),
        )?;
        self.wire.request(
            pool,
            POOL_BUFFER,
            &[
                A::Word(buffer),
                A::Int(0),
                A::Word(native.width),
                A::Word(native.height),
                A::Word(native.stride),
                A::Word(native.format),
            ],
        )?;
        self.wire.request(pool, POOL_DESTROY, &[])?;
        self.buffers.insert(file.as_raw_fd(), buffer);
        Ok(buffer)
    }

    pub fn release(&mut self, file: &File) {
        if let Some(buffer) = self.buffers.remove(&file.as_raw_fd()) {
            // A closed connection has no buffers left to release.
            let _ = self.wire.request(buffer, BUFFER_DESTROY, &[]);
        }
    }

    fn scratch(&mut self, native: Native) -> Result<u32> {
        if self.scratch.as_ref().is_none_or(|s| s.native != native) {
            if let Some(old) = self.scratch.take() {
                self.release(&old.file);
            }
            let file = shared_memory(native.bytes()).map_err(|e| e.to_string())?;
            self.scratch = Some(Scratch { native, file });
        }
        let scratch = self.scratch.take().expect("scratch buffer");
        let buffer = self.buffer(&scratch.file, native);
        self.scratch = Some(scratch);
        buffer
    }

    /// The private buffer as an upright picture in the wanted byte order.
    fn converted(&self, transform: Transform, inverted: bool, order: Order) -> Result<Picture> {
        let scratch = self.scratch.as_ref().ok_or("Missing capture buffer")?;
        let native = scratch.native;
        let mut raw = vec![0; native.bytes()];
        scratch
            .file
            .read_exact_at(&mut raw, 0)
            .map_err(|e| e.to_string())?;
        let size = transform.upright(native.width, native.height);
        let [width, height] = size;
        let mut pixels = vec![u8::MAX; width as usize * height as usize * BYTES_PER_PIXEL];
        let place = |at| {
            let [x, mut y] = transform.stored(at, size);
            if inverted {
                y = native.height - 1 - y;
            }
            y as usize * native.stride as usize + x as usize * BYTES_PER_PIXEL
        };
        let convert = |top: usize, rows: &mut [u8]| {
            let line = width as usize * BYTES_PER_PIXEL;
            for (y, row) in rows.chunks_exact_mut(line).enumerate() {
                let y = (top + y) as u32;
                let mut from = place([0, y]);
                // Along a row the stored pixels lie at equal distances, also in a turned picture.
                let step = place([1.min(width - 1), y]).wrapping_sub(from);
                for pixel in row.chunks_exact_mut(BYTES_PER_PIXEL) {
                    let [red, green, blue] =
                        native.rgb(raw[from..from + BYTES_PER_PIXEL].try_into().unwrap());
                    pixel[..3].copy_from_slice(&match order {
                        Order::Rgbx => [red, green, blue],
                        Order::Bgrx => [blue, green, red],
                    });
                    from = from.wrapping_add(step);
                }
            }
        };
        let share = (height as usize).div_ceil(WORKERS);
        std::thread::scope(|scope| {
            let bytes = share * width as usize * BYTES_PER_PIXEL;
            for (index, rows) in pixels.chunks_mut(bytes).enumerate() {
                let convert = &convert;
                scope.spawn(move || convert(index * share, rows));
            }
        });
        Ok(Picture {
            width,
            height,
            rgba: pixels,
        })
    }

    pub fn picture(&mut self, output: &str, pointer: bool) -> Result<Picture> {
        let (request, transform) = self.begin(output, pointer)?;
        let copied = self
            .scratch(request.native)
            .and_then(|buffer| self.copy(&request, buffer, true, REPLY));
        self.wire.request(request.object, FRAME_DESTROY, &[])?;
        let inverted = copied?.ok_or("The compositor did not deliver the screen in time")?;
        self.converted(transform, inverted, Order::Rgbx)
    }

    fn arrangement(native: Native, transform: Transform) -> (Layout, bool) {
        let direct = native.order().filter(|_| transform == Transform::default());
        let [width, height] = transform.upright(native.width, native.height);
        let layout = Layout {
            width,
            height,
            stride: if direct.is_some() {
                native.stride
            } else {
                width * BYTES_PER_PIXEL as u32
            },
            order: direct.unwrap_or(Order::Bgrx),
        };
        (layout, direct.is_some())
    }

    pub fn layout(&mut self, output: &str) -> Result<Layout> {
        let (request, transform) = self.begin(output, false)?;
        self.wire.request(request.object, FRAME_DESTROY, &[])?;
        Ok(Self::arrangement(request.native, transform).0)
    }

    pub fn frame(
        &mut self,
        output: &str,
        pointer: bool,
        layout: Layout,
        buffer: &File,
        fresh: bool,
        timeout: Duration,
    ) -> Result<Outcome> {
        let (request, transform) = self.begin(output, pointer)?;
        let (current, direct) = Self::arrangement(request.native, transform);
        let copied = if current != layout {
            Ok(None)
        } else {
            let target = if direct {
                self.buffer(buffer, request.native)
            } else {
                self.scratch(request.native)
            };
            target.and_then(|target| {
                let timeout = if fresh { REPLY } else { timeout };
                self.copy(&request, target, fresh, timeout)
            })
        };
        self.wire.request(request.object, FRAME_DESTROY, &[])?;
        if current != layout {
            return Ok(Outcome::Resized);
        }
        let Some(inverted) = copied? else {
            return Ok(Outcome::Unchanged);
        };
        if !direct {
            let picture = self.converted(transform, inverted, layout.order)?;
            buffer
                .write_all_at(&picture.rgba, 0)
                .map_err(|e| e.to_string())?;
        }
        Ok(Outcome::Ready)
    }
}

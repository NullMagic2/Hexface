//! Module: hexface.capture
//! Purpose: Read the screen on X11 and Wayland for screenshots, recordings and the portal.
//! Created: 2026-12-22
//! Architecture: One Screen owns one display connection and stays on its caller's thread. Outputs
//! carry logical and native geometry; pictures are always upright. The stream module publishes
//! live frames to PipeWire. No widgets, permission prompts or files belong here.
pub mod stream;
pub(crate) mod wayland;
mod wire;
mod x11;

use std::{fs::File, io, time::Duration};

pub type Result<T> = std::result::Result<T, String>;

/// Pixels per side the capture code accepts, far above any current display.
const MAX_EDGE: u32 = 32768;
const BYTES_PER_PIXEL: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    /// The part of the area inside a picture of the given size, if any is left.
    pub fn clipped(&self, width: i32, height: i32) -> Option<Self> {
        let x = self.x.clamp(0, width);
        let y = self.y.clamp(0, height);
        let right = self.x.saturating_add(self.width).clamp(x, width);
        let bottom = self.y.saturating_add(self.height).clamp(y, height);
        (right > x && bottom > y).then_some(Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }
}

/// One monitor. The logical area is in desktop coordinates; pixels is its upright native size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    pub description: String,
    pub logical: Area,
    pub pixels: [u32; 2],
    /// Frames per second, rounded; zero when the display does not say.
    pub refresh: u32,
}

/// An upright, opaque picture: tightly packed rows of red, green, blue and alpha bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn black(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgba: [0, 0, 0, u8::MAX].repeat(width as usize * height as usize),
        }
    }

    /// Draws another picture into the area from left and top to right and bottom, repeating or
    /// leaving out pixels where the sizes differ. The area must lie inside this picture.
    pub fn place(&mut self, other: &Self, [left, top, right, bottom]: [u32; 4]) {
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        for y in 0..height {
            let from = y * other.height as usize / height * other.width as usize;
            let to = (top as usize + y) * self.width as usize + left as usize;
            let source =
                &other.rgba[from * BYTES_PER_PIXEL..][..other.width as usize * BYTES_PER_PIXEL];
            let target = &mut self.rgba[to * BYTES_PER_PIXEL..][..width * BYTES_PER_PIXEL];
            if source.len() == target.len() {
                target.copy_from_slice(source);
                continue;
            }
            for (x, pixel) in target.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
                let x = x * other.width as usize / width * BYTES_PER_PIXEL;
                pixel.copy_from_slice(&source[x..x + BYTES_PER_PIXEL]);
            }
        }
    }

    pub fn crop(&self, area: Area) -> Option<Self> {
        let area = area.clipped(self.width as i32, self.height as i32)?;
        let row = self.width as usize * BYTES_PER_PIXEL;
        let start = area.x as usize * BYTES_PER_PIXEL;
        let length = area.width as usize * BYTES_PER_PIXEL;
        let mut rgba = Vec::with_capacity(length * area.height as usize);
        for y in area.y..area.y + area.height {
            let from = y as usize * row + start;
            rgba.extend_from_slice(&self.rgba[from..from + length]);
        }
        Some(Self {
            width: area.width as u32,
            height: area.height as u32,
            rgba,
        })
    }
}

/// Byte orders a live frame can have in memory, named by increasing address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Bgrx,
    Rgbx,
}

/// The memory a live frame needs. The buffer is laid out as one plane from offset zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub order: Order,
}

impl Layout {
    pub fn bytes(&self) -> usize {
        self.stride as usize * self.height as usize
    }
}

/// What became of one request for a live frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The buffer holds a complete frame.
    Ready,
    /// Nothing on the screen changed before the deadline; the buffer is unspecified.
    Unchanged,
    /// The output now needs another layout. Ask for it and offer new buffers.
    Resized,
}

enum Backend {
    X11(x11::Display),
    Wayland(wayland::Display),
}

/// A connection that can read the screen of this session.
pub struct Screen(Backend);

impl Screen {
    /// Wayland is preferred when both displays are set, since Xwayland cannot see the desktop.
    pub fn connect() -> Result<Self> {
        let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        if set("WAYLAND_DISPLAY") {
            return wayland::Display::connect().map(|d| Self(Backend::Wayland(d)));
        }
        if set("DISPLAY") {
            return x11::Display::connect().map(|d| Self(Backend::X11(d)));
        }
        Err("No X11 or Wayland display. Start in a graphical session.".into())
    }

    pub fn is_wayland(&self) -> bool {
        matches!(self.0, Backend::Wayland(_))
    }

    /// Monitors from left to right, then top to bottom.
    pub fn outputs(&mut self) -> Result<Vec<Output>> {
        let mut outputs = match &mut self.0 {
            Backend::X11(display) => display.outputs()?,
            Backend::Wayland(display) => display.outputs()?,
        };
        if outputs.is_empty() {
            return Err("No monitor is active".into());
        }
        outputs.sort_by_key(|o| (o.logical.x, o.logical.y, o.name.clone()));
        Ok(outputs)
    }

    /// Where the pointer is on the desktop. Wayland does not tell.
    pub fn pointer(&mut self) -> Result<Option<[i32; 2]>> {
        match &mut self.0 {
            Backend::X11(display) => display.pointer().map(Some),
            Backend::Wayland(_) => Ok(None),
        }
    }

    pub fn picture(&mut self, output: &str, pointer: bool) -> Result<Picture> {
        match &mut self.0 {
            Backend::X11(display) => display.picture(output, pointer),
            Backend::Wayland(display) => display.picture(output, pointer),
        }
    }

    /// The whole desktop in one picture, as sharp as its sharpest monitor.
    pub fn desktop(&mut self, pointer: bool) -> Result<Picture> {
        let outputs = self.outputs()?;
        if let [only] = outputs.as_slice() {
            return self.picture(&only.name, pointer);
        }
        let scale = |o: &Output| f64::from(o.pixels[0]) / f64::from(o.logical.width.max(1));
        let sharpest = outputs.iter().map(scale).fold(1., f64::max);
        let left = outputs.iter().map(|o| o.logical.x).min().unwrap_or(0);
        let top = outputs.iter().map(|o| o.logical.y).min().unwrap_or(0);
        let place = |value: i32| (f64::from(value) * sharpest).round() as u32;
        let area = |o: &Output| {
            let x = place(o.logical.x - left);
            let y = place(o.logical.y - top);
            let right = place(o.logical.x - left + o.logical.width);
            let bottom = place(o.logical.y - top + o.logical.height);
            [x, y, right, bottom]
        };
        let width = outputs.iter().map(|o| area(o)[2]).max().unwrap_or(0);
        let height = outputs.iter().map(|o| area(o)[3]).max().unwrap_or(0);
        if !size_ok(width, height) {
            return Err("The desktop is too large for one picture".into());
        }
        let mut whole = Picture::black(width, height);
        for output in &outputs {
            let picture = self.picture(&output.name, pointer)?;
            whole.place(&picture, area(output));
        }
        Ok(whole)
    }

    /// The layout live frames of an output have now.
    pub fn layout(&mut self, output: &str) -> Result<Layout> {
        match &mut self.0 {
            Backend::X11(display) => display.layout(output),
            Backend::Wayland(display) => display.layout(output),
        }
    }

    /// Fills a buffer of exactly the given layout. A fresh frame is delivered at once;
    /// otherwise the call waits for the screen to change, up to the timeout.
    pub fn frame(
        &mut self,
        output: &str,
        pointer: bool,
        layout: Layout,
        buffer: &File,
        fresh: bool,
        timeout: Duration,
    ) -> Result<Outcome> {
        match &mut self.0 {
            Backend::X11(display) => display.frame(output, pointer, layout, buffer),
            Backend::Wayland(display) => {
                display.frame(output, pointer, layout, buffer, fresh, timeout)
            }
        }
    }

    /// Forgets a buffer passed to frame before its file is closed.
    pub fn release(&mut self, buffer: &File) {
        if let Backend::Wayland(display) = &mut self.0 {
            display.release(buffer);
        }
    }
}

/// Anonymous shared memory, sealed against shrinking so a reader can never fault.
pub(crate) fn shared_memory(bytes: usize) -> io::Result<File> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let memory = File::from(memfd_create(
        "hexface-capture",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    memory.set_len(bytes as u64)?;
    fcntl_add_seals(&memory, SealFlags::SHRINK | SealFlags::SEAL)?;
    Ok(memory)
}

pub(crate) fn size_ok(width: u32, height: u32) -> bool {
    (1..=MAX_EDGE).contains(&width) && (1..=MAX_EDGE).contains(&height)
}

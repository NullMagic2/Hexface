//! Module: hexface.hex_desktop.publication
//! Purpose: Publish primary wallpaper compatibility observations and optional user backgrounds.
//! Created: 2026-12-09
//! Architecture: One newest-only joined worker composes/uploads off the UI thread. SDK image
//! receipts fence root commits; short X11 server grabs compare desktop selections and owned
//! markers. AccountsService uses unique-owner typed requests with finite deadlines; issued
//! calls cannot be rolled back. No foreign pixmap is freed and no host daemon is required.
//! Provenance: xfdesktop 4.20.3 xfce-desktop.c / xfdesktop-x11.c; X.Org core wire layouts.
use super::{
    backdrop::{self, Color, ColorStyle, ImageStyle, Placement},
    backdrop_loader::PublicationReceipt,
};
use crate::{
    desktop_bus::{BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection},
    image::ImagePixels,
    native_wire::{NativeWire, put16, put32},
    surface::{CpuSurface, RgbaPixel},
    x11::{X11Connection, X11Display, X11PixmapFormat, X11Visual},
};
use serde_json::{Value, json};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const WAIT: Duration = Duration::from_millis(400);
const MAX_FILE: usize = 16 * 1024;
const SERVICE: &str = "org.freedesktop.Accounts";
const EXTENSION: &str = "org.freedesktop.DisplayManager.AccountsService";
const MARKER: &str = "_HEX_DESKTOP_ROOT_WALLPAPER";
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|n| n.to_le_bytes()).collect()
}
#[derive(Clone, Copy)]
pub(super) struct Lease {
    pub manager: u32,
    pub root: u32,
    pub screen: u16,
}
#[derive(Clone)]
pub(super) struct Frame {
    pub output: String,
    pub index: usize,
    pub canvas: [u32; 2],
    pub crop: [u32; 2],
    pub size: [u32; 2],
    pub color_style: ColorStyle,
    pub colors: [Color; 2],
    pub image_style: ImageStyle,
    pub file: Option<PathBuf>,
    pub pixels: Option<Arc<ImagePixels>>,
    pub revision: Option<super::backdrop_loader::Revision>,
}
impl Frame {
    fn same(&self, other: &Self) -> bool {
        self.output == other.output
            && self.index == other.index
            && self.canvas == other.canvas
            && self.crop == other.crop
            && self.size == other.size
            && self.color_style == other.color_style
            && self.colors == other.colors
            && self.image_style == other.image_style
            && self.file == other.file
            && self.revision == other.revision
    }
}
struct Request {
    generation: u64,
    lease: Lease,
    frame: Option<Frame>,
    receipt: PublicationReceipt,
}
struct Shared {
    pending: Mutex<Option<Request>>,
    wake: Condvar,
    stop: AtomicBool,
    status: Mutex<Value>,
}
pub(super) struct Publisher {
    shared: Arc<Shared>,
    thread: std::cell::RefCell<Option<JoinHandle<()>>>,
}
impl Publisher {
    pub fn new(display: String) -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(None),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            status: Mutex::new(json!({"root":{"state":"idle"},"accounts":{"state":"idle"}})),
        });
        let state = shared.clone();
        let thread = thread::Builder::new()
            .name("hex-desktop-publication".into())
            .spawn(move || run(&display, state))
            .expect("wallpaper publication worker");
        Self {
            shared,
            thread: std::cell::RefCell::new(Some(thread)),
        }
    }
    pub fn submit(
        &self,
        generation: u64,
        lease: Lease,
        frame: Option<Frame>,
        receipt: PublicationReceipt,
    ) {
        if self.shared.stop.load(Ordering::SeqCst) {
            return;
        }
        *self.shared.pending.lock().unwrap() = Some(Request {
            generation,
            lease,
            frame,
            receipt,
        });
        self.shared.wake.notify_one();
    }
    pub fn status(&self) -> Value {
        self.shared.status.lock().unwrap().clone()
    }
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.pending.lock().unwrap().take();
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.borrow_mut().take() {
            let _ = t.join();
        }
    }
}
impl Drop for Publisher {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn current(request: &Request, state: &Shared) -> io::Result<()> {
    if state.stop.load(Ordering::SeqCst) {
        return Err(bad("Wallpaper publication stopped"));
    }
    request.receipt.check()
}
// Root compatibility pixels carry opaque sRGB working content, independently of the SDK's
// per-output encoded desktop surfaces. No icons or windows are captured into this pixmap.
fn compose(frame: &Frame, check: impl Fn() -> io::Result<()>) -> io::Result<CpuSurface> {
    let dims = backdrop::dimensions(frame.size[0], frame.size[1]).map_err(bad)?;
    let mut surface = CpuSurface::new(dims, RgbaPixel::BLACK).map_err(bad)?;
    let placement = frame
        .pixels
        .as_ref()
        .map(|p| {
            Placement::solve(
                frame.image_style,
                [p.dimensions().width(), p.dimensions().height()],
                frame.canvas,
            )
            .map_err(bad)
        })
        .transpose()?
        .flatten();
    // Gradient sampling includes transfer functions; compute one strip rather than per pixel.
    let gradient = match frame.color_style {
        ColorStyle::Horizontal | ColorStyle::Vertical => {
            let axis = usize::from(frame.color_style == ColorStyle::Vertical);
            Some(
                (0..frame.size[axis])
                    .map(|n| {
                        backdrop::gradient_sample(
                            frame.colors[0],
                            frame.colors[1],
                            frame.crop[axis] + n,
                            frame.canvas[axis],
                        )
                        .map_err(bad)
                    })
                    .collect::<io::Result<Vec<_>>>()?,
            )
        }
        _ => None,
    };
    for y in 0..frame.size[1] {
        check()?;
        for x in 0..frame.size[0] {
            let background = match frame.color_style {
                ColorStyle::Solid => frame.colors[0].pixel(),
                ColorStyle::Transparent => RgbaPixel::TRANSPARENT,
                ColorStyle::Horizontal => gradient.as_ref().unwrap()[x as usize],
                ColorStyle::Vertical => gradient.as_ref().unwrap()[y as usize],
            }
            .source_over(RgbaPixel::BLACK);
            let pixel = match (&frame.pixels, placement) {
                (Some(pixels), Some(place)) => sample(
                    pixels,
                    place,
                    [x + frame.crop[0], y + frame.crop[1]],
                    matches!(frame.image_style, ImageStyle::Centered | ImageStyle::Tiled),
                )
                .map_or(background, |p| {
                    let p = if pixels.profile() == crate::color::RgbProfile::Srgb {
                        p
                    } else {
                        crate::color::ProfiledColor::from_pixel(p, pixels.profile())
                            .convert(crate::color::RgbProfile::Srgb)
                            .color
                            .to_pixel()
                    };
                    p.source_over(background)
                }),
                _ => background,
            };
            surface.set_pixel(x, y, pixel).map_err(bad)?;
        }
    }
    Ok(surface)
}
fn sample(
    pixels: &ImagePixels,
    place: Placement,
    pos: [u32; 2],
    nearest: bool,
) -> Option<RgbaPixel> {
    let mut x = i64::from(pos[0]) - place.x;
    let mut y = i64::from(pos[1]) - place.y;
    if place.tiled {
        x = x.rem_euclid(i64::from(place.width));
        y = y.rem_euclid(i64::from(place.height));
    }
    if x < 0 || y < 0 || x >= i64::from(place.width) || y >= i64::from(place.height) {
        return None;
    }
    let dims = pixels.dimensions();
    let source = pixels.surface();
    let sx = (x as f64 + 0.5) * f64::from(dims.width()) / f64::from(place.width) - 0.5;
    let sy = (y as f64 + 0.5) * f64::from(dims.height()) / f64::from(place.height) - 0.5;
    let at = |x: f64, y: f64| {
        source
            .pixel(
                x.clamp(0.0, f64::from(dims.width() - 1)) as u32,
                y.clamp(0.0, f64::from(dims.height() - 1)) as u32,
            )
            .unwrap()
    };
    if nearest {
        return Some(at(sx.round(), sy.round()));
    }
    let tx = sx - sx.floor();
    let ty = sy - sy.floor();
    let terms = [
        (at(sx.floor(), sy.floor()), (1.0 - tx) * (1.0 - ty)),
        (at(sx.floor() + 1.0, sy.floor()), tx * (1.0 - ty)),
        (at(sx.floor(), sy.floor() + 1.0), (1.0 - tx) * ty),
        (at(sx.floor() + 1.0, sy.floor() + 1.0), tx * ty),
    ];
    let alpha: f64 = terms.iter().map(|(p, w)| f64::from(p.alpha) * w).sum();
    if alpha == 0.0 {
        return Some(RgbaPixel::TRANSPARENT);
    }
    let channel = |f: fn(RgbaPixel) -> u8| {
        (terms
            .iter()
            .map(|(p, w)| f64::from(f(*p)) * f64::from(p.alpha) * w)
            .sum::<f64>()
            / alpha)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Some(RgbaPixel::new(
        channel(|p| p.red),
        channel(|p| p.green),
        channel(|p| p.blue),
        alpha.round() as u8,
    ))
}
struct Owned {
    pixmap: u32,
    marker: Vec<u8>,
    file_atom: u32,
    file: Option<Vec<u8>>,
}
struct Root {
    wire: NativeWire,
    visual: X11Visual,
    format: X11PixmapFormat,
    little: bool,
    limit: usize,
    selections: [u32; 2],
    pixmap_atom: u32,
    marker_atom: u32,
    pixmaps: [u32; 2],
    gc: u32,
    owned: Option<Owned>,
    lease: Lease,
}
impl Root {
    fn connect(display: &str, lease: Lease) -> io::Result<Self> {
        let sdk = X11Connection::connect(
            X11Display::parse(display).map_err(bad)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            Duration::from_secs(2),
        )
        .map_err(bad)?;
        let visual = sdk.image_format().map_err(bad)?.visual();
        let format = *sdk
            .setup()
            .formats
            .iter()
            .find(|f| f.depth == visual.depth)
            .ok_or_else(|| bad("Missing root image format"))?;
        let little = sdk.setup().image_little_endian;
        let limit = usize::from(sdk.setup().maximum_request_words) * 4;
        let wire = NativeWire::connect(display)?;
        if wire.root != lease.root || wire.screen != lease.screen {
            return Err(bad("Wallpaper root identity changed"));
        }
        let bit = wire.resource_mask & wire.resource_mask.wrapping_neg();
        if bit == 0
            || bit
                .checked_mul(4)
                .is_none_or(|n| n & wire.resource_mask == 0)
        {
            return Err(bad("Wallpaper XID budget"));
        }
        let pixmaps = [wire.resource_base | bit, wire.resource_base | (bit * 2)];
        let gc = wire.resource_base | (bit * 4);
        let mut this = Self {
            wire,
            visual,
            format,
            little,
            limit,
            selections: [0; 2],
            pixmap_atom: 0,
            marker_atom: 0,
            pixmaps,
            gc,
            owned: None,
            lease,
        };
        this.selections = [
            this.atom(&format!("_NET_DESKTOP_MANAGER_S{}", lease.screen))?,
            this.atom(&format!("XFDESKTOP_SELECTION_{}", lease.screen))?,
        ];
        this.pixmap_atom = this.atom("_XROOTPMAP_ID")?;
        this.marker_atom = this.atom(MARKER)?;
        this.wire.send(
            55,
            0,
            words(&[gc, lease.root, (1 << 16)])
                .into_iter()
                .chain(words(&[0]))
                .collect(),
        )?; // graphics-exposures=false
        this.sync()?;
        Ok(this)
    }
    fn atom(&mut self, name: &str) -> io::Result<u32> {
        let mut b = vec![];
        put16(&mut b, u16::try_from(name.len()).map_err(bad)?);
        put16(&mut b, 0);
        b.extend(name.as_bytes());
        self.wire.request(16, 0, b)?.u32(8)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.wire.request(43, 0, vec![]).map(drop)
    }
    fn ownership(&mut self) -> io::Result<()> {
        for a in self.selections {
            if self.wire.request(23, 0, words(&[a]))?.u32(8)? != self.lease.manager {
                return Err(bad(
                    "Desktop ownership changed before wallpaper publication",
                ));
            }
        }
        Ok(())
    }
    fn transaction<T>(&mut self, op: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        self.wire.batch_deadline = Some(Instant::now() + Duration::from_secs(2));
        let result = self.wire.send(36, 0, vec![]).and_then(|_| op(self));
        let released = self.wire.send(37, 0, vec![]).and_then(|_| self.sync());
        self.wire.batch_deadline = None;
        result.and_then(|v| released.map(|_| v))
    }
    fn property(&mut self, atom: u32, kind: u32, format: u8, bytes: &[u8]) -> io::Result<()> {
        let mut b = words(&[self.wire.root, atom, kind]);
        b.extend([format, 0, 0, 0]);
        put32(&mut b, (bytes.len() / usize::from(format / 8)) as u32);
        b.extend(bytes);
        self.wire.send(18, 0, b).map(drop)
    }
    fn matches(&mut self, atom: u32, kind: u32, format: u8, bytes: &[u8]) -> io::Result<bool> {
        let r = self.wire.request(
            20,
            0,
            words(&[self.wire.root, atom, 0, 0, (MAX_FILE / 4 + 1) as u32]),
        )?;
        Ok(r.0[1] == format
            && r.u32(8)? == kind
            && r.u32(12)? == 0
            && (r.u32(16)? as usize) * usize::from(format / 8) == bytes.len()
            && r.0.get(32..32 + bytes.len()) == Some(bytes))
    }
    fn delete_file(&mut self, old: &Owned) -> io::Result<()> {
        if let Some(file) = &old.file {
            if self.matches(old.file_atom, 31, 8, file)? {
                self.wire
                    .send(19, 0, words(&[self.wire.root, old.file_atom]))?;
            }
        }
        Ok(())
    }
    fn upload(
        &mut self,
        pixmap: u32,
        surface: &CpuSurface,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let d = surface.dimensions();
        let mut b = words(&[pixmap, self.wire.root]);
        put16(&mut b, u16::try_from(d.width()).map_err(bad)?);
        put16(&mut b, u16::try_from(d.height()).map_err(bad)?);
        self.wire.send(53, self.visual.depth, b)?;
        let bytes = usize::from(self.format.bits_per_pixel / 8);
        let align = usize::from(self.format.scanline_pad / 8);
        let stride = (d.width() as usize * bytes).div_ceil(align) * align;
        if stride + 24 > self.limit || d.height() > i16::MAX as u32 {
            return Err(bad("Wallpaper upload geometry bound"));
        }
        let chunk = ((self.limit - 24) / stride).min(64).max(1);
        for y in (0..d.height()).step_by(chunk) {
            check()?;
            let h = (d.height() - y).min(chunk as u32);
            let mut b = words(&[pixmap, self.gc]);
            for n in [d.width() as u16, h as u16, 0, y as u16] {
                put16(&mut b, n);
            }
            b.extend([0, self.visual.depth, 0, 0]);
            for row in y..y + h {
                let start = b.len();
                for x in 0..d.width() {
                    let p = surface.pixel(x, row).unwrap();
                    let mut value = 0;
                    for (v, mask) in [
                        (p.red, self.visual.red_mask),
                        (p.green, self.visual.green_mask),
                        (p.blue, self.visual.blue_mask),
                    ] {
                        let shift = mask.trailing_zeros();
                        value |= (((u64::from(v) * u64::from(mask >> shift) + 127) / 255) as u32)
                            << shift;
                    }
                    let v = if self.little {
                        value.to_le_bytes()
                    } else {
                        value.to_be_bytes()
                    };
                    b.extend(if self.little {
                        &v[..bytes]
                    } else {
                        &v[4 - bytes..]
                    });
                }
                b.resize(start + stride, 0);
            }
            self.wire.send(72, 2, b)?;
        }
        self.sync()
    }
    fn publish(&mut self, r: &Request, state: &Shared, surface: &CpuSurface) -> io::Result<Value> {
        let frame = r.frame.as_ref().unwrap();
        // Source starts monitor_idx at -1 and increments after each non-primary monitor.
        let file_atom = self.atom(&format!("XFDESKTOP_IMAGE_FILE_{}", frame.index as i64 - 1))?;
        let file = frame
            .file
            .as_ref()
            .map(|p| {
                p.to_str()
                    .filter(|s| s.len() < MAX_FILE && !s.contains('\0'))
                    .ok_or_else(|| bad("Wallpaper filename publication bound"))
                    .map(|s| {
                        let mut b = s.as_bytes().to_vec();
                        b.push(0);
                        b
                    })
            })
            .transpose()?;
        let pixmap = self.pixmaps[usize::from(
            self.owned
                .as_ref()
                .is_some_and(|o| o.pixmap == self.pixmaps[0]),
        )];
        if let Err(e) = self.upload(pixmap, surface, || current(r, state)) {
            let _ = self.wire.send(54, 0, words(&[pixmap]));
            return Err(e);
        }
        let marker = words(&[
            r.lease.manager,
            r.generation as u32,
            (r.generation >> 32) as u32,
            pixmap,
        ]);
        let result = r.receipt.commit(|| {
            self.transaction(|this| {
                current(r, state)?;
                this.ownership()?;
                let old = this.owned.take();
                if let Some(old) = &old {
                    this.delete_file(old)?;
                }
                this.property(this.pixmap_atom, 20, 32, &words(&[pixmap]))?;
                if let Some(file) = &file {
                    this.property(file_atom, 31, 8, file)?;
                } else {
                    this.wire.send(19, 0, words(&[this.wire.root, file_atom]))?;
                }
                this.property(this.marker_atom, 6, 32, &marker)?;
                this.wire.send(2, 0, words(&[this.wire.root, 1, pixmap]))?;
                this.sync()?;
                if let Some(old) = old {
                    this.wire.send(54, 0, words(&[old.pixmap]))?;
                }
                this.owned = Some(Owned {
                    pixmap,
                    marker: marker.clone(),
                    file_atom,
                    file: file.clone(),
                });
                Ok(())
            })
        });
        if let Err(e) = result {
            let _ = self.wire.send(54, 0, words(&[pixmap]));
            return Err(e);
        }
        Ok(
            json!({"state":"published","generation":r.generation,"output":frame.output,"monitor_index":frame.index,"file_property_index":frame.index as i64-1,"pixmap":pixmap,"size":frame.size,"file":frame.file,"encoding":"opaque sRGB working compatibility image"}),
        )
    }
    fn cleanup(&mut self) -> io::Result<()> {
        let Some(old) = self.owned.take() else {
            return Ok(());
        };
        self.transaction(|this| {
            this.ownership()?;
            if this.matches(this.marker_atom, 6, 32, &old.marker)?
                && this.matches(this.pixmap_atom, 20, 32, &words(&[old.pixmap]))?
            {
                this.delete_file(&old)?;
                this.wire
                    .send(19, 0, words(&[this.wire.root, this.pixmap_atom]))?;
                this.wire
                    .send(19, 0, words(&[this.wire.root, this.marker_atom]))?;
                this.wire.send(2, 0, words(&[this.wire.root, 1, 0]))?;
            }
            this.sync()
        })?;
        self.wire.send(54, 0, words(&[old.pixmap]))?;
        self.sync()
    }
}
fn returned(m: BusMessage) -> io::Result<Vec<B>> {
    if m.kind != K::MethodReturn {
        return Err(bad(format!(
            "AccountsService rejected request: {:?}",
            m.error_name
        )));
    }
    Ok(m.body)
}
fn owner(bus: &mut DesktopBusConnection) -> io::Result<String> {
    let body = returned(
        bus.call_timeout(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            vec![B::String(SERVICE.into())],
            WAIT,
        )
        .map_err(bad)?,
    )?;
    match body.as_slice() {
        [B::String(s)] if s.starts_with(':') => Ok(s.clone()),
        _ => Err(bad("AccountsService owner reply")),
    }
}
fn accounts(display: &str, r: &Request, state: &Shared) -> io::Result<Value> {
    use std::os::unix::fs::MetadataExt;
    let file = r
        .frame
        .as_ref()
        .and_then(|f| f.file.as_ref())
        .map(|p| p.to_str().ok_or_else(|| bad("Wallpaper UTF-8 path")))
        .transpose()?
        .unwrap_or("");
    if file.len() >= MAX_FILE || file.contains('\0') {
        return Err(bad("AccountsService filename bound"));
    }
    current(r, state)?;
    let mut wire = NativeWire::connect(display)?;
    if wire.root != r.lease.root || wire.screen != r.lease.screen {
        return Err(bad("AccountsService desktop root changed"));
    }
    let mut selections = vec![];
    for name in [
        format!("_NET_DESKTOP_MANAGER_S{}", r.lease.screen),
        format!("XFDESKTOP_SELECTION_{}", r.lease.screen),
    ] {
        let mut b = vec![];
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name.as_bytes());
        selections.push(wire.request(16, 0, b)?.u32(8)?);
    }
    let mut bus = DesktopBusConnection::connect_system().map_err(bad)?;
    let target = owner(&mut bus)?;
    let mut guard = |bus: &mut DesktopBusConnection| -> io::Result<()> {
        current(r, state)?;
        for a in &selections {
            if wire.request(23, 0, words(&[*a]))?.u32(8)? != r.lease.manager {
                return Err(bad(
                    "Desktop ownership changed before AccountsService request",
                ));
            }
        }
        if owner(bus)? != target {
            return Err(bad("AccountsService owner changed"));
        }
        Ok(())
    };
    guard(&mut bus)?;
    let uid = std::fs::metadata("/proc/self")?.uid();
    let result = returned(
        bus.call_timeout(
            &target,
            "/org/freedesktop/Accounts",
            SERVICE,
            "FindUserById",
            vec![B::I64(i64::from(uid))],
            WAIT,
        )
        .map_err(bad)?,
    )?;
    let path = match result.as_slice() {
        [B::ObjectPath(p)]
            if p.strip_prefix("/org/freedesktop/Accounts/User")
                .is_some_and(|suffix| {
                    !suffix.is_empty()
                        && suffix.len() <= 10
                        && suffix.bytes().all(|b| b.is_ascii_digit())
                }) =>
        {
            p.clone()
        }
        _ => return Err(bad("AccountsService user object reply")),
    };
    guard(&mut bus)?;
    let result = returned(
        bus.call_timeout(
            &target,
            &path,
            "org.freedesktop.DBus.Properties",
            "Set",
            vec![
                B::String(EXTENSION.into()),
                B::String("BackgroundFile".into()),
                B::Variant(Box::new(B::String(file.into()))),
            ],
            WAIT,
        )
        .map_err(bad)?,
    )?;
    if !result.is_empty() {
        return Err(bad("AccountsService property acknowledgement"));
    }
    guard(&mut bus)?;
    Ok(
        json!({"state":"requested","generation":r.generation,"owner":target,"user":path,"file":file}),
    )
}
fn run(display: &str, state: Arc<Shared>) {
    let mut root: Option<Root> = None;
    let mut last_frame: Option<Frame> = None;
    loop {
        let mut pending = state.pending.lock().unwrap();
        while pending.is_none() && !state.stop.load(Ordering::SeqCst) {
            pending = state.wake.wait(pending).unwrap();
        }
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        let r = pending.take().unwrap();
        drop(pending);
        if current(&r, &state).is_err() {
            continue;
        }
        if let (Some(frame), Some(previous), Some(root)) = (&r.frame, &last_frame, root.as_mut()) {
            if frame.same(previous)
                && root.lease.manager == r.lease.manager
                && root.ownership().is_ok()
            {
                continue;
            }
        }
        let result = (|| -> io::Result<Value> {
            let Some(frame) = &r.frame else {
                if let Some(root) = root.as_mut() {
                    r.receipt.commit(|| root.cleanup())?;
                }
                return Ok(json!({"state":"cleared","generation":r.generation}));
            };
            let surface = compose(frame, || current(&r, &state))?;
            if root
                .as_ref()
                .is_none_or(|p| p.lease.manager != r.lease.manager)
            {
                root = Some(Root::connect(display, r.lease)?);
            }
            root.as_mut().unwrap().publish(&r, &state, &surface)
        })();
        if current(&r, &state).is_err() {
            continue;
        }
        let succeeded = result.is_ok();
        state.status.lock().unwrap()["root"] = result.unwrap_or_else(
            |e| json!({"state":"unavailable","generation":r.generation,"error":e.to_string()}),
        );
        state.status.lock().unwrap()["accounts"] = json!({"state":if r.frame.is_some(){"pending"}else{"not-primary"},"generation":r.generation});
        if r.frame.is_some() {
            let result = accounts(display, &r, &state);
            if current(&r, &state).is_ok() {
                if succeeded {
                    last_frame = r.frame.clone();
                }
                state.status.lock().unwrap()["accounts"]=result.unwrap_or_else(|e|json!({"state":"unavailable","generation":r.generation,"error":e.to_string(),"visible_wallpaper_affected":false}));
            }
        } else if succeeded {
            last_frame = None;
        }
    }
    if let Some(root) = root.as_mut() {
        let _ = root.cleanup();
    }
    state.status.lock().unwrap()["stopped"] = json!(true);
}

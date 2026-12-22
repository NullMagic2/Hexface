//! Module: hexface.compositor.color
//! Purpose: Encode a completed working framebuffer once, in coherent physical output regions.
//! Created: 2026-12-08
//! Architecture: Bounded core pixmap tiles bridge the installed SDK's window-only image API.
//! Installed ICC CPU/Vulkan final passes own transforms; typed native snapshots fence presentation.
use crate::color::RgbProfile;
use crate::color_policy::*;
use crate::native_wire::{NativeWire, WORD, put16, put32};
use crate::surface::{CpuSurface, RgbaPixel};
use crate::x11::*;
use crate::{PixelDimensions, PixelRect, VectorTransform};
use std::{io, sync::Arc};
const GET_IMAGE: u8 = 73;
const PUT_IMAGE: u8 = 72;
const Z_PIXMAP: u8 = 2;
const CREATE_GC: u8 = 55;
const FREE_GC: u8 = 60;
const TILE_WIDTH: u16 = 128;
const TILE_HEIGHT: u16 = 64;
const DATA: usize = 32;
const MAX_STATUS_REASON: usize = 256;
const BYTE_BITS: u8 = u8::BITS as u8;
const NATIVE_WORD_BYTES: usize = std::mem::size_of::<u32>();
const CHANNEL_MAX: u64 = u8::MAX as u64;
const STATUS: &[u8] = b"_HEXFACE_COLOR_PRESENTATION";
fn err(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(e)
}
struct PixelFormat {
    depth: u8,
    bytes: usize,
    pad: usize,
    little: bool,
    masks: [u32; 3],
}
impl PixelFormat {
    fn new(x: &X11Connection) -> io::Result<Self> {
        let format = x.image_format().map_err(err)?;
        let visual = format.visual();
        let native = x
            .setup()
            .formats
            .iter()
            .find(|f| f.depth == visual.depth)
            .ok_or_else(|| io::Error::other("Missing native pixel format"))?;
        Ok(Self {
            depth: visual.depth,
            bytes: usize::from(native.bits_per_pixel / BYTE_BITS),
            pad: usize::from(native.scanline_pad / BYTE_BITS),
            little: x.setup().image_little_endian,
            masks: [visual.red_mask, visual.green_mask, visual.blue_mask],
        })
    }
    fn stride(&self, width: u16) -> usize {
        (usize::from(width) * self.bytes).div_ceil(self.pad) * self.pad
    }
    fn decode(&self, width: u16, height: u16, bytes: &[u8]) -> io::Result<CpuSurface> {
        let stride = self.stride(width);
        if bytes.len() != (stride * usize::from(height)).next_multiple_of(WORD) {
            return Err(io::Error::other("Invalid color pixmap payload"));
        }
        let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height));
        for y in 0..usize::from(height) {
            for x in 0..usize::from(width) {
                let offset = y * stride + x * self.bytes;
                let mut raw = [0; NATIVE_WORD_BYTES];
                let value = if self.little {
                    raw[..self.bytes].copy_from_slice(&bytes[offset..offset + self.bytes]);
                    u32::from_le_bytes(raw)
                } else {
                    raw[NATIVE_WORD_BYTES - self.bytes..]
                        .copy_from_slice(&bytes[offset..offset + self.bytes]);
                    u32::from_be_bytes(raw)
                };
                let channels = self.masks.map(|mask| {
                    let maximum = mask >> mask.trailing_zeros();
                    let n = (value & mask) >> mask.trailing_zeros();
                    ((u64::from(n) * CHANNEL_MAX + u64::from(maximum) / 2) / u64::from(maximum))
                        as u8
                });
                pixels.push(RgbaPixel::new(
                    channels[0],
                    channels[1],
                    channels[2],
                    u8::MAX,
                ));
            }
        }
        let dimensions = PixelDimensions::new(width.into(), height.into()).map_err(err)?;
        let mut surface = CpuSurface::new(dimensions, RgbaPixel::BLACK).map_err(err)?;
        for (i, pixel) in pixels.into_iter().enumerate() {
            surface
                .set_pixel(
                    i as u32 % u32::from(width),
                    i as u32 / u32::from(width),
                    pixel,
                )
                .map_err(err)?;
        }
        Ok(surface)
    }
    fn encode(&self, surface: &CpuSurface) -> Vec<u8> {
        let d = surface.dimensions();
        let stride = self.stride(d.width() as u16);
        let mut result = vec![0; stride * d.height() as usize];
        let depth_mask = ((1u64 << self.depth) - 1) as u32;
        for y in 0..d.height() {
            for x in 0..d.width() {
                let p = surface.pixel(x, y).unwrap();
                let mut value = depth_mask & !self.masks.iter().fold(0, |a, m| a | m);
                for (value8, mask) in [p.red, p.green, p.blue].into_iter().zip(self.masks) {
                    let maximum = mask >> mask.trailing_zeros();
                    value |= (((u64::from(value8) * u64::from(maximum) + CHANNEL_MAX / 2)
                        / CHANNEL_MAX) as u32)
                        << mask.trailing_zeros();
                }
                let raw = if self.little {
                    value.to_le_bytes()
                } else {
                    value.to_be_bytes()
                };
                let start = y as usize * stride + x as usize * self.bytes;
                let at = if self.little {
                    0
                } else {
                    NATIVE_WORD_BYTES - self.bytes
                };
                result[start..start + self.bytes].copy_from_slice(&raw[at..at + self.bytes]);
            }
        }
        result
    }
}
pub(super) struct NativeFinal {
    client: ColorClient,
    randr: crate::display_modes::Randr,
    display: String,
    /// The outputs as last read; frames reuse them until the server reports a change.
    outputs: Vec<LiveOutput>,
    output_watch: crate::display_modes::OutputWatch,
    format: PixelFormat,
    pass: FinalPass,
    gc: Option<u32>,
    last_status: Option<serde_json::Value>,
    owner: u32,
    screen: u16,
}
impl NativeFinal {
    pub(super) fn new(display: &str, x: &X11Connection) -> io::Result<Self> {
        Ok(Self {
            client: ColorClient::connect(display, "compositor")?,
            randr: crate::display_modes::Randr::connect(display)?,
            display: display.into(),
            outputs: Vec::new(),
            output_watch: crate::display_modes::OutputWatch::new(display),
            format: PixelFormat::new(x)?,
            pass: FinalPass::default(),
            gc: None,
            last_status: None,
            owner: 0,
            screen: X11Display::parse(display).map_err(err)?.screen,
        })
    }
    pub(super) fn requirement(&mut self) -> (Option<PolicyToken>, bool) {
        let failed = self.client.refresh().is_err();
        if failed {
            self.pass.retire();
        } else {
            self.pass.synchronize(self.client.current.as_deref());
        }
        (
            self.client.current.as_ref().map(|s| s.token),
            failed
                || self
                    .client
                    .current
                    .as_ref()
                    .is_some_and(|s| s.needs_final_pass()),
        )
    }
    pub(super) fn set_owner(&mut self, owner: u32) {
        self.owner = owner;
    }
    fn observe(&mut self, x: &mut X11Connection) -> io::Result<()> {
        if self.output_watch.due() {
            match crate::color_policy::observe_outputs(x, &mut self.randr) {
                Ok(outputs) => self.outputs = outputs,
                Err(e) => {
                    self.output_watch.retry();
                    // A failed read may leave this connection unusable.
                    self.randr = crate::display_modes::Randr::connect(&self.display)?;
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    fn report(&mut self, x: &mut X11Connection, mut value: serde_json::Value) -> io::Result<()> {
        let name =
            X11AtomName::new(format!("_NET_WM_CM_S{}", self.screen).into_bytes()).map_err(err)?;
        let selection = x.intern_atom(&name, false).map_err(err)?.unwrap();
        if x.get_selection_owner(selection)
            .map_err(err)?
            .window
            .map(|w| w.id())
            != Some(self.owner)
        {
            return Err(io::Error::other("Final color compositor ownership lost"));
        }
        value["owner"] = self.owner.into();
        if self.last_status.as_ref() == Some(&value) {
            return Ok(());
        }
        let root = x.peer_window(x.screen().root).map_err(err)?;
        let atom = x
            .intern_atom(&X11AtomName::new(STATUS.to_vec()).map_err(err)?, false)
            .map_err(err)?
            .unwrap();
        let kind = x
            .intern_atom(
                &X11AtomName::new(b"UTF8_STRING".to_vec()).map_err(err)?,
                false,
            )
            .map_err(err)?
            .unwrap();
        x.change_peer_property(
            root,
            atom,
            kind,
            &X11PropertyData::from_bytes(serde_json::to_vec(&value).map_err(err)?).map_err(err)?,
        )
        .map_err(err)?;
        x.synchronize().map_err(err)?;
        self.last_status = Some(value);
        Ok(())
    }
    pub(super) fn apply(
        &mut self,
        w: &mut NativeWire,
        x: &mut X11Connection,
        pixmap: u32,
        width: u16,
        height: u16,
        allocate: impl FnOnce() -> io::Result<u32>,
    ) -> io::Result<bool> {
        let result = self.encode(w, x, pixmap, width, height, allocate);
        match result {
            Ok((ready, status)) => {
                self.report(x, status)?;
                Ok(ready)
            }
            Err(error) => {
                self.pass.retire();
                self.report(
                    x,
                    serde_json::json!({"version":crate::color_policy::VERSION,"state":"deferred","error":error.to_string(),"capture_stage":COLOR_CAPTURE_STAGE,"cache":self.cache_receipt()}),
                )?;
                Ok(false)
            }
        }
    }
    fn encode(
        &mut self,
        w: &mut NativeWire,
        x: &mut X11Connection,
        pixmap: u32,
        width: u16,
        height: u16,
        allocate: impl FnOnce() -> io::Result<u32>,
    ) -> io::Result<(bool, serde_json::Value)> {
        self.client.refresh()?;
        self.pass.synchronize(self.client.current.as_deref());
        let snapshot = self.client.current.clone();
        let Some(snapshot) = snapshot else {
            self.client.refresh()?;
            if self.client.current.is_some() {
                return Err(io::Error::other("Color owner appeared before presentation"));
            }
            return Ok((
                true,
                serde_json::json!({"version":crate::color_policy::VERSION,"state":"working-srgb","token":null,"capture_stage":COLOR_CAPTURE_STAGE,"cache":self.cache_receipt()}),
            ));
        };
        self.observe(x)?;
        if !snapshot.matches_outputs(&self.outputs) {
            return Err(io::Error::other(
                "Color/geometry/scale revision is not coherent",
            ));
        }
        for a in &snapshot.plan.outputs {
            for b in &snapshot.plan.outputs {
                if a.output.id != b.output.id
                    && a.output.bounds.intersection(b.output.bounds).is_some()
                    && a.profile != b.profile
                {
                    return Err(io::Error::other(
                        "Cloned/overlapping outputs have incompatible profiles",
                    ));
                }
            }
        }
        let root = PixelRect::new(0, 0, width.into(), height.into()).map_err(err)?;
        let mut regions = Vec::new();
        let mut cpu_work = 0u64;
        for output in &snapshot.plan.outputs {
            if let Some(profile) = output
                .profile
                .and_then(|id| snapshot.plan.profiles.get(&id))
            {
                if let Some(region) = output.output.bounds.intersection(root) {
                    if regions.iter().any(|(p, r): &(&OutputPolicy, PixelRect)| {
                        p.profile == output.profile && *r == region
                    }) {
                        continue;
                    }
                    cpu_work = cpu_work.saturating_add(
                        u64::from(region.width())
                            .saturating_mul(u64::from(region.height()))
                            .saturating_mul(profile.profile().inverse_work().per_pixel),
                    );
                    regions.push((output, region));
                }
            }
        }
        let cpu_admitted = cpu_work <= crate::icc::MAX_ICC_CPU_INVERSE_WORK;
        if snapshot.plan.renderer == FinalBackend::Cpu && !cpu_admitted {
            return Err(io::Error::other(
                "Aggregate final-frame CPU inverse work exceeds the installed SDK limit",
            ));
        }
        let mut warnings = Vec::new();
        for output in &snapshot.plan.outputs {
            if output.state.starts_with("unavailable:") || output.state.starts_with("ambiguous:") {
                warnings.push(serde_json::json!({"output":output.output.id,"state":output.state.chars().take(MAX_STATUS_REASON).collect::<String>(),"fallback":"working-srgb"}));
            }
        }
        let mut executions = std::collections::BTreeSet::new();
        if snapshot.needs_final_pass() {
            if self.gc.is_none() {
                let id = allocate()?;
                let mut b = Vec::new();
                put32(&mut b, id);
                put32(&mut b, pixmap);
                put32(&mut b, 0);
                w.send(CREATE_GC, 0, b)?;
                self.gc = Some(id);
            }
            for y in (0..height).step_by(TILE_HEIGHT as usize) {
                for x0 in (0..width).step_by(TILE_WIDTH as usize) {
                    let tw = TILE_WIDTH.min(width - x0);
                    let th = TILE_HEIGHT.min(height - y);
                    let mut b = Vec::new();
                    put32(&mut b, pixmap);
                    put16(&mut b, x0);
                    put16(&mut b, y);
                    put16(&mut b, tw);
                    put16(&mut b, th);
                    put32(&mut b, u32::MAX);
                    let reply = w.request(GET_IMAGE, Z_PIXMAP, b)?;
                    if reply.0[1] != self.format.depth {
                        return Err(io::Error::other("Color pixmap depth changed"));
                    }
                    let original = self.format.decode(tw, th, &reply.0[DATA..])?;
                    let mut final_tile = original.clone();
                    let tile =
                        PixelRect::new(x0.into(), y.into(), tw.into(), th.into()).map_err(err)?;
                    for (output, bounds) in &regions {
                        let Some(region) = bounds.intersection(tile) else {
                            continue;
                        };
                        if output.profile.is_none() {
                            continue;
                        }
                        let binding = snapshot.bind_output(output.output.id)?;
                        let local_x = (region.x() - tile.x()) as u32;
                        let local_y = (region.y() - tile.y()) as u32;
                        let dims =
                            PixelDimensions::new(region.width(), region.height()).map_err(err)?;
                        let mut part = CpuSurface::new(dims, RgbaPixel::BLACK).map_err(err)?;
                        for py in 0..region.height() {
                            for px in 0..region.width() {
                                part.set_pixel(
                                    px,
                                    py,
                                    original.pixel(local_x + px, local_y + py).unwrap(),
                                )
                                .map_err(err)?;
                            }
                        }
                        let frame = if snapshot.plan.renderer == FinalBackend::Cpu {
                            self.pass.encode(
                                WorkingFrame {
                                    pixels: part,
                                    source: RgbProfile::Srgb,
                                },
                                &binding,
                            )?
                        } else {
                            let scene = image_scene(part)?;
                            self.pass.scene(&scene, &binding, snapshot.plan.renderer)?
                        };
                        if frame.execution == "cpu" && !cpu_admitted {
                            return Err(io::Error::other(
                                "CPU fallback exceeds aggregate final-frame inverse work",
                            ));
                        }
                        executions.insert(frame.execution);
                        for py in 0..region.height() {
                            for px in 0..region.width() {
                                final_tile
                                    .set_pixel(
                                        local_x + px,
                                        local_y + py,
                                        frame.pixels.pixel(px, py).unwrap(),
                                    )
                                    .map_err(err)?;
                            }
                        }
                    }
                    let mut b = Vec::new();
                    put32(&mut b, pixmap);
                    put32(&mut b, self.gc.unwrap());
                    put16(&mut b, tw);
                    put16(&mut b, th);
                    put16(&mut b, x0);
                    put16(&mut b, y);
                    b.extend([0, self.format.depth, 0, 0]);
                    b.extend(self.format.encode(&final_tile));
                    w.send(PUT_IMAGE, Z_PIXMAP, b)?;
                }
            }
        }
        self.client.refresh()?;
        self.observe(x)?;
        if self.client.current.as_ref().map(|s| s.token) != Some(snapshot.token)
            || !snapshot.matches_outputs(&self.outputs)
        {
            return Err(io::Error::other(
                "Color frame superseded before presentation",
            ));
        }
        self.client.acknowledge(None)?;
        Ok((
            true,
            serde_json::json!({"version":crate::color_policy::VERSION,"state":"complete","token":snapshot.token.words(),"backend":snapshot.plan.renderer.name(),"execution":executions,"stage":"one final ICC encode after working-sRGB composition","capture_stage":COLOR_CAPTURE_STAGE,"reference_tolerance_rgb8":COLOR_SAMPLE_TOLERANCE_RGB8,"intent":"relative-colorimetric","cache":self.cache_receipt(),"composition":"per physical output; conflicting clones refused","warnings":warnings}),
        ))
    }
    fn cache_receipt(&self) -> serde_json::Value {
        let state = self.pass.cache_state();
        serde_json::json!({"generation":state.generation,"colors":state.colors,"packed_profiles":state.packed_profiles,"retained_profile":state.retained_profile})
    }
    pub(super) fn owns_gc(&self, gc: u32) -> bool {
        self.gc == Some(gc)
    }
    pub(super) fn retire(&mut self, w: &mut NativeWire) {
        self.pass.retire();
        if let Some(gc) = self.gc.take() {
            let _ = w.send(FREE_GC, 0, gc.to_le_bytes().to_vec());
        }
    }
}
fn image_scene(pixels: CpuSurface) -> io::Result<crate::vector_render::VectorScene> {
    use crate::vector_path::*;
    use crate::vector_render::*;
    let dims = pixels.dimensions();
    let width = f64::from(dims.width());
    let height = f64::from(dims.height());
    let point = |x, y| PathPoint::new(x, y).map_err(err);
    let path = PathSnapshot::from_commands(vec![
        PathCommand::Move(point(0.0, 0.0)?),
        PathCommand::Line(point(width, 0.0)?),
        PathCommand::Line(point(width, height)?),
        PathCommand::Line(point(0.0, height)?),
        PathCommand::Close,
    ])
    .map_err(err)?
    .flatten(FlattenOptions::default())
    .map_err(err)?;
    let image = VectorImagePaint::new(
        Arc::new(crate::image::ImagePixels::new(pixels, RgbProfile::Srgb)),
        dims.bounds(),
        VectorTransform::IDENTITY,
        VectorImageExtend::Transparent,
        VectorImageFilter::Nearest,
        VectorImageInterpolation::EncodedSource,
    )
    .map_err(err)?;
    VectorScene::prepare_paints(
        dims,
        RgbaPixel::TRANSPARENT,
        RgbProfile::Srgb,
        VectorCoverage::Center,
        &[VectorPaintFill {
            path: Arc::new(path),
            rule: PathFillRule::NonZero,
            paint: VectorPaint::Image(image),
        }],
    )
    .map_err(err)
}

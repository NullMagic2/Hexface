//! Module: hexface.density_resources
//! Purpose: Bind application raster work and icon variants to current native density targets.
//! Created: 2026-12-08
//! Architecture: Installed SDK windows retain backing/upload authority. Application tickets fence
//! queued preview completion; physical variant selection and SDK resampling retain logical size.
use crate::color::RgbProfile;
use crate::geometry::{PixelDimensions, PixelRect};
use crate::image::{ImagePixels, ImageSnapshot};
use crate::scaling::ScaleFactor;
use crate::surface::{CpuSurface, RgbaPixel};
use std::cell::Cell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
const MAX_ASSET_EDGE: u32 = 4096;
const OVERLAY_DIVISOR: u32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RasterTarget {
    window: u32,
    parent: u32,
    bounds: PixelRect,
    scale: ScaleFactor,
}

impl RasterTarget {
    pub fn new(
        window: u32,
        parent: u32,
        bounds: PixelRect,
        scale: ScaleFactor,
    ) -> io::Result<Self> {
        if window == 0
            || bounds.is_empty()
            || bounds.width() > u32::from(u16::MAX)
            || bounds.height() > u32::from(u16::MAX)
        {
            return Err(io::Error::other("Invalid native raster target"));
        }
        Ok(Self {
            window,
            parent,
            bounds,
            scale,
        })
    }
}

#[derive(Clone, Debug)]
pub struct RasterTicket {
    owner: Rc<()>,
    target: RasterTarget,
    generation: u64,
}

#[derive(Default)]
pub struct ResourceEpoch {
    owner: Rc<()>,
    target: Cell<Option<RasterTarget>>,
    generation: Cell<u64>,
}

impl ResourceEpoch {
    pub fn bind(&self, target: RasterTarget) -> io::Result<bool> {
        if self.target.get() == Some(target) {
            return Ok(false);
        }
        self.target.set(None);
        let generation = self
            .generation
            .get()
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Raster generation exhausted"))?;
        self.target.set(Some(target));
        self.generation.set(generation);
        Ok(true)
    }

    pub fn ticket(&self) -> Option<RasterTicket> {
        self.target.get().map(|target| RasterTicket {
            owner: self.owner.clone(),
            target,
            generation: self.generation.get(),
        })
    }

    pub fn accepts(&self, ticket: &RasterTicket) -> bool {
        Rc::ptr_eq(&self.owner, &ticket.owner)
            && self.target.get() == Some(ticket.target)
            && self.generation.get() == ticket.generation
    }

    pub fn retire(&self) {
        self.target.set(None);
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }
}

pub fn physical_edge(logical: u32, scale: ScaleFactor) -> io::Result<u32> {
    let bounds = PixelRect::new(0, 0, logical, logical).map_err(io::Error::other)?;
    let target = scale.damage_rect(bounds).map_err(io::Error::other)?;
    let edge = target.width().max(target.height());
    if logical == 0 || edge == 0 || edge > MAX_ASSET_EDGE {
        return Err(io::Error::other("Asset dimensions outside bound"));
    }
    Ok(edge)
}

/// Prefer the smallest variant with detail in both axes; when none is sufficient, retain
/// the largest useful short axis rather than stretching the closest low-resolution variant.
pub fn raster_variant(dimensions: &[[u32; 2]], physical: u32) -> Option<usize> {
    if physical == 0 || physical > MAX_ASSET_EDGE {
        return None;
    }
    let valid = dimensions
        .iter()
        .enumerate()
        .filter(|(_, d)| d[0] > 0 && d[1] > 0 && d[0] <= MAX_ASSET_EDGE && d[1] <= MAX_ASSET_EDGE);
    let adequate = valid
        .clone()
        .filter(|(_, d)| d[0] >= physical && d[1] >= physical)
        .min_by_key(|(i, d)| (u64::from(d[0]) * u64::from(d[1]), d[0].abs_diff(d[1]), *i));
    adequate
        .or_else(|| {
            valid.max_by_key(|(i, d)| {
                (
                    d[0].min(d[1]),
                    u64::from(d[0]) * u64::from(d[1]),
                    std::cmp::Reverse(*i),
                )
            })
        })
        .map(|(i, _)| i)
}

pub fn compose_raster(
    base: &CpuSurface,
    overlay: Option<&CpuSurface>,
    edge: u32,
) -> Result<CpuSurface, Box<dyn std::error::Error>> {
    if edge == 0 || edge > MAX_ASSET_EDGE {
        return Err("Asset dimensions outside bound".into());
    }
    let mut output = fit_raster(base, edge)?;
    if let Some(overlay) = overlay {
        let overlay = fit_raster(overlay, (edge / OVERLAY_DIVISOR).max(1))?;
        let side = overlay.dimensions().width();
        let bounds = PixelRect::new(i64::from(edge - side), i64::from(edge - side), side, side)?;
        let snapshot =
            ImageSnapshot::from_pixels(Arc::new(ImagePixels::new(overlay, RgbProfile::Srgb)));
        snapshot.paint(&mut output, bounds, bounds, RgbProfile::Srgb)?;
    }
    Ok(output)
}

/// Draws a pale icon without colours, as made for dark panels, in a dark ink. The darker its
/// parts were, the more transparent they get. Gives nothing for any other icon.
pub fn inked(source: &CpuSurface, ink: RgbaPixel) -> Option<CpuSurface> {
    const MOST_COLOUR: u8 = 24;
    const LEAST_LIGHT: u64 = 160;
    const FULL: u64 = 255;
    let light = |p: &RgbaPixel| (u64::from(p.red) + u64::from(p.green) + u64::from(p.blue)) / 3;
    let (mut opacity, mut total, mut most) = (0, 0, 0);
    for pixel in source.pixels() {
        let alpha = u64::from(pixel.alpha);
        let channels = [pixel.red, pixel.green, pixel.blue];
        let spread = channels.iter().max()? - channels.iter().min()?;
        if alpha > FULL / 4 && spread > MOST_COLOUR {
            return None;
        }
        opacity += alpha;
        total += alpha * light(pixel);
        most = most.max(alpha * light(pixel));
    }
    if opacity == 0 || total / opacity < LEAST_LIGHT {
        return None;
    }
    let mut inked = source.clone();
    let width = source.dimensions().width();
    for (at, pixel) in (0..).zip(source.pixels()) {
        let alpha = u64::from(pixel.alpha) * light(pixel) * FULL / most;
        let pixel = RgbaPixel::new(ink.red, ink.green, ink.blue, alpha as u8);
        inked.set_pixel(at % width, at / width, pixel).ok()?;
    }
    Some(inked)
}

fn fit_raster(source: &CpuSurface, edge: u32) -> Result<CpuSurface, Box<dyn std::error::Error>> {
    let dimensions = source.dimensions();
    let maximum = dimensions.width().max(dimensions.height());
    let fitted = PixelDimensions::new(
        ((u64::from(dimensions.width()) * u64::from(edge)) / u64::from(maximum)).max(1) as u32,
        ((u64::from(dimensions.height()) * u64::from(edge)) / u64::from(maximum)).max(1) as u32,
    )?;
    let mut snapshot =
        ImageSnapshot::from_pixels(Arc::new(ImagePixels::new(source.clone(), RgbProfile::Srgb)));
    snapshot.logical_dimensions = Some(fitted);
    let mut surface = CpuSurface::new(PixelDimensions::new(edge, edge)?, RgbaPixel::TRANSPARENT)?;
    snapshot.paint(
        &mut surface,
        PixelRect::new(0, 0, edge, edge)?,
        PixelRect::new(0, 0, edge, edge)?,
        RgbProfile::Srgb,
    )?;
    Ok(surface)
}

/// File SVGs retain vector detail at the current output; bitmap sources retain their original
/// pixels/profile for the SDK's density resampler. Files are bounded before and during reads.
pub fn file_asset(
    path: &std::path::Path,
    logical_edge: u32,
    scale: ScaleFactor,
) -> Result<(Arc<ImagePixels>, PixelDimensions), Box<dyn std::error::Error>> {
    file_asset_with_options(path, logical_edge, scale, Default::default())
}

pub(crate) fn file_asset_with_options(
    path: &std::path::Path,
    logical_edge: u32,
    scale: ScaleFactor,
    options: crate::png::PngDecodeOptions,
) -> Result<(Arc<ImagePixels>, PixelDimensions), Box<dyn std::error::Error>> {
    use std::io::Read;
    const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err("Asset file outside bound".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("Asset file outside bound".into());
    }
    if crate::svg::is_svg(&bytes) {
        let document = crate::svg::SvgDocument::parse(&bytes)?;
        let (width, height) = document.intrinsic_size();
        let maximum = width.max(height);
        let logical = PixelDimensions::new(
            (width / maximum * f64::from(logical_edge)).round().max(1.0) as u32,
            (height / maximum * f64::from(logical_edge))
                .round()
                .max(1.0) as u32,
        )?;
        let physical = physical_edge(logical_edge, scale)?;
        let width = (width / maximum * f64::from(physical)).ceil().max(1.0) as u32;
        let height = (height / maximum * f64::from(physical)).ceil().max(1.0) as u32;
        return Ok((Arc::new(document.render(width, height, None)?), logical));
    }
    let decoded = crate::image::decode_image_bytes(&bytes, options).or_else(|_| {
        // Common icons mix colour notes that exclude each other. GTK ignores all of them.
        let options = crate::png::PngDecodeOptions {
            max_bytes: options.max_bytes,
            max_decoded_bytes: options.max_decoded_bytes,
            ..crate::png::PngDecodeOptions::pixbuf()
        };
        crate::image::decode_image_bytes(&bytes, options)
    });
    let pixels = decoded?;
    let size = pixels.dimensions();
    let maximum = size.width().max(size.height());
    let logical = PixelDimensions::new(
        (u64::from(size.width()) * u64::from(logical_edge) / u64::from(maximum)).max(1) as u32,
        (u64::from(size.height()) * u64::from(logical_edge) / u64::from(maximum)).max(1) as u32,
    )?;
    physical_edge(logical_edge, scale)?;
    Ok((pixels, logical))
}

/// Drop geometry is physical; the insertion line remains two logical pixels after rebinding.
pub fn drag_marker(
    marker: PixelRect,
    panel: PixelRect,
    horizontal: bool,
    scale: ScaleFactor,
) -> io::Result<PixelRect> {
    const LOGICAL_THICKNESS: u32 = 2;
    let thickness = physical_edge(LOGICAL_THICKNESS, scale)?;
    if horizontal {
        let width = thickness.min(panel.width());
        PixelRect::new(
            marker
                .x()
                .clamp(panel.x(), panel.right() - i64::from(width)),
            marker.y(),
            width,
            marker.height(),
        )
        .map_err(io::Error::other)
    } else {
        let height = thickness.min(panel.height());
        PixelRect::new(
            marker.x(),
            marker
                .y()
                .clamp(panel.y(), panel.bottom() - i64::from(height)),
            marker.width(),
            height,
        )
        .map_err(io::Error::other)
    }
}

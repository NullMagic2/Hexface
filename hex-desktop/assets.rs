//! Module: hexface.hex_desktop.assets
//! Purpose: Keep desktop assets in declared working color and rasterize vectors at native density.
//! Created: 2026-12-10
//! Architecture: Installed SDK codecs own embedded metadata and bounded SVG rendering. All
//! desktop consumers publish sRGB working pixels; only the shared compositor encodes outputs.
use super::Result;
use crate::{
    color::{ProfiledColor, RgbProfile},
    image::ImagePixels,
};
use std::sync::Arc;
pub const MAX_RASTER_EDGE: u32 = 4096;
pub const DEFAULT_ICON_EDGE: u32 = 64;
pub const MAX_ICON_RASTER_EDGE: u32 = 1024;

pub fn working(pixels: Arc<ImagePixels>) -> Result<Arc<ImagePixels>> {
    if pixels.profile() == RgbProfile::Srgb {
        return Ok(pixels);
    }
    let mut surface = pixels.surface().clone();
    for y in 0..pixels.dimensions().height() {
        for x in 0..pixels.dimensions().width() {
            let pixel = pixels.surface().pixel(x, y).ok_or("Missing asset pixel")?;
            surface.set_pixel(
                x,
                y,
                ProfiledColor::from_pixel(pixel, pixels.profile())
                    .convert(RgbProfile::Srgb)
                    .color
                    .to_pixel(),
            )?;
        }
    }
    Ok(Arc::new(ImagePixels::new(surface, RgbProfile::Srgb)))
}

pub fn decode(
    bytes: &[u8],
    options: crate::png::PngDecodeOptions,
    edge: Option<u32>,
) -> Result<Arc<ImagePixels>> {
    reject_unsupported_metadata(bytes)?;
    if let Some(edge) = edge {
        if edge == 0 || edge > MAX_RASTER_EDGE {
            return Err("Desktop raster edge outside budget".into());
        }
        if crate::svg::is_svg(bytes) {
            let svg = crate::svg::SvgDocument::parse(bytes)?;
            let (w, h) = svg.intrinsic_size();
            if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
                return Err("Invalid vector dimensions".into());
            }
            let maximum = w.max(h);
            let width = (w / maximum * f64::from(edge)).ceil().max(1.0) as u32;
            let height = (h / maximum * f64::from(edge)).ceil().max(1.0) as u32;
            if u64::from(width) * u64::from(height) * 4 > options.max_decoded_bytes as u64 {
                return Err("Desktop vector raster exceeds byte budget".into());
            }
            return working(Arc::new(svg.render(width, height, None)?));
        }
    }
    // Bitmap codecs retain their installed hard limit; the larger budget above belongs
    // only to bounded native vector rendering and must not invalidate PNG options.
    let options = crate::png::PngDecodeOptions {
        max_decoded_bytes: options.max_decoded_bytes.min(crate::png::MAX_PNG_BYTES),
        ..options
    };
    let decoded=match crate::image::decode_image_bytes(bytes,options){
        Ok(decoded)=>decoded,
        Err(crate::image::ImageError::Png(crate::png::PngDecodeError::UnsupportedIccIntent(_)))=>return Err("Embedded PNG ICC rendering intent is unsupported. Choose an sRGB or relative-colorimetric image.".into()),
        Err(error)=>return Err(error.into()),
    };
    working(decoded.first_frame())
}

pub fn physical_edge(logical: u32, scale: crate::ScaleFactor) -> Result<u32> {
    Ok(crate::density_resources::physical_edge(logical, scale)?)
}

// The installed JPEG decoder has no embedded ICC transform. Refuse marked input rather
// than silently relabeling its samples as sRGB. EXIF/orientation remains the loader's policy.
fn reject_unsupported_metadata(bytes: &[u8]) -> Result<()> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return Ok(());
    }
    let mut at = 2;
    while at + 1 < bytes.len() && bytes[at] == 0xff {
        while at < bytes.len() && bytes[at] == 0xff {
            at += 1;
        }
        let Some(&marker) = bytes.get(at) else {
            break;
        };
        at += 1;
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let Some(size) = bytes.get(at..at + 2) else {
            break;
        };
        let size = u16::from_be_bytes(size.try_into()?) as usize;
        if size < 2 {
            break;
        }
        let Some(data) = bytes.get(at + 2..at + size) else {
            break;
        };
        if marker == 0xe2 && data.starts_with(b"ICC_PROFILE\0") {
            return Err(
                "JPEG embedded ICC conversion is unavailable in the installed decoder".into(),
            );
        }
        at += size;
    }
    Ok(())
}

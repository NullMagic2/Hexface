//! Module: hexface.hex_desktop.backdrop
//! Purpose: Typed source background colors and checked physical wallpaper placement.
//! Created: 2026-12-09
//! Architecture: Colors are sRGB working samples. Gradients use exact linear-light transfer
//! and deterministic nearest quantization, rather than upstream fast-pow/random dithering.
//! Source gradient canvases are opaque RGB24; solid colors retain alpha, transparent is zero.
use super::Result;
use crate::color::RgbProfile;
use crate::png::{PngEncodeOptions, encode_png_rgba};
use crate::{
    ScaleFactor,
    geometry::PixelDimensions,
    surface::{CpuSurface, RgbaPixel},
};
pub const MAX_EDGE: u32 = crate::geometry::MAX_PIXEL_DIMENSION;
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;
pub fn dimensions(width: u32, height: u32) -> Result<PixelDimensions> {
    if width == 0
        || height == 0
        || width > MAX_EDGE
        || height > MAX_EDGE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err("Desktop image geometry exceeds its supported budget".into());
    }
    Ok(PixelDimensions::new(width, height)?)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorStyle {
    Solid,
    Horizontal,
    Vertical,
    Transparent,
}
impl TryFrom<i32> for ColorStyle {
    type Error = Box<dyn std::error::Error>;
    fn try_from(value: i32) -> Result<Self> {
        match value {
            0 => Ok(Self::Solid),
            1 => Ok(Self::Horizontal),
            2 => Ok(Self::Vertical),
            3 => Ok(Self::Transparent),
            _ => Err("Invalid desktop color style".into()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub(super) [f64; 4]);
impl Color {
    pub fn new(value: [f64; 4]) -> Result<Self> {
        if value
            .iter()
            .all(|n| n.is_finite() && (0.0..=1.0).contains(n))
        {
            Ok(Self(value))
        } else {
            Err("Invalid desktop RGBA color".into())
        }
    }
    pub fn pixel(self) -> RgbaPixel {
        let c = self.0.map(|v| (v * 255.0).round() as u8);
        RgbaPixel::new(c[0], c[1], c[2], c[3])
    }
    pub fn css(self) -> String {
        format!(
            "rgba({},{},{},{})",
            self.0[0] * 255.0,
            self.0[1] * 255.0,
            self.0[2] * 255.0,
            self.0[3]
        )
    }
}
pub fn gradient_sample(
    first: Color,
    second: Color,
    position: u32,
    length: u32,
) -> Result<RgbaPixel> {
    if length == 0 || position >= length {
        return Err("Invalid gradient coordinate".into());
    }
    let decode = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let encode = |c: f64| {
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let t = f64::from(position) / f64::from(length);
    let channel = |i| {
        (encode(decode(first.0[i]) * (1.0 - t) + decode(second.0[i]) * t).clamp(0.0, 1.0) * 255.0)
            .round() as u8
    };
    Ok(RgbaPixel::new(channel(0), channel(1), channel(2), 255))
}
/// One physical-pixel strip stretches only along the constant axis. No output-sized buffer.
pub fn gradient_png(
    style: ColorStyle,
    first: Color,
    second: Color,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    dimensions(width, height)?;
    let (w, h) = match style {
        ColorStyle::Horizontal => (width, 1),
        ColorStyle::Vertical => (1, height),
        _ => return Err("Color style is not a gradient".into()),
    };
    let length = w.max(h);
    let mut surface = CpuSurface::new(dimensions(w, h)?, RgbaPixel::TRANSPARENT)?;
    for i in 0..length {
        surface.set_pixel(
            if w > 1 { i } else { 0 },
            if h > 1 { i } else { 0 },
            gradient_sample(first, second, i, length)?,
        )?;
    }
    Ok(encode_png_rgba(
        surface.dimensions(),
        surface.pixels(),
        RgbProfile::Srgb,
        PngEncodeOptions::default(),
    )?
    .into_bytes())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageStyle {
    None,
    Centered,
    Tiled,
    Stretched,
    Scaled,
    Zoomed,
    Spanning,
}
impl TryFrom<i32> for ImageStyle {
    type Error = Box<dyn std::error::Error>;
    fn try_from(value: i32) -> Result<Self> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Centered),
            2 => Ok(Self::Tiled),
            3 => Ok(Self::Stretched),
            4 => Ok(Self::Scaled),
            5 => Ok(Self::Zoomed),
            6 => Ok(Self::Spanning),
            _ => Err("Invalid desktop image style".into()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
    pub tiled: bool,
}
impl Placement {
    pub fn solve(style: ImageStyle, source: [u32; 2], target: [u32; 2]) -> Result<Option<Self>> {
        dimensions(target[0], target[1])?;
        if style == ImageStyle::None {
            return Ok(None);
        }
        dimensions(source[0], source[1])?;
        let [iw, ih] = source.map(i64::from);
        let [w, h] = target.map(i64::from);
        let result = match style {
            ImageStyle::Centered => Self {
                x: (w - iw) / 2,
                y: (h - ih) / 2,
                width: source[0],
                height: source[1],
                tiled: false,
            },
            ImageStyle::Tiled => Self {
                x: 0,
                y: 0,
                width: source[0],
                height: source[1],
                tiled: true,
            },
            ImageStyle::Stretched => Self {
                x: 0,
                y: 0,
                width: target[0],
                height: target[1],
                tiled: false,
            },
            ImageStyle::Scaled | ImageStyle::Zoomed | ImageStyle::Spanning => {
                // Choose the ratio using exact cross products; source loader truncates
                // its requested scaled raster to integral dimensions before centering.
                let width_ratio = w * ih <= h * iw;
                let use_width = if style == ImageStyle::Scaled {
                    width_ratio
                } else {
                    !width_ratio
                };
                let (n, d) = if use_width { (w, iw) } else { (h, ih) };
                let rw = (iw * n / d).max(1);
                let rh = (ih * n / d).max(1);
                if rw > i64::from(u32::MAX) || rh > i64::from(u32::MAX) {
                    return Err("Scaled desktop image exceeds its geometry budget".into());
                }
                Self {
                    x: (w - rw) / 2,
                    y: (h - rh) / 2,
                    width: rw as u32,
                    height: rh as u32,
                    tiled: false,
                }
            }
            ImageStyle::None => unreachable!(),
        };
        Ok(Some(result))
    }
    pub fn size_css(self, scale: ScaleFactor) -> String {
        format!(
            "{}px {}px",
            logical(self.width as f64, scale),
            logical(self.height as f64, scale)
        )
    }
    pub fn position_css(self, scale: ScaleFactor) -> String {
        format!(
            "{}px {}px",
            logical(self.x as f64, scale),
            logical(self.y as f64, scale)
        )
    }
}
pub fn logical(value: f64, scale: ScaleFactor) -> f64 {
    value * f64::from(scale.denominator()) / f64::from(scale.numerator())
}

/// Bounded TIFF IFD0 Orientation, carried by JPEG APP1 Exif or PNG eXIf.
pub fn orientation(bytes: &[u8]) -> Result<u16> {
    if bytes.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        while at < bytes.len() {
            if bytes[at] != 0xff {
                return Err("Malformed JPEG metadata marker".into());
            }
            while bytes.get(at) == Some(&0xff) {
                at += 1;
            }
            let marker = *bytes.get(at).ok_or("Truncated JPEG marker")?;
            at += 1;
            if matches!(marker, 0xda | 0xd9) {
                break;
            }
            if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
                continue;
            }
            let raw = bytes.get(at..at + 2).ok_or("Truncated JPEG segment")?;
            let len = usize::from(u16::from_be_bytes(raw.try_into()?));
            if len < 2 {
                return Err("Invalid JPEG segment size".into());
            }
            let segment = bytes
                .get(at + 2..at + len)
                .ok_or("Truncated JPEG segment data")?;
            if marker == 0xe1 && segment.starts_with(b"Exif\0\0") {
                return tiff_orientation(&segment[6..]);
            }
            at = at.checked_add(len).ok_or("JPEG metadata overflow")?;
        }
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut at = 8;
        while at < bytes.len() {
            let header = bytes.get(at..at + 8).ok_or("Truncated PNG chunk")?;
            let len = u32::from_be_bytes(header[..4].try_into()?) as usize;
            let end = at
                .checked_add(12)
                .and_then(|a| a.checked_add(len))
                .ok_or("PNG metadata overflow")?;
            let chunk = bytes
                .get(at + 8..end - 4)
                .ok_or("Truncated PNG chunk data")?;
            if &header[4..8] == b"eXIf" {
                return tiff_orientation(chunk);
            }
            at = end;
            if &header[4..8] == b"IEND" {
                break;
            }
        }
    }
    Ok(1)
}
fn tiff_orientation(bytes: &[u8]) -> Result<u16> {
    let little = match bytes.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return Err("Invalid Exif byte order".into()),
    };
    let short = |at: usize| -> Result<u16> {
        let b = bytes
            .get(at..at + 2)
            .ok_or("Truncated Exif short")?
            .try_into()?;
        Ok(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let word = |at: usize| -> Result<u32> {
        let b = bytes
            .get(at..at + 4)
            .ok_or("Truncated Exif word")?
            .try_into()?;
        Ok(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    if short(2)? != 42 {
        return Err("Invalid Exif TIFF signature".into());
    }
    let offset = word(4)? as usize;
    let count = usize::from(short(offset)?);
    if count > 1024 {
        return Err("Exif directory exceeds its entry budget".into());
    }
    for i in 0..count {
        let at = offset
            .checked_add(2 + i * 12)
            .ok_or("Exif directory overflow")?;
        if short(at)? == 0x112 {
            if short(at + 2)? != 3 || word(at + 4)? != 1 {
                return Err("Invalid Exif orientation type/count".into());
            }
            let value = short(at + 8)?;
            if !(1..=8).contains(&value) {
                return Err("Invalid Exif orientation value".into());
            }
            return Ok(value);
        }
    }
    Ok(1)
}
pub fn oriented(
    source: &crate::image::ImagePixels,
    orientation: u16,
) -> Result<crate::image::ImagePixels> {
    if !(1..=8).contains(&orientation) {
        return Err("Invalid image orientation".into());
    }
    let size = source.dimensions();
    let (w, h) = (size.width(), size.height());
    let (rw, rh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut result = CpuSurface::new(dimensions(rw, rh)?, RgbaPixel::TRANSPARENT)?;
    for y in 0..rh {
        for x in 0..rw {
            let (sx, sy) = match orientation {
                1 => (x, y),
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => unreachable!(),
            };
            result.set_pixel(
                x,
                y,
                source
                    .surface()
                    .pixel(sx, sy)
                    .ok_or("Orientation sample out of bounds")?,
            )?;
        }
    }
    Ok(crate::image::ImagePixels::new(result, source.profile()))
}

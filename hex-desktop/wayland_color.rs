//! Module: hexface.hex_desktop.wayland_color
//! Purpose: Build declared working-sRGB wallpaper frames without taking compositor output ownership.
//! Created: 2026-12-11
//! Architecture: Existing placement and public SDK profiled compositing preserve source alpha;
//! the native surface/color receipt owns publication. No output ICC, LUT or X11 root API is used.
use super::{
    Result,
    backdrop::{ImageStyle, Placement},
};
use crate::{
    color::{ProfiledColor, RgbProfile},
    image::ImagePixels,
    surface::RgbaPixel,
    wayland::Configure,
};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct WorkingFrame {
    pixels: Vec<u32>,
    logical_size: [u32; 2],
    buffer_size: [u32; 2],
}

impl WorkingFrame {
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub(crate) fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    pub fn profile(&self) -> RgbProfile {
        RgbProfile::Srgb
    }

    pub fn status(&self) -> Value {
        json!({"working_profile":"sRGB","buffer_format":"premultiplied ARGB8888",
            "logical_size":self.logical_size,"buffer_pixels":self.buffer_size,
            "output_owner":"compositor","client_output_icc_encode":false,
            "x11_root_publication":false,"claim":"working encoding only; compositor protocol observation qualifies managed output"})
    }
}

fn premultiplied_argb(pixel: RgbaPixel) -> u32 {
    const MAX_CHANNEL: u32 = 255;
    const ROUND_CHANNEL: u32 = MAX_CHANNEL / 2;
    let alpha = u32::from(pixel.alpha);
    let channel = |n: u8| (u32::from(n) * alpha + ROUND_CHANNEL) / MAX_CHANNEL;
    (alpha << 24) | (channel(pixel.red) << 16) | (channel(pixel.green) << 8) | channel(pixel.blue)
}

/// Source pixels are tagged working colors. Device-encoded buffers cannot enter this API.
/// The compositor may transform this declared sRGB image differently for each output.
pub fn render(
    ticket: &Configure,
    background: RgbaPixel,
    image: Option<&ImagePixels>,
    style: ImageStyle,
) -> Result<WorkingFrame> {
    let g = &ticket.geometry;
    let target = if g.transform % 2 == 1 {
        [g.pixels[1], g.pixels[0]]
    } else {
        g.pixels
    };
    let placement = image
        .map(|i| {
            Placement::solve(
                style,
                [i.dimensions().width(), i.dimensions().height()],
                target,
            )
        })
        .transpose()?
        .flatten();
    let mut pixels =
        vec![premultiplied_argb(background); g.pixels[0] as usize * g.pixels[1] as usize];
    if placement.is_none() {
        return Ok(WorkingFrame {
            pixels,
            logical_size: g.logical,
            buffer_size: g.pixels,
        });
    }
    let background_color = ProfiledColor::from_pixel(background, RgbProfile::Srgb);
    for y in 0..target[1] {
        for x in 0..target[0] {
            let mut pixel = background;
            if let (Some(image), Some(p)) = (image, placement) {
                let local_x = i64::from(x) - p.x;
                let local_y = i64::from(y) - p.y;
                let inside = p.tiled
                    || (local_x >= 0
                        && local_y >= 0
                        && local_x < i64::from(p.width)
                        && local_y < i64::from(p.height));
                if inside {
                    let local_x = if p.tiled {
                        local_x.rem_euclid(i64::from(p.width))
                    } else {
                        local_x
                    };
                    let local_y = if p.tiled {
                        local_y.rem_euclid(i64::from(p.height))
                    } else {
                        local_y
                    };
                    let sx = (local_x * i64::from(image.dimensions().width()) / i64::from(p.width))
                        .clamp(0, i64::from(image.dimensions().width() - 1))
                        as u32;
                    let sy = (local_y * i64::from(image.dimensions().height())
                        / i64::from(p.height))
                    .clamp(0, i64::from(image.dimensions().height() - 1))
                        as u32;
                    if let Some(source) = image.surface().pixel(sx, sy) {
                        pixel = if source.alpha == 0 {
                            background
                        } else if source.alpha == 255 && image.profile() == RgbProfile::Srgb {
                            source
                        } else {
                            ProfiledColor::from_pixel(source, image.profile())
                                .source_over(background_color, RgbProfile::Srgb)
                                .color
                                .to_pixel()
                        };
                    }
                }
            }
            let [bx, by] = g.buffer_point(x, y)?;
            pixels[by as usize * g.pixels[0] as usize + bx as usize] = premultiplied_argb(pixel);
        }
    }
    Ok(WorkingFrame {
        pixels,
        logical_size: g.logical,
        buffer_size: g.pixels,
    })
}

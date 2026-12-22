//! Module: hexface.hex_desktop.wayland_scene
//! Purpose: Paint native desktop/menu content with installed HexTk labels and working colors.
//! Created: 2026-12-11
//! Architecture: Logical boxes share compositor configure geometry with input hit targets.
//! Bounded label rasters reuse the SDK font/shaping pipeline; final pixels retain the working
//! sRGB contract and are transformed once into the configured native buffer orientation.
use super::{Result, selection::Rect, wayland_color::WorkingFrame};
use crate::{
    color::RgbProfile,
    gdk_cairo::{GdkRasterContent, GdkRasterContext, GdkRasterSurface},
    geometry::{GdkRectangle, PixelDimensions},
    image::ImagePixels,
    scaling::ScaleFactor,
    surface::RgbaPixel,
    wayland::Configure,
    widget::Label,
};
use std::{collections::BTreeMap, sync::Arc};
const SCALE_UNIT: u32 = 120;
const LABEL_CACHE: usize = 512;
const LABEL_BYTES: usize = 16 * 1024 * 1024;
const CHANNEL_MAX: u32 = 255;
const FONT_SIZE: u32 = 14;
const STYLE_PRIORITY: u32 = 600;

#[derive(Clone)]
pub struct PaintItem {
    pub bounds: Rect,
    pub label: String,
    pub selected: bool,
    pub enabled: bool,
    pub marker: Option<bool>,
}

#[derive(Default)]
pub struct Painter {
    labels: BTreeMap<(String, u32, u32, u32, bool, bool), Arc<ImagePixels>>,
    label_bytes: usize,
    colors: Option<[u32; 3]>,
}

fn pixel(argb: u32) -> RgbaPixel {
    let alpha = argb >> 24;
    if alpha == 0 {
        return RgbaPixel::TRANSPARENT;
    }
    let channel = |n: u32| ((n * CHANNEL_MAX + alpha / 2) / alpha).min(CHANNEL_MAX) as u8;
    RgbaPixel::new(
        channel(argb >> 16 & CHANNEL_MAX),
        channel(argb >> 8 & CHANNEL_MAX),
        channel(argb & CHANNEL_MAX),
        alpha as u8,
    )
}

fn argb(pixel: RgbaPixel) -> u32 {
    let alpha = u32::from(pixel.alpha);
    let channel = |n: u8| (u32::from(n) * alpha + CHANNEL_MAX / 2) / CHANNEL_MAX;
    (alpha << 24) | (channel(pixel.red) << 16) | (channel(pixel.green) << 8) | channel(pixel.blue)
}

fn edge(value: f64, scale: u32) -> u32 {
    (value.max(0.0) * f64::from(scale) / f64::from(SCALE_UNIT)).round() as u32
}

impl Painter {
    /// RGB foreground, selection background and selection foreground.
    pub fn set_colors(&mut self, colors: [u32; 3]) {
        if self.colors != Some(colors) {
            self.labels.clear();
            self.label_bytes = 0;
            self.colors = Some(colors);
        }
    }
    fn label(
        &mut self,
        text: &str,
        size: [u32; 2],
        scale: u32,
        selected: bool,
        enabled: bool,
    ) -> Result<Arc<ImagePixels>> {
        let key = (text.into(), size[0], size[1], scale, selected, enabled);
        if let Some(image) = self.labels.get(&key) {
            return Ok(image.clone());
        }
        let factor = ScaleFactor::new(scale, SCALE_UNIT)?;
        let image = GdkRasterSurface::allocate(
            PixelDimensions::new(
                edge(f64::from(size[0]), scale).max(1),
                edge(f64::from(size[1]), scale).max(1),
            )?,
            factor,
            RgbProfile::Srgb,
            GdkRasterContent::ColorAlpha,
        )?;
        let label = Label::new(text);
        label.set_xalign(0.0)?;
        label.set_single_line_mode(true)?;
        label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
        let [fg, _, highlight] = self.colors.unwrap_or([0x172b40, 0x1864b4, 0xffffff]);
        let color = format!(
            "#{:06x}",
            if !enabled {
                0x737b84
            } else if selected {
                highlight
            } else {
                fg
            }
        );
        label.widget().get_style_context()?.add_provider(Arc::new(crate::css::CssStylesheet::parse(&format!("label {{ color: {color}; font-size: {FONT_SIZE}px; background-color: transparent; }}"),STYLE_PRIORITY)?));
        label.widget().show()?;
        label.widget().size_allocate(GdkRectangle {
            x: 0,
            y: 0,
            width: size[0] as i32,
            height: size[1] as i32,
        })?;
        GdkRasterContext::new(&image)?.draw_widget(label.widget())?;
        if let Some(error) = label.take_render_error() {
            return Err(error.into());
        }
        let pixels = image.snapshot()?;
        let bytes = pixels.dimensions().pixel_count() as usize * 4;
        if self.labels.len() >= LABEL_CACHE || self.label_bytes.saturating_add(bytes) > LABEL_BYTES
        {
            self.labels.clear();
            self.label_bytes = 0;
        }
        if bytes <= LABEL_BYTES {
            self.label_bytes += bytes;
            self.labels.insert(key, pixels.clone());
        }
        Ok(pixels)
    }

    pub fn paint(
        &mut self,
        ticket: &Configure,
        frame: &mut WorkingFrame,
        items: &[PaintItem],
        menu: bool,
    ) -> Result<()> {
        if frame.pixels().len()
            != ticket
                .geometry
                .pixels
                .iter()
                .map(|n| *n as usize)
                .product::<usize>()
        {
            return Err("Native paint buffer/configure mismatch".into());
        }
        if items.len() > 1024 {
            return Err("Native paint inventory exceeds bounds".into());
        }
        for item in items {
            let b = item.bounds;
            if [b.x, b.y, b.width, b.height].iter().any(|v| !v.is_finite())
                || b.width <= 0.0
                || b.height <= 0.0
            {
                return Err("Invalid native paint bounds".into());
            }
            if item.selected {
                fill(
                    ticket,
                    frame,
                    b,
                    pixel(0xff000000 | self.colors.map_or(0x1864b4, |v| v[1])),
                )?;
            }
            let inset = if item.marker.is_some() { 8.0 } else { 10.0 };
            let mut text_box = Rect {
                x: b.x + inset,
                y: b.y,
                width: (b.width - 2.0 * inset).max(1.0),
                height: b.height,
            };
            if let Some(directory) = item.marker {
                let size = 40.0;
                let x = b.x + (b.width - size) / 2.0;
                let y = b.y + 6.0;
                fill(
                    ticket,
                    frame,
                    Rect {
                        x,
                        y,
                        width: size,
                        height: 32.0,
                    },
                    if directory {
                        RgbaPixel::new(224, 174, 56, 255)
                    } else {
                        RgbaPixel::new(215, 230, 245, 255)
                    },
                )?;
                if directory {
                    fill(
                        ticket,
                        frame,
                        Rect {
                            x,
                            y: y - 4.0,
                            width: 20.0,
                            height: 8.0,
                        },
                        RgbaPixel::new(243, 196, 77, 255),
                    )?;
                }
                text_box = Rect {
                    x: b.x + 4.0,
                    y: b.y + 46.0,
                    width: (b.width - 8.0).max(1.0),
                    height: 28.0,
                };
            }
            if !menu && !item.selected {
                fill(ticket, frame, text_box, RgbaPixel::new(244, 247, 250, 255))?;
            }
            let size = [
                text_box.width.floor().max(1.0) as u32,
                text_box.height.floor().max(1.0) as u32,
            ];
            let label = self.label(
                &item.label,
                size,
                ticket.geometry.scale_120,
                item.selected,
                item.enabled,
            )?;
            blit(ticket, frame, &label, [text_box.x, text_box.y])?;
        }
        Ok(())
    }
}

fn surface_size(ticket: &Configure) -> [u32; 2] {
    let mut size = ticket.geometry.pixels;
    if ticket.geometry.transform % 2 == 1 {
        size.swap(0, 1);
    }
    size
}

pub(crate) fn fill(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    b: Rect,
    color: RgbaPixel,
) -> Result<()> {
    if [b.x, b.y, b.width, b.height].iter().any(|v| !v.is_finite())
        || b.width <= 0.0
        || b.height <= 0.0
    {
        return Err("Invalid native paint rectangle".into());
    }
    let size = surface_size(ticket);
    let scale = ticket.geometry.scale_120;
    for y in edge(b.y, scale)..edge(b.y + b.height, scale).min(size[1]) {
        for x in edge(b.x, scale)..edge(b.x + b.width, scale).min(size[0]) {
            let [bx, by] = ticket.geometry.buffer_point(x, y)?;
            frame.pixels_mut()[by as usize * ticket.geometry.pixels[0] as usize + bx as usize] =
                argb(color);
        }
    }
    Ok(())
}

#[inline(always)]
fn over_premul(dst: u32, sr: u32, sg: u32, sb: u32, sa: u32) -> u32 {
    let inv = 255 - sa;
    let da = dst >> 24;
    let dr = (dst >> 16) & 255;
    let dg = (dst >> 8) & 255;
    let db = dst & 255;
    let a = (sa + ((da * inv + 127) / 255)).min(255);
    let r = (sr + ((dr * inv + 127) / 255)).min(255);
    let g = (sg + ((dg * inv + 127) / 255)).min(255);
    let b = (sb + ((db * inv + 127) / 255)).min(255);
    (a << 24) | (r << 16) | (g << 8) | b
}

pub(crate) fn blend(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    b: Rect,
    color: RgbaPixel,
) -> Result<()> {
    if [b.x, b.y, b.width, b.height].iter().any(|v| !v.is_finite())
        || b.width <= 0.0
        || b.height <= 0.0
        || color.alpha == 0
    {
        return Ok(());
    }
    if color.alpha == 255 {
        return fill(ticket, frame, b, color);
    }
    let size = surface_size(ticket);
    let scale = ticket.geometry.scale_120;
    let sa = u32::from(color.alpha);
    let sr = (u32::from(color.red) * sa + 127) / 255;
    let sg = (u32::from(color.green) * sa + 127) / 255;
    let sb = (u32::from(color.blue) * sa + 127) / 255;
    let stride = ticket.geometry.pixels[0] as usize;
    let x0 = edge(b.x, scale).min(size[0]);
    let x1 = edge(b.x + b.width, scale).min(size[0]);
    let y0 = edge(b.y, scale).min(size[1]);
    let y1 = edge(b.y + b.height, scale).min(size[1]);
    let pixels = frame.pixels_mut();
    if ticket.geometry.transform == 0 {
        for y in y0..y1 {
            let row = &mut pixels[y as usize * stride + x0 as usize..y as usize * stride + x1 as usize];
            for dst in row {
                *dst = over_premul(*dst, sr, sg, sb, sa);
            }
        }
    } else {
        for y in y0..y1 {
            for x in x0..x1 {
                let [bx, by] = ticket.geometry.buffer_point(x, y)?;
                let index = by as usize * stride + bx as usize;
                pixels[index] = over_premul(pixels[index], sr, sg, sb, sa);
            }
        }
    }
    Ok(())
}

pub(crate) fn blit(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    image: &ImagePixels,
    position: [f64; 2],
) -> Result<()> {
    blit_clipped(ticket, frame, image, position, surface_size(ticket))
}

/// Render the actual HexTk control at the output scale. Clip natural sizes
/// that exceed the allocated slot so drawing cannot overlap adjacent targets.
pub(crate) fn render_widget(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    control: &crate::OwnedWidget,
    [x, y, w, h]: [u32; 4],
    focused: bool,
) -> Result<()> {
    if w == 0 || h == 0 {
        return Ok(());
    }
    let image = widget_pixels(control, [w, h], ticket.geometry.scale_120, focused)?;
    blit_slot(ticket, frame, &image, [x, y, w, h])
}

pub(crate) fn widget_pixels(
    control: &crate::OwnedWidget,
    [w, h]: [u32; 2],
    units: u32,
    focused: bool,
) -> Result<Arc<ImagePixels>> {
    let layer = crate::OffscreenWindow::new()?;
    control
        .widget_state()
        .set_size_request(w as i32, h as i32)?;
    layer.set_child(Some(control))?;
    layer.widget().show_all()?;
    if focused {
        layer.window().set_focus(Some(control))?;
    }
    layer.render_at_scale(ScaleFactor::new(units, 120)?)?;
    let image = layer.get_pixbuf()?.ok_or("Empty native control")?;
    layer.set_child(None)?;
    layer.widget().destroy();
    Ok(image)
}

/// Lay pictures out on a transparent sheet as premultiplied buffer pixels. Positions
/// and size are logical; the pictures were rendered at the same scale.
pub(crate) fn sheet(
    parts: &[(Arc<ImagePixels>, [f64; 2])],
    logical: [u32; 2],
    units: u32,
) -> (Vec<u32>, [u32; 2]) {
    let size = logical.map(|v| edge(f64::from(v), units));
    let mut pixels = vec![0; size[0] as usize * size[1] as usize];
    for (image, position) in parts {
        let [x, y] = position.map(|v| edge(v, units));
        let width = image.dimensions().width().min(size[0].saturating_sub(x));
        let height = image.dimensions().height().min(size[1].saturating_sub(y));
        for row in 0..height {
            for column in 0..width {
                if let Some(pixel) = image.surface().pixel(column, row) {
                    let index = (y + row) as usize * size[0] as usize + (x + column) as usize;
                    pixels[index] = argb(pixel);
                }
            }
        }
    }
    (pixels, size)
}

pub(crate) fn blit_slot(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    image: &ImagePixels,
    [x, y, w, h]: [u32; 4],
) -> Result<()> {
    let units = ticket.geometry.scale_120;
    let right = edge((x + w) as f64, units);
    let bottom = edge((y + h) as f64, units);
    blit_clipped(ticket, frame, image, [x as f64, y as f64], [right, bottom])
}

fn blit_clipped(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    image: &ImagePixels,
    position: [f64; 2],
    limit: [u32; 2],
) -> Result<()> {
    let size = surface_size(ticket);
    let max_x = size[0].min(limit[0]);
    let max_y = size[1].min(limit[1]);
    let origin = position.map(|v| edge(v, ticket.geometry.scale_120));
    let copy_w = image.dimensions().width().min(max_x.saturating_sub(origin[0]));
    let copy_h = image.dimensions().height().min(max_y.saturating_sub(origin[1]));
    let stride = ticket.geometry.pixels[0] as usize;
    let surface = image.surface();
    let pixels = frame.pixels_mut();
    if ticket.geometry.transform == 0 {
        for y in 0..copy_h {
            let row_offset = (origin[1] + y) as usize * stride + origin[0] as usize;
            for x in 0..copy_w {
                let Some(source) = surface.pixel(x, y) else {
                    continue;
                };
                if source.alpha == 0 {
                    continue;
                }
                let index = row_offset + x as usize;
                if source.alpha == 255 {
                    pixels[index] = argb(source);
                } else {
                    let sa = u32::from(source.alpha);
                    let sr = (u32::from(source.red) * sa + 127) / 255;
                    let sg = (u32::from(source.green) * sa + 127) / 255;
                    let sb = (u32::from(source.blue) * sa + 127) / 255;
                    pixels[index] = over_premul(pixels[index], sr, sg, sb, sa);
                }
            }
        }
    } else {
        for y in 0..copy_h {
            let sy = origin[1] + y;
            for x in 0..copy_w {
                let Some(source) = surface.pixel(x, y) else {
                    continue;
                };
                if source.alpha == 0 {
                    continue;
                }
                let [bx, by] = ticket.geometry.buffer_point(origin[0] + x, sy)?;
                let index = by as usize * stride + bx as usize;
                if source.alpha == 255 {
                    pixels[index] = argb(source);
                } else {
                    let sa = u32::from(source.alpha);
                    let sr = (u32::from(source.red) * sa + 127) / 255;
                    let sg = (u32::from(source.green) * sa + 127) / 255;
                    let sb = (u32::from(source.blue) * sa + 127) / 255;
                    pixels[index] = over_premul(pixels[index], sr, sg, sb, sa);
                }
            }
        }
    }
    Ok(())
}

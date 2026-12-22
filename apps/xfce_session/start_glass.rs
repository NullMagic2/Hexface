//! The native panel runs without a compositing manager too. Sample the
//! monitor's Verano wallpaper once, then paint only the moving pill on hover.
use super::*;
use crate::color::RgbProfile;
use crate::surface::{CpuSurface, RgbaPixel as Color};
fn mix(a: Color, b: Color, t: f32) -> Color {
    let c = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0., 1.)) as u8;
    Color::new(c(a.red, b.red), c(a.green, b.green), c(a.blue, b.blue), 255)
}
fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::new(r, g, b, 255)
}
fn inset(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let dx = (x - w / 2.).abs() - w / 2. + r;
    let dy = (y - h / 2.).abs() - h / 2. + r;
    if dx <= 0. || dy <= 0. {
        r - dx.max(dy)
    } else {
        r - (dx * dx + dy * dy).sqrt()
    }
}
const RADIUS: f32 = 18.;

// X Shape clips both drawing and pointer input. Use physical scanlines so
// the shape follows the glass rim even on fractionally scaled outputs.
pub(super) fn outline(bounds: PixelRect, density: f32) -> Result<Vec<PixelRect>> {
    let (w, h) = (bounds.width(), bounds.height());
    let r = (RADIUS * density).min(w.min(h) as f32 * 0.5);
    let rows = r.floor() as u32;
    let mut region = Vec::new();
    for y in 0..rows {
        let dy = r - y as f32 - 0.5;
        let cut = (r - (r * r - dy * dy).sqrt()).round() as u32;
        for row in [y, h - 1 - y] {
            region.push(PixelRect::new(cut.into(), row.into(), w - 2 * cut, 1)?);
        }
    }
    region.push(PixelRect::new(0, rows.into(), w, h - 2 * rows)?);
    Ok(region)
}

/// Ready a popup for glass whose corners `background` or `surface` cut.
pub(super) fn cut_corners(window: &Window, app: &App) -> Result<()> {
    let wayland = app.display.is_wayland();
    // On Wayland this selects a visual with alpha. On X11 the default shape
    // would replace `outline` with a rectangle during allocation.
    window.set_rounded_corners(wayland);
    if wayland {
        // Keep the theme color out of the corners.
        window
            .widget()
            .get_style_context()?
            .add_class("glass-popup")?;
    }
    Ok(())
}

pub(super) fn background(
    layout: &Layout,
    p: &PanelPlacement,
    opacity: f32,
    blur: i32,
    cut: bool,
) -> Result<Image> {
    surface(
        layout.bounds,
        (layout.w, layout.h),
        p,
        opacity,
        blur,
        Some(layout.pad),
        cut,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SurfaceKey {
    theme: u8,
    bounds: PixelRect,
    logical: (i32, i32),
    region: PixelRect,
    scale: crate::ScaleFactor,
    opacity_q: u16,
    blur: i32,
    start_pad: Option<i32>,
    cut: bool,
}

// `cut` leaves the corners transparent where no X Shape clips them (Wayland).
pub(super) fn surface(
    b: PixelRect,
    (w, h): (i32, i32),
    p: &PanelPlacement,
    opacity: f32,
    blur: i32,
    start_pad: Option<i32>,
    cut: bool,
) -> Result<Image> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<Vec<(SurfaceKey, PixelDimensions, Arc<ImagePixels>)>>> =
        OnceLock::new();
    let key = SurfaceKey {
        theme: crate::panel_navigation::verano::current() as u8,
        bounds: b,
        logical: (w, h),
        region: p.region,
        scale: p.scale,
        opacity_q: (opacity.clamp(0., 1.) * 1000.).round() as u16,
        blur,
        start_pad,
        cut,
    };
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock()
        && let Some((_, logical, pixels)) = guard.iter().find(|(k, _, _)| *k == key)
    {
        let image = Image::new_from_scaled_pixels(pixels.clone(), *logical)?;
        image.widget().show()?;
        return Ok(image);
    }
    // HexTk rounds the physical window up to a whole logical allocation.
    // Cover that last partial pixel too, without moving the visible border.
    let density = p.scale.numerator() as f32 / p.scale.denominator() as f32;
    let extent = |side: u32| {
        (u64::from(side) * u64::from(p.scale.denominator()))
            .div_ceil(u64::from(p.scale.numerator())) as u32
    };
    let logical = PixelDimensions::new(extent(b.width()), extent(b.height()))?;
    let raster = PixelDimensions::new(
        p.scale.snap_edge(i64::from(logical.width()))? as u32,
        p.scale.snap_edge(i64::from(logical.height()))? as u32,
    )?;
    let mut art = CpuSurface::new(raster, Color::BLACK)?;
    let scene = crate::panel_navigation::verano::image().map(|v| v.surface());
    let r = p.region;
    let pixel = |x: i32, y: i32| {
        let Some(src) = scene else {
            return rgb(102, 120, 180);
        };
        let (iw, ih) = (
            src.dimensions().width() as f32,
            src.dimensions().height() as f32,
        );
        let scale = (iw / r.width() as f32).min(ih / r.height() as f32);
        let sx =
            (b.x() - r.x()) as f32 + x as f32 * b.width() as f32 / w as f32 - r.width() as f32 / 2.;
        let sy = (b.y() - r.y()) as f32 + y as f32 * b.height() as f32 / h as f32
            - r.height() as f32 / 2.;
        src.pixel(
            (iw / 2. + sx * scale).clamp(0., iw - 1.) as u32,
            (ih / 2. + sy * scale).clamp(0., ih - 1.) as u32,
        )
        .unwrap_or(Color::BLACK)
    };
    // Downsample before filtering. Only four lookups per output pixel.
    let step = (blur / 2).max(1);
    let stride = w / step + 2;
    let samples: Vec<_> = (0..h / step + 2)
        .flat_map(|y| (0..stride).map(move |x| (x * step, y * step)))
        .map(|(x, y)| {
            if blur == 0 {
                return pixel(x, y);
            }
            let mut sum = [0u32; 3];
            for j in -2..=2 {
                for i in -2..=2 {
                    let c = pixel(x + i * step, y + j * step);
                    sum[0] += c.red as u32;
                    sum[1] += c.green as u32;
                    sum[2] += c.blue as u32;
                }
            }
            rgb(
                (sum[0] / 25) as u8,
                (sum[1] / 25) as u8,
                (sum[2] / 25) as u8,
            )
        })
        .collect();
    let white = rgb(255, 255, 255);
    // Evaluate both edges of each stroke in device pixels. A one-pixel
    // coverage ramp keeps the curved ends smooth even at fractional DPI.
    let coverage = |d: f32| (d + 0.5).clamp(0., 1.);
    let start = start_pad.is_some();
    let pad = start_pad.unwrap_or_default() as f32 * density;
    let radius = RADIUS * density;
    let stroke = density.max(1.);
    let rw = raster.width();
    let rh = raster.height();
    let inv_density = 1. / density;
    let inv_step = 1. / step as f32;
    let bw = b.width() as f32;
    let bh = b.height() as f32;
    let wf = w as f32;
    let hf = h as f32;
    let track_w = wf * density - 2. * pad;
    let track_h = 50. * density;
    let track_r = 25. * density;
    let track_hi = track_h + 0.5;
    let sep_y = (hf - 76.5) * density;
    let sep_half = stroke / 2.;
    let pad_right = wf * density - pad;
    for y in 0..rh {
        let py = y as f32 + 0.5;
        let sy = (py * inv_density - 0.5).clamp(0., hf - 1.);
        let v = sy * inv_step;
        let v_fract = v.fract();
        let row = v as usize * stride as usize;
        let track_y = py - 101. * density;
        let in_track = start && track_y >= -0.5 && track_y <= track_hi;
        let sep_line = (py - sep_y).abs();
        let in_sep = start && sep_line < sep_half + 0.5;
        let sep_cov = 0.22 * coverage(sep_half - sep_line);
        for x in 0..rw {
            let px = x as f32 + 0.5;
            let sx = (px * inv_density - 0.5).clamp(0., wf - 1.);
            let u = sx * inv_step;
            let u_fract = u.fract();
            let k = row + u as usize;
            let s0 = mix(samples[k], samples[k + 1], u_fract);
            let s1 = mix(
                samples[k + stride as usize],
                samples[k + stride as usize + 1],
                u_fract,
            );
            let base = mix(s0, s1, v_fract);
            let mut c = mix(base, rgb(238, 243, 255), opacity);
            let d = inset(px, py, bw, bh, radius);
            if d < stroke + 0.5 {
                let rim = mix(c, white, 0.73 * coverage(stroke - d));
                c = if cut {
                    rim
                } else {
                    mix(
                        pixel(sx.round() as i32, sy.round() as i32),
                        rim,
                        coverage(d),
                    )
                };
            }
            if in_track {
                let t = inset(px - pad, track_y, track_w, track_h, track_r);
                let fill = mix(c, rgb(225, 232, 250), 0.72);
                c = mix(c, mix(fill, white, coverage(stroke - t)), coverage(t));
            }
            if in_sep && px >= pad && px < pad_right {
                c = mix(c, rgb(40, 55, 100), sep_cov);
            }
            if cut {
                c.alpha = (coverage(d) * 255.).round() as u8;
            }
            art.set_pixel(x, y, c)?;
        }
    }
    let pixels = Arc::new(ImagePixels::new(art, RgbProfile::Srgb));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 4 {
            guard.remove(0);
        }
        guard.push((key, logical, pixels.clone()));
    }
    let image = Image::new_from_scaled_pixels(pixels, logical)?;
    image.widget().show()?;
    Ok(image)
}

fn scaled_layer(art: CpuSurface, logical: PixelDimensions) -> Result<Image> {
    let image =
        Image::new_from_scaled_pixels(Arc::new(ImagePixels::new(art, RgbProfile::Srgb)), logical)?;
    image.widget().show()?;
    Ok(image)
}

pub(super) fn underlay(root: &WidgetState, image: Rc<RefCell<Image>>) -> Result<()> {
    root.connect_draw(move |draw| {
        let layer = image.borrow().clone();
        let a = draw.widget.allocation();
        if a != layer.widget().allocation() {
            let _ = layer.widget().size_allocate(a);
        }
        let _ = layer.widget().draw(&draw.context);
        false
    })?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Pill {
    pub width: i32,
    pub shine: u8,
    pub light_x: u8,
    pub accent: usize,
    pub scale: crate::ScaleFactor,
}

impl Pill {
    pub fn quantized(
        width: i32,
        shine: f32,
        light_x: f32,
        accent: usize,
        scale: crate::ScaleFactor,
    ) -> Self {
        let shine = (shine.clamp(0., 1.) * 24.).round() as u8;
        let light_x = if shine >= 24 {
            12
        } else {
            (light_x.clamp(0., 1.) * 24.).round() as u8
        };
        Self {
            width,
            shine,
            light_x,
            accent,
            scale,
        }
    }

    pub fn render(self) -> Result<Image> {
        let Self {
            width,
            shine,
            light_x,
            accent,
            scale,
        } = self;
        // Keep the sliding geometry in logical units, but sample the rim and
        // reflections at device pixel centers, just like the stationary track.
        let logical = PixelDimensions::new(width as u32, 38)?;
        let pw = scale.snap_edge(i64::from(width))? as u32;
        let ph = scale.snap_edge(38)? as u32;
        let density = ph as f32 / 38.;
        let mut art = CpuSurface::new(PixelDimensions::new(pw, ph)?, Color::TRANSPARENT)?;
        let base = [rgb(153, 47, 99), rgb(99, 67, 174), rgb(253, 253, 255)][accent];
        let white = rgb(255, 255, 255);
        let shine_f = f32::from(shine) / 24.;
        let hot = 1. - shine_f * shine_f * (3. - 2. * shine_f);
        let glow = [rgb(255, 133, 189), rgb(170, 162, 255), rgb(122, 174, 255)][accent];
        let wf = width as f32;
        let inv_w = 1. / wf;
        let u_step = wf / pw as f32;
        let center = (f32::from(light_x) / 24.) * wf;
        let refl_scale = 1. - 0.65 * hot;
        for y in 0..ph {
            let v = (y as f32 + 0.5) / density;
            let dy = (v - 19.).abs();
            let v_glint = ((v - 35.) / 1.3).powi(2);
            let v_bot = 0.23 * ((v - 30.) / 7.).max(0.);
            let v_pool = ((v - 40.) / 20.).powi(2);
            let gloss = (18.5 - v).clamp(0., 1.) * (0.13 - v * 0.004);
            for x in 0..pw {
                let u = (x as f32 + 0.5) * u_step;
                let dx = (u - wf * 0.5).abs() - wf * 0.5 + 19.;
                let d = if dx <= 0. {
                    19. - dy
                } else {
                    19. - (dx * dx + dy * dy).sqrt()
                };
                if d * density < -0.5 {
                    continue;
                }
                let t = u * inv_w;
                let glint = (1. - ((t - 0.62) / 0.36).powi(2) - v_glint).max(0.);
                let reflection = (1. - d * 0.25).max(0.) * (0.26 + 0.4 * (t - 0.5).abs())
                    + v_bot
                    + glint * 0.75
                    + (1. - d).max(0.) * 0.44;
                let mut c = mix(base, white, gloss + reflection * refl_scale);
                if hot > 0. {
                    let radius = ((u - center) / 48.).powi(2) + v_pool;
                    let pool = (1. - radius * 0.55).max(0.).powi(2);
                    let rim = (1. - d * 0.5).max(0.);
                    c = mix(c, glow, hot * (0.08 + pool * 0.84));
                    c = mix(c, white, hot * (rim * (0.33 + pool * 0.5) + 0.2 * pool));
                }
                c.alpha = ((d * density + 0.5).min(1.) * 255.) as u8;
                art.set_pixel(x, y, c)?;
            }
        }
        scaled_layer(art, logical)
    }
}

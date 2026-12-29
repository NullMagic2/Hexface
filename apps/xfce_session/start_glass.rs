//! The native panel runs without a compositing manager too. Sample the
//! monitor's Verano wallpaper once, cache glass/tile/pill rasters in HexTk's
//! bounded `ChromeSurfaceCache`, and paint only the moving pill on hover.
use super::*;
use crate::color::RgbProfile;
use crate::surface::{CpuSurface, RgbaPixel as Color};
use std::sync::{Mutex, OnceLock};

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

struct StartChromeCacheState {
    surfaces: hextk::ChromeSurfaceCache,
    last_backdrop_hash: Option<u64>,
    last_theme_hash: Option<u64>,
    last_is_gpu: Option<bool>,
}

impl StartChromeCacheState {
    fn new() -> Self {
        Self {
            surfaces: hextk::ChromeSurfaceCache::new(),
            last_backdrop_hash: None,
            last_theme_hash: None,
            last_is_gpu: None,
        }
    }

    fn sync_environment(&mut self, backdrop_hash: Option<u64>, theme_hash: u64, is_gpu: bool) {
        if let Some(next_backdrop) = backdrop_hash {
            if self
                .last_backdrop_hash
                .is_some_and(|prev| prev != next_backdrop)
            {
                self.surfaces.invalidate_backdrop(next_backdrop);
            }
            self.last_backdrop_hash = Some(next_backdrop);
        }
        if self.last_theme_hash.is_some_and(|prev| prev != theme_hash) {
            self.surfaces.invalidate_theme(theme_hash);
        }
        self.last_theme_hash = Some(theme_hash);
        if self.last_is_gpu.is_some_and(|prev| prev != is_gpu) {
            self.surfaces.invalidate_renderer(is_gpu);
        }
        self.last_is_gpu = Some(is_gpu);
    }
}

fn chrome_cache() -> &'static Mutex<StartChromeCacheState> {
    static CACHE: OnceLock<Mutex<StartChromeCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(StartChromeCacheState::new()))
}

fn fnv1a_u64(chunks: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in chunks {
        for &b in *chunk {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn fnv1a_u32(chunks: &[&[u8]]) -> u32 {
    let h = fnv1a_u64(chunks);
    (h as u32) ^ ((h >> 32) as u32)
}

fn renderer_is_gpu(effects_key: hextk::EffectCacheKey) -> bool {
    !matches!(
        effects_key.renderer_mode(),
        hextk::EffectRendererMode::Cpu
    )
}

fn combined_theme_hash(theme: &crate::Theme) -> u64 {
    let base = hextk::hash_theme(theme);
    let study = crate::panel_navigation::verano::current() as u8;
    fnv1a_u64(&[&base.to_le_bytes(), &[study]])
}

fn monitor_backdrop_hash(region: PixelRect, dark: bool) -> u64 {
    let study = crate::panel_navigation::verano::current().backdrop_hash(dark);
    fnv1a_u64(&[
        &study.to_le_bytes(),
        &region.x().to_le_bytes(),
        &region.y().to_le_bytes(),
        &region.width().to_le_bytes(),
        &region.height().to_le_bytes(),
    ])
}

/// Targeted wallpaper/backdrop invalidation preserving opaque Start pills and tiles (`FX36`).
#[allow(dead_code)]
pub(super) fn invalidate_backdrop(new_backdrop_hash: u64) -> usize {
    chrome_cache()
        .lock()
        .map(|mut state| {
            state.last_backdrop_hash = Some(new_backdrop_hash);
            state.surfaces.invalidate_backdrop(new_backdrop_hash)
        })
        .unwrap_or(0)
}

/// Targeted scale invalidation across monitor density switches (`FX36`).
#[allow(dead_code)]
pub(super) fn invalidate_scale(scale: crate::ScaleFactor) -> usize {
    let scale_milli = hextk::scale_milli_from_factor(scale);
    chrome_cache()
        .lock()
        .map(|mut state| state.surfaces.invalidate_scale(scale_milli))
        .unwrap_or(0)
}

/// Targeted effect-key invalidation across visual-effect toggle changes (`FX36`).
#[allow(dead_code)]
pub(super) fn invalidate_effects(
    effects: &hextk::EffectSettings,
    scale: crate::ScaleFactor,
) -> usize {
    let key = effects.cache_key_for_scale(scale);
    chrome_cache()
        .lock()
        .map(|mut state| state.surfaces.invalidate_effects(key))
        .unwrap_or(0)
}

/// Snapshot Start's bounded `ChromeSurfaceCache` hit/miss/eviction statistics (`FX36`).
#[allow(dead_code)]
pub(super) fn cache_stats() -> hextk::ChromeCacheStats {
    chrome_cache()
        .lock()
        .map(|state| state.surfaces.stats())
        .unwrap_or_default()
}

/// A point of the glass at a button of the panel. It starts at one side of the rounded sheet,
/// and both lie in the same bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tail {
    pub side: PanelEdge,
    /// Where the tip is along that side, and how far it stands out, in device pixels.
    pub at: i64,
    pub depth: i64,
}

impl Tail {
    /// Logical lengths of the tail, and the least distance of its tip from a corner.
    pub const DEPTH: i32 = 9;
    const HALF: f32 = 11.;
    pub const FROM_CORNER: i32 = 30;
    /// How far the tail reaches into the sheet, and how softly it leaves it and ends.
    const ROOT: f32 = 9.;
    const FLARE: f32 = 2.5;
    const TIP: f32 = 2.;

    /// Like inset, for the sheet together with its tail.
    fn inset(self, x: f32, y: f32, [w, h]: [f32; 2], density: f32) -> f32 {
        let depth = self.depth as f32;
        // Across the tail, beyond the side of the sheet, and the place in the sheet.
        let at = self.at as f32;
        let (across, beyond, [sx, sy], [sw, sh]) = match self.side {
            PanelEdge::Top => (x - at, depth - y, [x, y - depth], [w, h - depth]),
            PanelEdge::Left => (y - at, depth - x, [x - depth, y], [w - depth, h]),
            PanelEdge::Right => (y - at, x - (w - depth), [x, y], [w - depth, h]),
            PanelEdge::Bottom | PanelEdge::Floating => {
                (x - at, y - (h - depth), [x, y], [w, h - depth])
            }
        };
        let r = hextk::effects::current_effect_settings()
            .effective_corners()
            .resolve_logical_radius(RADIUS)
            * density;
        let sheet = inset(sx, sy, sw, sh, r);
        let blend = |a: f32, b: f32, soft: f32| {
            let near = (soft * density - (a - b).abs()).max(0.);
            near * near / (4. * soft * density)
        };
        let half = Self::HALF * density;
        let [one, other] = [across, -across]
            .map(|across| ((depth - beyond) * half - across * depth) / half.hypot(depth));
        let tail = one.min(other) - blend(one, other, Self::TIP);
        let tail = tail.min(beyond + Self::ROOT * density);
        sheet.max(tail) + blend(sheet, tail, Self::FLARE)
    }

    /// The scanlines of the sheet with its tail. Each of them is in one piece.
    fn outline(self, bounds: PixelRect, density: f32) -> Result<Vec<PixelRect>> {
        let (w, h) = (bounds.width(), bounds.height());
        let mut region: Vec<PixelRect> = Vec::new();
        for y in 0..h {
            let inside = |x: &u32| {
                let size = [w as f32, h as f32];
                self.inset(*x as f32 + 0.5, y as f32 + 0.5, size, density) >= 0.
            };
            let (Some(first), Some(last)) = ((0..w).find(inside), (0..w).rfind(inside)) else {
                continue;
            };
            let row = PixelRect::new(first.into(), y.into(), last + 1 - first, 1)?;
            match region.last_mut() {
                Some(above) if (above.x(), above.width()) == (row.x(), row.width()) => {
                    *above =
                        PixelRect::new(above.x(), above.y(), above.width(), above.height() + 1)?;
                }
                _ => region.push(row),
            }
        }
        Ok(region)
    }

    fn side_code(self) -> u8 {
        match self.side {
            PanelEdge::Top => 1,
            PanelEdge::Bottom => 2,
            PanelEdge::Left => 3,
            PanelEdge::Right => 4,
            PanelEdge::Floating => 5,
        }
    }
}

/// What a sheet of glass has besides its rim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Detail {
    None,
    /// The track and the line of the Start menu, which has this padding.
    Start(i32),
    Tail(Tail),
}

impl Detail {
    fn digest_bytes(self) -> [u8; 18] {
        let mut out = [0u8; 18];
        match self {
            Self::None => out[0] = 0,
            Self::Start(pad) => {
                out[0] = 1;
                out[2..6].copy_from_slice(&pad.to_le_bytes());
            }
            Self::Tail(tail) => {
                out[0] = 2;
                out[1] = tail.side_code();
                out[2..10].copy_from_slice(&tail.at.to_le_bytes());
                out[10..18].copy_from_slice(&tail.depth.to_le_bytes());
            }
        }
        out
    }
}

// X Shape clips both drawing and pointer input. Use physical scanlines so
// the shape follows the glass rim even on fractionally scaled outputs.
pub(super) fn outline(
    bounds: PixelRect,
    density: f32,
    tail: Option<Tail>,
) -> Result<Vec<PixelRect>> {
    if let Some(tail) = tail {
        return tail.outline(bounds, density);
    }
    let (w, h) = (bounds.width(), bounds.height());
    let corners = hextk::effects::current_effect_settings().effective_corners();
    if !corners.enabled {
        return Ok(if w > 0 && h > 0 {
            vec![PixelRect::new(0, 0, w, h)?]
        } else {
            Vec::new()
        });
    }
    let r = (corners.resolve_logical_radius(RADIUS) * density).min(w.min(h) as f32 * 0.5);
    let rows = (r.floor() as u32).min(h / 2);
    let mut region = Vec::new();
    for y in 0..rows {
        let dy = r - y as f32 - 0.5;
        let cut = (r - (r * r - dy * dy).max(0.).sqrt()).round() as u32;
        let span = w.saturating_sub(2 * cut);
        if span == 0 {
            continue;
        }
        for row in [y, h - 1 - y] {
            region.push(PixelRect::new(cut.into(), row.into(), span, 1)?);
        }
    }
    let middle = h.saturating_sub(2 * rows);
    if middle > 0 && w > 0 {
        region.push(PixelRect::new(0, rows.into(), w, middle)?);
    }
    Ok(region)
}

/// Ready a popup for glass whose corners `background` or `surface` cut.
pub(super) fn cut_corners(window: &Window, app: &App) -> Result<()> {
    let wayland = app.display.is_wayland();
    let rounded = hextk::effects::current_effect_settings().effective_rounded_corners();
    // On Wayland this selects a visual with alpha. On X11 the default shape
    // would replace `outline` with a rectangle during allocation.
    window.set_rounded_corners(wayland && rounded);
    if wayland && rounded {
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
        Detail::Start(layout.pad),
        cut,
    )
}

// `cut` leaves the corners transparent where no X Shape clips them (Wayland).
pub(super) fn surface(
    b: PixelRect,
    (w, h): (i32, i32),
    p: &PanelPlacement,
    opacity: f32,
    blur: i32,
    detail: Detail,
    cut: bool,
) -> Result<Image> {
    let live_theme = crate::panel_navigation::verano::live_theme();
    let fx = hextk::effects::current_effect_settings();
    let scale_milli = hextk::scale_milli_from_factor(p.scale);
    let glass_spec = hextk::resolve_glass_chrome(
        &live_theme,
        &fx,
        hextk::ChromeSurfaceRole::PopupSheet,
        scale_milli,
    );
    let sample_backdrop = glass_spec.samples_backdrop && opacity < 1.0;
    let effective_opacity = if sample_backdrop {
        opacity.clamp(0., 1.)
    } else {
        1.0
    };
    let effective_blur = if sample_backdrop && glass_spec.blur_passes > 0 {
        blur.max(0)
    } else {
        0
    };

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

    let effects_key = fx.cache_key_for_scale(p.scale);
    let is_gpu = renderer_is_gpu(effects_key);
    let theme_hash = combined_theme_hash(&live_theme);
    let backdrop_hash = if sample_backdrop {
        monitor_backdrop_hash(p.region, live_theme.variant.is_dark())
    } else {
        0
    };
    let opacity_q = (effective_opacity * 1000.).round() as u16;
    let detail_bytes = detail.digest_bytes();
    let variant_bits = fnv1a_u32(&[
        &b.x().to_le_bytes(),
        &b.y().to_le_bytes(),
        &b.width().to_le_bytes(),
        &b.height().to_le_bytes(),
        &w.to_le_bytes(),
        &h.to_le_bytes(),
        &opacity_q.to_le_bytes(),
        &effective_blur.to_le_bytes(),
        &detail_bytes,
        &[u8::from(cut)],
    ]);
    let cache_key = hextk::ChromeCacheKey {
        theme_hash,
        scale_milli,
        backdrop_hash,
        is_gpu,
        effects: effects_key,
        role: hextk::ChromeSurfaceRole::PopupSheet,
        width: raster.width(),
        height: raster.height(),
        variant_bits,
        depends_on_backdrop: sample_backdrop,
    };

    let render_sheet = || -> hextk::ToolkitResult<CpuSurface> {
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
            let sx = (b.x() - r.x()) as f32 + x as f32 * b.width() as f32 / w as f32
                - r.width() as f32 / 2.;
            let sy = (b.y() - r.y()) as f32 + y as f32 * b.height() as f32 / h as f32
                - r.height() as f32 / 2.;
            src.pixel(
                (iw / 2. + sx * scale).clamp(0., iw - 1.) as u32,
                (ih / 2. + sy * scale).clamp(0., ih - 1.) as u32,
            )
            .unwrap_or(Color::BLACK)
        };
        // Downsample before filtering. Only four lookups per output pixel.
        // Skip wallpaper sampling completely when transparency resolves opaque (`FX12`).
        let step = (effective_blur / 2).max(1);
        let stride = w / step + 2;
        let tint_color = if glass_spec.frost_tint_strength > 0.0 && !live_theme.variant.is_dark() {
            mix(glass_spec.frost_tint.pixel(), rgb(238, 243, 255), 0.5)
        } else {
            glass_spec.frost_tint.pixel()
        };
        let samples: Vec<_> = if !sample_backdrop {
            Vec::new()
        } else {
            (0..h / step + 2)
                .flat_map(|y| (0..stride).map(move |x| (x * step, y * step)))
                .map(|(x, y)| {
                    if effective_blur == 0 {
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
                .collect()
        };
        let white = rgb(255, 255, 255);
        // Evaluate both edges of each stroke in device pixels. A one-pixel
        // coverage ramp keeps the curved ends smooth even at fractional DPI.
        let coverage = |d: f32| (d + 0.5).clamp(0., 1.);
        let (start, pad, tail) = match detail {
            Detail::None => (false, 0, None),
            Detail::Start(pad) => (true, pad, None),
            Detail::Tail(tail) => (false, 0, Some(tail)),
        };
        let pad = pad as f32 * density;
        let corners_fx = fx.effective_corners();
        let radius = corners_fx.resolve_device_radius_f32(RADIUS, p.scale);
        let has_rim = glass_spec.top_highlight_alpha > 0 && fx.effective_border_highlights().needs_rim_pass();
        let rim_strength = if has_rim {
            fx.effective_border_highlights().effective_brightness()
        } else {
            0.0
        };
        let track_color = live_theme
            .palette
            .surfaces
            .inset
            .mix(hextk::ThemeColor::rgb(225, 232, 250), if live_theme.variant.is_dark() { 0.15 } else { 0.75 })
            .pixel();
        let sep_color = live_theme.palette.borders.divider.pixel();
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
        let track_r = if corners_fx.enabled { 25. * density } else { 0. };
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
            let sep_cov = 0.28 * coverage(sep_half - sep_line);
            for x in 0..rw {
                let px = x as f32 + 0.5;
                let sx = (px * inv_density - 0.5).clamp(0., wf - 1.);
                let mut c = if sample_backdrop {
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
                    mix(base, tint_color, effective_opacity)
                } else {
                    tint_color
                };
                let d = match tail {
                    Some(tail) => tail.inset(px, py, [bw, bh], density),
                    None => inset(px, py, bw, bh, radius),
                };
                if d < stroke + 0.5 {
                    let rim = if has_rim {
                        mix(c, white, rim_strength * coverage(stroke - d))
                    } else {
                        c
                    };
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
                    let fill = mix(c, track_color, 0.72);
                    let track_edge = if has_rim {
                        mix(fill, white, coverage(stroke - t))
                    } else {
                        fill
                    };
                    c = mix(c, track_edge, coverage(t));
                }
                if in_sep && px >= pad && px < pad_right {
                    c = mix(c, sep_color, sep_cov);
                }
                if cut {
                    c.alpha = (coverage(d) * 255.).round() as u8;
                }
                art.set_pixel(x, y, c)?;
            }
        }
        Ok(art)
    };

    let art = match chrome_cache().lock() {
        Ok(mut state) => {
            state.sync_environment(
                sample_backdrop.then_some(backdrop_hash),
                theme_hash,
                is_gpu,
            );
            (*state.surfaces.get_or_render(cache_key, render_sheet)?).clone()
        }
        Err(_) => render_sheet()?,
    };

    scaled_layer(art, logical)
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

/// A rounded, slightly lighter sheet that covers a part of the glass (`ChromeSurfaceRole::Tile`).
fn card((w, h): (i32, i32), scale: crate::ScaleFactor) -> Result<Image> {
    const CARD_RADIUS: f32 = 12.;
    const FILL: f32 = 0.46;
    const RIM: f32 = 0.78;
    let live_theme = crate::panel_navigation::verano::live_theme();
    let fx = hextk::effects::current_effect_settings();
    let scale_milli = hextk::scale_milli_from_factor(scale);
    let tile_spec =
        hextk::resolve_glass_chrome(&live_theme, &fx, hextk::ChromeSurfaceRole::Tile, scale_milli);
    let card_r_px = fx.effective_corners().resolve_radius_px(CARD_RADIUS, scale);
    let raster = PixelDimensions::new(
        scale.snap_edge(w.into())? as u32,
        scale.snap_edge(h.into())? as u32,
    )?;

    let fill_alpha = (FILL * 255.0).round() as u8;
    let rim_alpha = if tile_spec.top_highlight_alpha > 0 {
        (RIM * 255.0).round() as u8
    } else {
        fill_alpha
    };
    let fill_color = tile_spec.frost_tint.with_alpha(fill_alpha);
    let border_color = hextk::ThemeColor::WHITE.with_alpha(rim_alpha);
    let effects_key = fx.cache_key_for_scale(scale);
    let is_gpu = renderer_is_gpu(effects_key);
    let theme_hash = combined_theme_hash(&live_theme);
    let cache_key = hextk::ChromeCacheKey {
        theme_hash,
        scale_milli,
        backdrop_hash: 0,
        is_gpu,
        effects: effects_key,
        role: hextk::ChromeSurfaceRole::Tile,
        width: raster.width(),
        height: raster.height(),
        variant_bits: card_r_px,
        depends_on_backdrop: false,
    };

    let render_tile = || {
        hextk::render_chrome_box(
            fill_color,
            border_color,
            card_r_px,
            tile_spec.top_highlight_alpha,
            raster.width(),
            raster.height(),
        )
    };
    let art = match chrome_cache().lock() {
        Ok(mut state) => {
            state.sync_environment(None, theme_hash, is_gpu);
            (*state.surfaces.get_or_render(cache_key, render_tile)?).clone()
        }
        Err(_) => render_tile()?,
    };
    scaled_layer(art, PixelDimensions::new(w as u32, h as u32)?)
}

/// Draw a card behind the children of a box.
pub(in super::super) fn back_with_card(widget: &WidgetState) -> Result<()> {
    let drawn: RefCell<Option<((i32, i32), u64, u64, Image)>> = Default::default();
    widget.connect_draw(move |draw| {
        let area = draw.widget.allocation();
        if area.width <= 0 || area.height <= 0 {
            return false;
        }
        let size = (area.width, area.height);
        let theme_gen = hextk::theme::theme_generation();
        let fx_gen = hextk::effects::effect_generation();
        let image = {
            let Ok(mut drawn) = drawn.try_borrow_mut() else {
                return false;
            };
            if drawn.as_ref().is_none_or(|(old, tg, fg, _)| {
                *old != size || *tg != theme_gen || *fg != fx_gen
            }) {
                let scale = draw.widget.get_scale_factor().ok();
                let image = scale.and_then(|scale| card(size, scale).ok());
                *drawn = image.map(|image| (size, theme_gen, fx_gen, image));
            }
            drawn.as_ref().map(|(_, _, _, image)| image.clone())
        };
        if let Some(image) = image {
            let layer = image.widget();
            if layer.allocation() != area {
                let _ = layer.size_allocate(area);
            }
            let _ = layer.draw(&draw.context);
        }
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
    pub effects: hextk::effects::EffectCacheKey,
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
        let effects = hextk::effects::current_effect_settings().cache_key_for_scale(scale);
        Self {
            width,
            shine,
            light_x,
            accent,
            scale,
            effects,
        }
    }

    pub fn render(self) -> Result<Image> {
        let Self {
            width,
            shine,
            light_x,
            accent,
            scale,
            effects,
        } = self;
        let live_theme = crate::panel_navigation::verano::live_theme();
        let fx = hextk::effects::current_effect_settings();
        let state = if shine < 24 {
            hextk::ChromeInteractionState::Hovered
        } else {
            hextk::ChromeInteractionState::Selected
        };
        let pill_spec = crate::panel_navigation::verano::current().resolve_start_pill_chrome(
            live_theme.variant,
            accent.min(2),
            &fx,
            state,
            scale,
        );
        let corners_on = pill_spec.pill_radius_px > 0;
        let has_refl = pill_spec.specular_alpha > 0;
        let refl_weight = fx.effective_reflections().effective_strength();
        let has_glow = pill_spec.glow_alpha > 0;
        let glow_weight = fx.effective_glow().effective_intensity();
        // Keep the sliding geometry in logical units, but sample the rim and
        // reflections at device pixel centers, just like the stationary track.
        let logical = PixelDimensions::new(width as u32, 38)?;
        let pw = scale.snap_edge(i64::from(width))? as u32;
        let ph = scale.snap_edge(38)? as u32;

        let scale_milli = hextk::scale_milli_from_factor(scale);
        let is_gpu = renderer_is_gpu(effects);
        let theme_hash = combined_theme_hash(&live_theme);
        let variant_bits = u32::from(shine)
            | (u32::from(light_x) << 8)
            | (((accent.min(2) as u32) & 0xff) << 16);
        let cache_key = hextk::ChromeCacheKey {
            theme_hash,
            scale_milli,
            backdrop_hash: 0,
            is_gpu,
            effects,
            role: hextk::ChromeSurfaceRole::Pill,
            width: pw,
            height: ph,
            variant_bits,
            depends_on_backdrop: false,
        };

        let render_pill = || -> hextk::ToolkitResult<CpuSurface> {
            let density = ph as f32 / 38.;
            let mut art = CpuSurface::new(PixelDimensions::new(pw, ph)?, Color::TRANSPARENT)?;
            let base = pill_spec.background.pixel();
            let top_c = pill_spec.gradient_top.pixel();
            let bot_c = pill_spec.gradient_bottom.pixel();
            let white = rgb(255, 255, 255);
            let shine_f = f32::from(shine) / 24.;
            let hot = (1. - shine_f * shine_f * (3. - 2. * shine_f)) * glow_weight;
            let glow = pill_spec.glow_color.pixel();
            let wf = width as f32;
            let inv_w = 1. / wf;
            let u_step = wf / pw as f32;
            let center = (f32::from(light_x) / 24.) * wf;
            let refl_scale = 1. - 0.65 * hot;
            for y in 0..ph {
                let v = (y as f32 + 0.5) / density;
                let row_base = if pill_spec.has_gradient {
                    mix(top_c, bot_c, (v / 38.).clamp(0., 1.))
                } else {
                    base
                };
                let dy = (v - 19.).abs();
                let v_glint = ((v - 35.) / 1.3).powi(2);
                let v_bot = 0.23 * ((v - 30.) / 7.).max(0.);
                let v_pool = ((v - 40.) / 20.).powi(2);
                let gloss = (18.5 - v).clamp(0., 1.) * (0.13 - v * 0.004);
                for x in 0..pw {
                    let u = (x as f32 + 0.5) * u_step;
                    let d = if corners_on {
                        let dx = (u - wf * 0.5).abs() - wf * 0.5 + 19.;
                        if dx <= 0. {
                            19. - dy
                        } else {
                            19. - (dx * dx + dy * dy).sqrt()
                        }
                    } else {
                        (wf * 0.5 - (u - wf * 0.5).abs()).min(19. - dy)
                    };
                    if d * density < -0.5 {
                        continue;
                    }
                    let t = u * inv_w;
                    let mut c = if has_refl {
                        let glint = (1. - ((t - 0.62) / 0.36).powi(2) - v_glint).max(0.);
                        let reflection = (1. - d * 0.25).max(0.) * (0.26 + 0.4 * (t - 0.5).abs())
                            + v_bot
                            + glint * 0.75
                            + (1. - d).max(0.) * 0.44;
                        mix(row_base, white, (gloss + reflection * refl_scale) * refl_weight)
                    } else {
                        row_base
                    };
                    if has_glow && hot > 0. {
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
            Ok(art)
        };

        let art = match chrome_cache().lock() {
            Ok(mut state) => {
                state.sync_environment(None, theme_hash, is_gpu);
                (*state.surfaces.get_or_render(cache_key, render_pill)?).clone()
            }
            Err(_) => render_pill()?,
        };
        scaled_layer(art, logical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_pill_and_card_hit_chrome_cache_and_survive_backdrop_invalidation() {
        let scale = crate::ScaleFactor::default();
        let pill = Pill::quantized(108, 0.25, 0.5, 0, scale);
        let _first = pill.render().expect("initial pill render");
        let _tile = card((120, 64), scale).expect("initial card render");
        let before = cache_stats();

        // Warm re-open lookup hits ChromeSurfaceCache without missing or re-rendering.
        let _warm_pill = pill.render().expect("warm pill hit");
        let _warm_tile = card((120, 64), scale).expect("warm card hit");
        let after_warm = cache_stats();
        assert!(after_warm.hits >= before.hits + 2);
        assert_eq!(after_warm.misses, before.misses);

        // Wallpaper/backdrop invalidation must preserve non-backdrop Pill and Tile entries.
        let _ = invalidate_backdrop(0xDEAD_BEEF_CAFE_0001);
        let before_post_backdrop = cache_stats();
        let _post_pill = pill.render().expect("pill preserved across backdrop invalidation");
        let _post_tile = card((120, 64), scale).expect("tile preserved across backdrop invalidation");
        let after_post_backdrop = cache_stats();
        assert_eq!(after_post_backdrop.misses, before_post_backdrop.misses);
        assert!(after_post_backdrop.hits >= before_post_backdrop.hits + 2);
    }
}


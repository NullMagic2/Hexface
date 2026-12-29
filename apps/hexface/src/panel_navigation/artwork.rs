//! Shared scenery, borders and panel symbols for the native shell and WM.
use crate::geometry::{PixelDimensions, PixelRect};
use crate::surface::{CpuSurface, RgbaPixel as Color};
pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
use super::verano::{self, StartState};
pub const SLATE: Color = Color::new(122, 150, 176, 255);
const INK: Color = Color::new(20, 38, 60, 255);

pub(crate) fn mix(a: Color, b: Color, v: f32) -> Color {
    let t = v.clamp(0., 1.);
    let ch = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color::new(
        ch(a.red, b.red),
        ch(a.green, b.green),
        ch(a.blue, b.blue),
        ch(a.alpha, b.alpha),
    )
}

// Compute ridge heights once per column. The same normalized curves fit a
// small panel cell, a workspace card or the display at its native density.
pub fn wallpaper(size: PixelDimensions, color: &str) -> Result<CpuSurface> {
    if color.eq_ignore_ascii_case("#253b53") {
        return landscape(size, false);
    }
    let rgb = u32::from_str_radix(color.strip_prefix('#').ok_or("Invalid desktop color")?, 16)?;
    Ok(CpuSurface::new(
        size,
        Color::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255),
    )?)
}

pub fn landscape(size: PixelDimensions, dark: bool) -> Result<CpuSurface> {
    if let Ok(out) = verano::render(size, dark) {
        return Ok(out);
    }
    let mut pixels = CpuSurface::new(size, INK)?;
    let h = size.height() as f32;
    let mut columns = Vec::with_capacity(size.width() as usize);
    for col in 0..size.width() {
        let x = col as f32 / size.width() as f32;
        columns.push((
            (0.49 + 0.068 * (x * 7.0 - 0.7).sin() - 0.095 * x) * h,
            (0.56 + 0.105 * (x * 6.8 - 1.5).sin() - 0.15 * x) * h,
            (0.58 + 0.083 * (x * 8.0 + 0.2).sin() - 0.04 * x) * h,
            (0.78 + 0.095 * (x * 7.7 - 1.9).sin() - 0.12 * x) * h,
            (0.89 + 0.08 * (x * 6.2 - 2.0).sin() - 0.12 * x) * h,
            mix(
                Color::new(23, 76, 110, 255),
                Color::new(71, 184, 190, 255),
                1. - (x - 0.63).abs() * 2.7,
            ),
        ));
    }
    for y in 0..size.height() {
        let t = y as f32 / h;
        let sky = mix(
            Color::new(19, 45, 75, 255),
            Color::new(57, 114, 169, 255),
            t * 1.8,
        );
        let blue = mix(
            Color::new(49, 104, 155, 255),
            Color::new(20, 50, 86, 255),
            t * 2. - 0.65,
        );
        let navy = mix(
            Color::new(24, 61, 96, 255),
            Color::new(10, 30, 56, 255),
            t * 2. - 1.0,
        );
        for (x, &(a, b, c, d, e, sea)) in columns.iter().enumerate() {
            let py = y as f32 + 0.5;
            let mut v = if py < a { sky } else { sea };
            if py > b {
                v = blue;
            }
            if py > c {
                v = navy;
            }
            if py > d {
                v = Color::new(12, 39, 68, 255);
            }
            if py > e {
                v = Color::new(9, 29, 51, 255);
            }
            if dark {
                v = mix(v, Color::new(9, 30, 55, 255), 0.62);
            }
            pixels.set_pixel(x as u32, y, v)?;
        }
    }
    Ok(pixels)
}

pub(crate) fn distance(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let dx = (x - w * 0.5).abs() - w * 0.5 + r;
    let dy = (y - h * 0.5).abs() - h * 0.5 + r;
    (dx.max(0.).powi(2) + dy.max(0.).powi(2)).sqrt() + dx.max(dy).min(0.) - r
}

/// The distance of a point from a line between two others.
fn segment([x, y]: [f32; 2], from: [f32; 2], to: [f32; 2]) -> f32 {
    let [dx, dy] = [to[0] - from[0], to[1] - from[1]];
    let along = ((x - from[0]) * dx + (y - from[1]) * dy) / (dx * dx + dy * dy);
    let along = along.clamp(0., 1.);
    (x - from[0] - along * dx).hypot(y - from[1] - along * dy)
}

/// Paint a rounded card, preserving the underlying scene at the corners.
pub fn card(
    dst: &mut CpuSurface,
    b: PixelRect,
    src: Option<&CpuSurface>,
    fill: Color,
    stroke: Color,
    edge: f32,
    r: f32,
) -> Result<()> {
    let w = b.width();
    let h = b.height();
    let Some(clip) = dst.dimensions().bounds().intersection(b) else {
        return Ok(());
    };
    for y in clip.y()..clip.bottom() {
        for x in clip.x()..clip.right() {
            let i = (x - b.x()) as u32;
            let j = (y - b.y()) as u32;
            let d = distance(
                i as f32 + 0.5,
                j as f32 + 0.5,
                w as f32,
                h as f32,
                r.min(w.min(h) as f32 / 2.),
            );
            if d > 0.5 {
                continue;
            }
            let inner = src
                .and_then(|im| {
                    let dim = im.dimensions();
                    im.pixel(
                        (u64::from(i) * u64::from(dim.width()) / u64::from(w)) as u32,
                        (u64::from(j) * u64::from(dim.height()) / u64::from(h)) as u32,
                    )
                })
                .unwrap_or(fill);
            let color = if edge > 0. {
                mix(inner, stroke, d + edge + 0.5)
            } else {
                inner
            };
            let old = dst.pixel(x as u32, y as u32).unwrap_or(Color::TRANSPARENT);
            dst.set_pixel(x as u32, y as u32, mix(old, color, 0.5 - d))?;
        }
    }
    Ok(())
}

pub fn miniature(size: PixelDimensions, active: bool, scene: &CpuSurface) -> Result<CpuSurface> {
    miniature_at_scale(size, active, scene, 1.)
}

pub fn miniature_at_scale(
    size: PixelDimensions,
    active: bool,
    scene: &CpuSurface,
    scale: f32,
) -> Result<CpuSurface> {
    let mut dst = CpuSurface::new(size, Color::TRANSPARENT)?;
    card(
        &mut dst,
        size.bounds(),
        Some(scene),
        INK,
        if active {
            verano::current().highlight()
        } else {
            SLATE
        },
        if active { 2. * scale } else { scale },
        5. * scale,
    )?;
    Ok(dst)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Symbol {
    Start(StartState),
    Tasks,
    Desktop,
    Restore,
    Folder,
    Browser,
    Terminal,
    Grip,
    Check,
    Back,
    Forward,
}
pub fn symbol(kind: Symbol, size: u32) -> Result<CpuSurface> {
    let mut dst = CpuSurface::new(PixelDimensions::new(size, size)?, Color::TRANSPARENT)?;
    // Supersample the small marks to keep diagonals clean at fractional scales.
    for y in 0..size {
        for x in 0..size {
            let mut sums = [0u32; 4];
            for i in 0..16 {
                let px = (x as f32 + ((i % 4) as f32 + 0.5) / 4.) * 24. / size as f32;
                let py = (y as f32 + ((i / 4) as f32 + 0.5) / 4.) * 24. / size as f32;
                let dx = px - 12.;
                let dy = py - 12.;
                let box_d = |lx, ly, w, h, r| distance(px - lx, py - ly, w, h, r);
                let stroke = |d: f32| (-1.8..=0.).contains(&d);
                let line = |from, to| segment([px, py], from, to) < 1.1;
                let mark = match kind {
                    Symbol::Start(state) => verano::current().logo(dx, dy, state),
                    Symbol::Tasks => {
                        let frame = box_d(1., 3., 22., 18., 3.);
                        if frame > 0. {
                            None
                        } else if py < 8. {
                            Some(verano::current().highlight())
                        } else if stroke(frame) {
                            Some(INK)
                        } else {
                            Some(Color::WHITE)
                        }
                    }
                    Symbol::Restore => {
                        let frame = box_d(3., 3., 18., 18., 3.);
                        if stroke(frame) {
                            Some(INK)
                        } else if frame < 0.
                            && (dy - 0.75 * dx.abs() + 2.).abs() < 1.2
                            && dx.abs() < 5.
                        {
                            Some(verano::current().highlight())
                        } else {
                            None
                        }
                    }
                    Symbol::Desktop => stroke(box_d(3., 3., 18., 18., 3.)).then_some(INK),
                    Symbol::Grip => ((dx.abs() - 2.5).powi(2)
                        + (dy.abs() - if dy.abs() > 2.5 { 5. } else { 0. }).powi(2)
                        < 1.45)
                        .then_some(Color::new(77, 95, 116, 255)),
                    Symbol::Check => (line([6.5, 12.5], [10.5, 16.5])
                        || line([10.5, 16.5], [17.5, 8.]))
                    .then_some(Color::WHITE),
                    Symbol::Back => (line([14.5, 6.], [8.5, 12.]) || line([8.5, 12.], [14.5, 18.]))
                        .then_some(INK),
                    Symbol::Forward => {
                        (line([9.5, 6.], [15.5, 12.]) || line([15.5, 12.], [9.5, 18.]))
                            .then_some(INK)
                    }
                    Symbol::Folder => {
                        if box_d(1., 7., 22., 14., 2.) <= 0. {
                            Some(mix(
                                Color::new(194, 154, 255, 255),
                                Color::new(155, 112, 244, 255),
                                py / 24.,
                            ))
                        } else if box_d(1., 3., 10., 9., 2.) <= 0.
                            || box_d(1., 5., 21., 9., 2.) <= 0.
                        {
                            Some(Color::new(136, 83, 217, 255))
                        } else {
                            None
                        }
                    }
                    Symbol::Terminal => {
                        if px > 4. && px < 11. && (dy.abs() - (10. - px) * 0.8).abs() < 1.
                            || px > 12. && px < 19. && (dy - 4.).abs() < 0.8
                        {
                            Some(Color::WHITE)
                        } else {
                            (box_d(1., 2., 22., 20., 3.) <= 0.).then_some(INK)
                        }
                    }
                    Symbol::Browser => {
                        let r = dx * dx + dy * dy;
                        if r > 118. {
                            None
                        } else if (dx * 0.55 + dy).abs() < 0.85
                            || (dx * 0.9 - dy * 0.45).abs() < 0.8 && r > 40.
                        {
                            Some(Color::WHITE)
                        } else {
                            Some(mix(
                                Color::new(109, 208, 255, 255),
                                Color::new(57, 150, 238, 255),
                                py / 24.,
                            ))
                        }
                    }
                };
                if let Some(c) = mark {
                    sums[0] += c.red as u32;
                    sums[1] += c.green as u32;
                    sums[2] += c.blue as u32;
                    sums[3] += 1;
                }
            }
            let n = sums[3];
            if n != 0 {
                dst.set_pixel(
                    x,
                    y,
                    Color::new(
                        (sums[0] / n) as u8,
                        (sums[1] / n) as u8,
                        (sums[2] / n) as u8,
                        (255 * n / 16) as u8,
                    ),
                )?;
            }
        }
    }
    Ok(dst)
}

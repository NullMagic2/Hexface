//! Verano palettes and original wallpaper assets. A session selects one
//! variant at startup so the panel and WM use the same colors and imagery.
use super::artwork::{Result, mix};
use crate::{
    geometry::PixelDimensions,
    image::ImagePixels,
    png::PngDecodeOptions,
    surface::{CpuSurface, RgbaPixel as Color},
};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verano {
    #[default]
    Ocaso,
    Brisa,
    Mango,
}
pub fn current() -> Verano {
    static THEME: OnceLock<Verano> = OnceLock::new();
    *THEME.get_or_init(|| Verano::named(&std::env::var("HEXFACE_VERANO").unwrap_or_default()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartState {
    Idle,
    Ready,
    Open,
}

const fn rgb(c: u32) -> Color {
    Color::new((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
}
impl Verano {
    pub fn named(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "brisa" => Self::Brisa,
            "mango" => Self::Mango,
            _ => Self::Ocaso,
        }
    }
    // Left, midpoint and right panel stops sampled from the Verano study.
    // Keep the base color usable on renderers without an image layer.
    pub fn style(self, css: &str) -> String {
        let (left, center, right, hover, active, menu, focus) = match self {
            Self::Brisa => (
                "#e9eee2", "#edf2e7", "#c7f0ec", "#bbf8ed", "#6af4e0", "#f4fcfa", "#0040b0",
            ),
            Self::Mango => (
                "#fdedd5", "#feecd3", "#fee8c5", "#fee082", "#fec508", "#fffaf2", "#cb1156",
            ),
            Self::Ocaso => (
                "#f1d2e1", "#fad3db", "#dfcde5", "#ffe1e5", "#fab7cb", "#fff6f8", "#402397",
            ),
        };
        css.replace("@panel", center)
            .replace(
                "@gradient",
                &format!("linear-gradient(to right, {left} 0%, {center} 52%, {right} 100%)"),
            )
            // The task scroller owns a separate native viewport. Continue
            // the middle of the gradient across that viewport.
            .replace(
                "@middle",
                &format!("linear-gradient(to right, {center} 0%, {center} 15%, {right} 138%)"),
            )
            .replace("@hover", hover)
            .replace("@active", active)
            .replace("@menu", menu)
            .replace("@focus", focus)
    }
    pub fn highlight(self) -> Color {
        match self {
            Self::Ocaso => rgb(0xc1186c),
            Self::Mango => rgb(0xcb1156),
            Self::Brisa => rgb(0x007ad4),
        }
    }
    pub fn png(self) -> &'static [u8] {
        match self {
            Self::Ocaso => include_bytes!("../../assets/verano/ocaso.png"),
            Self::Brisa => include_bytes!("../../assets/verano/brisa.png"),
            Self::Mango => include_bytes!("../../assets/verano/mango.png"),
        }
    }
    // Facets share the two diagonals from the bottom-left to the top
    // and from the top-right to the bottom. Coordinates are in a 24px grid.
    pub(super) fn logo(self, x: f32, y: f32, state: StartState) -> Option<Color> {
        let d = x.abs().max(0.5 * x.abs() + 0.8660254 * y.abs());
        if d > 9.65 {
            return None;
        }
        let rise = match state {
            StartState::Idle => 0.,
            StartState::Ready => 1.1,
            StartState::Open => 1.65,
        };
        let dy = y + rise - 0.7 * x.abs();
        if x.abs() < 5.3 && (-3.3..0.2).contains(&dy) {
            return Some(Color::WHITE);
        }
        let stops = match self {
            Self::Ocaso => [0xfdc392, 0xfd875e, 0xf94675, 0xc1186c, 0x402397],
            Self::Mango => [0xfee082, 0xfec508, 0xfd971a, 0xf55432, 0xcb1156],
            Self::Brisa => [0xf0fc66, 0x00ecc8, 0x03c7d4, 0x007ad4, 0x0040b0],
        };
        let t = (x + y + 16.) / 32.;
        let c = if y < -1.732 * x - 11.14 {
            mix(rgb(stops[0]), rgb(stops[1]), (y + 11.) / 11.)
        } else if y < -0.57735 * x {
            mix(rgb(stops[1]), rgb(stops[2]), t * 1.45)
        } else if y < -1.732 * x + 11.14 {
            mix(rgb(stops[3]), rgb(stops[4]), (y + 3.) / 16.)
        } else {
            mix(rgb(stops[3]), rgb(stops[4]), (y + 3.) / 10.)
        };
        Some(if state == StartState::Ready {
            mix(c, Color::WHITE, 0.12)
        } else {
            c
        })
    }
}

fn decode(theme: Verano) -> Result<ImagePixels> {
    Ok(ImagePixels::from_png(
        theme.png(),
        PngDecodeOptions {
            unmarked_profile: Some(crate::color::RgbProfile::Srgb),
            max_bytes: 4 * 1024 * 1024,
            max_decoded_bytes: 16 * 1024 * 1024,
            ..Default::default()
        },
    )?)
}

/// One decoded sRGB asset for the whole process. A failed decode leaves
/// each desktop backend free to use its normal solid color fallback.
pub(crate) fn image() -> Option<&'static Arc<ImagePixels>> {
    static IMAGE: OnceLock<Option<Arc<ImagePixels>>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            decode(current())
                .map(Arc::new)
                .map_err(|e| eprintln!("Verano wallpaper unavailable: {e}"))
                .ok()
        })
        .as_ref()
}

// Center-crop to keep the sun circular on non-widescreen displays.
pub(super) fn render(size: PixelDimensions, dark: bool) -> Result<CpuSurface> {
    let image = image().ok_or("Missing wallpaper")?.surface();
    let (w, h) = (size.width(), size.height());
    let (iw, ih) = (image.dimensions().width(), image.dimensions().height());
    let scale = (iw as f64 / w as f64).min(ih as f64 / h as f64);
    let coords = |len: u32, src: u32| {
        let margin = (src as f64 - scale * len as f64) / 2.;
        (0..len)
            .map(|i| ((margin + (i as f64 + 0.5) * scale) as u32).min(src - 1) as usize)
            .collect::<Vec<_>>()
    };
    let xs = coords(w, iw);
    let ys = coords(h, ih);
    let mut out = CpuSurface::new(size, Color::BLACK)?;
    for (y, sy) in ys.into_iter().enumerate() {
        let row = &image.pixels()[sy * iw as usize..];
        for (x, &sx) in xs.iter().enumerate() {
            let pixel = row[sx];
            out.set_pixel(
                x as u32,
                y as u32,
                if dark {
                    mix(pixel, rgb(0x111536), 0.69)
                } else {
                    pixel
                },
            )?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_sessions_choose_ocaso_and_each_variant_decodes_to_srgb() {
        assert_eq!(Verano::named(""), Verano::Ocaso);
        for theme in [Verano::Ocaso, Verano::Mango, Verano::Brisa] {
            let asset = decode(theme).unwrap();
            assert_eq!(asset.profile(), crate::color::RgbProfile::Srgb);
            assert!(asset.dimensions().width() > 1200);
            assert_ne!(
                theme.logo(0., -4., StartState::Idle),
                theme.logo(0., -4., StartState::Open)
            );
            assert!(theme.logo(10., 10., StartState::Idle).is_none());
        }
    }
}

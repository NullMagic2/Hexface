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
    fn stops(self) -> [u32; 3] {
        match self {
            Self::Brisa => [0xe9eee2, 0xedf2e7, 0xc7f0ec],
            Self::Mango => [0xfdedd5, 0xfeecd3, 0xfee8c5],
            Self::Ocaso => [0xf1d2e1, 0xfad3db, 0xdfcde5],
        }
    }
    pub fn panel_color(self, x: f32, task_strip: bool) -> Color {
        let [left, center, right] = self.stops().map(rgb);
        let grad = crate::effects::current_effect_settings().effective_gradients();
        if !grad.needs_gradient_pass() {
            return center;
        }
        let sampled = if task_strip {
            // The task viewport starts partway across the panel.
            mix(center, right, (x - 0.15) / 1.23)
        } else if x < 0.52 {
            mix(left, center, x / 0.52)
        } else {
            mix(center, right, (x - 0.52) / 0.48)
        };
        mix(center, sampled, grad.effective_strength())
    }
    /// Deterministic backdrop identifier for [`crate::ChromeSurfaceCache`] invalidation (`FX36`).
    pub const fn backdrop_hash(self, dark: bool) -> u64 {
        let variant_tag = match self {
            Self::Ocaso => 0x0CA5_0001_u64,
            Self::Brisa => 0xB215_A002_u64,
            Self::Mango => 0x4A96_0003_u64,
        };
        variant_tag ^ if dark { 0xDA2C_0000_0000 } else { 0 }
    }
    /// The hovered, the active and the menu background, and the focus colour.
    pub fn tones(self) -> [Color; 4] {
        match self {
            Self::Brisa => [0xbbf8ed, 0x6af4e0, 0xf4fcfa, 0x0040b0],
            Self::Mango => [0xfee082, 0xfec508, 0xfffaf2, 0xcb1156],
            Self::Ocaso => [0xffe1e5, 0xfab7cb, 0xfff6f8, 0x402397],
        }
        .map(rgb)
    }
    pub fn style(self, css: &str) -> String {
        let mut css = css.replace("@panel", &format!("#{:06x}", self.stops()[1]));
        let [hover, active, menu, focus] = self.tones();
        for (name, tone) in [
            ("@hover", hover),
            ("@active", active),
            ("@menu", menu),
            ("@focus", focus),
            ("@accent", self.highlight()),
        ] {
            let Color { red, green, blue, .. } = tone;
            css = css.replace(name, &format!("#{red:02x}{green:02x}{blue:02x}"));
        }
        css
    }
    pub fn highlight(self) -> Color {
        match self {
            Self::Ocaso => rgb(0xc1186c),
            Self::Mango => rgb(0xcb1156),
            Self::Brisa => rgb(0x007ad4),
        }
    }
    /// Default Hexface accent input seeded from this Verano study (`FX07`, `FX08`).
    pub const fn accent(self) -> crate::AccentColor {
        match self {
            Self::Ocaso => ACCENT_BERRY,
            Self::Brisa => ACCENT_FROST,
            Self::Mango => ACCENT_MANGO,
        }
    }
    /// Build Classic Light or Classic Dark semantic tokens seeded from this Verano variant,
    /// keeping wallpaper, icon theme, and accent orthogonal (`FX06`, `FX08`).
    pub fn palette(self, variant: crate::ThemeVariant) -> crate::ThemePalette {
        let mut palette = crate::ThemePalette::for_variant(variant);
        let midpoint = crate::ThemeColor::from_hex(self.stops()[1]);
        let [_, _, menu, focus] = self.tones().map(crate::ThemeColor::from_pixel);
        match variant {
            crate::ThemeVariant::Light => {
                palette.surfaces.canvas = crate::ThemeColor::from_hex(0xf2f1f5);
                palette.surfaces.panel = midpoint;
                palette.surfaces.popup = menu;
                palette.surfaces.elevated = crate::ThemeColor::from_hex(0xf4eefb);
                palette.borders.focus_ring = focus;
            }
            crate::ThemeVariant::Dark => {
                palette.surfaces.panel = palette.surfaces.panel.mix(midpoint, 0.12);
            }
        }
        palette
    }
    /// Construct a complete [`crate::Theme`] for `variant` seeded from this Verano palette.
    pub fn theme(self, variant: crate::ThemeVariant) -> crate::Theme {
        crate::Theme::for_variant(variant)
            .with_palette(self.palette(variant))
            .with_accent(self.accent())
    }
    /// Construct a [`crate::Theme`] for `variant` with Start's selected accent choice (`FX07`, `FX11`).
    pub fn theme_for_choice(self, variant: crate::ThemeVariant, choice: usize) -> crate::Theme {
        self.theme(variant).with_accent(accent_for_choice(choice))
    }
    /// Resolve panel dock glass chrome via HexTk's application-agnostic resolver (`FX11`).
    pub fn resolve_panel_chrome(
        self,
        variant: crate::ThemeVariant,
        effects: &crate::EffectSettings,
        scale: crate::ScaleFactor,
    ) -> crate::GlassChromeSpec {
        crate::resolve_glass_chrome(
            &self.theme(variant),
            effects,
            crate::ChromeSurfaceRole::PanelBar,
            crate::scale_milli_from_factor(scale),
        )
    }
    /// Resolve popup sheet glass chrome via HexTk's application-agnostic resolver (`FX11`).
    pub fn resolve_popup_chrome(
        self,
        variant: crate::ThemeVariant,
        effects: &crate::EffectSettings,
        scale: crate::ScaleFactor,
    ) -> crate::GlassChromeSpec {
        crate::resolve_glass_chrome(
            &self.theme(variant),
            effects,
            crate::ChromeSurfaceRole::PopupSheet,
            crate::scale_milli_from_factor(scale),
        )
    }
    /// Resolve Start's sliding category pill spec via HexTk's `resolve_pill_chrome` while keeping
    /// Verano / Start accent choices (`["Berry", "Violet", "Frost"]`) inside Hexface (`FX11`).
    pub fn resolve_start_pill_chrome(
        self,
        variant: crate::ThemeVariant,
        choice: usize,
        effects: &crate::EffectSettings,
        state: crate::ChromeInteractionState,
        scale: crate::ScaleFactor,
    ) -> crate::PillChromeSpec {
        let scale_milli = crate::scale_milli_from_factor(scale);
        if choice == 2 {
            let mut frost_theme = self.theme_for_choice(crate::ThemeVariant::Light, 2);
            frost_theme.palette.surfaces.elevated = crate::ThemeColor::rgb(253, 253, 255);
            let mut spec = crate::resolve_pill_chrome(
                &frost_theme,
                effects,
                crate::PillVariant::Neutral,
                state,
                scale_milli,
            );
            spec.background = crate::ThemeColor::rgb(253, 253, 255);
            spec.glow_color = crate::ThemeColor::rgb(122, 174, 255);
            let gl = effects.effective_glow();
            if gl.needs_glow_pass() {
                spec.glow_radius_px = gl.effective_device_spread_px(scale).round().max(1.0) as u32;
                spec.glow_alpha = (gl.effective_intensity() * 180.0).round().clamp(1.0, 255.0) as u8;
            }
            spec
        } else {
            let pill_theme = self.theme_for_choice(variant, choice);
            crate::resolve_pill_chrome(
                &pill_theme,
                effects,
                crate::PillVariant::ActiveIndicator,
                state,
                scale_milli,
            )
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

/// Hexface's owned Verano / Start accent choices (`FX07` — lives exclusively in Hexface, not HexTk).
pub const ACCENT_BERRY: crate::AccentColor = crate::AccentColor::from_hex(0xc1186c);
pub const ACCENT_VIOLET: crate::AccentColor = crate::AccentColor::from_hex(0x6343ae);
pub const ACCENT_FROST: crate::AccentColor = crate::AccentColor::from_hex(0x007ad4);
pub const ACCENT_MANGO: crate::AccentColor = crate::AccentColor::from_hex(0xcb1156);

/// Map Start menu's `["Berry", "Violet", "Frost"]` preference index to [`crate::AccentColor`].
pub const fn accent_for_choice(choice: usize) -> crate::AccentColor {
    match choice {
        1 => ACCENT_VIOLET,
        2 => ACCENT_FROST,
        _ => ACCENT_BERRY,
    }
}

/// Live process-wide [`crate::Theme`] snapshot (`FX08`, `FX10`).
pub fn live_theme() -> crate::Theme {
    crate::theme::current_theme()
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
            let light = theme.theme(crate::ThemeVariant::Light);
            let dark = theme.theme(crate::ThemeVariant::Dark);
            assert_eq!(light.accent, dark.accent);
            assert!(
                light.palette.surfaces.panel.relative_luminance()
                    > dark.palette.surfaces.panel.relative_luminance()
            );
            let fx_full = crate::EffectSettings::full();
            let fx_off = crate::EffectSettings::off();
            let scale = crate::ScaleFactor::default();
            let popup_on = theme.resolve_popup_chrome(crate::ThemeVariant::Light, &fx_full, scale);
            let popup_off = theme.resolve_popup_chrome(crate::ThemeVariant::Light, &fx_off, scale);
            assert!(popup_on.corner_radius_px > 0);
            assert_eq!(popup_off.corner_radius_px, 0);
            assert_eq!(popup_off.blur_radius_px, 0);
            for choice in 0..=2 {
                let pill = theme.resolve_start_pill_chrome(
                    crate::ThemeVariant::Light,
                    choice,
                    &fx_full,
                    crate::ChromeInteractionState::Hovered,
                    scale,
                );
                assert!(pill.pill_radius_px > 0);
                assert!(pill.specular_alpha > 0);
            }
        }
    }
}

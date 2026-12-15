//! Prefer theme symbols. Badge a plain bell when the unread variant is absent.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::*;
use hex_toolkit::{
    color::RgbProfile,
    geometry::PixelDimensions,
    image::ImagePixels,
    surface::{CpuSurface, RgbaPixel},
};
use std::sync::Arc;

fn bell(edge: u32, quiet: bool) -> Result<CpuSurface> {
    let mut s = CpuSurface::new(PixelDimensions::new(edge, edge)?, RgbaPixel::default())?;
    for y in 0..edge {
        for x in 0..edge {
            let x = (x as f64 + 0.5) * 24. / edge as f64;
            let y = (y as f64 + 0.5) * 24. / edge as f64;
            let r = (x - 12.).abs();
            let ring = (r * r + (y - 10.).powi(2)).sqrt();
            let stroke = (y <= 10. && (4.0..6.2).contains(&ring))
                || ((10.0..16.0).contains(&y) && (4.0..6.2).contains(&r))
                || ((16.0..18.5).contains(&y) && r < 8.)
                || (y > 19. && y < 22. && r < 2.5)
                || ((2.0..5.0).contains(&y) && r < 1.5);
            let slash = quiet && (x - y).abs() < 1.6 && (2.0..22.0).contains(&x);
            if stroke || slash {
                let color = if slash {
                    RgbaPixel::new(199, 45, 48, 255)
                } else {
                    RgbaPixel::new(45, 104, 158, 255)
                };
                s.set_pixel(
                    (x * edge as f64 / 24.) as u32,
                    (y * edge as f64 / 24.) as u32,
                    color,
                )?;
            }
        }
    }
    Ok(s)
}
fn badge(s: &mut CpuSurface) -> Result<()> {
    let edge = s.dimensions().width();
    for y in 0..edge {
        for x in 0..edge {
            let r = ((x as f64 + 0.5) / edge as f64 - 0.77)
                .hypot((y as f64 + 0.5) / edge as f64 - 0.23);
            if r < 0.23 {
                s.set_pixel(
                    x,
                    y,
                    if r < 0.175 {
                        RgbaPixel::new(231, 64, 37, 255)
                    } else {
                        RgbaPixel::new(255, 255, 255, 255)
                    },
                )?;
            }
        }
    }
    Ok(())
}
fn image(surface: CpuSurface, edge: u32) -> Result<Image> {
    Ok(Image::new_from_scaled_pixels(
        Arc::new(ImagePixels::new(surface, RgbProfile::Srgb)),
        PixelDimensions::new(edge, edge)?,
    )?)
}
pub(super) fn paint(app: &App, button: &Button, p: Paint) -> Result<()> {
    let size = p.scale.snap_edge(p.edge.into())?.max(1) as u32;
    let theme = app.runtime.window_environment().icon_theme();
    let mut names = Vec::new();
    for suffix in if p.quiet {
        ["-disabled-new", "-new-disabled", "-disabled"]
    } else {
        ["-new", "", ""]
    } {
        if suffix.contains("new") && p.unread != Some(true) {
            continue;
        }
        for base in ["notification", "notifications"] {
            names.push(format!("{base}{suffix}-symbolic"));
        }
    }
    let context = button.widget().get_style_context()?;
    let found = names.iter().find_map(|name| {
        let info = theme
            .lookup_icon(
                name,
                size,
                hex_toolkit::icon_theme::IconLookupFlags {
                    force_size: true,
                    ..Default::default()
                },
            )
            .ok()??;
        let (pixels, _) = info.load_symbolic_for_context(&context).ok()?;
        Some((
            hex_toolkit::density_resources::compose_raster(pixels.surface(), None, size).ok()?,
            name.contains("-new"),
        ))
    });
    let (mut surface, combined) = match found {
        Some(s) => s,
        None => (bell(size, p.quiet)?, false),
    };
    if p.unread == Some(true) && !combined {
        badge(&mut surface)?;
    }
    let icon = image(surface, p.edge)?;
    icon.widget().show()?;
    if let Some(old) = button.set_child(Some(&OwnedWidget::new(icon)))? {
        old.widget_state().destroy();
    }
    button
        .widget()
        .set_size_request(p.edge as i32, p.edge as i32)?;
    let name = format!(
        "Notifications · {} · {}",
        if p.quiet {
            "Do Not Disturb on"
        } else {
            "Do Not Disturb off"
        },
        match p.unread {
            Some(true) => "Unread",
            Some(false) => "All read",
            None => "History unavailable",
        }
    );
    button.widget().desktop_accessible()?.set_name(Some(&name));
    button.widget().set_tooltip_text(Some(&name))?;
    Ok(())
}
pub(in crate::session_host) fn history_icon(
    app: &App,
    key: &str,
    edge: u32,
    scale: ScaleFactor,
) -> Result<Image> {
    let hash = key.strip_prefix("hexface-").unwrap_or(key);
    if matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        let root = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")));
        if let Some(root) = root {
            let path = root.join("xfce4/notifyd/icons").join(format!("{key}.png"));
            let options = hex_toolkit::png::PngDecodeOptions {
                unmarked_profile: Some(RgbProfile::Srgb),
                max_decoded_bytes: 16 * 1024 * 1024,
                ..Default::default()
            };
            if path.symlink_metadata().is_ok_and(|m| m.is_file())
                && let Ok((pixels, logical)) =
                    hex_toolkit::density_resources::file_asset_with_options(
                        &path, edge, scale, options,
                    )
            {
                return Ok(Image::new_from_scaled_pixels(pixels, logical)?);
            }
        }
    }
    let theme = app.runtime.window_environment().icon_theme();
    if !key.contains('/') && !key.is_empty() && theme.has_icon(key) {
        return Ok(Image::new_from_icon_name(
            Some(key),
            hex_toolkit::icon_set::IconSize::MENU,
            Rc::new(theme),
        )?);
    }
    image(
        bell(scale.snap_edge(edge.into())?.max(1) as u32, false)?,
        edge,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_fallback_states_at_five_densities() {
        for edge in [20, 25, 30, 35, 40] {
            let mut variants = vec![];
            for quiet in [false, true] {
                for unread in [false, true] {
                    let mut s = bell(edge, quiet).unwrap();
                    if unread {
                        badge(&mut s).unwrap();
                    }
                    assert!(s.pixels().iter().any(|p| p.alpha == 0));
                    assert!(!variants.contains(&s.pixels().to_vec()));
                    variants.push(s.pixels().to_vec());
                }
            }
        }
    }
}

//! Desktop captions retain the native label's layout, accessible name and hit target.
use super::Result;
use crate::{Label, css::CssStylesheet};
use std::sync::Arc;

// The system label painter parses text-shadow but does not paint it. Draw a
// black copy around the glyphs in logical coordinates, before the white face.
pub(crate) fn label(text: &str, wrap: bool) -> Result<Label> {
    let make = |color: &str| -> Result<Label> {
        let label = Label::new(text);
        if wrap {
            label.set_line_wrap(true)?;
            label.set_max_width_chars(12)?;
            label.set_lines(2)?;
            label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
        }
        let size = if wrap { 14 } else { 13 };
        let style = format!(
            "label {{ color: {color}; font-weight: bold; font-size: {size}px; background-color: transparent; }}"
        );
        label
            .widget()
            .get_style_context()?
            .add_provider(Arc::new(CssStylesheet::parse(&style, 701)?));
        Ok(label)
    };
    let face = make("#ffffff")?;
    let ink = make("#000000")?;
    ink.widget().show()?;
    let copy = ink.clone();
    face.connect_text_changed(move |change| {
        let _ = copy.set_text(&change.current);
    });
    let weak = face.widget().downgrade();
    face.widget().connect_draw(move |draw| {
        if let Some(widget) = weak.upgrade() {
            let bounds = widget.allocation();
            for (dx, dy) in [
                (-1, -1),
                (0, -1),
                (1, -1),
                (-1, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1),
            ] {
                let mut shifted = bounds;
                shifted.x += dx;
                shifted.y += dy;
                if ink.widget().size_allocate(shifted).is_ok() {
                    let _ = ink.widget().draw(&draw.context);
                }
            }
        }
        false
    })?;
    Ok(face)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_captions_have_black_edges_and_transparent_margins() -> Result<()> {
        for (wrap, scale) in [(false, 120), (true, 150), (false, 240)] {
            let label = label("Computer", wrap)?;
            label.widget().set_size_request(110, 46)?;
            let layer = crate::OffscreenWindow::new()?;
            layer.set_child(Some(&crate::OwnedWidget::new(label.clone())))?;
            layer.widget().show_all()?;
            for title in ["Computer", "Documents"] {
                label.set_text(title)?;
                layer.render_at_scale(crate::ScaleFactor::new(scale, 120)?)?;
                let image = layer.get_pixbuf()?.unwrap();
                let pixels = image.surface().pixels();
                assert_eq!(pixels[0].alpha, 0);
                assert!(
                    pixels
                        .iter()
                        .filter(|p| p.alpha > 128 && p.red < 32)
                        .count()
                        > 32
                );
                assert!(
                    pixels
                        .iter()
                        .filter(|p| p.alpha > 128 && p.red > 224)
                        .count()
                        > 32
                );
            }
            layer.widget().destroy();
        }
        Ok(())
    }
}

// IconView paints text, image and selection in one pass. Subtract the two
// native foregrounds in premultiplied space to isolate glyph coverage without
// guessing where the caption wraps or tracing any part of the icon.
#[cfg(feature = "native-wayland")]
pub(super) fn outline(
    white: &crate::image::ImagePixels,
    black: &crate::image::ImagePixels,
    scale: u32,
) -> Result<Arc<crate::image::ImagePixels>> {
    use crate::surface::RgbaPixel;
    if white.dimensions() != black.dimensions() {
        return Err("Caption raster changed size".into());
    }
    let coverage: Vec<_> = white
        .surface()
        .pixels()
        .iter()
        .zip(black.surface().pixels())
        .map(|(a, b)| (u32::from(a.red.saturating_sub(b.red)) * u32::from(a.alpha) + 127) / 255)
        .collect();
    let mut surface = white.surface().clone();
    let w = white.dimensions().width();
    let h = white.dimensions().height();
    let radius = scale.div_ceil(120).max(1);
    for y in 0..h {
        for x in 0..w {
            let glyph = coverage[(y * w + x) as usize];
            if glyph == 255 {
                continue;
            }
            let mut ink = 0;
            for j in y.saturating_sub(radius)..=(y + radius).min(h - 1) {
                for i in x.saturating_sub(radius)..=(x + radius).min(w - 1) {
                    let d = i.abs_diff(x).max(j.abs_diff(y));
                    if d > 0 {
                        let weight = scale.saturating_sub((d - 1) * 120).min(120);
                        ink = ink.max(coverage[(j * w + i) as usize] * weight / 120);
                    }
                }
            }
            if ink == 0 {
                continue;
            }
            let original = white.surface().pixels()[(y * w + x) as usize];
            let alpha = u32::from(original.alpha);
            let combined = alpha + (255 - alpha) * ink / 255;
            // Composite the black keyline between the original background and glyph.
            let channel = |value: u8| {
                ((u32::from(value) * alpha * (255 - ink) / 255 + glyph * ink) / combined).min(255)
                    as u8
            };
            surface.set_pixel(
                x,
                y,
                RgbaPixel::new(
                    channel(original.red),
                    channel(original.green),
                    channel(original.blue),
                    combined as u8,
                ),
            )?;
        }
    }
    Ok(Arc::new(crate::image::ImagePixels::new(
        surface,
        white.profile(),
    )))
}

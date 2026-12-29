//! Desktop captions and shared icon cells used on both X11 and Wayland.
use super::Result;
use crate::{
    Image, Label, OwnedWidget,
    box_layout::BoxOrientation,
    css::CssStylesheet,
    fixed::Fixed,
    geometry::{PixelDimensions, PixelRect},
    icon_set::IconSize,
    icon_theme::IconTheme,
    image::ImagePixels,
    surface::RgbaPixel,
    text_layout::TextEllipsizeMode,
    widget::LabelWrapMode,
    widget_box::WidgetBox,
};
use std::{
    rc::Rc,
    sync::{Arc, OnceLock},
};

const SHORT_LINES: i32 = 2;
const ALL_LINES: i32 = -1;
/// Behind a name that covers the icon below.
pub(super) const NAME_BACK: RgbaPixel = RgbaPixel::new(24, 44, 92, 208);

fn label_style(white: bool, wrap: bool) -> Result<Arc<CssStylesheet>> {
    static SHEETS: [OnceLock<Arc<CssStylesheet>>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let slot = usize::from(white) * 2 + usize::from(wrap);
    if let Some(sheet) = SHEETS[slot].get() {
        return Ok(sheet.clone());
    }
    let color = if white { "#ffffff" } else { "#000000" };
    let size = if wrap { 14 } else { 13 };
    let sheet = Arc::new(CssStylesheet::parse(
        &format!(
            "label {{ color: {color}; font-weight: bold; font-size: {size}px; background-color: transparent; }}"
        ),
        701,
    )?);
    let _ = SHEETS[slot].set(sheet.clone());
    Ok(sheet)
}

fn cell_style() -> Result<Arc<CssStylesheet>> {
    static SHEET: OnceLock<Arc<CssStylesheet>> = OnceLock::new();
    if let Some(sheet) = SHEET.get() {
        return Ok(sheet.clone());
    }
    let sheet = Arc::new(CssStylesheet::parse(
        "box, fixed, image { background-color: transparent; }",
        701,
    )?);
    let _ = SHEET.set(sheet.clone());
    Ok(sheet)
}

/// Shows the whole name of an icon, or its first lines.
pub(super) fn unfold(label: &Label, whole: bool) -> Result<()> {
    let lines = if whole { ALL_LINES } else { SHORT_LINES };
    if label.lines() == lines {
        return Ok(());
    }
    let (cut, wrap) = if whole {
        (TextEllipsizeMode::None, LabelWrapMode::WordCharacter)
    } else {
        (TextEllipsizeMode::End, LabelWrapMode::Word)
    };
    label.set_lines(lines);
    label.set_line_wrap_mode(wrap)?;
    label.set_ellipsize(cut)?;
    Ok(())
}

// The system label painter parses text-shadow but does not paint it. Draw a
// black copy around the glyphs in logical coordinates, before the white face.
pub(crate) fn label(text: &str, wrap: bool) -> Result<Label> {
    let make = |white: bool| -> Result<Label> {
        let label = Label::new(text);
        if wrap {
            label.set_line_wrap(true)?;
            label.set_max_width_chars(12);
            unfold(&label, false)?;
        }
        label
            .widget()
            .get_style_context()?
            .add_provider(label_style(white, wrap)?);
        Ok(label)
    };
    let face = make(true)?;
    let ink = make(false)?;
    ink.widget().show()?;
    let copy = ink.clone();
    face.connect_text_changed(move |change| {
        let _ = copy.set_text(&change.current);
    });
    let weak = face.downgrade();
    face.widget().connect_draw(move |draw| {
        if let Some(face) = weak.upgrade() {
            if wrap && unfold(&ink, face.lines() == ALL_LINES).is_err() {
                return false;
            }
            let bounds = face.widget().allocation();
            if bounds.width <= 0 || bounds.height <= 0 {
                return false;
            }
            if let Ok(expanded) = PixelRect::new(
                i64::from(bounds.x) - 1,
                i64::from(bounds.y) - 1,
                (bounds.width + 2) as u32,
                (bounds.height + 2) as u32,
            ) && expanded.intersection(draw.context.clip).is_none()
            {
                return false;
            }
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

/// Shared desktop icon cell (icon + emblems + outlined 2-line caption) reused on X11 and Wayland.
pub(super) fn icon_cell_widget(
    theme: &IconTheme,
    icons: &[String],
    fallback: &str,
    custom: Option<&Arc<ImagePixels>>,
    emblems: &[String],
    text: &str,
    icon_size: i32,
    cell_size: [i32; 2],
) -> Result<(WidgetBox, Label, String)> {
    let icon_size = icon_size.clamp(16, 192);
    let transparent = cell_style()?;
    let cell = WidgetBox::new(BoxOrientation::Vertical, 4);
    cell.widget()
        .get_style_context()?
        .add_provider(transparent.clone());
    cell.widget().set_size_request(cell_size[0], cell_size[1]);
    let chosen = icons
        .iter()
        .find(|n| !n.contains('/') && theme.has_icon(n))
        .cloned()
        .or_else(|| theme.has_icon(fallback).then(|| fallback.to_owned()))
        .unwrap_or_else(|| "image-missing".into());
    let image = if let Some(pixels) = custom {
        Image::new_from_scaled_pixels(
            pixels.clone(),
            PixelDimensions::new(icon_size as u32, icon_size as u32)?,
        )?
    } else {
        let image =
            Image::new_from_icon_name(Some(&chosen), IconSize::DIALOG, Rc::new(theme.clone()))?;
        image.set_pixel_size(icon_size)?;
        image
    };
    image
        .widget()
        .get_style_context()?
        .add_provider(transparent.clone());
    let art = Fixed::new();
    art.widget()
        .get_style_context()?
        .add_provider(transparent.clone());
    art.widget().set_size_request(icon_size, icon_size);
    // Center the image over its label.
    art.widget().set_alignment(
        crate::WidgetLayoutAxis::Horizontal,
        crate::WidgetAlignment::Center,
    );
    art.put(&OwnedWidget::new(image), 0, 0)?;
    for (index, emblem) in emblems.iter().take(4).enumerate() {
        let size = (icon_size / 2).clamp(12, 32);
        let image =
            Image::new_from_icon_name(Some(emblem), IconSize::MENU, Rc::new(theme.clone()))?;
        image.set_pixel_size(size)?;
        image
            .widget()
            .get_style_context()?
            .add_provider(transparent.clone());
        art.put(
            &OwnedWidget::new(image),
            if index % 2 == 0 { icon_size - size } else { 0 },
            if index < 2 { icon_size - size } else { 0 },
        )?;
    }
    let caption = label(text, true)?;
    cell.pack_start(OwnedWidget::new(art), false, true, 0)?;
    cell.pack_start(OwnedWidget::new(caption.clone()), false, true, 0)?;
    Ok((
        cell,
        caption,
        if custom.is_some() {
            "file-content".into()
        } else {
            chosen
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_captions_have_black_edges_and_transparent_margins() -> Result<()> {
        for (wrap, scale) in [(false, 120), (true, 150), (false, 240)] {
            let label = label("Computer", wrap)?;
            label.widget().set_size_request(110, 46);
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

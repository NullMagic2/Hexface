//! Module: hexface.wm.title_bar
//! Purpose: The title bar of GTK 3's default theme, for every Hexface window on both displays.
//! Created: 2026-12-22
//! Architecture: HexTk's header bar is the only drawing. Windows that own one use STYLE, and the
//! X11 window manager renders the same widget offscreen for windows that own none.
use hextk::{
    Label, OffscreenWindow, OwnedWidget, ScaleFactor,
    css::CssStylesheet,
    header_bar::{HeaderBar, HeaderBarDecorationContext},
    image::ImagePixels,
    text_layout::TextEllipsizeMode,
    widget::WidgetStateFlags,
};
use std::sync::Arc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Logical size of the bar with its border line, and of one button with the space after it.
pub const HEIGHT: i64 = 37;
pub const BUTTON: i64 = 34;
/// Logical radius of the two top corners of a window.
pub const RADIUS: i64 = 8;
/// Before the style that an application gives its other widgets.
const PRIORITY: u32 = 650;
/// The order in the bar, from the left.
const LAYOUT: &str = ":minimize,maximize,close";

/// The rules of GTK 3's Adwaita theme for a header bar and its window buttons.
pub const STYLE: &str = r#"
headerbar { padding: 0 6px; min-height: 46px; border: 0px solid #bfb8b1; border-bottom-width: 1px; color: #2e3436; background-color: #dfdcd8; background-image: linear-gradient(to top, #dad6d2, #e1dedb); box-shadow: inset 0 1px rgba(255, 255, 255, 0.8); }
headerbar:backdrop { border-bottom-color: #d5d0cc; color: #929595; background-color: #f6f5f4; background-image: none; }
headerbar .title { padding: 0 12px; font-size: 15px; font-weight: bold; color: #2e3436; }
headerbar .title:backdrop { color: #929595; }
headerbar.default-decoration { min-height: 28px; padding: 4px; }
headerbar button.titlebutton { border: 1px solid transparent; border-radius: 9999px; padding: 6px; margin: 0 2px; min-width: 0; min-height: 0; color: #2e3436; background-color: transparent; background-image: none; box-shadow: none; }
headerbar button.titlebutton:backdrop { color: #929595; }
headerbar button.titlebutton:hover { border-color: #cdc7c2; background-color: #f6f5f4; }
headerbar button.titlebutton:active { border-color: #cdc7c2; background-color: #d6d1cd; }
headerbar.default-decoration button.titlebutton { min-width: 26px; min-height: 26px; padding: 0; margin: 0; }
"#;

/// What a window's bar shows besides its title.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Look {
    pub active: bool,
    pub maximized: bool,
    /// The button under the pointer, counted from the right.
    pub hovered: Option<usize>,
}

/// The bar in device pixels for a window of this logical width.
pub fn render(title: &str, width: u32, scale: ScaleFactor, look: Look) -> Result<Arc<ImagePixels>> {
    thread_local! {
        static SHEET: std::result::Result<Arc<CssStylesheet>, String> =
            CssStylesheet::parse(STYLE, PRIORITY)
                .map(Arc::new)
                .map_err(|error| error.to_string());
    }
    let sheet = SHEET.with(Clone::clone)?;
    let layer = OffscreenWindow::new()?;
    let bar = HeaderBar::new()?;
    let label = Label::new(title);
    label.set_single_line_mode(true)?;
    label.set_ellipsize(TextEllipsizeMode::End)?;
    label.widget().get_style_context()?.add_class("title")?;
    bar.set_custom_title(Some(&OwnedWidget::new(label.clone())))?;
    bar.set_show_close_button(true);
    bar.widget()
        .get_style_context()?
        .add_class("default-decoration")?;
    bar.widget()
        .set_size_request(width.max(1) as i32, HEIGHT as i32)?;
    layer.set_child(Some(&OwnedWidget::new(bar.clone())))?;
    bar.synchronize_window_controls(
        HeaderBarDecorationContext {
            is_toplevel: true,
            sovereign: true,
            resizable: true,
            deletable: true,
            maximized: look.maximized,
            window_icon_available: false,
            application_menu_available: false,
            shell_shows_application_menu: false,
        },
        Some(LAYOUT),
    )?;
    let buttons: Vec<_> = bar
        .window_controls()
        .iter()
        .map(|(_, button)| button.widget().clone())
        .collect();
    for widget in [bar.widget(), label.widget().clone()]
        .iter()
        .chain(&buttons)
    {
        widget.get_style_context()?.add_provider(sheet.clone());
        if !look.active {
            widget.set_state_flags(WidgetStateFlags::BACKDROP, false)?;
        }
    }
    if let Some(button) = look
        .hovered
        .and_then(|index| buttons.iter().rev().nth(index))
    {
        button.set_state_flags(WidgetStateFlags::PRELIGHT, false)?;
    }
    layer.widget().show_all()?;
    layer.render_at_scale(scale)?;
    let image = layer.get_pixbuf()?.ok_or("Empty title bar")?;
    layer.set_child(None)?;
    layer.widget().destroy();
    Ok(image)
}

/// How much of each pixel a round top left corner covers, row by row from the outside.
pub fn corner_coverage(radius: u32) -> Vec<Vec<f64>> {
    let edge = f64::from(radius);
    let away = |pixel: u32| edge - f64::from(pixel) - 0.5;
    let cover = |x, y| (edge - away(x).hypot(away(y)) + 0.5).clamp(0.0, 1.0);
    (0..radius)
        .map(|y| (0..radius).map(|x| cover(x, y)).collect())
        .collect()
}

/// Pixels in each top row that the round corners of a window of GTK's theme do not touch.
pub fn corner_insets(scale: ScaleFactor, radius: i64) -> Vec<u32> {
    let radius = scale.snap_edge(radius).unwrap_or(radius).max(0) as u32;
    corner_coverage(radius)
        .iter()
        .map(|row| row.iter().take_while(|cover| **cover == 0.0).count() as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_shows_its_state_at_every_scale() {
        for (numerator, denominator) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
            let scale = ScaleFactor::new(numerator, denominator).unwrap();
            let draw = |look| render("Máquina – Hexface", 640, scale, look).unwrap();
            let active = Look {
                active: true,
                ..Look::default()
            };
            let bar = draw(active);
            let height = scale.snap_edge(HEIGHT).unwrap() as u32;
            assert_eq!(
                bar.dimensions().width(),
                scale.snap_edge(640).unwrap() as u32
            );
            assert!(bar.dimensions().height().abs_diff(height) <= 1);
            for look in [
                Look::default(),
                Look {
                    maximized: true,
                    ..active
                },
                Look {
                    hovered: Some(0),
                    ..active
                },
            ] {
                assert_ne!(draw(look).surface().pixels(), bar.surface().pixels());
            }
        }
    }

    #[test]
    fn corners_are_round() {
        let insets = corner_insets(ScaleFactor::new(2, 1).unwrap(), RADIUS);
        assert_eq!(insets.len(), 16);
        assert!(insets[0] >= 9 && insets[15] == 0);
        assert!(insets.is_sorted_by(|a, b| a >= b));
    }
}

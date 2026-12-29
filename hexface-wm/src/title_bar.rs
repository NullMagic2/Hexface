//! Module: hexface.wm.title_bar
//! Purpose: Render unified HexTk native window title bars for every Hexface window on X11 and Wayland.
//! Created: 2026-12-22
//! Architecture: HexTk's native HeaderBar and WindowChromeStyle (resolved from the live default
//! theme manager) are the single source of truth; the WM renders the same widget offscreen for
//! windows without client-side decorations.
use hextk::{
    Label, OffscreenWindow, OwnedWidget, ScaleFactor,
    css::CssStylesheet,
    header_bar::{HeaderBar, HeaderBarDecorationContext},
    image::ImagePixels,
    text_layout::TextEllipsizeMode,
    widget::WidgetStateFlags,
    window_chrome::WindowChromeStyle,
};
use std::cell::RefCell;
use std::sync::Arc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Logical size of the bar with its border line, and of one button with the space after it.
pub const HEIGHT: i64 = hextk::window_chrome::CLASSIC_TITLEBAR_HEIGHT_PX as i64;
pub const BUTTON: i64 = 34;
/// Logical radius of the two top corners of a window.
pub const RADIUS: i64 = 8;
/// Priority matching HexTk's native theme stylesheet.
const PRIORITY: u32 = hextk::theme::THEME_PROVIDER_PRIORITY;
/// The order in the bar, from the left.
const LAYOUT: &str = ":minimize,maximize,close";

fn chrome_stylesheet(height: u32) -> Result<Arc<CssStylesheet>> {
    let theme_gen = hextk::theme::theme_generation();
    let fx_gen = hextk::effects::effect_generation();
    thread_local! {
        static SHEET: RefCell<Option<(u64, u64, u32, Arc<CssStylesheet>)>> = const { RefCell::new(None) };
    }
    SHEET.with(|slot| {
        if let Some((tg, fg, h, cached)) = slot.borrow().as_ref()
            && *tg == theme_gen
            && *fg == fx_gen
            && *h == height
        {
            return Ok(cached.clone());
        }
        let mut chrome = WindowChromeStyle::current();
        chrome.metrics.titlebar_height = height.saturating_sub(chrome.metrics.divider_height);
        let css = chrome.to_scoped_css(0);
        let parsed = Arc::new(CssStylesheet::parse(&css, PRIORITY)?);
        *slot.borrow_mut() = Some((theme_gen, fx_gen, height, parsed.clone()));
        Ok(parsed)
    })
}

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
    render_size(title, [width, HEIGHT as u32], scale, look)
}

/// The same for a bar whose height something else decides.
pub fn render_size(
    title: &str,
    [width, height]: [u32; 2],
    scale: ScaleFactor,
    look: Look,
) -> Result<Arc<ImagePixels>> {
    let sheet = chrome_stylesheet(height)?;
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
        .set_size_request(width.max(1) as i32, height as i32);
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

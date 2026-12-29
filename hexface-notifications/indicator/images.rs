//! Module: hexface.notifications.indicator.images
//! Purpose: Draw the bell, its badge, the symbols of the popup and the pictures of applications.
//! Created: 2026-12-22
//! Architecture: Symbols are outlines in one colour, like those of Start. A saved notification
//! names a picture of the icon theme or a file that the history service keeps in its cache.
use super::{text::text, *};
use crate::session_host::window_kit;
use hex_toolkit::{
    Overlay, panel_navigation::verano, widget_layout::WidgetAlignment,
};

pub(in crate::session_host) const INK: &str = "#17243c";
pub(super) const BELL: &str = r#"<path d="M6 17V11a6 6 0 0 1 12 0v6l1.7 1.5H4.3ZM10 21.2a2.2 2.2 0 0 0 4 0M12 5V3.2"/>"#;
pub(super) const QUIET_BELL: &str = r#"<path d="M6 17V11a6 6 0 0 1 9.4-4.9M18 11v6l1.7 1.5H4.3L6 17M10 21.2a2.2 2.2 0 0 0 4 0M12 5V3.2M20.5 3.5l-17 17"/>"#;
pub(super) const MOON: &str = r#"<path d="M20 14.2A8.3 8.3 0 1 1 9.8 4a6.6 6.6 0 0 0 10.2 10.2Z"/>"#;
pub(in crate::session_host) const CROSS: &str = r#"<path d="M6.5 6.5l11 11M17.5 6.5l-11 11"/>"#;
pub(in crate::session_host) const DOWN: &str = r#"<path d="M6 9.5l6 6 6-6"/>"#;
pub(in crate::session_host) const UP: &str = r#"<path d="M6 14.5l6-6 6 6"/>"#;
pub(in crate::session_host) const BACK: &str = r#"<path d="M14.5 6l-6 6 6 6"/>"#;
pub(super) const MORE: &str = r#"<path stroke-width="2.6" d="M5.5 12h.01M12 12h.01M18.5 12h.01"/>"#;
pub(super) const TRASH: &str = r#"<path d="M4.5 7h15M9.5 7V4.5h5V7M6.5 7l.8 12.5h9.4L17.5 7M10 10.5v5.5M14 10.5v5.5"/>"#;
pub(super) const SLIDERS: &str = r#"<path d="M4 8h8M17 8h3M4 16h3M12 16h8"/><circle cx="14.5" cy="8" r="2.4"/><circle cx="9.5" cy="16" r="2.4"/>"#;
pub(in crate::session_host) const ROUND: &str = r#"<circle cx="12" cy="12" r="7"/>"#;
pub(super) const SQUARE: &str = r#"<path d="M7.5 5h9A2.5 2.5 0 0 1 19 7.5v9a2.5 2.5 0 0 1-2.5 2.5h-9A2.5 2.5 0 0 1 5 16.5v-9A2.5 2.5 0 0 1 7.5 5Z"/>"#;

/// The part of the panel icon size that the bell takes, in percent.
const BELL_PART: i32 = 72;
const PANEL_STROKE: f64 = 1.4;

pub(in crate::session_host) fn accent() -> String {
    let color = verano::current().highlight();
    format!("#{:02x}{:02x}{:02x}", color.red, color.green, color.blue)
}

/// The mark of a chosen option, over its round or square outline.
pub(in crate::session_host) fn chosen(outline: &str) -> String {
    let accent = accent();
    let mark = if outline == ROUND {
        format!(r#"<circle cx="12" cy="12" r="3" fill="{accent}" stroke="{accent}"/>"#)
    } else {
        format!(r#"<path stroke="{accent}" stroke-width="2.6" d="M8.3 12.2l2.7 2.7 4.8-5.4"/>"#)
    };
    format!("{outline}{mark}")
}

/// An outline drawn on a grid of 24 units.
pub(in crate::session_host) fn outline(shape: &str, color: &str, size: u32) -> Result<Image> {
    let drawing = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="{color}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{shape}</svg>"#
    );
    window_kit::icon(&drawing, size)
}

/// An outline in the colour and the weight of the other symbols in the panel.
pub(in crate::session_host) fn panel_outline(shape: &str, size: u32) -> Result<Image> {
    let shape = format!(r#"<g stroke-width="{PANEL_STROKE}">{shape}</g>"#);
    outline(&shape, INK, size)
}

pub(super) fn paint(button: &Button, p: Paint) -> Result<()> {
    let shape = if p.quiet { QUIET_BELL } else { BELL };
    let size = (p.edge as i32 * BELL_PART / 100).max(1);
    let content = Overlay::new();
    content.add(&OwnedWidget::new(panel_outline(shape, size as u32)?))?;
    if let Some(unread) = p.unread.filter(|unread| *unread > 0) {
        let badge = Label::new(recent::badge(unread, client::UNREAD_LIMIT));
        let widget = badge.widget();
        window_kit::class(&widget, "notification-badge")?;
        widget.set_alignment(WidgetLayoutAxis::Horizontal, WidgetAlignment::End);
        widget.set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Start);
        let id = content.add_overlay(&OwnedWidget::new(badge))?;
        content.set_overlay_pass_through(id, true)?;
    }
    content.widget().show_all()?;
    if let Some(old) = button.set_child(Some(&OwnedWidget::new(content)))? {
        old.widget_state().destroy();
    }
    let widget = button.widget();
    widget.set_size_request(p.edge as i32, p.edge as i32);
    let words = text();
    let mut name = match p.unread {
        None => words.unavailable.to_owned(),
        Some(0) => format!("{} · {}", words.title, words.all_read),
        Some(unread) => {
            let count = recent::badge(unread, client::UNREAD_LIMIT);
            format!("{} · {count} {}", words.title, words.unread)
        }
    };
    if p.quiet {
        name = format!("{name} · {}", words.quiet_on);
    }
    widget.get_accessible()?.set_name(Some(&name));
    widget.set_tooltip_text(Some(&name))?;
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
                max_decoded_bytes: 16 * 1024 * 1024,
                ..hex_toolkit::png::PngDecodeOptions::pixbuf()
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
    match theme_icon(app, key, edge)? {
        Some(icon) => Ok(icon),
        None => outline(BELL, INK, edge),
    }
}

pub(super) fn theme_icon(app: &App, name: &str, edge: u32) -> Result<Option<Image>> {
    let theme = app.runtime.window_environment().icon_theme();
    if name.is_empty() || name.contains('/') || !theme.has_icon(name) {
        return Ok(None);
    }
    let size = hex_toolkit::icon_set::IconSize::MENU;
    let icon = Image::new_from_icon_name(Some(name), size, Rc::new(theme))?;
    icon.set_pixel_size(edge as i32)?;
    Ok(Some(icon))
}

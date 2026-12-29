//! Module: hexface.session_host.window_kit
//! Purpose: Give Hexface's own windows one look, start them on either display, and build rows.
//! Created: 2026-12-22
//! Architecture: Keyway, Snappy and the portal share these pieces. A window adds only the style
//! rules of its own widgets. No application state or saved setting belongs here.
use crate::display_end;
use hextk::{
    Button, GdkNativeDisplayManager, Image, Label, LabelWrapMode, OwnedWidget, ScrolledWindow,
    Window,
    application::ApplicationRuntime,
    box_layout::BoxOrientation,
    css::CssProvider,
    dialog::{DialogWindow, ResponseId},
    geometry::PixelDimensions,
    list_box::{ListBox, ListBoxRow},
    list_selection::ListSelectionMode,
    scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy},
    style_context::StyleEnvironment,
    svg::SvgDocument,
    toolkit_init::GtkInitialization,
    vector_path::{FlattenOptions, FlattenedPath, PathBuilder, PathCommand, PathPoint},
    widget::WidgetState,
    widget_box::WidgetBox,
    widget_layout::{WidgetAlignment, WidgetLayoutAxis, WidgetMargins},
    widget_object::WidgetObject,
};
use std::{sync::Arc, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Scoped Hexface shell class priority: sits directly above HexTk's default StyleEngine
/// (`THEME_PROVIDER_PRIORITY = 620`) while leaving all generic native widgets to the toolkit.
pub(crate) const PRIORITY: u32 = hextk::theme::THEME_PROVIDER_PRIORITY + 1;
/// Pixels drawn for each logical one, enough for the largest usual display scale.
pub(crate) const ICON_DENSITY: u32 = 3;
/// Lines that make up each corner of a rounded shape.
const CORNER_STEPS: usize = 8;
const DISPLAY_WAIT: Duration = Duration::from_secs(8);
const QUESTION_WIDTH: i32 = 520;
const QUESTION_MARGINS: [i16; 4] = [28, 2, 28, 24];
const DIALOG_ICON_SIZE: u32 = 60;
const DIALOG_TEXT_CHARS: i32 = 46;

/// Semantic tone for a dialog's leading badge icon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DialogTone {
    Danger,
    Warning,
    Info,
}

/// The Ocaso icons: the warning (move to trash) and danger (delete permanently) badges and the
/// dialog's close button.
const WARNING_ICON: &str = include_str!("icons/ocaso-dialog-warning.svg");
const DANGER_ICON: &str = include_str!("icons/ocaso-delete-permanent.svg");
const CLOSE_ICON: &str = include_str!("icons/ocaso-window-close.svg");
const CLOSE_ICON_SIZE: u32 = 18;

impl DialogTone {
    fn svg(self) -> &'static str {
        match self {
            Self::Danger => DANGER_ICON,
            Self::Warning => WARNING_ICON,
            Self::Info => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><defs><radialGradient id="g" cx="38%" cy="28%" r="68%"><stop offset="0%" stop-color="#8d6be8"/><stop offset="55%" stop-color="#633ec4"/><stop offset="100%" stop-color="#452499"/></radialGradient></defs><circle cx="32" cy="33" r="29" fill="#321873" fill-opacity="0.30"/><circle cx="32" cy="32" r="28" fill="url(#g)" stroke="#3e1f8c" stroke-width="1.5"/><path d="M13 22 C18 11, 46 11, 51 22 C43 16, 21 16, 13 22 Z" fill="#ffffff" fill-opacity="0.22"/><circle cx="32" cy="19.5" r="3.2" fill="#ffffff"/><path d="M29.4 28.2 C29.4 26.8, 30.5 25.8, 32 25.8 C33.5 25.8, 34.6 26.8, 34.6 28.2 L34.6 46.5 C34.6 47.9, 33.5 49, 32 49 C30.5 49, 29.4 47.9, 29.4 46.5 Z" fill="#ffffff"/></svg>"##,
        }
    }
}

/// Scoped framing for Hexface question dialogs; generic buttons, entries, and labels use
/// HexTk's native widgets and default theme manager directly.
const QUESTION_STYLE: &str = r#"
.hexface-question { background-color: @surface_elevated; background-image: none; color: @text_primary; border: 2px solid @border_default; border-radius: 22px; }
.hexface-question .titlebar { background-color: transparent; background-image: none; border: none; box-shadow: none; min-height: 0; }
.hexface-question button.hexface-dialog-close { background-color: @surface_card; background-image: none; border: 1px solid @border_subtle; border-radius: 999px; padding: 9px; min-width: 0; min-height: 0; box-shadow: none; }
.hexface-question button.hexface-dialog-close:hover { background-color: @hover; background-image: none; }
.hexface-question button.hexface-dialog-close:active { background-color: @active; background-image: none; }
.hexface-question viewport, .hexface-question scrolledwindow, .hexface-question box { background-color: transparent; background-image: none; }
.hexface-question label.hexface-dialog-title { color: @text_primary; font-size: 20px; font-weight: bold; }
"#;
/// Marks secondary text.
pub(crate) const DIM: &str = "kit-dim";

/// Common X11/GDK key symbols, pointer buttons, modifiers, and popup limits shared across windows.
pub(crate) const KEY_ESCAPE: u32 = 0xff1b;
pub(crate) const KEY_HOME: u32 = 0xff50;
pub(crate) const KEY_UP: u32 = 0xff52;
pub(crate) const KEY_DOWN: u32 = 0xff54;
pub(crate) const KEY_DELETE: u32 = 0xffff;
pub(crate) const PRIMARY_BUTTON: u32 = 1;
pub(crate) const MIDDLE_BUTTON: u32 = 2;
pub(crate) const SECONDARY_BUTTON: u32 = 3;
pub(crate) const CONTROL_MASK: u32 = 1 << 2;
pub(crate) const POPUP_MAX_HEIGHT: i32 = 640;
pub(crate) const POPUP_POLL_MS: u64 = 50;

/// Scoped Hexface helper classes only; native controls inherit from HexTk's default StyleEngine.
const STYLE: &str = r#"
.kit-dim, .kit-dim label { font-size: 13px; color: @text_secondary; }
.kit-card { background-color: @surface_card; border: 1px solid @border_default; border-radius: 9px; }
.kit-card row { background-color: transparent; border-bottom: 1px solid @border_subtle; padding: 0; }
.kit-card row:last-child { border-bottom: 0px solid transparent; }
.kit-card row:selected { background-color: @active; color: @on_accent_soft; }
stackswitcher button { border-radius: 0; padding: 5px 20px; }
stackswitcher button:first-child { border-radius: 6px 0 0 6px; }
stackswitcher button:last-child { border-radius: 0 6px 6px 0; }
stackswitcher button:not(:first-child) { border-left-width: 0; }
"#;

/// The runtime of a program that has only this window, on X11 or Wayland.
pub(crate) struct Host {
    pub runtime: ApplicationRuntime,
    pub styles: StyleEnvironment,
}

impl Host {
    pub fn open() -> Result<Self> {
        let manager = GdkNativeDisplayManager::new();
        let runtime = ApplicationRuntime::with_display_manager(&manager);
        let mut arguments = std::env::args().take(1).collect();
        let initialization = GtkInitialization::new(&runtime);
        let ready = runtime
            .context()
            .wait_future(initialization.init_check(&mut arguments), DISPLAY_WAIT)?;
        if !ready {
            return Err("Hexface display unavailable".into());
        }
        display_end::follow_default(&runtime);
        Ok(Self {
            styles: initialization.style_environment(),
            runtime,
        })
    }

    /// Whether the display is lost, as at a logout.
    pub fn closed(&self) -> bool {
        let display = self.runtime.display_manager().get_default_display();
        display.is_none_or(|display| display.is_closed())
    }

    /// Reads the installed fonts, which the first text would otherwise wait for.
    pub fn load_fonts(&self) -> Result<()> {
        Label::new("").widget().effective_font_map()?;
        Ok(())
    }

    /// A window with the shared look. The Wayland session recognises it by the class.
    pub fn window(&self, name: &str, class: &str, style: &str) -> Result<Window> {
        window(&self.runtime, &self.styles, name, class, style)
    }
}

/// Seed HexTk's default theme manager with the active Ocaso/Verano theme and bind
/// `default_style_engine()` + `default_effect_engine()` to `screen` at their native priorities.
pub(crate) fn bind_screen_theme(
    styles: &StyleEnvironment,
    screen: &hextk::gdk_desktop::GdkScreen,
    config: Option<&std::path::Path>,
) {
    static SEEDED_DEFAULT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    static SEEDED_CONFIG: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if config.is_some() {
        SEEDED_CONFIG.get_or_init(|| {
            let initial = crate::appearance_policy::resolve_session_theme(config);
            let _ = hextk::theme::set_theme(initial);
        });
    } else {
        SEEDED_DEFAULT.get_or_init(|| {
            if SEEDED_CONFIG.get().is_none() {
                let initial = crate::appearance_policy::resolve_session_theme(None);
                let _ = hextk::theme::set_theme(initial);
            }
        });
    }
    hextk::theme::default_style_engine().bind_screen(styles, screen);
    hextk::effects::default_effect_engine().bind_screen(styles, screen);
}

pub(crate) fn window(
    runtime: &ApplicationRuntime,
    styles: &StyleEnvironment,
    name: &str,
    class: &str,
    style: &str,
) -> Result<Window> {
    let window = Window::with_environment(&runtime.window_environment())?;
    window.set_wmclass(Some(name), Some(class))?;
    let screen = runtime
        .display_manager()
        .get_default_display()
        .ok_or("No display")?
        .get_default_screen();
    let screen_id = screen.identity();
    bind_screen_theme(styles, &screen_id, None);
    let combined = format!("{STYLE}{QUESTION_STYLE}{style}");
    let provider = CssProvider::new();
    provider.load_from_data(&combined, PRIORITY)?;
    styles.add_css_provider_for_screen(&screen_id, &provider, PRIORITY);
    Ok(window)
}

pub(crate) fn align(widget: &WidgetState, vertical: WidgetAlignment) -> Result<()> {
    widget.set_alignment(WidgetLayoutAxis::Vertical, vertical);
    Ok(())
}

pub(crate) fn class(widget: &WidgetState, name: &str) -> Result<()> {
    Ok(widget.get_style_context()?.add_class(name)?)
}

/// Apply or remove a CSS class only when its current presence differs.
pub(crate) fn set_class(widget: &WidgetState, name: &str, enabled: bool) -> Result<()> {
    let style = widget.get_style_context()?;
    if style.has_class(name) != enabled {
        if enabled {
            style.add_class(name)?;
        } else {
            style.remove_class(name);
        }
    }
    Ok(())
}

/// Show or hide a widget only when its visibility actually changes.
pub(crate) fn set_shown(widget: &WidgetState, shown: bool) -> Result<()> {
    match (widget.is_visible(), shown) {
        (false, true) => widget.show()?,
        (true, false) => widget.hide()?,
        _ => (),
    }
    Ok(())
}

/// Update a widget's tooltip only when the text actually changes.
pub(crate) fn set_tooltip(widget: &WidgetState, tip: Option<&str>) -> Result<()> {
    if widget.get_tooltip_text().as_deref() != tip {
        widget.set_tooltip_text(tip)?;
    }
    Ok(())
}

pub(crate) fn margins([left, top, right, bottom]: [i16; 4]) -> WidgetMargins {
    WidgetMargins {
        left,
        right,
        top,
        bottom,
    }
}

/// Gives a dialog its surface, size, margins and button spacing. The dialog draws its own
/// frame, a rounded card: its top strip moves the window and holds the close button.
pub(crate) fn question(dialog: &DialogWindow) -> Result<()> {
    let window = dialog.window();
    window.set_modal(true)?;
    let close = Button::new_empty();
    close.set_image(Some(&icon(CLOSE_ICON, CLOSE_ICON_SIZE)?))?;
    close.set_always_show_image(true)?;
    close.widget().get_accessible()?.set_name(Some("Close"));
    class(&close.widget(), "hexface-dialog-close")?;
    close.widget().set_margins(margins([0, 14, 14, 0]));
    // Closing answers as the window manager's close would.
    let weak = dialog.downgrade();
    close.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            let _ = dialog.response(ResponseId::DELETE_EVENT);
        }
    })?;
    let bar = WidgetBox::new(BoxOrientation::Horizontal, 0);
    bar.pack_end(OwnedWidget::new(close), false, false, 0)?;
    window.set_titlebar(Some(&OwnedWidget::new(bar)))?;
    // A least width, not a fixed one: longer text and buttons widen the dialog.
    window.widget().set_size_request(QUESTION_WIDTH, -1);
    class(&window.widget(), "hexface-question")?;
    let body = dialog.get_vbox();
    body.set_spacing(18);
    body.widget().set_margins(margins(QUESTION_MARGINS));
    class(&body.widget(), "hexface-question-body")?;
    dialog.get_action_area().set_spacing(12);
    Ok(())
}

/// A dialog's message: its tone's icon beside a bold heading and optional detail.
pub(crate) fn dialog_message(
    tone: DialogTone,
    heading: &str,
    detail: Option<&str>,
) -> Result<WidgetBox> {
    let row = WidgetBox::new(BoxOrientation::Horizontal, 20);
    let badge = icon(tone.svg(), DIALOG_ICON_SIZE)?;
    align(&badge.widget(), WidgetAlignment::Center)?;
    row.pack_start(OwnedWidget::new(badge), false, false, 0)?;
    let text = column(6);
    align(&text.widget(), WidgetAlignment::Center)?;
    let title = Label::new(heading);
    title.set_xalign(0.);
    title.set_line_wrap(true)?;
    title.set_line_wrap_mode(LabelWrapMode::WordCharacter)?;
    title.set_max_width_chars(DIALOG_TEXT_CHARS);
    class(&title.widget(), "hexface-dialog-title")?;
    pack(&text, title)?;
    if let Some(detail) = detail.map(str::trim).filter(|s| !s.is_empty()) {
        let body = Label::new(detail);
        body.set_xalign(0.);
        body.set_line_wrap(true)?;
        body.set_line_wrap_mode(LabelWrapMode::WordCharacter)?;
        body.set_max_width_chars(DIALOG_TEXT_CHARS);
        pack(&text, body)?;
    }
    row.pack_start(OwnedWidget::new(text), true, true, 0)?;
    Ok(row)
}

/// Adds an action button to a dialog, marking the primary one with `suggested-action`.
pub(crate) fn dialog_button(
    dialog: &DialogWindow,
    label: &str,
    response: ResponseId,
    primary: bool,
) -> Result<Button> {
    let button = dialog.add_button(label, response)?;
    // Each button as wide as its own label, not all as wide as the longest.
    let buttons = dialog.get_action_button_box();
    for child in dialog.get_action_area().snapshot().children {
        buttons.set_child_non_homogeneous(child.id, true)?;
    }
    if primary {
        class(&button.widget(), "suggested-action")?;
    }
    Ok(button)
}

pub(crate) fn question_style() -> String {
    QUESTION_STYLE.to_owned()
}

pub(crate) fn column(spacing: i16) -> WidgetBox {
    WidgetBox::new(BoxOrientation::Vertical, spacing)
}

pub(crate) fn page() -> Result<WidgetBox> {
    let page = column(8);
    page.widget().set_margins(margins([22, 14, 22, 20]));
    Ok(page)
}

/// A page that takes its natural height between two limits and scrolls beyond them. A window
/// also needs this around text that wraps, whose height depends on the final width.
pub(crate) fn scrolled(page: impl WidgetObject, [least, most]: [i32; 2]) -> Result<OwnedWidget> {
    let scroll = ScrolledWindow::new()?;
    scroll.set_policies(ScrolledWindowPolicies {
        horizontal: ScrolledWindowPolicy::Never,
        vertical: ScrolledWindowPolicy::Automatic,
    })?;
    // Beside the page: over it, the bar would cover the buttons.
    scroll.set_overlay_scrolling(false)?;
    scroll.set_max_content_height(most);
    scroll.set_min_content_height(least);
    scroll.set_propagate_natural_height(true)?;
    scroll.set_child(Some(OwnedWidget::new(page)))?;
    Ok(OwnedWidget::new(scroll))
}

/// A drawing at the given size, sharp on scaled displays too.
pub(crate) fn icon(drawing: &str, size: u32) -> Result<Image> {
    let pixels = SvgDocument::parse(drawing.as_bytes())?;
    let pixels = pixels.render(size * ICON_DENSITY, size * ICON_DENSITY, None)?;
    let size = PixelDimensions::new(size, size)?;
    Ok(Image::new_from_scaled_pixels(Arc::new(pixels), size)?)
}

/// The outline of a rectangle with round corners, for a drawing.
pub(crate) fn rounded(
    [left, top, right, bottom]: [f64; 4],
    radius: f64,
) -> Result<Arc<FlattenedPath>> {
    let mut path = PathBuilder::new();
    let corners = [
        [right - radius, bottom - radius],
        [left + radius, bottom - radius],
        [left + radius, top + radius],
        [right - radius, top + radius],
    ];
    for (quarter, [x, y]) in corners.into_iter().enumerate() {
        for step in 0..=CORNER_STEPS {
            let turn = quarter as f64 + step as f64 / CORNER_STEPS as f64;
            let angle = turn * std::f64::consts::FRAC_PI_2;
            let point = PathPoint::new(x + radius * angle.cos(), y + radius * angle.sin())?;
            path.push(match (quarter, step) {
                (0, 0) => PathCommand::Move(point),
                _ => PathCommand::Line(point),
            })?;
        }
    }
    path.push(PathCommand::Close)?;
    Ok(Arc::new(
        path.snapshot().flatten(FlattenOptions::default())?,
    ))
}

pub(crate) fn pack(parent: &WidgetBox, child: impl WidgetObject) -> Result<()> {
    parent.pack_start(OwnedWidget::new(child), false, true, 0)?;
    Ok(())
}

pub(crate) fn card() -> Result<ListBox> {
    let list = ListBox::new();
    list.set_selection_mode(ListSelectionMode::None)?;
    class(&list.widget(), "kit-card")?;
    Ok(list)
}

pub(crate) fn clear(list: &ListBox) -> Result<()> {
    for row in list.rows() {
        list.remove(&row)?;
    }
    Ok(())
}

pub(crate) fn label(text: &str) -> Result<Label> {
    let label = Label::new(text);
    label.set_xalign(0.);
    label.set_line_wrap(true)?;
    label.set_max_width_chars(60);
    Ok(label)
}

pub(crate) fn note(text: &str) -> Result<Label> {
    let note = label(text)?;
    class(&note.widget(), DIM)?;
    Ok(note)
}

/// One card row: a title with optional text below, and optional widgets at either end.
pub(crate) fn row(
    title: &str,
    about: Option<&Label>,
    leading: Option<OwnedWidget>,
    trailing: Option<OwnedWidget>,
) -> Result<OwnedWidget> {
    let content = WidgetBox::new(BoxOrientation::Horizontal, 12);
    content.widget().set_margins(margins([14, 9, 10, 9]));
    if let Some(leading) = leading {
        content.pack_start(leading, false, false, 0)?;
    }
    let words = column(1);
    align(&words.widget(), WidgetAlignment::Center)?;
    pack(&words, label(title)?)?;
    if let Some(about) = about {
        pack(&words, about.clone())?;
    }
    content.pack_start(OwnedWidget::new(words), true, true, 0)?;
    if let Some(trailing) = trailing {
        align(&trailing.widget_state(), WidgetAlignment::Center)?;
        // Otherwise a combo's own wish to expand would move it away from the edge.
        trailing
            .widget_state()
            .set_expand(WidgetLayoutAxis::Horizontal, false)?;
        content.pack_end(trailing, false, false, 0)?;
    }
    let row = ListBoxRow::new();
    row.set_activatable(false)?;
    row.set_child(Some(OwnedWidget::new(content)))?;
    Ok(OwnedWidget::new(row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel_navigation::verano;
    use hextk::css::CssStylesheet;

    #[test]
    fn dialog_styles_and_icons_parse_cleanly() {
        for variant in hextk::ThemeVariant::ALL {
            let resolved = verano::Verano::Ocaso.theme(variant);
            CssStylesheet::parse(&resolved.to_css(), hextk::theme::THEME_PROVIDER_PRIORITY)
                .expect("Theme::to_css must parse cleanly");
        }
        CssStylesheet::parse(QUESTION_STYLE, PRIORITY).expect("QUESTION_STYLE must parse cleanly");
        CssStylesheet::parse(STYLE, PRIORITY).expect("STYLE must parse cleanly");
        for tone in [DialogTone::Danger, DialogTone::Warning, DialogTone::Info] {
            let doc = SvgDocument::parse(tone.svg().as_bytes()).expect("dialog SVG must parse");
            doc.render(DIALOG_ICON_SIZE * ICON_DENSITY, DIALOG_ICON_SIZE * ICON_DENSITY, None)
                .expect("dialog SVG must render");
        }
        let close = SvgDocument::parse(CLOSE_ICON.as_bytes()).expect("close SVG must parse");
        close
            .render(CLOSE_ICON_SIZE * ICON_DENSITY, CLOSE_ICON_SIZE * ICON_DENSITY, None)
            .expect("close SVG must render");
    }
}

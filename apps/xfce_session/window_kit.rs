//! Module: hexface.session_host.window_kit
//! Purpose: Give Hexface's own windows one look, start them on either display, and build rows.
//! Created: 2026-12-22
//! Architecture: Keyway, Snappy and the portal share these pieces. A window adds only the style
//! rules of its own widgets. No application state or saved setting belongs here.
use crate::panel_navigation::verano;
use hextk::{
    GdkNativeDisplayManager, Image, Label, OwnedWidget, ScrolledWindow, Window,
    application::ApplicationRuntime,
    box_layout::BoxOrientation,
    css::CssProvider,
    geometry::PixelDimensions,
    list_box::{ListBox, ListBoxRow},
    list_selection::ListSelectionMode,
    scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy},
    style_context::StyleEnvironment,
    svg::SvgDocument,
    toolkit_init::GtkInitialization,
    widget::WidgetState,
    widget_box::WidgetBox,
    widget_layout::{WidgetAlignment, WidgetLayoutAxis, WidgetMargins},
    widget_object::WidgetObject,
};
use std::{sync::Arc, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const PRIORITY: u32 = 600;
/// Pixels drawn for each logical one, enough for the largest usual display scale.
const ICON_DENSITY: u32 = 3;
const DISPLAY_WAIT: Duration = Duration::from_secs(8);
/// Marks secondary text.
pub(crate) const DIM: &str = "kit-dim";

const STYLE: &str = r#"
window, viewport, stack { background-color: #fafafb; }
label { font-size: 15px; color: #202020; }
.kit-dim, .kit-dim label { font-size: 13px; color: #66646c; }
.kit-card { background-color: #ffffff; border: 1px solid #dcdbe0; border-radius: 9px; }
.kit-card row { background-color: transparent; border-bottom: 1px solid #ecebee; padding: 0; }
.kit-card row:last-child { border-bottom: 0px solid transparent; }
.kit-card row:selected { background-color: @active; }
button { background-color: #ffffff; border: 1px solid #cfcdd4; border-radius: 6px; padding: 6px 15px; }
button:hover { background-color: @hover; }
button:disabled, button:disabled label { color: #b3b1b8; }
button.flat { background-color: transparent; border-color: transparent; padding: 6px; }
button.flat:hover { background-color: @hover; }
button.suggested-action { background-color: @accent; border-color: @accent; }
button.suggested-action label { color: #ffffff; }
button.suggested-action:disabled { background-color: #e9e8eb; border-color: #dcdbe0; }
button.suggested-action:disabled label { color: #a3a1a8; }
entry { background-color: #ffffff; border: 1px solid #cfcdd4; border-radius: 6px; padding: 7px 10px; }
stackswitcher button { border-radius: 0; padding: 5px 20px; }
stackswitcher button:first-child { border-radius: 6px 0 0 6px; }
stackswitcher button:last-child { border-radius: 0 6px 6px 0; }
stackswitcher button:not(:first-child) { border-left-width: 0; }
stackswitcher button:checked { background-color: #d2d1d5; }
switch { background-color: #cbc9d1; border-radius: 14px; border: 0px solid transparent; font-size: 4px; }
switch:checked { background-color: @accent; }
radio, check { min-width: 16px; min-height: 16px; margin-right: 10px; background-color: #ffffff; border: 1px solid #8f8d96; }
radio { border-radius: 9px; }
check { border-radius: 4px; }
radio:checked, check:checked { background-color: @accent; border-color: @accent; color: #ffffff; }
switch slider { background-color: #ffffff; border-radius: 12px; min-width: 24px; min-height: 24px; margin: 2px; }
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
        Ok(Self {
            styles: initialization.style_environment(),
            runtime,
        })
    }

    /// A window with the shared look. The Wayland session recognises it by the class.
    pub fn window(&self, name: &str, class: &str, style: &str) -> Result<Window> {
        window(&self.runtime, &self.styles, name, class, style)
    }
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
    let theme = verano::current();
    let accent = theme.highlight();
    let accent = format!("#{:02x}{:02x}{:02x}", accent.red, accent.green, accent.blue);
    let style = super::session_style() + &theme.style(STYLE) + &theme.style(style);
    let provider = CssProvider::new();
    provider.load_from_data(&style.replace("@accent", &accent), PRIORITY)?;
    let screen = runtime
        .display_manager()
        .get_default_display()
        .ok_or("No display")?
        .get_default_screen();
    styles.add_css_provider_for_screen(&screen.identity(), &provider, PRIORITY);
    Ok(window)
}

pub(crate) fn align(widget: &WidgetState, vertical: WidgetAlignment) -> Result<()> {
    widget.set_alignment(WidgetLayoutAxis::Vertical, vertical)?;
    Ok(())
}

pub(crate) fn class(widget: &WidgetState, name: &str) -> Result<()> {
    Ok(widget.get_style_context()?.add_class(name)?)
}

pub(crate) fn margins([left, top, right, bottom]: [i16; 4]) -> WidgetMargins {
    WidgetMargins {
        left,
        right,
        top,
        bottom,
    }
}

pub(crate) fn column(spacing: i16) -> WidgetBox {
    WidgetBox::new(BoxOrientation::Vertical, spacing)
}

pub(crate) fn page() -> Result<WidgetBox> {
    let page = column(8);
    page.widget().set_margins(margins([22, 14, 22, 20]))?;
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
    scroll.set_max_content_height(most)?;
    scroll.set_min_content_height(least)?;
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
    label.set_xalign(0.)?;
    label.set_line_wrap(true)?;
    label.set_max_width_chars(60)?;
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
    content.widget().set_margins(margins([14, 9, 10, 9]))?;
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

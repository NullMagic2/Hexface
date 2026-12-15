//! Module: hexface.session_manager.ui
//! Purpose: Keep every session form reachable within live scaled output workareas.
//! Created: 2026-12-09
//! Architecture: Shared settings navigation and bounded DialogFollower jobs use installed
//! SDK windows. Preview PNGs stay in working color; the compositor owns the display ICC stage.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use crate::application::ApplicationRuntime;
use crate::{OwnedWidget, Window};

pub(super) fn preview(
    bytes: &[u8],
    edge: u32,
    name: &str,
) -> Result<crate::Image, Box<dyn std::error::Error>> {
    let pixels = crate::image::ImagePixels::from_png(bytes, super::preview_options())?;
    let size = pixels.surface().dimensions();
    let longest = size.width().max(size.height());
    let logical = crate::PixelDimensions::new(
        (size.width() * edge / longest).max(1),
        (size.height() * edge / longest).max(1),
    )?;
    let image = crate::Image::new_from_scaled_pixels(std::sync::Arc::new(pixels), logical)?;
    image
        .widget()
        .desktop_accessible()?
        .set_name(Some(&format!("Preview of {name}")));
    Ok(image)
}

pub(super) fn attach(
    runtime: &ApplicationRuntime,
    window: &Window,
    root: OwnedWidget,
) -> Result<(), Box<dyn std::error::Error>> {
    let scroll = crate::ScrolledWindow::new()?;
    scroll.set_child(Some(root))?;
    window.set_child(Some(&OwnedWidget::new(scroll)))?;
    window
        .widget()
        .desktop_accessible()?
        .set_name(window.title().as_deref());
    crate::settings_access::prepare_controls(window)?;
    if let Some(display) = runtime.display_manager().get_default_display() {
        crate::settings_access::fit(window, &display)?;
        crate::settings_access::install(
            &runtime.main_loop(),
            window,
            &display,
            &runtime.context(),
        )?;
    }
    Ok(())
}

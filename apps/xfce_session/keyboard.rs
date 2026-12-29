//! Keyboard entry points for desktop and panel windows.
use super::settings_access::navigate;
use super::*;
use hex_toolkit::widget::WidgetEventKind;

/// With enter, the first item is selected when the window gets the keyboard.
pub(super) fn install(window: &Window, panel: bool, enter: bool) -> Result<()> {
    window.set_focus_visible(true)?;
    let weak = window.downgrade();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::FocusIn, move |_| {
            if let Some(window) = weak.upgrade() {
                if enter && window.get_focus().is_none() {
                    let _ = navigate(&window, "Home", false, panel);
                }
            }
            false
        })?;
    let weak = window.downgrade();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::KeyPress, move |event| {
            let state = event.event.get_state().unwrap_or_default();
            if state & (4 | 8 | 64) != 0 {
                return false;
            }
            let Some(window) = weak.upgrade() else {
                return false;
            };
            let Some(key) = event.event.get_keyval().and_then(hex_toolkit::keyval_name) else {
                return false;
            };
            navigate(&window, &key, state & 1 != 0, panel).unwrap_or(false)
        })?;
    Ok(())
}

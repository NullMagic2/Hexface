//! Module: hexface.hex_desktop.accessibility
//! Purpose: Publish live desktop semantics through installed SDK accessible objects.
//! Created: 2026-12-10
//! Architecture: Names/roles and selection notifications describe actual native widgets;
//! shared settings adapters retain keyboard navigation, fitting and focus revelation.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::Result;
use crate::{
    accessibility::AccessibleRole,
    widget::{WidgetState, WidgetStateFlags},
};
use serde_json::{Value, json};

pub fn name(widget: &WidgetState, name: &str, role: AccessibleRole) -> Result<()> {
    let accessible = widget.desktop_accessible()?;
    accessible.set_name(Some(name));
    accessible.set_role(role);
    Ok(())
}

pub fn selected(widget: &WidgetState, value: bool) -> Result<()> {
    let accessible = widget.desktop_accessible()?;
    if accessible.is_selected()? != value {
        if value {
            widget.set_state_flags(WidgetStateFlags::SELECTED, false)?;
        } else {
            widget.unset_state_flags(WidgetStateFlags::SELECTED)?;
        }
    }
    Ok(())
}

pub fn snapshot(widget: &WidgetState) -> Value {
    match widget.desktop_accessible() {
        Ok(a) => {
            json!({"name":a.get_name(),"role":a.get_role().0,"selected":a.is_selected().ok(),"defunct":a.is_defunct(),"focus":widget.is_focus(),"sensitive":widget.is_sensitive(),"visible":widget.is_visible()})
        }
        Err(e) => json!({"error":e.to_string()}),
    }
}

pub fn dialog(
    runtime: &crate::application::ApplicationRuntime,
    display: &crate::GdkNativeDisplay,
    window: &crate::Window,
) -> Result<()> {
    crate::settings_access::prepare_controls(window)?;
    crate::settings_access::fit(window, display)?;
    crate::settings_access::install(&runtime.main_loop(), window, display, &runtime.context())?;
    Ok(())
}

// Stable ATK role identifiers, absent from the SDK's small named-constant inventory.
const MENU_ROLE: AccessibleRole = AccessibleRole(32);
const MENU_ITEM_ROLE: AccessibleRole = AccessibleRole(34);
pub fn menu(menu: &crate::menu::Menu) -> Result<()> {
    name(&menu.widget(), "Desktop actions", MENU_ROLE)?;
    for item in menu.shell().items() {
        if let Some(label) = item.get_label()?.filter(|s| !s.is_empty()) {
            name(&item.widget(), &label, MENU_ITEM_ROLE)?;
            selected(&item.widget(), item.is_selected())?;
        }
    }
    Ok(())
}

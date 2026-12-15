//! Each accelerator belongs to a window, independent of its current proxies.
use super::Result;
use super::accessibility::WidgetAccessibility;
use hextk::{
    OwnedWidget, Window,
    accelerator::{ACCEL_SHIFT, AcceleratorGroup, AcceleratorKey},
    action::{Action, ActionEnvironment},
    icon_theme::IconTheme,
    widget::{WidgetChange, WidgetEventKind},
    window::WeakWindow,
};
use std::{collections::BTreeMap, rc::Rc};

pub struct Descriptor<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub tooltip: Option<&'a str>,
    pub accelerator: Option<&'a str>,
    pub enabled: bool,
}
struct Binding {
    action: Action,
    key: Option<AcceleratorKey>,
    handler: hextk::HandlerId,
}
struct Owner {
    window: WeakWindow,
    group: AcceleratorGroup,
    items: BTreeMap<String, Binding>,
}
impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(window) = self.window.upgrade() {
            let _ = window.remove_accel_group(&self.group);
        }
        for b in self.items.values() {
            b.action.disconnect(b.handler);
            if b.key.is_some() {
                let _ = b.action.disconnect_accelerator();
                let _ = b.action.set_accel_group(None);
            }
            let _ = b.action.set_sensitive(false);
        }
    }
}
pub struct Actions {
    owner: Rc<Owner>,
    key_event: hextk::HandlerId,
    destroy: hextk::HandlerId,
}
impl Owner {
    fn tab(&self, keyval: u32, state: u32) -> bool {
        if !matches!(keyval, 0xff09 | 0xfe20) {
            return false;
        }
        let Some(window) = self.window.upgrade().filter(|w| !w.widget().is_destroyed()) else {
            return false;
        };
        let key = tab_key(AcceleratorKey {
            keyval,
            modifiers: state & window.accelerator_policy().get_default_mod_mask(),
        });
        self.items
            .values()
            .find(|item| item.key == Some(key))
            .is_some_and(|item| {
                item.action.is_sensitive()
                    && item.action.is_visible()
                    && item.action.activate().is_ok()
            })
    }
}
fn tab_key(mut key: AcceleratorKey) -> AcceleratorKey {
    if key.keyval == 0xfe20 {
        key.keyval = 0xff09;
        key.modifiers |= ACCEL_SHIFT;
    }
    key
}
impl Actions {
    pub fn new(
        window: &Window,
        theme: Option<&IconTheme>,
        items: &[Descriptor<'_>],
        activate: impl Fn(&str) + 'static,
    ) -> Result<Self> {
        let environment = ActionEnvironment::new(window.accelerator_policy());
        environment.set_icon_theme(theme);
        let group = AcceleratorGroup::new(&window.accelerator_policy());
        let mut owner = Owner {
            window: window.downgrade(),
            group,
            items: BTreeMap::new(),
        };
        let activate = Rc::new(activate);
        for item in items {
            if item.id.is_empty()
                || item.id.contains('/')
                || item.label.trim().is_empty()
                || owner.items.contains_key(item.id)
            {
                return Err("An action needs a unique name and a readable label".into());
            }
            let action = Action::new(&environment, item.id, Some(item.label), item.tooltip, None)?;
            action.set_icon_name(item.icon)?;
            action.set_sensitive(item.enabled)?;
            let key = item
                .accelerator
                .map(|s| window.accelerator_policy().parse(s).map(tab_key))
                .transpose()
                .map_err(|_| "Invalid keyboard shortcut")?;
            if let Some(value) = key {
                if owner.items.values().any(|item| item.key == key) {
                    return Err("Duplicate shortcut in the same action set".into());
                }
                let path = format!("<Actions>/Hexface/{}", item.id);
                environment.set_accelerator(&path, Some(value))?;
                action.set_accel_path(Some(&path))?;
                action.set_accel_group(Some(owner.group.clone()))?;
                action.connect_accelerator()?;
            }
            let callback = activate.clone();
            let name = item.id.to_owned();
            let weak = window.downgrade();
            let handler = action.connect_activate(move |a| {
                if a.is_sensitive()
                    && a.is_visible()
                    && weak.upgrade().is_some_and(|w| !w.widget().is_destroyed())
                {
                    callback(&name);
                }
            });
            owner.items.insert(
                item.id.into(),
                Binding {
                    action,
                    key,
                    handler,
                },
            );
        }
        window.add_accel_group(&owner.group)?;
        let owner = Rc::new(owner);
        let weak = Rc::downgrade(&owner);
        let key_event =
            window
                .widget()
                .connect_specific_event(WidgetEventKind::KeyPress, move |e| {
                    weak.upgrade().is_some_and(|o| {
                        o.tab(
                            e.event.get_keyval().unwrap_or(0),
                            e.event.get_state().unwrap_or(0),
                        )
                    })
                })?;
        let weak = Rc::downgrade(&owner);
        let destroy = window.widget().connect_changed(move |change| {
            if matches!(change, WidgetChange::Destroyed) {
                if let Some(owner) = weak.upgrade() {
                    for b in owner.items.values() {
                        let _ = b.action.set_sensitive(false);
                    }
                }
            }
        })?;
        Ok(Self {
            owner,
            key_event,
            destroy,
        })
    }
    fn item(&self, id: &str) -> Result<&Action> {
        Ok(&self.owner.items.get(id).ok_or("Unknown action")?.action)
    }
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        Ok(self.item(id)?.set_sensitive(enabled)?)
    }
    pub fn set_label(&self, id: &str, label: &str) -> Result<()> {
        if label.trim().is_empty() {
            return Err("Empty action label".into());
        }
        let action = self.item(id)?;
        action.set_label(Some(label))?;
        for widget in action.get_proxy_widgets() {
            widget.desktop_accessible()?.set_name(Some(label));
        }
        Ok(())
    }
    pub fn menu_item(&self, id: &str) -> Result<OwnedWidget> {
        self.proxy(id, false)
    }
    pub fn tool_button(&self, id: &str) -> Result<OwnedWidget> {
        self.proxy(id, true)
    }
    fn proxy(&self, id: &str, tool: bool) -> Result<OwnedWidget> {
        let action = self.item(id)?;
        let proxy = if tool {
            OwnedWidget::new(hextk::action::ActionProxy::new(
                action,
                hextk::action::ActionProxyKind::ToolItem,
            )?)
        } else {
            action.create_menu_item()?
        };
        if tool {
            proxy
                .widget_state()
                .desktop_accessible()?
                .set_role(super::accessibility::AccessibleRole::PUSH_BUTTON);
        }
        proxy
            .widget_state()
            .desktop_accessible()?
            .set_name(action.get_label().as_deref());
        Ok(proxy)
    }
    pub fn handle_tab(&self, keyval: u32, modifiers: u32) -> bool {
        self.owner.tab(keyval, modifiers)
    }
}
impl Drop for Actions {
    fn drop(&mut self) {
        if let Some(w) = self.owner.window.upgrade() {
            w.widget().disconnect_changed(self.destroy);
            w.widget().disconnect_event(self.key_event);
        }
    }
}

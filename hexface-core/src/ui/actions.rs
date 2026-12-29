//! Each accelerator belongs to a window, independent of its current proxies.
use super::Result;
use hextk::{
    IconSize, Image, OwnedWidget, WidgetObject, Window,
    accelerator::{
        ACCEL_SHIFT, AcceleratorClosure, AcceleratorFlags, AcceleratorGroup, AcceleratorKey,
        AcceleratorLabel,
    },
    icon_theme::IconTheme,
    image::ImageIconProvider,
    menu::ImageMenuItem,
    tool_item::{ToolButton, ToolEnvironment},
    widget::{WidgetChange, WidgetEventKind, WidgetState},
    window::WeakWindow,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

pub struct Descriptor<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub tooltip: Option<&'a str>,
    pub accelerator: Option<&'a str>,
    pub enabled: bool,
}

#[derive(Clone)]
enum Proxy {
    Menu(ImageMenuItem),
    Tool(ToolButton),
}

impl Proxy {
    fn widget_state(&self) -> WidgetState {
        match self {
            Self::Menu(m) => m.widget(),
            Self::Tool(t) => t.widget_state(),
        }
    }
}

struct Binding {
    id: String,
    label: RefCell<String>,
    icon: Option<String>,
    tooltip: Option<String>,
    enabled: Cell<bool>,
    key: Option<AcceleratorKey>,
    closure: Option<AcceleratorClosure>,
    proxies: RefCell<Vec<Proxy>>,
    activate: Rc<dyn Fn(&str)>,
    window: WeakWindow,
}

impl Binding {
    fn fire(&self) -> bool {
        if self.enabled.get()
            && self
                .window
                .upgrade()
                .is_some_and(|w| !w.widget().is_destroyed())
        {
            (self.activate)(&self.id);
            true
        } else {
            false
        }
    }

    fn prune_destroyed(&self) {
        self.proxies
            .borrow_mut()
            .retain(|p| !p.widget_state().is_destroyed());
    }
}

struct Owner {
    window: WeakWindow,
    group: AcceleratorGroup,
    tool_env: ToolEnvironment,
    icon_provider: Option<Rc<dyn ImageIconProvider>>,
    items: BTreeMap<String, Rc<Binding>>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(window) = self.window.upgrade() {
            let _ = window.remove_accel_group(&self.group);
        }
        for b in self.items.values() {
            if let Some(closure) = &b.closure {
                self.group.disconnect(Some(closure));
            }
            b.enabled.set(false);
            b.proxies.borrow_mut().clear();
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
            .is_some_and(|item| item.fire())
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
        let icon_provider = theme
            .cloned()
            .map(|t| Rc::new(t) as Rc<dyn ImageIconProvider>);
        let tool_env = ToolEnvironment::new();
        tool_env.set_icon_provider(icon_provider.clone());
        let group = AcceleratorGroup::new(&window.accelerator_policy());
        let mut owner = Owner {
            window: window.downgrade(),
            group,
            tool_env,
            icon_provider,
            items: BTreeMap::new(),
        };
        let activate: Rc<dyn Fn(&str)> = Rc::new(activate);
        for item in items {
            if item.id.is_empty()
                || item.id.contains('/')
                || item.label.trim().is_empty()
                || owner.items.contains_key(item.id)
            {
                return Err("An action needs a unique name and a readable label".into());
            }
            let key = item
                .accelerator
                .map(|s| window.accelerator_policy().parse(s).map(tab_key))
                .transpose()
                .map_err(|_| "Invalid keyboard shortcut")?;
            if key.is_some() && owner.items.values().any(|existing| existing.key == key) {
                return Err("Duplicate shortcut in the same action set".into());
            }
            let binding = Rc::new_cyclic(|weak_binding: &std::rc::Weak<Binding>| {
                let closure = key.map(|_| {
                    let wb = weak_binding.clone();
                    AcceleratorClosure::new(move |_| wb.upgrade().is_some_and(|b| b.fire()))
                });
                Binding {
                    id: item.id.to_owned(),
                    label: RefCell::new(item.label.to_owned()),
                    icon: item.icon.map(str::to_owned),
                    tooltip: item.tooltip.map(str::to_owned),
                    enabled: Cell::new(item.enabled),
                    key,
                    closure,
                    proxies: RefCell::new(Vec::new()),
                    activate: activate.clone(),
                    window: window.downgrade(),
                }
            });
            if let (Some(value), Some(closure)) = (key, &binding.closure) {
                owner
                    .group
                    .connect(value, AcceleratorFlags::VISIBLE, closure)?;
            }
            owner.items.insert(item.id.into(), binding);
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
                        b.enabled.set(false);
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

    fn item(&self, id: &str) -> Result<&Rc<Binding>> {
        self.owner
            .items
            .get(id)
            .ok_or_else(|| "Unknown action".into())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let b = self.item(id)?;
        b.enabled.set(enabled);
        b.prune_destroyed();
        let proxies = b.proxies.borrow().clone();
        for p in proxies {
            p.widget_state().set_sensitive(enabled)?;
        }
        Ok(())
    }

    pub fn set_label(&self, id: &str, label: &str) -> Result<()> {
        if label.trim().is_empty() {
            return Err("Empty action label".into());
        }
        let b = self.item(id)?;
        *b.label.borrow_mut() = label.to_owned();
        b.prune_destroyed();
        let proxies = b.proxies.borrow().clone();
        for p in proxies {
            match &p {
                Proxy::Menu(m) => m.item().set_label(label)?,
                Proxy::Tool(t) => t.set_label(Some(label))?,
            }
            p.widget_state().get_accessible()?.set_name(Some(label));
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
        let b = self.item(id)?;
        b.prune_destroyed();
        let label = b.label.borrow().clone();
        let proxy = if tool {
            let icon_widget = if let Some(icon_name) = &b.icon {
                let img = Image::new();
                img.set_icon_provider(self.owner.icon_provider.clone())?;
                img.set_from_icon_name(Some(icon_name), IconSize::LARGE_TOOLBAR)?;
                Some(OwnedWidget::new(img))
            } else {
                None
            };
            let button = ToolButton::new(&self.owner.tool_env, icon_widget, Some(&label))?;
            button.set_use_underline(true)?;
            if let Some(tip) = &b.tooltip {
                button.widget_state().set_tooltip_text(Some(tip))?;
            }
            button.widget_state().set_sensitive(b.enabled.get())?;
            button
                .widget_state()
                .get_accessible()?
                .set_role(super::accessibility::AccessibleRole::PUSH_BUTTON);
            button
                .widget_state()
                .get_accessible()?
                .set_name(Some(&label));
            let wb = Rc::downgrade(b);
            button.connect_clicked(move |_| {
                if let Some(b) = wb.upgrade() {
                    let _ = b.fire();
                }
            });
            let wb = Rc::downgrade(b);
            let _ = button.widget_state().connect_changed(move |change| {
                if matches!(change, WidgetChange::Destroyed) {
                    if let Some(b) = wb.upgrade() {
                        b.prune_destroyed();
                    }
                }
            });
            b.proxies.borrow_mut().push(Proxy::Tool(button.clone()));
            OwnedWidget::new(button)
        } else {
            let menu = ImageMenuItem::new_with_mnemonic(&label)?;
            if let Some(icon_name) = &b.icon {
                let img = Image::new();
                img.set_icon_provider(self.owner.icon_provider.clone())?;
                img.set_from_icon_name(Some(icon_name), IconSize::MENU)?;
                menu.set_image(Some(&img))?;
            }
            if let Some(tip) = &b.tooltip {
                menu.widget().set_tooltip_text(Some(tip))?;
            }
            if let (Some(key), Some(child)) = (b.key, menu.item().button().get_child()) {
                if let Some(accel_label) = child.downcast_ref::<AcceleratorLabel>() {
                    let _ = accel_label.set_accel(key);
                }
            }
            menu.widget().set_sensitive(b.enabled.get())?;
            menu.widget().get_accessible()?.set_name(Some(&label));
            let wb = Rc::downgrade(b);
            menu.item().connect_activate(move |_| {
                if let Some(b) = wb.upgrade() {
                    let _ = b.fire();
                }
            });
            let wb = Rc::downgrade(b);
            let _ = menu.widget().connect_changed(move |change| {
                if matches!(change, WidgetChange::Destroyed) {
                    if let Some(b) = wb.upgrade() {
                        b.prune_destroyed();
                    }
                }
            });
            b.proxies.borrow_mut().push(Proxy::Menu(menu.clone()));
            OwnedWidget::new(menu)
        };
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

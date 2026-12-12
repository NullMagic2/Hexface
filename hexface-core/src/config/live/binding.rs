//! Bindings stay on the owning UI thread. No UI object enters a worker.
use super::{Channel, EditResult, Error, Setting, Snapshot};
use hextk::check_button::CheckButton;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

struct State<T> {
    channel: Channel,
    path: String,
    default: T,
    seen: RefCell<Option<Arc<Snapshot>>>,
    applying: Cell<bool>,
    restore: Cell<bool>,
    alive: RefCell<Option<Box<dyn Fn() -> bool>>>,
    connected: Cell<bool>,
    apply: Box<dyn Fn(T) -> bool>,
    disconnect: RefCell<Option<Box<dyn FnOnce()>>>,
}

/// Call sync from the view's update loop. Change handlers submit against the
/// snapshot actually displayed, even if the worker already knows a newer value.
pub struct Binding<T>(Rc<State<T>>);
impl<T: Setting + Clone + PartialEq + 'static> Binding<T> {
    pub fn new(
        channel: &Channel,
        path: &str,
        default: T,
        apply: impl Fn(T) -> bool + 'static,
    ) -> Result<Self, Error> {
        default.clone().encode()?;
        Ok(Self(Rc::new(State {
            channel: channel.clone(),
            path: channel.absolute(path)?,
            default,
            seen: RefCell::new(None),
            applying: Cell::new(false),
            restore: Cell::new(false),
            alive: RefCell::new(None),
            connected: Cell::new(true),
            apply: Box::new(apply),
            disconnect: RefCell::new(None),
        })))
    }
    pub fn sync(&self) -> bool {
        let s = &self.0;
        if !self.is_bound() || s.applying.get() {
            return false;
        }
        let Some(next) = s.channel.snapshot() else {
            return false;
        };
        let old = s.seen.replace(Some(next.clone()));
        if old.as_ref().is_some_and(|old| {
            Arc::ptr_eq(old, &next)
                || (!s.restore.get()
                    && old.generation == next.generation
                    && old.values.get(&s.path) == next.values.get(&s.path))
        }) {
            return false;
        }
        s.restore.set(false);
        let value = next
            .values
            .get(&s.path)
            .and_then(T::decode)
            .unwrap_or_else(|| s.default.clone());
        s.applying.set(true);
        let alive = (s.apply)(value);
        s.applying.set(false);
        if !alive {
            self.unbind();
        }
        alive
    }
    fn changed(state: &State<T>, value: T) -> Result<Option<EditResult>, Error> {
        if state.applying.get() || !state.connected.get() {
            return Ok(None);
        }
        let seen = state.seen.borrow().clone().ok_or(Error::OwnerChanged)?;
        let next = value.encode()?;
        if seen.values.get(&state.path) == Some(&next) {
            return Ok(None);
        }
        let result = state.channel.submit(state.path.clone(), Some(next), &seen);
        // Force a restore on the next published snapshot even on a rejected edit.
        if result.is_ok() {
            state.restore.set(true);
        } else {
            state.seen.replace(None);
        }
        result.map(Some)
    }
    pub fn change(&self, value: T) -> Result<Option<EditResult>, Error> {
        Self::changed(&self.0, value)
    }
    pub fn is_bound(&self) -> bool {
        if self.0.alive.borrow().as_ref().is_some_and(|alive| !alive()) {
            self.unbind();
        }
        self.0.connected.get()
    }
}
impl<T> Binding<T> {
    pub fn unbind(&self) {
        self.0.connected.set(false);
        if let Some(disconnect) = self.0.disconnect.take() {
            disconnect();
        }
    }
}
impl<T> Drop for Binding<T> {
    fn drop(&mut self) {
        self.unbind();
    }
}

impl Binding<bool> {
    pub fn check_button(
        channel: &Channel,
        path: &str,
        default: bool,
        button: &CheckButton,
    ) -> Result<Self, Error> {
        let weak = button.downgrade();
        let binding = Self::new(channel, path, default, move |value| {
            weak.upgrade()
                .is_some_and(|b| !b.widget().is_destroyed() && b.set_active(value).is_ok())
        })?;
        let weak = button.downgrade();
        binding.0.alive.replace(Some(Box::new(move || {
            weak.upgrade().is_some_and(|b| !b.widget().is_destroyed())
        })));
        let state = Rc::downgrade(&binding.0);
        let id = button
            .connect_toggled(move |change| {
                if let Some(s) = state.upgrade() {
                    let _ = Self::changed(&s, change.current);
                }
            })
            .map_err(|_| Error::Invalid("toggle connection"))?;
        let weak = button.downgrade();
        binding.0.disconnect.replace(Some(Box::new(move || {
            if let Some(b) = weak.upgrade() {
                b.disconnect(id);
            }
        })));
        binding.sync();
        Ok(binding)
    }
}

impl Binding<String> {
    pub fn icon_theme(theme: hextk::icon_theme::IconTheme) -> Result<Self, Error> {
        Self::new(
            &Channel::shared("xsettings")?,
            "/Net/IconThemeName",
            String::new(),
            move |name| {
                let _ = theme.set_custom_theme((!name.is_empty()).then_some(name.as_str()));
                true
            },
        )
    }
}

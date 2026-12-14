//! Command suggestions on the system entry and keyboard-navigable popup menu.
use super::*;
thread_local! {static VIEWS:RefCell<Vec<std::rc::Weak<Compact>>>=RefCell::new(Vec::new());}
pub(crate) fn popup_id(widget: &crate::widget::WidgetState) -> Option<u32> {
    VIEWS.with(|v| {
        v.borrow()
            .iter()
            .filter_map(|s| s.upgrade())
            .find(|s| {
                crate::widget::WidgetParentCapture::capture(&s.entry.widget())
                    .check(widget)
                    .is_ok()
            })?
            .popup
            .borrow()
            .as_ref()?
            .widget()
            .get_window()
            .map(|w| w.native_window().id())
    })
}
use crate::{
    gdk_window::GdkGravity,
    menu::{Menu, MenuItem},
};
pub(crate) struct Compact {
    entry: Entry,
    submit: Rc<Cell<bool>>,
    enabled: Cell<bool>,
    edited: Cell<Option<Instant>>,
    popup: RefCell<Option<Menu>>,
    snapshot: RefCell<Option<Arc<Catalog>>>,
    accepting: Cell<bool>,
}
impl Compact {
    pub(super) fn new(
        _app: &Rc<App>,
        _window: Window,
        entry: Entry,
        submit: Rc<Cell<bool>>,
    ) -> Result<Rc<Self>> {
        let view = Rc::new(Self {
            entry,
            submit,
            enabled: Cell::new(false),
            edited: Default::default(),
            popup: Default::default(),
            snapshot: Default::default(),
            accepting: Default::default(),
        });
        let weak = Rc::downgrade(&view);
        view.entry.editable().connect_text_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                if !view.accepting.get() {
                    view.edited.set(Some(Instant::now()));
                }
            }
        });
        let weak = Rc::downgrade(&view);
        view.entry.widget().connect_specific_event(
            crate::widget::WidgetEventKind::KeyPress,
            move |event| {
                let Some(view) = weak.upgrade() else {
                    return false;
                };
                match event.event.get_keyval() {
                    Some(0xff1b) if view.active() => {
                        view.dismiss();
                        true
                    }
                    Some(0xff09) if view.enabled.get() => {
                        let typed = view.entry.editable().text();
                        if let Some(m) = view.snapshot.borrow().as_ref() {
                            if let Some(first) = m
                                .suggestions
                                .iter()
                                .find(|v| !typed.is_empty() && v.starts_with(&typed))
                            {
                                view.choose(first, false);
                                return true;
                            }
                        }
                        false
                    }
                    _ => false,
                }
            },
        )?;
        VIEWS.with(|v| {
            let mut l = v.borrow_mut();
            l.retain(|w| w.strong_count() != 0);
            l.push(Rc::downgrade(&view))
        });
        Ok(view)
    }
    fn choose(&self, text: &str, run: bool) {
        self.accepting.set(true);
        self.dismiss();
        self.edited.set(None);
        if self.entry.set_text(text).is_ok() {
            self.entry.editable().set_position(None);
            if run {
                self.submit.set(true);
            }
        }
        self.accepting.set(false);
    }
    fn dismiss(&self) {
        if let Some(m) = self.popup.take() {
            let _ = m.popdown();
        }
    }
    pub(super) fn active(&self) -> bool {
        self.popup
            .borrow()
            .as_ref()
            .is_some_and(|m| m.widget().get_mapped())
    }
    pub(super) fn enable(&self, enabled: bool, _: &App) -> Result<()> {
        self.enabled.set(enabled);
        self.refresh_graphics();
        Ok(())
    }
    pub(super) fn refresh_graphics(&self) {
        self.dismiss();
        self.edited.set(Some(Instant::now()));
    }
    pub(super) fn update(self: &Rc<Self>, app: &App, model: &Arc<Catalog>) -> Result<()> {
        if self
            .snapshot
            .borrow()
            .as_ref()
            .is_none_or(|s| !Arc::ptr_eq(s, model))
        {
            self.snapshot.replace(Some(model.clone()));
            self.refresh_graphics();
        }
        if self
            .edited
            .get()
            .is_none_or(|t| t.elapsed() < std::time::Duration::from_millis(120))
        {
            return Ok(());
        }
        self.edited.set(None);
        self.dismiss();
        let raw = self.entry.editable().text();
        if raw.is_empty()
            || !self.enabled.get()
            || model.prefs.disable_completion
            || !self.entry.widget().is_focus()
        {
            return Ok(());
        }
        let q = search::Query::new(&raw, false);
        let menu = Menu::new(&app.menus)?;
        let mut any = false;
        for cmd in model.suggestions.iter().filter(|c| q.matches(c)).take(12) {
            let item = MenuItem::new_with_label(cmd)?;
            let weak = Rc::downgrade(self);
            let value = cmd.to_owned();
            let rt = app.runtime.event_runtime();
            item.connect_activate(move |_| {
                if let Some(view) = weak.upgrade() {
                    let run = rt
                        .as_ref()
                        .and_then(|r| r.get_current_event_state())
                        .unwrap_or(0)
                        & 4
                        != 0;
                    view.choose(&value, run)
                }
            });
            menu.shell().append(&item)?;
            any = true;
        }
        if any {
            menu.widget().show_all()?;
            menu.popup_at_widget(
                &self.entry.widget(),
                GdkGravity::SouthWest,
                GdkGravity::NorthWest,
            )?;
            self.popup.replace(Some(menu));
        }
        Ok(())
    }
}

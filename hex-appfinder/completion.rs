//! Compact Run dialog. HexTk owns inline insertion, popup grabs and navigation.
use super::*;
use crate::EntryCompletion;
use crate::column_store::{ColumnListStore, ColumnType, ColumnValue};
pub(crate) struct Compact {
    pub(super) window: Window,
    entry: Entry,
    completion: EntryCompletion,
    snapshot: RefCell<Option<Arc<Catalog>>>,
    submit: Rc<Cell<bool>>,
    pending: RefCell<Option<String>>,
    dirty: Cell<bool>,
    edited: Cell<Option<Instant>>,
    native: RefCell<Option<crate::window::WindowNativePopup>>,
    accepting: Cell<bool>,
    provisional: RefCell<Option<(String, String)>>,
    matcher: RefCell<Option<(String, search::Query)>>,
}
fn report(e: crate::entry_completion::CompletionError) -> String {
    format!("Finder completion: {e:?}")
}
impl Compact {
    pub(super) fn new(
        app: &Rc<App>,
        window: Window,
        entry: Entry,
        submit: Rc<Cell<bool>>,
    ) -> Result<Rc<Self>> {
        let completion = EntryCompletion::new().map_err(report)?;
        completion.set_text_column(Some(0)).map_err(report)?;
        completion
            .popup_tree_view()
            .widget()
            .get_style_context()?
            .add_class("finder-completion")?;
        describe(
            &completion.popup_tree_view().widget(),
            LIST,
            "Command suggestions",
            "Choose with arrows and Tab",
        )?;
        completion.set_inline_completion(true);
        completion.set_popup_single_match(true).map_err(report)?;
        let view = Rc::new(Self {
            window,
            entry,
            completion,
            snapshot: Default::default(),
            submit,
            pending: Default::default(),
            dirty: Cell::new(true),
            edited: Cell::new(None),
            native: Default::default(),
            accepting: Cell::new(false),
            provisional: Default::default(),
            matcher: Default::default(),
        });
        let weak = Rc::downgrade(&view);
        view.completion.set_match_func(Some(Rc::new(move |request| {
            let Some(view) = weak.upgrade() else {
                return false;
            };
            let raw = view.entry.editable().text();
            let mut matcher = view.matcher.borrow_mut();
            if matcher.as_ref().is_none_or(|(key, _)| key != &raw) {
                *matcher = Some((raw.clone(), search::Query::new(&raw, false)));
            }
            matcher
                .as_ref()
                .is_some_and(|(_, q)| q.matches(&request.text))
        })));
        let weak = Rc::downgrade(&view);
        let runtime = app.runtime.event_runtime();
        view.completion.connect_match_selected(move |request| {
            if let Some(view) = weak.upgrade() {
                view.accepting.set(true);
                if runtime
                    .as_ref()
                    .and_then(|rt| rt.get_current_event_state())
                    .unwrap_or(0)
                    & 4
                    != 0
                {
                    view.pending.replace(Some(request.text.clone()));
                }
            }
            false
        });
        let weak = Rc::downgrade(&view);
        view.entry.widget().connect_specific_event(
            crate::widget::WidgetEventKind::KeyPress,
            move |event| {
                let Some(view) = weak.upgrade() else {
                    return false;
                };
                if view.completion.popup_control().is_some()
                    && matches!(event.event.get_keyval(), Some(0xff09 | 0xff1b))
                {
                    view.completion.dismiss_popup();
                    return true;
                }
                false
            },
        )?;
        let weak = Rc::downgrade(&view);
        view.entry.editable().connect_text_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.provisional.take();
                view.edited.set(Some(Instant::now()));
                view.dirty.set(!view.accepting.replace(false));
            }
        });

        Ok(view)
    }
    pub(super) fn active(&self) -> bool {
        self.completion.popup_control().is_some()
    }
    pub(super) fn enable(&self, enabled: bool, app: &App) -> Result<()> {
        self.pending.take();
        self.completion.dismiss_popup();
        self.unmap_hidden(app)?;
        self.entry
            .set_completion(enabled.then_some(&self.completion))?;
        if let Some((typed, inserted)) = self.provisional.take() {
            let selected = self.entry.editable().selection_bounds();
            if self.entry.get_text()? == inserted
                && selected.start == typed.chars().count()
                && selected.end == inserted.chars().count()
            {
                self.entry.set_text(&typed)?;
                self.entry.editable().set_position(None);
            }
        }
        self.dirty.set(enabled);
        Ok(())
    }
    // EntryCompletion owns the logical popup. HexTk requires its caller to
    // create an override-redirect surface and register it for native frames.
    fn map_popup(&self, app: &App, capture: &crate::CompletionCapture) -> Result<()> {
        let Some(popup) = self.completion.popup_control() else {
            return Ok(());
        };
        let ctx = app.runtime.context();
        let widget = popup.widget();
        let size = widget.allocation();
        if self.native.borrow().is_none() {
            self.completion.dismiss_popup();
            let parent = self
                .window
                .widget()
                .get_window()
                .ok_or("Run window unavailable")?;
            let scale = parent.get_scale_factor();
            let geometry = crate::x11::X11WindowGeometry {
                x: 0,
                y: 0,
                width: u16::try_from(scale.snap_edge(size.width.max(1).into())?.max(1))?,
                height: u16::try_from(scale.snap_edge(size.height.max(1).into())?.max(1))?,
            };
            let popup_native = ctx.wait_future(
                crate::window::WindowNative::create_popup(
                    &popup,
                    &parent,
                    geometry,
                    crate::x11::X11EventMask::DEFAULT,
                ),
                NATIVE_TIMEOUT,
            )??;
            let native = popup_native.adapter().native_window();
            let events = app
                .runtime
                .event_runtime()
                .ok_or("Run event runtime unavailable")?;
            ctx.wait_future(
                events.register_native_window(&native, &widget),
                NATIVE_TIMEOUT,
            )??;
            self.native.replace(Some(popup_native));
            self.completion.present_popup(capture).map_err(report)?;
        }
        if widget.is_visible() {
            let owner = popup.native_adapter().ok_or("Popup surface unavailable")?;
            let size = widget.allocation();
            ctx.wait_future(
                owner.resize(f64::from(size.width.max(1)), f64::from(size.height.max(1))),
                NATIVE_TIMEOUT,
            )??;
            ctx.wait_future(widget.map(), NATIVE_TIMEOUT)??;
            let tree = self.completion.popup_tree_view();
            // Mapping the popup alone leaves its scrolled tree unrealized.
            let register = !tree.widget().get_realized();
            let mut path = vec![tree.widget()];
            while let Some(parent) = path.last().and_then(|node| node.container_parent()) {
                path.push(parent);
            }
            for node in path.iter().rev() {
                ctx.wait_future(node.map(), NATIVE_TIMEOUT)??;
            }
            if let Some(bin) = tree.get_bin_window().filter(|_| register) {
                let runtime = app.runtime.event_runtime().ok_or("No event runtime")?;
                ctx.wait_future(
                    runtime.register_native_window(&bin, &tree.widget()),
                    NATIVE_TIMEOUT,
                )??;
            }
            tree.widget().queue_draw()?;
        }
        Ok(())
    }
    pub(super) fn refresh_graphics(&self) {
        self.completion.dismiss_popup();
        self.dirty.set(true);
    }
    pub(super) fn update(&self, app: &App, model: &Arc<Catalog>) -> Result<()> {
        let changed = self
            .snapshot
            .borrow()
            .as_ref()
            .is_none_or(|prev| !Arc::ptr_eq(model, prev));
        if changed {
            let store = ColumnListStore::new(&[ColumnType::String])?;
            for cmd in &model.suggestions {
                let iter = store.append()?;
                store.set_value(&iter, 0, ColumnValue::String(Some(cmd.clone())))?;
            }
            self.completion.dismiss_popup();
            self.completion
                .set_popup_completion(!model.prefs.disable_completion)
                .map_err(report)?;
            self.completion
                .set_model(Some(store.model().clone()))
                .map_err(report)?;
            self.snapshot.replace(Some(model.clone()));
        }
        // Avoid acquiring the popup grab in the middle of a burst of input.
        // Keep submission independent of the completion delay.
        let typing = self
            .edited
            .get()
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120));
        if changed {
            self.dirty.set(true);
        }
        if !typing && self.dirty.replace(false) {
            if !self.entry.widget().is_focus() || self.entry.editable().text().is_empty() {
                self.completion.dismiss_popup();
            } else {
                let capture = self.completion.complete().map_err(report)?;
                let typed = self.entry.get_text()?;
                self.completion.insert_prefix().map_err(report)?;
                let inserted = self.entry.get_text()?;
                if inserted != typed {
                    self.provisional.replace(Some((typed, inserted)));
                }
                self.dirty.set(false);
                self.completion.present_popup(&capture).map_err(report)?;
                self.map_popup(app, &capture)?;
            }
        }
        self.accepting.set(false);
        self.unmap_hidden(app)?;
        if let Some(command) = self.pending.take() {
            if self.entry.editable().text() == command && model.suggestions.contains(&command) {
                self.submit.set(true);
            }
        }
        if let Some(error) = self.completion.take_popup_error() {
            eprintln!("Finder popup: {error}");
        }
        Ok(())
    }
    fn unmap_hidden(&self, app: &App) -> Result<()> {
        if self.native.borrow().is_some() && self.completion.popup_control().is_none() {
            let widget = self.completion.popup_window().widget();
            if widget.get_mapped() {
                app.runtime
                    .context()
                    .wait_future(widget.unmap(), NATIVE_TIMEOUT)??;
            }
        }
        Ok(())
    }
}

//! Keyboard focus and pointer gestures for the finder.
use super::*;
use crate::gdk_drag::{GdkDragAction, GdkDragActions};
use crate::selection_data::{SelectionFormat, SelectionTargetEntry};
use crate::widget::WidgetState;
// XDND replies and selection requests are native client messages. Forward
// them to the active SDK source, which validates the destination and target.
pub(super) struct DragFilter(GdkNativeDisplay, crate::HandlerId);
impl Drop for DragFilter {
    fn drop(&mut self) {
        self.0.remove_native_filter(self.1);
    }
}
impl View {
    // The managed grab handles release and cancellation. Scrolled child
    // windows may consume motion before the toplevel sees it.
    pub(super) fn track_drag(
        &self,
        app: &App,
        drag: &crate::widget::WidgetDragContext,
    ) -> Result<()> {
        use crate::gdk_drag::{GdkDragPhase, drag_find_window_for_screen};
        let native = drag.native();
        let ctx = app.runtime.context();
        match native.phase() {
            GdkDragPhase::Dragging => self.drop_pending.set(None),
            GdkDragPhase::DropSent => {
                // A drop receiver can disappear without sending XdndFinished.
                if let Some(sent) = self.drop_pending.get() {
                    if sent.elapsed() > NATIVE_TIMEOUT {
                        ctx.wait_future(
                            native.abort(crate::gdk_drag::GdkDragCancelReason::Error, 0),
                            NATIVE_TIMEOUT,
                        )??;
                        self.drag.take();
                    }
                } else {
                    self.drop_pending.set(Some(Instant::now()));
                }
                return Ok(());
            }
            _ => {
                self.drag.take();
                return Ok(());
            }
        }
        let point = ctx.wait_future(native.get_source_window().get_pointer(), NATIVE_TIMEOUT)??;
        let x = point.root_x as i32;
        let y = point.root_y as i32;
        let (dest, _) = ctx.wait_future(
            drag_find_window_for_screen(
                native,
                native.get_drag_window().as_ref(),
                &app.display.get_default_screen(),
                x,
                y,
            ),
            NATIVE_TIMEOUT,
        )??;

        if native.phase() == GdkDragPhase::Dragging {
            ctx.wait_future(
                native.motion(
                    dest,
                    i16::try_from(x)?,
                    i16::try_from(y)?,
                    GdkDragAction::Copy,
                    0,
                ),
                NATIVE_TIMEOUT,
            )??;
        }
        Ok(())
    }
    pub(super) fn bind_input(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        self.bind_keys(app, &self.query.widget(), None)?;
        let weak = Rc::downgrade(self);
        let ctx = app.runtime.context();
        let handler = app.display.add_native_filter(move |event| {
            use crate::x11::X11EventKind as K;
            if !matches!(
                event.kind,
                K::ClientMessage { .. } | K::SelectionRequested(_) | K::SelectionCleared { .. }
            ) {
                return;
            }
            let Some(drag) = weak.upgrade().and_then(|v| v.drag.borrow().clone()) else {
                return;
            };
            let event = event.clone();
            ctx.spawn_local(async move {
                if let Err(err) = drag.native().handle_event(&event).await {
                    eprintln!("Finder XDND reply: {err}");
                }
            });
        });
        self.drag_filter
            .replace(Some(DragFilter(app.display.clone(), handler)));
        let weak = Rc::downgrade(self);
        self.window
            .widget()
            .connect_specific_event(Event::FocusOut, move |_| {
                if let Some(v) = weak.upgrade() {
                    v.blur.set(Some(Instant::now()));
                }
                false
            })?;
        let weak = Rc::downgrade(self);
        self.window
            .widget()
            .connect_specific_event(Event::FocusIn, move |_| {
                if let Some(v) = weak.upgrade() {
                    v.blur.set(None);
                }
                false
            })?;
        Ok(())
    }
    pub(super) fn bind_keys(
        self: &Rc<Self>,
        app: &Rc<App>,
        widget: &WidgetState,
        row: Option<String>,
    ) -> Result<()> {
        let weak = Rc::downgrade(self);
        let parent = Rc::downgrade(app);
        widget.connect_specific_event(Event::KeyPress, move |e| {
            let (Some(v), Some(app), Some(key)) =
                (weak.upgrade(), parent.upgrade(), e.event.get_keyval())
            else {
                return false;
            };
            let state = e.event.get_state().unwrap_or_default();
            match v.key(&app, key, state, row.as_deref()) {
                Ok(handled) => handled,
                Err(e) => {
                    app.report(Err(e));
                    true
                }
            }
        })?;
        Ok(())
    }
    fn key(
        self: &Rc<Self>,
        app: &Rc<App>,
        key: u32,
        state: u32,
        row: Option<&str>,
    ) -> Result<bool> {
        if key == 0xff1b {
            if let Some(ctx) = self.drag.borrow().clone() {
                ctx.native()
                    .request_managed_cancel(crate::gdk_drag::GdkDragCancelReason::User, 0);
                return Ok(true);
            }
        }
        if self.compact.active() {
            return Ok(false);
        }
        let ctrl = state & 4 != 0;
        if ctrl {
            match key {
                0x2c => {
                    self.open_preferences(app)?;
                    return Ok(true);
                }
                0x6c | 0x4c => {
                    self.query.widget().grab_focus()?;
                    self.query.editable().select_region(0, None);
                    return Ok(true);
                }
                0x31 | 0x32 | 0x2b | 0x3d | 0xffab | 0x2d | 0xffad | 0x30 | 0xffb0 => {
                    let mut c = XfconfChannel::connect_session("xfce4-appfinder")?;
                    c.refresh()?;
                    if matches!(key, 0x31 | 0x32) {
                        finder::settings::change(
                            &mut c,
                            "/icon-view",
                            XfconfValue::Bool(key == 0x31),
                        )?;
                    } else {
                        let previous = finder::settings::size(&c, "/item-icon-size") as u32;
                        let n = match key {
                            0x30 | 0xffb0 => 2,
                            0x2d | 0xffad => previous.saturating_sub(1),
                            _ => (previous + 1).min(6),
                        };
                        finder::settings::change(&mut c, "/item-icon-size", XfconfValue::U32(n))?;
                    }
                    return Ok(true);
                }
                _ => (),
            }
        }
        let down = key == 0xff54 || ctrl && matches!(key, 0x6e | 0x4e);
        let up = key == 0xff52 || ctrl && matches!(key, 0x70 | 0x50);
        if self.query.widget().is_focus()
            && ((up && self.expanded.get()) || (down && !self.expanded.get()))
        {
            self.switch.set(true);
            return Ok(true);
        }
        if !self.expanded.get() {
            return Ok(false);
        }
        let snapshot = self.snapshot.borrow();
        let Some(model) = snapshot.as_ref() else {
            return Ok(false);
        };
        let cols = self.layout.borrow().map_or(1, |l| l.cols);
        let ids = self.matches.borrow();
        let current = row.and_then(|r| ids.iter().position(|s| s == r));
        let cat = self.categories.borrow();
        let cats: Vec<_> = cat.iter().filter_map(|(_, b)| b.as_ref()).collect();
        let category = cats.iter().position(|b| b.widget().is_focus());
        if let Some(i) = category {
            if up || down {
                let next = if up {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(cats.len() - 1)
                };
                cats[next].widget().grab_focus()?;
                cats[next].clicked()?;
                return Ok(true);
            }
            if key != 0xff53 {
                return Ok(false);
            }
        }
        let index = if let Some(i) = current {
            match key {
                0xff0d | 0xff8d | 0x20 => {
                    drop(ids);
                    drop(snapshot);
                    self.activate(app, row.unwrap_or_default())?;
                    return Ok(true);
                }
                0xff51 if i % cols == 0 => {
                    let k = model
                        .categories
                        .iter()
                        .position(|(n, _)| *self.selected.borrow() == *n)
                        .unwrap_or(0);
                    if let Some(b) = cats.get(k) {
                        b.widget().grab_focus()?;
                    } else {
                        self.query.widget().grab_focus()?;
                    }
                    return Ok(true);
                }
                0xff51 => i.saturating_sub(1),
                0xff53 => i + 1,
                _ if up && i < cols => {
                    self.query.widget().grab_focus()?;
                    return Ok(true);
                }
                _ if up => i - cols,
                _ if down => i + cols,
                _ if !ctrl && state & 8 == 0 && (32..=126).contains(&key) => {
                    let edit = self.query.editable();
                    self.query.widget().grab_focus()?;
                    edit.delete_selection()?;
                    let end =
                        edit.insert_text(edit.get_position(), &(key as u8 as char).to_string())?;
                    edit.set_position(Some(end));
                    return Ok(true);
                }
                _ => return Ok(false),
            }
        } else if down || category.is_some() {
            usize::from(
                category.is_none()
                    && self.choice.borrow().is_some()
                    && !model.prefs.grid
                    && ids.len() > 1,
            )
        } else {
            return Ok(false);
        };
        if let Some(id) = ids.get(index.min(ids.len().saturating_sub(1))) {
            if let Some(button) = self.rows.borrow().get(id).map(|r| r.button.clone()) {
                self.select(app, model, Some(id.clone()))?;
                button.widget().grab_focus()?;
            }
        }
        Ok(true)
    }
    fn context(self: &Rc<Self>, app: &Rc<App>, widget: &WidgetState, key: &str) -> Result<()> {
        let menu = Menu::new(&app.menus)?;
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return Ok(());
        };
        let mut actions = vec![("Launch", None)];
        if let Some(item) = snapshot.items.get(key) {
            actions.extend(
                item.entry
                    .actions
                    .iter()
                    .map(|a| (a.name.as_str(), Some(a.id.clone()))),
            );
        }
        for (name, id) in actions {
            let action = MenuItem::new_with_label(name)?;
            let weak = Rc::downgrade(self);
            let parent = Rc::downgrade(app);
            let target = key.to_owned();
            let original = snapshot.clone();
            action.connect_activate(move |_| {
                if let (Some(v), Some(app)) = (weak.upgrade(), parent.upgrade()) {
                    app.report(v.queue_launch(&app, &target, original.clone(), id.clone(), false));
                }
            });
            menu.shell().append(&action)?;
        }
        if let Some(item) = snapshot.items.get(key) {
            self.management_items(app, &menu, item)?;
        }
        menu.attach_to_widget(widget, None)?;
        menu.widget().show_all()?;
        menu.popup_at_widget(
            widget,
            crate::gdk_window::GdkGravity::SouthWest,
            crate::gdk_window::GdkGravity::NorthWest,
        )?;
        self.menu.replace(Some(menu));
        Ok(())
    }
    pub(super) fn bind_row(
        self: &Rc<Self>,
        app: &Rc<App>,
        button: &Button,
        key: &str,
        path: Option<&PathBuf>,
        icon: &str,
    ) -> Result<()> {
        let widget = button.widget();
        self.bind_keys(app, &widget, Some(key.to_owned()))?;
        let weak = Rc::downgrade(self);
        let parent = Rc::downgrade(app);
        let target = key.to_owned();
        let origin = Rc::new(Cell::new(None));
        let pressed = origin.clone();
        let drag = Rc::new(Cell::new(false));
        let moved = drag.clone();
        let last = Rc::new(Cell::new(None::<Instant>));
        let previous = last.clone();
        widget.connect_specific_event(Event::ButtonPress, move |e| {
            let (Some(v), Some(app)) = (weak.upgrade(), parent.upgrade()) else {
                return false;
            };
            pressed.set(
                e.event
                    .get_coords()
                    .filter(|_| e.event.get_button() == Some(1)),
            );
            moved.set(false);
            if let Some(model) = v.snapshot.borrow().as_ref() {
                app.report(v.select(&app, model, Some(target.clone())));
            }
            if e.event.get_button() == Some(3) {
                previous.set(None);
                app.report(v.context(&app, &e.widget, &target));
                return true;
            }
            false
        })?;
        let weak = Rc::downgrade(self);
        let parent = Rc::downgrade(app);
        let target = key.to_owned();
        widget.connect_specific_event(Event::Motion, move |_| {
            if let (Some(v), Some(app)) = (weak.upgrade(), parent.upgrade()) {
                if let Some(model) = v
                    .snapshot
                    .borrow()
                    .as_ref()
                    .filter(|m| m.prefs.single && v.choice.borrow().as_ref() != Some(&target))
                {
                    app.report(v.select(&app, model, Some(target.clone())));
                }
            }
            false
        })?;
        let moved = drag.clone();
        let previous = last.clone();
        let context = app.runtime.context();
        let can_export = path.is_some();
        widget.connect_specific_event(Event::Motion, move |e| {
            let (Some(start), Some(point)) = (origin.get(), e.event.get_coords()) else {
                return false;
            };
            if e.event.get_state().unwrap_or(0) & crate::gdk_event::GDK_BUTTON1_MASK == 0 {
                origin.set(None);
                return false;
            }
            if !e
                .widget
                .drag_check_threshold(
                    start.x as i32,
                    start.y as i32,
                    point.x as i32,
                    point.y as i32,
                )
                .unwrap_or(false)
            {
                return false;
            }
            origin.set(None);
            previous.set(None);
            moved.set(true);
            if can_export {
                if let Ok(req) = e.widget.drag_request(&e.event, 1, start) {
                    context.spawn_local(async move {
                        if let Err(e) = req.begin_with_callbacks(None).await {
                            eprintln!("Finder drag: {e:?}");
                        }
                    });
                }
            }
            true
        })?;
        if let Some(path) = path {
            let uri = crate::hex_desktop::policy::file_uri(path)?;
            let target = SelectionTargetEntry::new("text/uri-list", Default::default(), 0)?;
            widget.drag_source_set(
                1 << 8,
                &[target],
                GdkDragActions::new(vec![GdkDragAction::Copy]),
            )?;
            widget.drag_source_set_icon_name(icon, Some(icons::provider(app)))?;
            let moved = drag.clone();
            let previous = last.clone();
            let weak = Rc::downgrade(self);
            widget.connect_drag_begin(move |e| {
                if let Some(view) = weak.upgrade() {
                    view.drag.replace(Some(e.context.clone()));
                }
                moved.set(true);
                previous.set(None);
            })?;
            let weak = Rc::downgrade(self);
            widget.connect_drag_end(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.drag.take();
                }
            })?;
            widget.connect_drag_failed(false, move |e| {
                if e.result != crate::widget::WidgetDragResult::UserCancelled {
                    eprintln!("Finder drop: {:?}", e.result);
                }
                false
            })?;
            widget.connect_drag_data_get(move |e| {
                let Ok(mut data) = e.data() else { return };
                if data.target().name() == "text/uri-list" {
                    data.set(
                        data.target().clone(),
                        SelectionFormat::Bits8,
                        format!("{uri}\r\n").as_bytes(),
                    );
                    let _ = e.set_data(data);
                }
            })?;
        }
        let weak = Rc::downgrade(self);
        let parent = Rc::downgrade(app);
        let target = key.to_owned();
        button.connect_clicked(move |_| {
            let (Some(view), Some(app)) = (weak.upgrade(), parent.upgrade()) else {
                return;
            };
            if drag.get() {
                return;
            }
            let single = view
                .snapshot
                .borrow()
                .as_ref()
                .is_some_and(|m| m.prefs.single);
            let double = last
                .replace(Some(Instant::now()))
                .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
            if single || double {
                last.set(None);
                app.report(view.activate(&app, &target));
            }
        })?;
        Ok(())
    }
}

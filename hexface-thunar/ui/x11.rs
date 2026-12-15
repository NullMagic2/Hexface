//! Retain native buttons between updates so focus and accessibility names survive refreshes.
use super::*;
use crate::selection_data::{SelectionData, SelectionFormat};
use crate::{Fixed, FixedChildId, selection_data::SelectionTarget, widget::WidgetEventKind};
use hexface_thunar::jobs::Target;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
enum Answer {
    Claim(exchange::Files, Vec<Target>, Rc<Cell<bool>>),
    Paste(exchange::Files, exchange::Destination),
    Clear,
}
type Request = Pin<Box<dyn Future<Output = io::Result<Answer>>>>;
fn request(
    cb: crate::clipboard::Clipboard,
    cmd: Clipboard,
    guards: Vec<Target>,
    alive: Rc<Cell<bool>>,
) -> Request {
    Box::pin(async move {
        let bad = |e: crate::clipboard::ClipboardError| io::Error::other(e.to_string());
        let (offer, items) = match cmd {
            Clipboard::Text(text) => {
                if !cb.set_text(&text).await.map_err(bad)? {
                    return Err(io::Error::other("Text clipboard unavailable"));
                }
                return Ok(Answer::Clear);
            }
            Clipboard::Paste(dest) => {
                let targets = cb.request_targets().await.map_err(bad)?;
                let mime = [exchange::COPIED, exchange::URIS]
                    .into_iter()
                    .find_map(|m| targets.iter().find(|t| t.name() == m))
                    .ok_or_else(|| io::Error::other("Clipboard contains no files"))?;
                let data = cb.request_contents(mime.clone()).await.map_err(bad)?;
                if data.format() != Some(SelectionFormat::Bits8) || data.data_type() != Some(mime) {
                    return Err(io::Error::other("Invalid file selection"));
                }
                let mut offer =
                    exchange::Files::decode(mime.name(), data.data().unwrap_or_default())?;
                if mime.name() == exchange::URIS {
                    if let Some(t) = targets.iter().find(|t| t.name() == exchange::KDE) {
                        offer.cut =
                            cb.request_contents(t.clone()).await.map_err(bad)?.data() == Some(b"1");
                    }
                }
                return Ok(Answer::Paste(offer, dest));
            }
            Clipboard::Claim(o, g) => (o, g),
            Clipboard::Update(o) => {
                if !alive.get() {
                    return Ok(Answer::Clear);
                }
                if o.paths.is_empty() {
                    cb.clear().await.map_err(bad)?;
                    return Ok(Answer::Clear);
                }
                let g = guards
                    .into_iter()
                    .filter(|g| o.paths.contains(&g.path))
                    .collect();
                (o, g)
            }
        };
        let data = offer.encode()?;
        let targets = data
            .keys()
            .map(|t| SelectionTarget::new(t.as_str()))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let active = Rc::new(Cell::new(true));
        let flag = active.clone();
        let ok = cb
            .set_with_data(
                targets,
                Rc::new(move |c, t, _| {
                    let mut value = SelectionData::new(c.get_selection(), t.clone());
                    if let Some(bytes) = data.get(t.name()) {
                        value.set(t.clone(), SelectionFormat::Bits8, bytes)
                    }
                    Ok(value)
                }),
                Some(Rc::new(move |_| flag.set(false))),
            )
            .await
            .map_err(bad)?;
        if !ok {
            return Err(io::Error::other("Clipboard could not be claimed"));
        }
        Ok(Answer::Claim(offer, items, active))
    })
}
struct Slot {
    button: Button,
    id: FixedChildId,
    previous: Option<Control>,
}
fn sync(fixed: &Fixed, slots: &mut Vec<Slot>, model: &Rc<RefCell<View>>) -> Result<()> {
    let controls = model.borrow().controls.clone();
    while slots.len() > controls.len() {
        if let Some(slot) = slots.pop() {
            fixed.remove(slot.id)?;
        }
    }
    for (i, c) in controls.into_iter().enumerate() {
        let [x, y, w, h] = c.bounds;
        if i == slots.len() {
            let button = Button::new("");
            button.set_relief(crate::ButtonRelief::None)?;
            button
                .widget()
                .get_style_context()?
                .add_provider(std::sync::Arc::new(crate::css::CssStylesheet::parse(
                    "button { background-color: #ffffff; color: #192d45; border: 0px solid transparent; padding: 3px 8px; border-radius: 0; }
                 button.toolbar { background-color: #f4f6f9; padding: 1px 2px; }
                 button.navigation { font-size: 21px; padding: 0; }
                 button.popup { background-color: #f7f9fc; padding: 1px 10px; }
                 button.menu-border { background-color: #a6b6c9; padding: 0; }
                 button:disabled { color: #8d9bad; }
                 button.tabs { background-color: #fafbfc; }
                 button.chosen { background-color: #dce9fa; color: #173f77; }
                 button.cursor { border: 1px solid #4883ba; }
                 button.rail { padding: 0; font-size: 1px; }
                 button.grip { background-color: #cad6e0; }
                 button.thumb { background-color: #92a8be; padding: 0; border-radius: 4px; }
                 button.band { background-color: #388ae5; padding: 0; }
                 button:hover { background-color: #d6e6fa; }",
                    650,
                )?));
            let state = Rc::downgrade(model);
            let mods = Rc::new(Cell::new(0));
            let flag = mods.clone();
            let pressed = state.clone();
            let down = Rc::new(RefCell::new(None));
            let identity = down.clone();
            let scroll = state.clone();
            use crate::gdk_event::{GdkEventMask, GdkScrollDirection};
            button.widget().set_events(
                button
                    .widget()
                    .get_events()
                    .union(GdkEventMask::POINTER_MOTION)
                    .union(GdkEventMask::BUTTON_MOTION)
                    .union(GdkEventMask::BUTTON1_MOTION)
                    .union(GdkEventMask::SCROLL)
                    .union(GdkEventMask::SMOOTH_SCROLL),
            )?;
            button
                .widget()
                .connect_specific_event(WidgetEventKind::Scroll, move |event| {
                    let forward = match event.event.get_scroll_direction() {
                        Some(GdkScrollDirection::Up) => Some(false),
                        Some(GdkScrollDirection::Down) => Some(true),
                        Some(GdkScrollDirection::Left) => Some(false),
                        Some(GdkScrollDirection::Right) => Some(true),
                        Some(_) => None,
                        None => event
                            .event
                            .get_scroll_deltas()
                            .and_then(|d| (d.y != 0.).then_some(d.y > 0.)),
                    };
                    if let (Some(v), Some(dir)) = (scroll.upgrade(), forward) {
                        let mut v = v.borrow_mut();
                        if let Some(c) = v.controls.get(i) {
                            let [x, y, _, _] = c.bounds;
                            let horizontal = event.event.get_state().unwrap_or(0) & 1 != 0
                                || matches!(
                                    event.event.get_scroll_direction(),
                                    Some(GdkScrollDirection::Left | GdkScrollDirection::Right)
                                );
                            v.scroll([x.into(), y.into()], dir, horizontal);
                            return true;
                        }
                    }
                    false
                })?;
            let leave = state.clone();
            button
                .widget()
                .connect_specific_event(WidgetEventKind::Leave, move |_| {
                    if let Some(v) = leave.upgrade()
                        && let Ok(mut view) = v.try_borrow_mut()
                    {
                        view.leave_item();
                    }
                    false
                })?;
            let suppress = Rc::new(Cell::new(false));
            let reset = suppress.clone();
            button
                .widget()
                .connect_specific_event(WidgetEventKind::ButtonPress, move |ev| {
                    reset.set(false);
                    if ev.event.get_button() == Some(3) {
                        if let Some(v) = pressed.upgrade() {
                            let mut view = v.borrow_mut();
                            if let Some(pt) = ev.event.get_coords()
                                && let Some(c) = view.controls.get(i)
                            {
                                let [x, y, _, _] = c.bounds;
                                view.context_point(i, [x + pt.x as u32, y + pt.y as u32])
                            } else {
                                view.context_at(i)
                            }
                        }
                        return true;
                    }
                    if ev.event.get_button() == Some(1) {
                        if let (Some(v), Some(pt)) = (pressed.upgrade(), ev.event.get_coords()) {
                            let mut v = v.borrow_mut();
                            if let Some(c) = v.controls.get(i) {
                                let [x, y, _, _] = c.bounds;
                                *identity.borrow_mut() = Some(c.cmd.clone());
                                v.input.offset = ev.event.get_root_coords().map(|root| {
                                    [root.x - f64::from(x) - pt.x, root.y - f64::from(y) - pt.y]
                                });
                                v.begin_drag(
                                    i,
                                    [f64::from(x) + pt.x, f64::from(y) + pt.y],
                                    ev.event.get_state().unwrap_or(0),
                                );
                            }
                        }
                    }
                    flag.set(ev.event.get_state().unwrap_or(0));
                    false
                })?;
            for kind in [WidgetEventKind::Motion, WidgetEventKind::ButtonRelease] {
                let source = state.clone();
                let skip = suppress.clone();
                button.widget().connect_specific_event(kind, move |ev| {
                    if let Some(v) = source.upgrade() {
                        let mut v = v.borrow_mut();
                        if let Some(pt) = ev.event.get_coords() {
                            v.input.mods = ev.event.get_state().unwrap_or(0);
                            if let Some(([x, y], root)) =
                                v.input.offset.zip(ev.event.get_root_coords())
                            {
                                v.motion([root.x - x, root.y - y]);
                            } else if let Some(c) = v.controls.get(i) {
                                let [x, y, _, _] = c.bounds;
                                v.motion([f64::from(x) + pt.x, f64::from(y) + pt.y]);
                            }
                        }
                        if kind == WidgetEventKind::ButtonRelease {
                            v.input.offset = None;
                        }
                        if kind == WidgetEventKind::ButtonRelease
                            && v.release_drag(ev.event.get_state().unwrap_or(0))
                        {
                            skip.set(true);
                        }
                    }
                    false
                })?;
            }
            button.connect_clicked(move |_| {
                if suppress.replace(false) {
                    return;
                }
                if let Some(state) = state.upgrade() {
                    let mut v = state.borrow_mut();
                    if let Some(c) = v.controls.get(i).cloned() {
                        if down.borrow_mut().take().is_none_or(|cmd| cmd == c.cmd) {
                            v.handle(c.cmd, mods.replace(0));
                        }
                    }
                }
            })?;
            let id = fixed.put(&OwnedWidget::new(button.clone()), x as i32, y as i32)?;
            slots.push(Slot {
                button,
                id,
                previous: None,
            });
        }
        let slot = &mut slots[i];
        if slot.previous.as_ref().is_some_and(|old| {
            old.bounds == c.bounds
                && old.name == c.name
                && old.label == c.label
                && old.active == c.active
                && old.cursor == c.cursor
                && old.tip == c.tip
                && old.cmd == c.cmd
                && old.popup == c.popup
                && match (&old.tool, &c.tool) {
                    (None, None) => true,
                    (Some((_, a)), Some((_, b))) => std::sync::Arc::ptr_eq(a, b),
                    _ => false,
                }
                && match (&old.graphic, &c.graphic) {
                    (None, None) => true,
                    (Some((i, a)), Some((j, b))) => i == j && std::sync::Arc::ptr_eq(a, b),
                    _ => false,
                }
                && old.icon == c.icon
                && old.inline_icon == c.inline_icon
                && old.toolbar == c.toolbar
                && match (&old.preview, &c.preview) {
                    (None, None) => true,
                    (Some((a, left)), Some((b, right))) => {
                        a == b && std::sync::Arc::ptr_eq(left, right)
                    }
                    _ => false,
                }
        }) {
            continue;
        }
        let b = &slot.button;
        let widget = b.widget();
        widget.set_name(Some(&c.name))?;
        widget.set_sensitive(
            !matches!(c.cmd, Cmd::None) || !c.toolbar && model.borrow().menu.is_none(),
        )?;
        let style = widget.get_style_context()?;
        for (class, on) in [
            ("toolbar", c.tinted()),
            (
                "navigation",
                c.toolbar
                    && c.tip.is_some()
                    && !c.name.starts_with("section-")
                    && !c.name.contains("tab-"),
            ),
            ("popup", c.popup),
            ("menu-border", c.name == "menu-border"),
            ("tabs", y == 0),
            ("chosen", c.active),
            ("cursor", c.cursor),
            (
                "rail",
                matches!(
                    c.cmd,
                    Cmd::Scroll(..)
                        | Cmd::Blank(_)
                        | Cmd::Resize(..)
                        | Cmd::PreviewResize
                        | Cmd::SideResize
                ) || c.name.starts_with("rubber-"),
            ),
            (
                "grip",
                matches!(
                    c.cmd,
                    Cmd::Resize(..) | Cmd::PreviewResize | Cmd::SideResize
                ),
            ),
            ("thumb", matches!(c.cmd, Cmd::Scroll(_, _, 0, _))),
            ("band", c.name.starts_with("rubber-")),
        ] {
            if on {
                style.add_class(class)?
            } else {
                style.remove_class(class)
            }
        }
        let mut label = c.caption();
        widget.set_tooltip_text(
            c.tip
                .as_deref()
                .or_else(|| (label != c.label).then_some(c.label.as_str())),
        )?;
        if let Some((edge, pixels)) = &c.tool {
            let image = crate::Image::new_from_scaled_pixels(
                pixels.clone(),
                crate::geometry::PixelDimensions::new(*edge, *edge)?,
            )?;
            b.set_image(Some(&image))?;
            b.set_always_show_image(true)?;
            b.set_image_position(crate::ButtonImagePosition::Left)?;
            label.clear();
        } else if let Some((edge, pixels)) = &c.preview {
            let image = crate::Image::new_from_scaled_pixels(
                pixels.clone(),
                crate::geometry::PixelDimensions::new(*edge, *edge)?,
            )?;
            b.set_image(Some(&image))?;
            b.set_always_show_image(true)?;
            b.set_image_position(if c.name.starts_with("comparison-") {
                crate::ButtonImagePosition::Left
            } else {
                crate::ButtonImagePosition::Top
            })?;
        } else if let Some((edge, pixels)) = &c.graphic {
            let image = crate::Image::new_from_scaled_pixels(
                pixels.clone(),
                crate::geometry::PixelDimensions::new(*edge, *edge)?,
            )?;
            b.set_image(Some(&image))?;
            b.set_always_show_image(true)?;
            b.set_image_position(if c.icon.is_some() {
                crate::ButtonImagePosition::Top
            } else if model.borrow().settings.rtl {
                crate::ButtonImagePosition::Right
            } else {
                crate::ButtonImagePosition::Left
            })?;
        } else if slot.previous.as_ref().is_some_and(|old| {
            old.tool.is_some()
                || old.icon.is_some()
                || old.inline_icon.is_some()
                || old.preview.is_some()
        }) {
            b.set_image(None)?
        }
        if c.inline_icon.is_some() {
            label.insert(0, ' ');
        }
        b.set_label(label)?;
        b.set_xalign(
            if c.icon.is_none()
                && !c.name.ends_with("-caption")
                && c.name != "preview-pane"
                && !c.toolbar
                && y > 0
            {
                0.0
            } else {
                0.5
            },
        )?;
        if let Some(tip) = &c.tip {
            settings_access::name(&widget, tip)?
        } else {
            settings_access::name(&widget, &c.label)?;
        }
        widget.set_size_request(w.max(1) as i32, h.max(1) as i32)?;
        fixed.move_child(slot.id, x as i32, y as i32)?;
        widget.show_all()?;
        slot.previous = Some(c);
    }
    Ok(())
}
pub(super) fn open(app: &Rc<App>, mut view: View) -> Result<()> {
    let fixed = Fixed::new();
    let window = Window::with_environment(&app.runtime.window_environment())?;
    let background = std::sync::Arc::new(crate::css::CssStylesheet::parse(
        "window, fixed { background-color: #ffffff; }",
        650,
    )?);
    for widget in [window.widget(), fixed.widget()] {
        widget.get_style_context()?.add_provider(background.clone());
    }
    window.widget().set_name(Some("hexface-thunar-browser"))?;
    let mut title = view.window_title();
    window.set_title(Some(&title))?;
    let areas = (0..app.display.get_n_monitors())
        .filter_map(|i| app.display.get_monitor(i))
        .map(|m| {
            let r = m.get_workarea();
            [r.x as i32, r.y as i32, r.width as i32, r.height as i32]
        })
        .collect::<Vec<_>>();
    let (origin, [width, height]) =
        hexface_thunar::integration::fit_window(view.origin, view.initial_size, &areas);
    view.origin = origin;
    window.set_default_size(width as i32, height as i32)?;
    if !view.token.is_empty() {
        app.runtime
            .context()
            .wait_future(window.set_startup_id(Some(&view.token)), NATIVE_TIMEOUT)??;
    }
    view.outputs = (0..app.display.get_n_monitors())
        .filter_map(|i| app.display.get_monitor(i).map(|m| m.snapshot().plug_name))
        .collect();
    // X11 Configure rounds fractional logical extents up. Fixed measures the
    // trailing edge of every child, so a full-width row or the status bar
    // would otherwise turn that rounding into a larger window minimum.
    // Overlay gives the scene the client area without measuring it back.
    let viewport = crate::overlay::Overlay::new();
    viewport.add_overlay(&OwnedWidget::new(fixed.clone()))?;
    window.set_child(Some(&OwnedWidget::new(viewport)))?;
    let theme = app.runtime.window_environment().icon_theme();
    if theme.current_theme().is_some() {
        view.chrome.theme = theme;
    }
    view.layout(width, height);
    // A Fixed child's minimum size can exceed the native client area.
    // Feeding that allocation back into the grid grows it on each refresh.
    let client = Rc::new(Cell::new([width, height]));
    let dims = client.clone();
    let position = Rc::new(Cell::new(origin));
    let moved = position.clone();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::Configure, move |ev| {
            if let crate::gdk_event::GdkEventPayload::Configure(rect) = ev.event.payload()
                && rect.width > 0
                && rect.height > 0
            {
                moved.set(Some([rect.x as i32, rect.y as i32]));
                dims.set([rect.width as u32, rect.height as u32]);
            }
            false
        })?;
    let model = Rc::new(RefCell::new(view));
    let on_delete = Rc::downgrade(&model);
    let app_delete = Rc::downgrade(app);
    window
        .widget()
        .connect_specific_event(WidgetEventKind::Delete, move |_| {
            if let (Some(model), Some(app)) = (on_delete.upgrade(), app_delete.upgrade()) {
                let mut v = model.borrow_mut();
                if v.files.progress_window() {
                    return files::transfers::busy();
                }
                if let Some(child) = v.progress_child(true) {
                    return open(&app, child).is_err();
                }
            }
            false
        })?;
    let mut slots = vec![];
    sync(&fixed, &mut slots, &model)?;
    let weak = Rc::downgrade(&model);
    let w = window.downgrade();
    window
        .widget()
        .connect_specific_event(WidgetEventKind::KeyPress, move |ev| {
            let Some(view) = weak.upgrade() else {
                return false;
            };
            let Some(k) = ev.event.get_keyval() else {
                return false;
            };
            let Some(key) = crate::keyval_name(k) else {
                return false;
            };
            let mods = ev.event.get_state().unwrap_or(0);
            if view.borrow().is_dragging() {
                let mut v = view.borrow_mut();
                v.input.mods = mods
                    | match key.as_ref() {
                        "Control_L" | "Control_R" => 4,
                        "Shift_L" | "Shift_R" => 1,
                        _ => 0,
                    };
                v.dirty = true;
            }
            if mods & 4 != 0 && key.eq_ignore_ascii_case("v") && view.borrow().editor.is_some() {
                if let Some(text) = w
                    .upgrade()
                    .and_then(|w| {
                        w.widget()
                            .get_clipboard(SelectionTarget::new("CLIPBOARD").ok()?)
                            .ok()
                    })
                    .and_then(|cb| cb.wait_for_text().ok().flatten())
                {
                    view.borrow_mut().handle(Cmd::Insert(text), 0);
                }
            } else {
                view.borrow_mut().key(&key, mods);
            }
            true
        })?;
    {
        let kind = WidgetEventKind::KeyRelease;
        let model = Rc::downgrade(&model);
        window.widget().connect_specific_event(kind, move |event| {
            if let Some(view) = model.upgrade()
                && let Some(key) = event.event.get_keyval().and_then(crate::keyval_name)
            {
                let mut v = view.borrow_mut();
                if v.is_dragging() {
                    let mask = match key.as_ref() {
                        "Control_L" | "Control_R" => 4,
                        "Shift_L" | "Shift_R" => 1,
                        _ => 0,
                    };
                    v.input.mods &= !mask;
                    v.dirty = true;
                }
            }
            false
        })?;
    }
    window.widget().show_all()?;
    if let Some([x, y]) = origin
        && let Some(native) = window.native_adapter()
    {
        let _ = app
            .runtime
            .context()
            .wait_future(native.move_window(x as f64, y as f64), NATIVE_TIMEOUT);
    }
    if let Some(err) = window.take_native_error() {
        window.widget().destroy();
        return Err(err.into());
    }
    // Follow later density and panel reservation changes as well as the
    // initial fit. Keep the browser's requested size when room returns.
    crate::desktop_ui::follow(
        &app.session_application.main_loop(),
        &window,
        &app.display,
        &app.runtime.context(),
    )?;
    let cb = window
        .widget()
        .get_clipboard(SelectionTarget::new("CLIPBOARD")?)
        .ok();
    let mut pending: Option<Request> = None;
    let mut alive = Rc::new(Cell::new(false));
    app.dialogs.borrow_mut().push(window.clone());
    let weak = Rc::downgrade(app);
    app.session_application
        .main_loop()
        .timeout_add(40, move || {
            if closed_window(&window) {
                return false;
            }
            let Some(app) = weak.upgrade() else {
                return false;
            };
            let mut view = model.borrow_mut();
            if let Some(child) = view.child() {
                if let Err(e) = open(&app, child) {
                    view.work.pane_mut().message = e.to_string()
                }
            }
            if view.work.tabs.is_empty() {
                drop(view);
                window.widget().destroy();
                return false;
            }
            if !alive.get() && view.files.owned.take().is_some() {
                view.dirty = true
            }
            if pending.is_none() {
                if let Some(cmd) = view.files.clipboard.take() {
                    if let Some(cb) = cb.clone() {
                        let guards = view
                            .files
                            .owned
                            .as_ref()
                            .map(|v| v.1.clone())
                            .unwrap_or_default();
                        pending = Some(request(cb, cmd, guards, alive.clone()));
                    } else {
                        view.work.pane_mut().message = "Clipboard unavailable".into();
                        view.dirty = true
                    }
                }
            }
            if let Some(Poll::Ready(answer)) = pending
                .as_mut()
                .map(|f| f.as_mut().poll(&mut Context::from_waker(Waker::noop())))
            {
                pending = None;
                view.dirty = true;
                let result = answer.and_then(|a| match a {
                    Answer::Claim(o, g, flag) => {
                        alive = flag;
                        view.files.owned = Some((o, g));
                        Ok(())
                    }
                    Answer::Clear => {
                        view.files.owned = None;
                        Ok(())
                    }
                    Answer::Paste(o, d) => view.files.paste(o, d),
                });
                if let Err(e) = result {
                    view.work.pane_mut().message = e.to_string()
                }
            }
            view.origin = position.get();
            view.poll();
            if view.work.tabs.is_empty() {
                drop(view);
                window.widget().destroy();
                return false;
            }
            let size = client.get();
            if let Some(native) = window.widget().get_window() {
                let s = native.get_scale_factor();
                let scale = (s.numerator() * 120 / s.denominator()) as u32;
                if view.scale != scale {
                    view.scale = scale;
                    view.dirty = true
                }
            }
            if view.dirty || view.size != size {
                let next = view.window_title();
                if next != title && window.set_title(Some(&next)).is_ok() {
                    title = next;
                }
                view.layout(size[0], size[1]);
                drop(view);
                if let Err(e) = sync(&fixed, &mut slots, &model) {
                    eprintln!("Thunar layout failed: {e}")
                }
            }
            true
        })?;
    Ok(())
}

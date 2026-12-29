//! Retain native widgets between updates so focus and accessibility names survive refreshes.
use super::*;
use crate::clipboard::ClipboardGet;
use crate::selection_data::{SelectionData, SelectionFormat};
use crate::{Fixed, FixedChildId, selection_data::SelectionTarget, widget::WidgetEventKind};
use hexface_thunar::jobs::Target;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};
/// The formats in which programs ask for text.
const TEXT: [&str; 6] = [
    "UTF8_STRING",
    "COMPOUND_TEXT",
    "TEXT",
    "STRING",
    "text/plain;charset=utf-8",
    "text/plain",
];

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
                let targets = TEXT
                    .into_iter()
                    .map(SelectionTarget::new)
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let get: ClipboardGet = Rc::new(move |c, t, _| {
                    let mut value = SelectionData::new(c.get_selection(), t.clone());
                    value
                        .set_text(&text)
                        .map_err(|e| crate::ToolkitError::message(crate::ErrorDomain::Native, crate::ErrorKind::InvalidText, format!("clipboard: codec: {e}")))?;
                    Ok(value)
                });
                claim(&cb, targets, get).await?;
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
        let get: ClipboardGet = Rc::new(move |c, t, _| {
            let mut value = SelectionData::new(c.get_selection(), t.clone());
            if let Some(bytes) = data.get(t.name()) {
                value.set(t.clone(), SelectionFormat::Bits8, bytes)
            }
            Ok(value)
        });
        let active = claim(&cb, targets, get).await?;
        Ok(Answer::Claim(offer, items, active))
    })
}
/// Gives something to the clipboard. The flag is true until another program copies.
async fn claim(
    cb: &crate::clipboard::Clipboard,
    targets: Vec<SelectionTarget>,
    get: ClipboardGet,
) -> io::Result<Rc<Cell<bool>>> {
    let active = Rc::new(Cell::new(true));
    let flag = active.clone();
    let lost = Rc::new(move |_: &_| flag.set(false));
    let given = cb.set_with_data(targets, get, Some(lost)).await;
    if !given.map_err(|e| io::Error::other(e.to_string()))? {
        return Err(io::Error::other("Clipboard could not be claimed"));
    }
    host::copied(cb.clone(), active.clone());
    Ok(active)
}
// A view can contain hundreds of addressable cells but only one native
// TreeView. Keep logical input targets separate from the widget inventory.
thread_local! {
    static BROWSERS:RefCell<std::collections::BTreeMap<u64,std::rc::Weak<RefCell<View>>>>=RefCell::new(Default::default());
}
pub(crate) fn browser_targets(window: &Window) -> Option<serde_json::Value> {
    let id = window.widget().get_window()?.native_window().id() as u64;
    let model = BROWSERS.with(|map| map.borrow().get(&id)?.upgrade())?;
    let v = model.try_borrow().ok()?;
    let targets = v
        .controls
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name, "bounds": c.bounds, "label": c.label,
                "tooltip": c.tip, "sensitive": c.cmd != Cmd::None,
            })
        })
        .collect();
    Some(serde_json::Value::Array(targets))
}

struct Slot {
    id: FixedChildId,
    entry: Option<crate::Entry>,
    /// A transfer bar, which takes a new fill in place so its moving reflection keeps going.
    bar: Option<crate::ProgressBar>,
    previous: Vec<Control>,
    part: native::Part,
}

fn target_at(view: &View, point: [f64; 2]) -> Option<usize> {
    view.controls.iter().rposition(|c| {
        let [x, y, w, h] = c.bounds.map(f64::from);
        point[0] >= x && point[0] < x + w && point[1] >= y && point[1] < y + h
    })
}

// X11 uses a desktop-wide root scale and a per-output client scale.
// Anchor at the press so motion stays in client units even across child windows.
#[derive(Clone, Copy)]
struct DragOrigin {
    local: [f64; 2],
    root: [f64; 2],
    ratio: f64,
}

impl DragOrigin {
    fn translate(self, x: f64, y: f64) -> [f64; 2] {
        [
            self.local[0] + (x - self.root[0]) * self.ratio,
            self.local[1] + (y - self.root[1]) * self.ratio,
        ]
    }
}

// The window owns the gesture, even if a refresh replaces the row under
// the pointer. Both hosts deliver client-relative logical coordinates.
fn bind(
    window: &Window,
    target: &crate::EventBox,
    model: &Rc<RefCell<View>>,
    menus: &Rc<menu_host::Menus>,
) -> Result<()> {
    use crate::gdk_event::{GdkEventMask as Mask, GdkScrollDirection as Dir};
    use WidgetEventKind::*;
    target.set_above_child(true)?;
    let widget = target.widget();
    widget.set_events(
        widget
            .get_events()
            .union(Mask::BUTTON_PRESS)
            .union(Mask::BUTTON_RELEASE)
            .union(Mask::POINTER_MOTION)
            .union(Mask::BUTTON_MOTION)
            .union(Mask::BUTTON1_MOTION)
            .union(Mask::SCROLL)
            .union(Mask::SMOOTH_SCROLL),
    )?;
    let press = Rc::new(RefCell::new(None));
    let origin = Rc::new(Cell::new(None::<DragOrigin>));
    for kind in [ButtonPress, ButtonRelease, Motion, Leave, Scroll] {
        let weak = Rc::downgrade(model);
        let press = press.clone();
        let origin = origin.clone();
        let window = window.downgrade();
        let menus = Rc::downgrade(menus);
        widget.connect_specific_event(kind, move |ev| {
            let Some(model) = weak.upgrade() else {
                return false;
            };
            let Ok(mut v) = model.try_borrow_mut() else {
                return false;
            };
            if kind == Leave {
                v.leave_item();
                return false;
            }
            let mods = ev.event.get_state().unwrap_or(0);
            let Some(pt) = ev.event.get_coords() else {
                return false;
            };
            let mut point = [pt.x, pt.y];
            if kind != ButtonPress
                && let Some((anchor, root)) = origin.get().zip(ev.event.get_root_coords())
            {
                point = anchor.translate(root.x, root.y);
            }
            let hit = target_at(&v, point);
            match kind {
                Scroll => {
                    let d = ev.event.get_scroll_direction();
                    let forward = match d {
                        Some(Dir::Up | Dir::Left) => Some(false),
                        Some(Dir::Down | Dir::Right) => Some(true),
                        _ => ev
                            .event
                            .get_scroll_deltas()
                            .and_then(|d| (d.y != 0.).then_some(d.y > 0.)),
                    };
                    if let Some(forward) = forward {
                        v.scroll(
                            point,
                            forward,
                            mods & 1 != 0 || matches!(d, Some(Dir::Left | Dir::Right)),
                        );
                    }
                }
                ButtonPress => {
                    let Some(i) = hit else { return false };
                    if ev.event.get_button() == Some(2) {
                        v.middle_click(i, mods)
                    } else if ev.event.get_button() == Some(3) {
                        v.context_point(i, point.map(|p| p as u32));
                    } else if ev.event.get_button() == Some(1) {
                        let c = &v.controls[i];
                        press.replace(Some((c.name.clone(), c.cmd.clone())));
                        origin.set(ev.event.get_root_coords().and_then(|r| {
                            let native = window.upgrade()?.widget().get_window()?;
                            Some(DragOrigin {
                                local: point,
                                root: [r.x, r.y],
                                ratio: native.get_scale_factor().physical_to_logical(1)
                                    / native.get_root_scale_factor().physical_to_logical(1),
                            })
                        }));
                        v.begin_drag(i, point, mods);
                    }
                }
                Motion => {
                    v.input.mods = mods;
                    v.motion(point);
                }
                ButtonRelease if ev.event.get_button() == Some(1) => {
                    origin.set(None);
                    let old = press.take();
                    if !v.release_drag(mods)
                        && let Some((name, cmd)) = old
                        && hit
                            .is_some_and(|i| v.controls[i].name == name && v.controls[i].cmd == cmd)
                    {
                        v.handle(cmd, mods);
                    }
                }
                _ => return false,
            }
            drop(v);
            if let Some(menus) = menus.upgrade() {
                menus.present();
            }
            true
        })?;
    }
    Ok(())
}
fn sync(
    fixed: &Fixed,
    input: &crate::EventBox,
    slots: &mut Vec<Slot>,
    model: &Rc<RefCell<View>>,
    menus: &menu_host::Menus,
) -> Result<()> {
    let view = model.borrow();
    menus.update(&view)?;
    let mut parts = native::parts(&view);
    parts.retain(|part| part.kind != native::Kind::Menu);
    let mut changed = false;
    while slots.len() > parts.len() {
        if let Some(slot) = slots.pop() {
            fixed.remove(slot.id)?.widget_state().destroy();
        }
    }
    for (index, part) in parts.into_iter().enumerate() {
        let [x, y, _, _] = part.bounds;
        let cells = part.cells(&view);
        // Keep the native entry and its scroll position across keystrokes.
        if part.kind == native::Kind::Editor
            && let Some(slot) = slots.get_mut(index)
            && slot.part.bounds == part.bounds
            && let Some(entry) = &slot.entry
        {
            if view.editor.is_some() && !entry.widget().is_focus() {
                entry.grab_focus_without_selecting()?;
            } else if view.editor.is_none() && entry.widget().is_focus() {
                input.widget().grab_focus()?;
            }
            native::update_entry(entry, &view, &cells[0])?;
            slot.previous = cells.to_vec();
            slot.part = part;
            continue;
        }
        if part.kind == native::Kind::Progress
            && cells[0].name.starts_with("transfer-bar")
            && let Some(slot) = slots.get_mut(index)
            && slot.part.bounds == part.bounds
            && slot.previous.first().is_some_and(|old| old.name == cells[0].name)
            && let Some(bar) = &slot.bar
        {
            bar.set_fraction(cells[0].label.parse().unwrap_or(0.));
            slot.previous = cells.to_vec();
            slot.part = part;
            continue;
        }
        if let Some(slot) = slots.get(index)
            && slot.part.start == part.start
            && slot.part.kind == part.kind
            && !(changed && cells[0].popup)
            && part.kind != native::Kind::Editor
            && slot.previous.len() == cells.len()
            && slot.previous.iter().zip(cells).all(|(old, c)| {
                old.bounds == c.bounds
                    && old.name == c.name
                    && old.label == c.label
                    && old.active == c.active
                    && old.cursor == c.cursor
                    && old.tip == c.tip
                    && old.cmd == c.cmd
                    && old.popup == c.popup
                    && old.checked == c.checked
                    && old.kind == c.kind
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
                    && old.artwork == c.artwork
                    && old.numeric == c.numeric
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
            })
        {
            continue;
        }
        let weak = Rc::downgrade(model);
        let actions: Vec<_> = cells.iter().map(|c| c.cmd.clone()).collect();
        let start = part.start;
        let object = native::build(
            &part,
            &view,
            Some(Rc::new(move |offset| {
                if let Some(model) = weak.upgrade()
                    && let Ok(mut v) = model.try_borrow_mut()
                    && let Some(action) = actions.get(offset)
                    && v.controls
                        .get(start + offset)
                        .is_some_and(|c| c.cmd == *action)
                {
                    v.handle(action.clone(), 0);
                }
            })),
        )?;
        let id = fixed.put(&object, x as i32, y as i32)?;
        let replacement = Slot {
            entry: object.downcast_ref::<crate::Entry>().cloned(),
            bar: object.downcast_ref::<crate::ProgressBar>().cloned(),
            id,
            previous: cells.to_vec(),
            part,
        };
        if let Some(slot) = slots.get_mut(index) {
            let old = std::mem::replace(slot, replacement);
            fixed.remove(old.id)?.widget_state().destroy();
        } else {
            slots.push(replacement);
        }
        changed = true;
    }
    // New TreeView, ListBox and Entry child windows can cover the input layer.
    if changed && input.widget().get_realized() {
        input.set_above_child(false)?;
        input.set_above_child(true)?;
    }
    Ok(())
}
pub(super) fn open(app: &Rc<App>, mut view: View) -> Result<()> {
    let fixed = Fixed::new();
    let window = Window::with_environment(&app.runtime.window_environment())?;
    window.set_wmclass(Some("hexface-thunar"), Some("org.hexface.Thunar"))?;
    let background = std::sync::Arc::new(crate::css::CssStylesheet::parse(
        "window, fixed { background-color: #ffffff; } \
         window.transfers { background-color: #ece4f6; \
         background-image: linear-gradient(to bottom, #f6ecf9, #eee4f6 48%, #dad2f2); } \
         fixed.transfers { background-color: transparent; }",
        650,
    )?);
    for widget in [window.widget(), fixed.widget()] {
        widget.get_style_context()?.add_provider(background.clone());
    }
    // The transfers window shows its page on a Verano surface.
    if view.files.progress_window() {
        for widget in [window.widget(), fixed.widget()] {
            widget.get_style_context()?.add_class("transfers")?;
        }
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
    window.set_default_size(width as i32, height as i32);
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
    let input = crate::EventBox::new();
    input.set_visible_window(false)?;
    input.widget().set_can_focus(true)?;
    input.add(&OwnedWidget::new(viewport))?;
    // The menu bar has a window of its own above the one that takes the scene's input. Overlay
    // raises its windows again at each layout only when it has several, so each has one.
    let scene = crate::overlay::Overlay::new();
    scene.add_overlay(&OwnedWidget::new(input.clone()))?;
    let layers = crate::overlay::Overlay::new();
    layers.add(&OwnedWidget::new(scene))?;
    window.set_child(Some(&OwnedWidget::new(layers.clone())))?;
    let theme = app.runtime.window_environment().icon_theme();
    if theme.current_theme().is_some() {
        view.chrome.icon_settings = None;
        view.chrome.theme = theme;
    }
    // Let an EWMH window manager or Wayland compositor supply the frame once.
    // An unmanaged X display (e.g. a standalone X server) gets client-side buttons.
    view.own_controls = if app.display.is_wayland() {
        false
    } else {
        let root = app.display.get_default_screen().get_root_window();
        !matches!(
            app.runtime.context().wait_future(
                app.display
                    .window_manager_supports(root, b"_NET_CLIENT_LIST"),
                NATIVE_TIMEOUT
            ),
            Ok(Ok(true))
        )
    };
    let mut normal = None;
    let mut rolled_up = None;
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
    let menus = menu_host::Menus::new(&app.menus, &model, &window, &input)?;
    let bar = menus.bar.widget();
    for axis in [
        crate::WidgetLayoutAxis::Horizontal,
        crate::WidgetLayoutAxis::Vertical,
    ] {
        bar.set_alignment(axis, crate::WidgetAlignment::Start);
    }
    layers.add_overlay(&OwnedWidget::new(menus.bar.clone()))?;
    // The toolkit's own F10 moves the focus to the title bar. The key handler below opens a menu.
    app.display
        .get_settings()?
        .set_string_property("gtk-menu-bar-accel", Some(""), None)?;
    bind(&window, &input, &model, &menus)?;
    let mut slots = vec![];
    sync(&fixed, &input, &mut slots, &model, &menus)?;
    let weak = Rc::downgrade(&model);
    let paste = Rc::new(Cell::new(false));
    let requested = paste.clone();
    let key_menus = Rc::downgrade(&menus);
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
                requested.set(true);
            } else {
                requested.set(false);
                view.borrow_mut().key(&key, mods);
                if let Some(menus) = key_menus.upgrade() {
                    menus.present();
                }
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
    let mut reading = None;
    let mut alive = Rc::new(Cell::new(false));
    if let Some(native) = window.widget().get_window() {
        BROWSERS.with(|map| {
            let mut map = map.borrow_mut();
            map.retain(|_, weak| weak.strong_count() > 0);
            map.insert(native.native_window().id() as u64, Rc::downgrade(&model));
        });
    }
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
            if let Some([width, height]) = view.resize.take() {
                drop(view);
                if let Some(native) = window.native_adapter() {
                    // On Wayland the window also holds its own title bar.
                    let bar = window.titlebar().map_or(0, |bar| {
                        bar.widget_state().allocation().height.max(0) as u32
                    });
                    let _ = app.runtime.context().wait_future(
                        native.resize(width as f64, (height + bar) as f64),
                        NATIVE_TIMEOUT,
                    );
                }
                view = model.borrow_mut();
            }
            if std::mem::take(&mut view.iconify) {
                drop(view);
                if let Some(native) = window.native_adapter() {
                    let _ = app
                        .runtime
                        .context()
                        .wait_future(native.iconify(), NATIVE_TIMEOUT);
                }
                view = model.borrow_mut();
            }
            if let Some(action) = view.window_action.take() {
                use crate::WindowControlRequest::*;
                drop(view);
                if action == Close {
                    if let Some(runtime) = app.runtime.event_runtime() {
                        let _ = window.close(&runtime);
                    }
                } else if let Some(native) = window.native_adapter() {
                    let current = client.get();
                    let origin = position.get().unwrap_or([0, 0]);
                    let areas = (0..app.display.get_n_monitors())
                        .filter_map(|i| app.display.get_monitor(i))
                        .map(|m| {
                            let r = m.get_workarea();
                            [r.x as i32, r.y as i32, r.width as i32, r.height as i32]
                        })
                        .collect::<Vec<_>>();
                    let area = areas
                        .iter()
                        .find(|a| {
                            origin[0] >= a[0]
                                && origin[1] >= a[1]
                                && origin[0] < a[0] + a[2]
                                && origin[1] < a[1] + a[3]
                        })
                        .or_else(|| areas.first());
                    // With no task switcher, minimize to a reversible title strip.
                    let (pos, size) = match action {
                        Minimize => (
                            Some(origin),
                            rolled_up.take().unwrap_or_else(|| {
                                rolled_up = Some(current);
                                [current[0], 30]
                            }),
                        ),
                        Maximize if area.is_some() => {
                            normal = Some((origin, rolled_up.take().unwrap_or(current)));
                            let [x, y, w, h] = *area.unwrap();
                            (Some([x, y]), [w.max(1) as u32, h.max(1) as u32])
                        }
                        _ => {
                            rolled_up = None;
                            let (pos, size) = normal.take().unwrap_or((origin, current));
                            hexface_thunar::integration::fit_window(Some(pos), size, &areas)
                        }
                    };
                    let _ = app.runtime.context().wait_future(
                        native.resize(size[0] as f64, size[1] as f64),
                        NATIVE_TIMEOUT,
                    );
                    if let Some([x, y]) = pos {
                        let _ = app
                            .runtime
                            .context()
                            .wait_future(native.move_window(x as f64, y as f64), NATIVE_TIMEOUT);
                    }
                    let mut view = model.borrow_mut();
                    view.maximized = normal.is_some();
                    view.dirty = true;
                }
                return true;
            }
            if let Some((text, action)) = view.question() {
                let asked = removal::ask(
                    &app,
                    Some(&window),
                    &view.settings.lang,
                    (&text, removal::Purpose::Ask(action)),
                    {
                        let model = model.clone();
                        move |yes| model.borrow_mut().answer(yes)
                    },
                );
                if let Err(e) = asked {
                    view.answer(false);
                    view.work.pane_mut().message = e.to_string()
                }
            }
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
            host::follow_clipboard();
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
            // Read asynchronously, after any copy/cut has claimed the selection.
            // A nested wait here would block us from serving our own X11 clipboard.
            if !paste.get() || view.editor.is_none() {
                reading = None;
                paste.set(false);
            } else if pending.is_none() && view.files.clipboard.is_none() {
                if let (Some(cb), Some(ed)) = (&cb, &view.editor) {
                    let state = (ed.kind, ed.text.clone(), ed.caret, ed.anchor);
                    let (initial, request) =
                        reading.get_or_insert_with(|| (state.clone(), Box::pin(cb.request_text())));
                    if state != *initial {
                        reading = None;
                        paste.set(false);
                    } else if let Poll::Ready(answer) = request
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                    {
                        reading = None;
                        paste.set(false);
                        if let Ok(Some(text)) = answer {
                            view.handle(Cmd::Insert(text), 0);
                        }
                    }
                }
            }
            view.origin = position.get();
            view.poll();
            if view.work.tabs.is_empty() {
                drop(view);
                window.widget().destroy();
                return false;
            }
            // On Wayland the window also holds its own title bar.
            let bar = window.titlebar().map_or(0, |bar| {
                bar.widget_state().allocation().height.max(0) as u32
            });
            let [width, height] = client.get();
            let size = [width, height.saturating_sub(bar)];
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
                if let Err(e) = sync(&fixed, &input, &mut slots, &model, &menus) {
                    eprintln!("Thunar layout failed: {e}")
                }
            } else {
                drop(view);
            }
            menus.present();
            true
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::DragOrigin;

    #[test]
    fn tab_drag_uses_the_client_scale_even_on_an_offset_output() {
        let mut anchor = DragOrigin {
            local: [840., 92.],
            root: [-640., 180.],
            ratio: 1.0 / 1.5,
        };
        assert_eq!(anchor.translate(-1240., 195.), [440., 102.]);
        anchor.ratio = 1.25 / 1.25;
        assert_eq!(anchor.translate(-1040., 190.), [440., 102.]);
    }
}

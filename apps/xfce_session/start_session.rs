//! One session sheet for Start, desktop menus and standalone requests.
//! Capability discovery and execution stay on the session service worker.
use super::*;
use crate::session_actions::{ActionPolicy, SessionAction, SessionActions, find_lock_helper};

fn icon(bytes: &[u8], size: u32, scale: crate::ScaleFactor) -> Result<Image> {
    let px = scale.snap_edge(size.into())? as u32;
    let image = crate::svg::SvgDocument::parse(bytes)?.render(px, px, None)?;
    Ok(Image::new_from_scaled_pixels(
        Arc::new(image),
        PixelDimensions::new(size, size)?,
    )?)
}

macro_rules! asset {
    ($name:literal) => {
        include_bytes!(concat!("../hexface/assets/session/", $name, ".svg"))
    };
}

fn artwork(action: SessionAction) -> &'static [u8] {
    match action {
        SessionAction::Lock => asset!("lock"),
        SessionAction::SwitchUser => asset!("switch"),
        SessionAction::Suspend => asset!("suspend"),
        SessionAction::Hibernate => asset!("hibernate"),
        SessionAction::HybridSleep => asset!("hybrid"),
        SessionAction::Logout => asset!("logout"),
        SessionAction::Restart => asset!("restart"),
        SessionAction::Shutdown => asset!("shutdown"),
    }
}

fn highlight(buttons: &[WidgetState], active: Option<usize>) {
    for (i, button) in buttons.iter().enumerate() {
        if let Ok(style) = button.get_style_context() {
            if style.has_class("lit") == (active == Some(i)) {
                continue;
            }
            if active == Some(i) {
                let _ = style.add_class("lit");
            } else {
                style.remove_class("lit");
            }
        }
    }
}

impl App {
    pub(in super::super::super) fn session_sheet(
        self: &Rc<Self>,
        placement: Option<&PanelPlacement>,
    ) -> Result<()> {
        if self
            .dialogs
            .borrow()
            .iter()
            .any(|w| !closed_window(w) && w.widget().get_name().as_ref() == "hexface-session-sheet")
        {
            return Ok(());
        }
        let target = match placement {
            Some(p) => p.clone(),
            None => self
                .session_output(None)
                .ok_or("No display for session actions")?,
        };
        open(self, &target, placement.is_some())
    }

    fn session_output(&self, preferred: Option<&str>) -> Option<PanelPlacement> {
        // Standalone requests have no panel surface in this process.
        let monitor = preferred
            .and_then(|output| {
                (0..self.display.get_n_monitors())
                    .filter_map(|i| self.display.get_monitor(i))
                    .find(|m| m.snapshot().plug_name == output)
            })
            .or_else(|| self.display.get_primary_monitor())
            .or_else(|| self.display.get_monitor(0))?
            .snapshot();
        Some(PanelPlacement {
            bounds: monitor.native_bounds,
            region: monitor.native_bounds,
            output: monitor.plug_name,
            scale: monitor.scale,
        })
    }
}

fn open(app: &Rc<App>, p: &PanelPlacement, anchored: bool) -> Result<()> {
    let prefs = Preferences::load(app);
    let path = ActionPolicy::path_for(&app.config);
    let policy = ActionPolicy::load(&path)?;
    let paths =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>();
    let service = Rc::new(SessionActions::connect(None, find_lock_helper(&paths))?);
    // Size independently of the Start menu, including on compact outputs.
    let b = p.region;
    let w = (p.scale.unscale_edge(i64::from(b.width()))? as i32 - 2 * GAP).min(660);
    let h = (p.scale.unscale_edge(i64::from(b.height()))? as i32 - 2 * GAP).min(338);
    if w < 1 || h < 1 {
        return Err("Session sheet needs a visible display".into());
    }
    let (pw, ph) = (p.scale.snap_edge(w.into())?, p.scale.snap_edge(h.into())?);
    let bounds = PixelRect::new(
        b.x() + (i64::from(b.width()) - pw) / 2,
        b.y() + (i64::from(b.height()) - ph) / 2,
        pw as u32,
        ph as u32,
    )?;
    let window = Window::with_environment(&app.runtime.window_environment())?;
    window.set_title(Some("Session — Hexface"))?;
    window.widget().set_name(Some("hexface-session-sheet"))?;
    window.request_decorated(false)?;
    glass::cut_corners(&window, app)?;
    window.set_default_size(w, h)?;
    let root = Fixed::new();
    let style = root.widget().get_style_context()?;
    style.add_class("session-sheet")?;
    style.add_class(["berry", "violet", "frost"][prefs.accent])?;
    window.set_child(Some(&OwnedWidget::new(root.clone())))?;
    let bg = glass::surface(
        bounds,
        (w, h),
        p,
        prefs.opacity as f32 / 100.,
        prefs.blur,
        None,
        app.display.is_wayland(),
    )?;
    window.widget().set_app_paintable(true)?;
    glass::underlay(&window.widget(), Rc::new(RefCell::new(bg)))?;
    let put = |child: OwnedWidget, x, y, width, height| -> Result<()> {
        child.widget_state().set_size_request(width, height)?;
        root.put(&child, x, y)?;
        Ok(())
    };
    let pad = if w >= 620 { 26 } else { 12 };
    let close = Button::new("×");
    close
        .widget()
        .get_style_context()?
        .add_class("session-close")?;
    settings_access::name(&close.widget(), "Close Session")?;
    let weak = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(w) = weak.upgrade() {
            w.widget().destroy()
        }
    })?;
    put(OwnedWidget::new(close.clone()), w - pad - 36, 10, 36, 36)?;
    let status = Label::new("");
    status.widget().set_name(Some("session-action-status"))?;
    status.set_xalign(0.)?;
    status.set_max_width_chars(55)?;
    put(
        OwnedWidget::new(status.clone()),
        pad,
        10,
        w - 2 * pad - 48,
        36,
    )?;
    // Keep the policy check in the selected tile, without a separate prompt row.
    let pending = Rc::new(RefCell::new(None::<(SessionAction, String, Instant)>));
    let mut controls = Vec::new();
    let gap = 10;
    let tw = (w - 2 * pad - 3 * gap) / 4;
    let th = (h - 56 - 24 - gap) / 2;
    let mut stops = Vec::new();
    for (i, action) in SessionAction::ALL.into_iter().enumerate() {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_name(Some(&format!("session-action-{}", action.method())))?;
        settings_access::name(&widget, action.caption())?;
        widget.get_style_context()?.add_class("session-tile")?;
        // The button owns hover events. Disable its content and focus until
        // the service allows activation, then recheck on every click.
        widget.set_can_focus(false)?;
        let body = WidgetBox::new(BoxOrientation::Vertical, 10);
        let size = if w <= 580 { 33 } else { 48 };
        let image = icon(artwork(action), size, p.scale)?;
        let caption = Label::new(action.caption());
        caption.widget().set_sensitive(false)?;
        caption.set_line_wrap(true)?;
        caption.set_max_width_chars(16)?;
        add(&body, OwnedWidget::new(image), true)?;
        add(&body, OwnedWidget::new(caption.clone()), false)?;
        body.widget()
            .set_margins(crate::widget_layout::WidgetMargins {
                top: 19,
                bottom: 19,
                ..Default::default()
            })?;
        button.set_child(Some(&OwnedWidget::new(body)))?;
        let (worker, policy, status, pending, title) = (
            service.clone(),
            policy.clone(),
            status.clone(),
            pending.clone(),
            caption.clone(),
        );
        let tile = widget.downgrade();
        let popup = window.downgrade();
        button.connect_clicked(move |_| {
            let state = worker.snapshot();
            if !state.permits(action) {
                return;
            }
            // A locker must be able to grab both input devices. Dismiss the
            // popup before asking the session service to take ownership.
            if action == SessionAction::Lock {
                if let Some(window) = popup.upgrade() {
                    window.widget().destroy();
                    request_lock(policy.clone(), Some(state));
                }
                return;
            }
            let caption = state.caption(action);
            let confirmed = pending.take().is_some_and(|(previous, text, when)| {
                previous == action && text == caption && when.elapsed() < Duration::from_secs(6)
            });
            if policy.confirm && action.confirmation() && !confirmed {
                let question = format!("{caption}?");
                let _ = title.set_text(&question);
                if let Some(tile) = tile.upgrade() {
                    let _ = settings_access::name(&tile, &question);
                }
                pending.replace(Some((action, caption.to_owned(), Instant::now())));
                return;
            }
            let _ = title.set_text(caption);
            if let Some(tile) = tile.upgrade() {
                let _ = settings_access::name(&tile, caption);
            }
            if let Err(e) = worker.run(action, policy.clone(), confirmed) {
                let _ = status.set_text(e.to_string());
            }
        })?;
        put(
            OwnedWidget::new(button.clone()),
            pad + (i as i32 % 4) * (tw + gap),
            56 + (i as i32 / 4) * (th + gap),
            tw,
            th,
        )?;
        stops.push(widget.clone());
        controls.push((action, button, caption));
    }
    stops.push(close.widget().clone());
    // The first focus assigned by the window manager is not keyboard navigation.
    // Light only the target of the latest pointer or keyboard interaction.
    let stops = Rc::new(stops);
    for (i, button) in stops.iter().enumerate() {
        for event in [Event::Enter, Event::Leave] {
            let buttons = Rc::downgrade(&stops);
            button.connect_specific_event(event, move |_| {
                if let Some(buttons) = buttons.upgrade() {
                    // Capability checks govern activation, not the glass animation.
                    let active = (event != Event::Leave).then_some(i);
                    highlight(&buttons, active);
                }
                false
            })?;
        }
    }
    let widget = window.widget();
    widget.set_events(widget.get_events().union(Mask::BUTTON_PRESS))?;
    let weak = window.downgrade();
    widget.connect_specific_event(Event::ButtonPress, move |e| {
        if let Some(pt) = e.event.get_coords()
            && (pt.x < 0. || pt.y < 0. || pt.x >= w as f64 || pt.y >= h as f64)
        {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
            return true;
        }
        false
    })?;
    let weak = window.downgrade();
    widget.connect_specific_event(Event::KeyPress, move |e| {
        let key = e.event.get_keyval().unwrap_or_default();
        if key == 0xff1b {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
            return true;
        }
        let step = match key {
            0xfe20 | 0xff51 => -1,
            0xff09 if e.event.get_state().unwrap_or(0) & 1 != 0 => -1,
            0xff09 | 0xff53 => 1,
            0xff52 => -4,
            0xff54 => 4,
            _ => return false,
        };
        let vertical = matches!(step, -4 | 4);
        let n = if vertical {
            SessionAction::ALL.len()
        } else {
            stops.len()
        } as i32;
        let mut i = stops
            .iter()
            .position(|s| s.is_focus())
            .map_or(-1, |i| i as i32);
        for _ in 0..n {
            i = (i + step).rem_euclid(n);
            let s = &stops[i as usize];
            if s.can_focus() && s.get_mapped() {
                let _ = s.grab_focus();
                highlight(&stops, Some(i as usize));
                break;
            }
        }
        true
    })?;
    root.widget().show_all()?;
    if let Err(e) = show_popup(&window, app, p, bounds) {
        release_popup_grabs(app);
        widget.destroy();
        return Err(e);
    }
    let weak = window.downgrade();
    let host = Rc::downgrade(app);
    let target = p.clone();
    app.session_application
        .main_loop()
        .timeout_add(UPDATE_MS, move || {
            let (Some(window), Some(app)) = (weak.upgrade(), host.upgrade()) else {
                return false;
            };
            if closed_window(&window) {
                return false;
            }
            let state = service.snapshot();
            // Popup backing pixels are pinned to the output. Recreate after
            // a density change, releasing both grabs and any pending choice.
            let current = if anchored {
                let Ok(surfaces) = app.surfaces.try_borrow() else {
                    return true;
                };
                surfaces
                    .values()
                    .filter_map(|s| s.placement.as_ref())
                    .find(|p| p.output == target.output)
                    .cloned()
            } else {
                app.session_output(Some(&target.output))
            };
            if !state.busy
                && let Some(next) = current
                && (next.scale != target.scale || next.region != target.region)
            {
                window.widget().destroy();
                app.report(open(&app, &next, anchored));
                return false;
            }
            if pending.borrow().as_ref().is_some_and(|(a, text, when)| {
                !state.permits(*a)
                    || state.caption(*a) != text
                    || when.elapsed() >= Duration::from_secs(6)
            }) {
                pending.take();
            }
            for (action, button, label) in &controls {
                let allowed = state.permits(*action);
                if allowed != button.widget().can_focus() {
                    let _ = button.widget().set_can_focus(allowed);
                    let _ = label.widget().set_sensitive(allowed);
                }
                if !pending
                    .borrow()
                    .as_ref()
                    .is_some_and(|(a, _, _)| action == a)
                    && label.text() != state.caption(*action)
                {
                    let _ = label.set_text(state.caption(*action));
                    let _ = settings_access::name(&button.widget(), state.caption(*action));
                }
            }
            let message = state.result.as_deref().unwrap_or(if state.busy {
                "Requesting action…"
            } else {
                ""
            });
            if status.text() != message {
                let _ = status.set_text(message);
            }
            true
        })?;
    app.dialogs.borrow_mut().retain(|w| !closed_window(w));
    app.dialogs.borrow_mut().push(window);
    Ok(())
}

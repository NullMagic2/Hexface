//! Category gestures and keyboard navigation for the native Start popup.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct Wheel {
    category: bool,
    source: Option<u16>,
    horizontal: bool,
    time: u32,
    emitted: i32,
    remainder: f64,
}

impl Wheel {
    fn discrete(
        mut self,
        source: Option<u16>,
        time: u32,
        direction: Scroll,
        emulated: bool,
    ) -> (Self, i32) {
        let horizontal = matches!(direction, Scroll::Left | Scroll::Right);
        let step = if matches!(direction, Scroll::Left | Scroll::Up) {
            -1
        } else {
            1
        };
        // Under the popup grab, XI2 can deliver both a smooth report and
        // matching emulated buttons. Only discard steps already applied.
        // The first report after entry can have zero delta, so its button counts.
        if emulated
            && self.time == time
            && self.source == source
            && self.horizontal == horizontal
            && self.emitted.signum() == step
        {
            self.emitted -= step;
            return (self, 0);
        }
        (Self::default(), step)
    }

    fn accumulate(
        self,
        category: bool,
        source: Option<u16>,
        time: u32,
        x: f64,
        y: f64,
    ) -> (Self, i32) {
        let horizontal = x.abs() > y.abs();
        let delta = if horizontal { x } else { y };
        if !delta.is_finite() || delta == 0. {
            return (Self::default(), 0);
        }
        let mut total = delta;
        if category == self.category
            && source == self.source
            && horizontal == self.horizontal
            && time.wrapping_sub(self.time) < 250
            && delta.signum() == self.remainder.signum()
        {
            total += self.remainder;
        }
        // Fractional wheel reports can sum to just below a complete detent.
        if (total - total.round()).abs() < 1e-6 {
            total = total.round();
        }
        let next = Self {
            category,
            source,
            horizontal,
            emitted: total as i32,
            time,
            remainder: total.fract(),
        };
        (next, next.emitted.clamp(-5, 5))
    }
}

// Critically damped motion in tab units. Retarget from the displayed position
// and velocity, dropping momentum on reversal and never crossing the target.
pub(super) fn follow(position: f32, target: f32, velocity: f32, dt: f32) -> (f32, f32) {
    const RATE: f32 = 52.;
    // Follow at most one tab ahead. A burst can retarget across the whole
    // strip, but should never multiply the acceleration of a single notch.
    // Cap the catch-up after an expensive presentation, too.
    let dt = dt.min(1. / 60.);
    let distance = (target - position).clamp(-1., 1.);
    let speed = (velocity * distance.signum()).clamp(0., RATE * distance.abs());
    let decay = (-RATE * dt).exp();
    let change = (RATE * distance.abs() - speed) * dt;
    let remaining = (distance.abs() + change) * decay;
    if remaining < 0.002 {
        return (target, 0.);
    }
    (
        position + distance.signum() * (distance.abs() - remaining),
        distance.signum() * (speed + RATE * change) * decay,
    )
}

impl View {
    pub(super) fn connect(self: &Rc<Self>) -> Result<()> {
        for (i, tab) in self.tabs.iter().enumerate() {
            on_click(tab, self, move |v| v.select(i, true))?;
            for kind in [Event::Enter, Event::Motion, Event::Leave] {
                let weak = Rc::downgrade(self);
                tab.widget().connect_specific_event(kind, move |e| {
                    if let Some(v) = weak.upgrade() {
                        if kind != Event::Leave {
                            v.hover.set(Some(i));
                            if let Some(point) = e.event.get_root_coords() {
                                let l = v.layout.get();
                                let local = (point.x - l.bounds.x() as f64) * f64::from(l.w)
                                    / f64::from(l.bounds.width());
                                let (start, _, _, _) = Slot::Tab(i as i32).rect(l);
                                let x = (local - f64::from(start)) / f64::from(l.cell);
                                v.pointer_x.set(x.clamp(0., 1.) as f32);
                            }
                        } else if v.hover.get() == Some(i) {
                            v.hover.set(None)
                        }
                        if i == v.target_tab() {
                            let _ = v.animate();
                        }
                    }
                    false
                })?;
            }
        }
        let weak = Rc::downgrade(self);
        self.window.connect_set_focus(true, move |event| {
            let Some(v) = weak.upgrade() else { return };
            let target = event
                .target
                .as_ref()
                .map(|w| crate::widget::WidgetParentCapture::capture(&w.widget_state()));
            for child in v.root.children() {
                let w = child.widget_state();
                if !w.can_focus() {
                    continue;
                }
                if let Ok(style) = w.get_style_context() {
                    if target.as_ref().is_some_and(|t| t.check(&w).is_ok()) {
                        let _ = style.add_class("start-focused");
                    } else {
                        style.remove_class("start-focused");
                    }
                }
            }
        });
        for (i, t) in self.tiles.iter().enumerate() {
            for kind in [Event::Enter, Event::Leave] {
                t.button.widget().connect_specific_event(kind, move |e| {
                    if let Ok(style) = e.widget.get_style_context() {
                        if kind == Event::Enter {
                            let _ = style.add_class("start-hover");
                        } else {
                            style.remove_class("start-hover");
                        }
                    }
                    false
                })?;
            }
            on_click(&t.button, self, move |v| v.open_tile(i))?;
            let weak = Rc::downgrade(self);
            t.button
                .widget()
                .connect_specific_event(Event::ButtonPress, move |e| {
                    let Some(v) = weak.upgrade() else {
                        return false;
                    };
                    // Keep the visible tile under the pointer through release.
                    v.wheel_target.set(None);
                    if e.event.get_button() == Some(3)
                        && let Some(app) = v.app.upgrade()
                    {
                        app.report(v.toggle_pin(i));
                        return true;
                    }
                    false
                })?;
        }
        let weak = Rc::downgrade(self);
        self.query.editable().connect_text_changed(move |_| {
            if let Some(v) = weak.upgrade()
                && let Some(app) = v.app.upgrade()
            {
                if !v.query.editable().text().is_empty() {
                    v.wheel_target.set(None);
                }
                app.report(v.filter().and_then(|_| v.paint_tabs()));
            }
        });
        let weak = Rc::downgrade(self);
        self.query.connect_activate(move |_| {
            if let Some(v) = weak.upgrade()
                && let Some(app) = v.app.upgrade()
            {
                app.report(v.open_tile(0));
            }
        });
        let window = self.window.widget();
        window.set_events(window.get_events().union(Mask::BUTTON_PRESS))?;
        let weak = Rc::downgrade(self);
        window.connect_specific_event(Event::ButtonPress, move |e| {
            if let Some(v) = weak.upgrade() {
                v.moved.set(false);
                v.wheel.set(Wheel::default());
            }
            if let Some(v) = weak.upgrade()
                && let Some(pt) = e.event.get_coords()
                && (pt.x < 0.
                    || pt.y < 0.
                    || pt.x >= v.layout.get().w as f64
                    || pt.y >= v.layout.get().h as f64)
            {
                let _ = v.window.widget().hide();
                return true;
            }
            false
        })?;

        let weak = Rc::downgrade(self);
        window.connect_specific_event(Event::KeyPress, move |e| {
            let Some(v) = weak.upgrade() else {
                return false;
            };
            v.moved.set(false);
            v.wheel.set(Wheel::default());
            // Navigation or activation immediately after a burst must use
            // the final category even if the pill is still travelling.
            if let Err(error) = v.commit_wheel() {
                eprintln!("Start keyboard: {error}");
                return true;
            }
            let key = e.event.get_keyval().unwrap_or_default();
            if matches!(key, 0xff09 | 0xfe20) && !v.editing() {
                let reverse = key == 0xfe20 || e.event.get_state().unwrap_or(0) & 1 != 0;
                v.traverse(reverse);
                return true;
            }
            match v.key(key) {
                Ok(handled) => handled,
                Err(e) => {
                    eprintln!("Start keyboard: {e}");
                    false
                }
            }
        })?;
        self.pointer(&window, None)?;
        self.pointer(&self.root.widget(), None)?;
        for (i, b) in self.tabs.iter().enumerate() {
            self.pointer(&b.widget(), Some(i))?;
        }
        for t in &self.tiles {
            self.pointer(&t.button.widget(), None)?;
        }
        Ok(())
    }
    fn pointer(self: &Rc<Self>, w: &WidgetState, tab: Option<usize>) -> Result<()> {
        w.set_events(
            w.get_events()
                .union(Mask::SCROLL)
                .union(Mask::SMOOTH_SCROLL)
                .union(Mask::POINTER_MOTION)
                .union(Mask::BUTTON_PRESS)
                .union(Mask::BUTTON_RELEASE),
        )?;
        let weak = Rc::downgrade(self);
        w.connect_specific_event(Event::Scroll, move |e| {
            let Some(v) = weak.upgrade() else {
                return false;
            };
            if v.editing() || v.drag.get().is_some() {
                return false;
            }
            // Events on the glass or its margins may target the root, not a tab.
            let l = v.layout.get();
            let over_strip = tab.is_some()
                || e.event.get_root_coords().is_some_and(|pt| {
                    let x =
                        (pt.x - l.bounds.x() as f64) * f64::from(l.w) / f64::from(l.bounds.width());
                    let y = (pt.y - l.bounds.y() as f64) * f64::from(l.h)
                        / f64::from(l.bounds.height());
                    let (_, top, _, height) = Slot::Tab(0).rect(l);
                    x >= f64::from(l.pad)
                        && x < f64::from(l.w - l.pad)
                        && y >= f64::from(top - 6)
                        && y < f64::from(top + height + 6)
                });
            let focused = v.tabs.iter().any(|b| b.widget().is_focus());
            let category = focused || over_strip;
            let source = e
                .event
                .get_source_device()
                .and_then(|device| device.get_native_input_id())
                .map(|id| id.value());
            let time = e.event.get_time();
            let previous = v.wheel.get();
            let (wheel, step) = if let Some(d) = e.event.get_scroll_deltas() {
                previous.accumulate(category, source, time, d.x, d.y)
            } else if let Some(direction) = e.event.get_scroll_direction() {
                previous.discrete(source, time, direction, e.event.get_pointer_emulated())
            } else {
                return false;
            };
            v.wheel.set(wheel);
            if step != 0
                && let Some(app) = v.app.upgrade()
            {
                app.report(if category {
                    v.scroll_category(step)
                } else {
                    v.commit_wheel().and_then(|_| v.turn(step, false))
                });
            }
            true
        })?;
        for kind in [Event::ButtonPress, Event::Motion, Event::ButtonRelease] {
            let weak = Rc::downgrade(self);
            w.connect_specific_event(kind, move |e| {
                let Some(v) = weak.upgrade() else {
                    return false;
                };
                let Some(pos) = e.event.get_root_coords() else {
                    return false;
                };
                if kind == Event::ButtonPress && e.event.get_button() == Some(1) {
                    v.wheel_target.set(None);
                    if v.drag.get().is_none() {
                        v.moved.set(false);
                        v.drag.set(Some((pos.x, pos.y, tab)));
                    }
                } else if let Some((x, y, origin)) = v.drag.get() {
                    let dx = pos.x - x;
                    let scale = v.layout.get().bounds.width() as f64 / v.layout.get().w as f64;
                    if dx.abs() > 8. * scale && dx.abs() > (pos.y - y).abs() {
                        v.moved.set(true);
                    }
                    if v.moved.get() {
                        let next = if let Some(i) = origin {
                            (i as f64 + dx / (scale * v.layout.get().cell as f64)).clamp(0., 5.)
                        } else {
                            (v.tab.get() as f64 - dx.signum()).clamp(0., 5.)
                        };
                        if kind == Event::ButtonRelease {
                            v.drag.set(None);
                            v.drag_target.set(None);
                            let _ = v.select(next.round() as usize, true);
                        } else if origin.is_some() {
                            v.drag_target.set(Some(next as f32));
                            let _ = v.animate();
                        }
                    }
                    if kind == Event::ButtonRelease {
                        v.drag.set(None);
                    }
                }
                false
            })?;
        }
        Ok(())
    }
    fn traverse(&self, reverse: bool) {
        let mut stops = Vec::new();
        let focus = self
            .tiles
            .iter()
            .position(|t| t.button.widget().is_focus())
            .unwrap_or(0);
        for child in self.root.children() {
            let w = child.widget_state();
            if !w.is_visible() || !w.can_focus() {
                continue;
            }
            let same = |v: &WidgetState| {
                crate::widget::WidgetParentCapture::capture(&v)
                    .check(&w)
                    .is_ok()
            };
            if let Some(i) = self.tabs.iter().position(|b| same(b.widget()))
                && i != self.tab.get()
            {
                continue;
            }
            if let Some(i) = self.tiles.iter().position(|t| same(t.button.widget()))
                && i != focus
            {
                continue;
            }
            stops.push(w);
        }
        if reverse {
            stops.reverse();
        }
        if let Some(i) = stops.iter().position(|w| w.is_focus()) {
            let _ = stops[(i + 1) % stops.len()].grab_focus();
        } else if let Some(first) = stops.first() {
            let _ = first.grab_focus();
        }
    }
    fn key(self: &Rc<Self>, key: u32) -> Result<bool> {
        const LEFT: u32 = 0xff51;
        const UP: u32 = 0xff52;
        const RIGHT: u32 = 0xff53;
        const DOWN: u32 = 0xff54;
        const HOME: u32 = 0xff50;
        const END: u32 = 0xff57;
        const ENTER: u32 = 0xff0d;
        const SPACE: u32 = 0x20;
        if self.editing() {
            if key == 0xff1b {
                self.toggle_preferences()?;
                return Ok(true);
            }
            return Ok(false);
        }
        let search = self.query.widget().is_focus();
        let active = self.tab.get();
        let tab = self.tabs.iter().position(|b| b.widget().is_focus());
        let tile = self.tiles.iter().position(|t| t.button.widget().is_focus());
        let count = self
            .tiles
            .iter()
            .filter(|t| t.button.widget().is_visible())
            .count();
        let cols = self.layout.get().cols;
        match key {
            0xff1b => {
                if !self.query.editable().text().is_empty() {
                    self.query.set_text("")?;
                    self.tabs[active].widget().grab_focus()?;
                } else {
                    self.window.widget().hide()?;
                }
            }
            47 if !search => {
                self.query.widget().grab_focus()?;
            }
            DOWN if search => {
                if self.query.editable().text().is_empty() {
                    self.tabs[active].widget().grab_focus()?;
                } else if count > 0 {
                    self.tiles[0].button.widget().grab_focus()?;
                }
            }
            _ if search => return Ok(false),
            0xff55 | 0xff56 => {
                self.turn(if key == 0xff55 { -1 } else { 1 }, false)?;
                if tile.is_some() {
                    self.tiles[0].button.widget().grab_focus()?;
                }
            }
            _ if tab.is_some() => match key {
                LEFT => self.select((active + 5) % 6, true)?,
                RIGHT => self.select((active + 1) % 6, true)?,
                HOME => self.select(0, true)?,
                END => self.select(5, true)?,
                UP => {
                    self.query.widget().grab_focus()?;
                }
                DOWN | SPACE | ENTER => {
                    if count > 0 {
                        self.tiles[0].button.widget().grab_focus()?;
                    }
                }
                _ => return Ok(false),
            },
            _ if tile.is_some() && count > 0 => {
                let i = tile.unwrap();
                let current_row = i / cols;
                let row_len = |row| cols.min(count - row * cols);
                let nearest = |row| {
                    row * cols
                        + ((i % cols + row_len(row) / 2).saturating_sub(row_len(current_row) / 2))
                            .min(row_len(row) - 1)
                };
                let target = match key {
                    LEFT => i.saturating_sub(1),
                    RIGHT => i + 1,
                    HOME => 0,
                    END => count - 1,
                    UP if i < cols => {
                        if self.query.editable().text().is_empty() {
                            self.tabs[active].widget().grab_focus()?;
                        } else {
                            self.query.widget().grab_focus()?;
                        }
                        return Ok(true);
                    }
                    UP => nearest(current_row - 1),
                    DOWN if (current_row + 1) * cols < count => nearest(current_row + 1),
                    DOWN => {
                        self.traverse(false);
                        return Ok(true);
                    }
                    0xff67 => {
                        self.toggle_pin(i)?;
                        return Ok(true);
                    }
                    ENTER | SPACE => {
                        self.open_tile(i)?;
                        return Ok(true);
                    }
                    _ => return Ok(false),
                };
                self.tiles[target.min(count - 1)]
                    .button
                    .widget()
                    .grab_focus()?;
            }
            LEFT | RIGHT => self.traverse(key == LEFT),
            UP if count > 0 => {
                self.tiles[count - 1].button.widget().grab_focus()?;
            }
            DOWN => {
                self.tabs[active].widget().grab_focus()?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xwayland_counts_each_wheel_notch_once() {
        let source = Some(7);
        let (first, step) = Wheel::default().accumulate(true, source, 100, 0., 0.);
        assert_eq!(step, 0);
        assert_eq!(first.discrete(source, 100, Scroll::Down, true).1, 1);
        let (smooth, step) = first.accumulate(true, source, 110, 0., 1.);
        assert_eq!(step, 1);
        assert_eq!(smooth.discrete(source, 110, Scroll::Down, true).1, 0);
        // Independent clicks, other axes, devices and reversals still count.
        assert_eq!(smooth.discrete(source, 110, Scroll::Down, false).1, 1);
        assert_eq!(smooth.discrete(source, 111, Scroll::Down, true).1, 1);
        assert_eq!(smooth.discrete(Some(8), 110, Scroll::Down, true).1, 1);
        assert_eq!(smooth.discrete(source, 110, Scroll::Right, true).1, 1);
        assert_eq!(smooth.discrete(source, 110, Scroll::Up, true).1, -1);

        let (mut burst, step) = smooth.accumulate(true, source, 120, -2., 0.);
        assert_eq!(step, -2);
        for expected in [0, 0, -1] {
            let (next, step) = burst.discrete(source, 120, Scroll::Left, true);
            assert_eq!(step, expected);
            burst = next;
        }
    }

    #[test]
    fn fractional_wheel_steps_do_not_leak_between_gestures() {
        let mut wheel = Wheel::default();
        for i in 1..=10 {
            let (next, step) = wheel.accumulate(true, None, i * 10, 0., 0.1);
            assert_eq!(step, i32::from(i == 10));
            wheel = next;
        }
        let (partial, _) = wheel.accumulate(true, None, 110, 0., 0.8);
        assert_eq!(partial.accumulate(true, None, 120, 0., -1.).1, -1);
        assert_eq!(partial.accumulate(false, None, 120, 0., 0.3).1, 0);
        assert_eq!(partial.accumulate(true, None, 400, 0., 0.3).1, 0);
        let (stopped, _) = partial.accumulate(true, None, 120, 0., 0.);
        assert_eq!(stopped.accumulate(true, None, 130, 0., 0.3).1, 0);
    }

    #[test]
    fn rapid_wheel_travel_is_bounded_even_after_a_slow_frame() {
        let (mut x, mut speed) = (0., 0.);
        for target in [5., 0.] {
            for i in 0..25 {
                let old = x;
                let dt = if i == 2 { 0.05 } else { 1. / 60. };
                (x, speed) = follow(x, target, speed, dt);
                assert!((x - old).abs() < 0.45);
                assert!((old.min(target)..=old.max(target)).contains(&x));
            }
            assert_eq!((x, speed), (target, 0.));
        }
    }

    #[test]
    fn wheel_follows_a_burst_and_reverses_without_overshoot() {
        for hz in [60, 120] {
            let (mut x, mut speed) = (0., 0.);
            for target in [1., 2., 3., 4., 5., 4., 3., 2., 1., 0.] {
                for _ in 0..hz / 15 {
                    let old = x;
                    (x, speed) = follow(x, target, speed, 1. / hz as f32);
                    assert!((old.min(target)..=old.max(target)).contains(&x));
                }
                assert!((target - x).abs() < 0.25);
            }
            for _ in 0..hz / 5 {
                (x, speed) = follow(x, 0., speed, 1. / hz as f32);
            }
            assert_eq!((x, speed), (0., 0.));
        }
    }
}

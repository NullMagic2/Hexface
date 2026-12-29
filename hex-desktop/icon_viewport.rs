//! A clipped, windowless icon layer. Scrolling never inserts an opaque native child
//! window over the independently painted wallpaper. All coordinates remain logical.
use super::Result;
use super::input::{Action, Intent, Key, Registry};
use crate::{
    fixed::{Fixed, FixedChildId},
    geometry::PixelRect,
    widget::WidgetEventKind,
};
use std::collections::BTreeSet;
use std::time::Instant;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct State {
    page: [u32; 2],
    content: [u32; 2],
    offset: [i32; 2],
    children: Vec<(FixedChildId, i32, i32)>,
    error: Option<String>,
    selection: super::selection::Selection,
    widgets: Vec<(String, crate::widget::WeakWidgetState)>,
    accessible_root: Option<crate::widget::WeakWidgetState>,
    accessible_cursor: Option<crate::accessibility::Accessible>,
    actions: Vec<Intent>,
    labels: Vec<(String, crate::Label)>,
    names: Vec<(String, String)>,
    single: bool,
    underline: bool,
    hover: Option<String>,
    suspended: bool,
    epoch: u64,
    inventory: Vec<super::selection::Item>,
    time: u32,
    point: [i32; 2],
    activation: super::input::Activation,
    search: super::input::Search,
    keys: BTreeSet<u32>,
    im_focused: bool,
    modifiers: u32,
    /// The overlay that paints selection, focus and rubber band, and what it last showed.
    overlay: Option<crate::widget::WeakWidgetState>,
    painted: Vec<[i32; 4]>,
    files: Option<crate::fixed::WeakFixed>,
    /// The icon that stands higher than its cell, to have room for its whole name.
    raised: Option<(FixedChildId, i32, i32)>,
}
impl State {
    /// The place among the icons of one whose name reaches out of its cell, and its box.
    fn front(&self) -> Option<(usize, super::selection::Rect)> {
        let alone = self.selection.alone()?;
        let index = self.widgets.iter().position(|(id, _)| id == alone)?;
        let (cell, whole) = (
            self.selection.bounds(alone)?,
            self.selection.painted(alone)?,
        );
        (whole.height > cell.height).then_some((index, whole))
    }
    /// Rectangles the overlay paints, in its own coordinates.
    fn marks(&self) -> Vec<[i32; 4]> {
        self.selection
            .selected_bounds()
            .chain(self.selection.focus_dashes().map(|(b, _)| b))
            .chain(self.selection.band())
            .map(|b| {
                let x = (b.x - f64::from(self.offset[0])).floor() as i32 - 2;
                let y = (b.y - f64::from(self.offset[1])).floor() as i32 - 2;
                [x, y, b.width.ceil() as i32 + 4, b.height.ceil() as i32 + 4]
            })
            .collect()
    }
}
#[derive(Clone)]
pub(super) struct Viewport {
    pub files: Fixed,
    pub band: crate::drawing_area::DrawingArea,
    state: Rc<RefCell<State>>,
    press: Rc<RefCell<Option<crate::gesture::GestureMultiPress>>>,
    registry: Rc<RefCell<Registry>>,
    im: crate::im_context::ImMulticontext,
    clock: Instant,
    overrides: Rc<RefCell<Option<Vec<u8>>>>,
}
impl Viewport {
    pub fn new() -> Result<Self> {
        let files = Fixed::new();
        super::accessibility::name(
            &files.widget(),
            "Desktop icons",
            crate::accessibility::AccessibleRole::LAYERED_PANE,
        )?;
        let state = Rc::new(RefCell::new(State {
            accessible_root: Some(files.widget().downgrade()),
            files: Some(files.downgrade()),
            ..State::default()
        }));
        let weak = files.downgrade();
        let drawn = state.clone();
        files.widget().connect_draw(move |event| {
            let Some(files) = weak.upgrade() else {
                return true;
            };
            let (page, offset, front) = {
                let state = drawn.borrow();
                (state.page, state.offset, state.front())
            };
            let allocation = files.widget().allocation();
            let mut context = event.context.clone();
            let clip = PixelRect::new(
                i64::from(allocation.x),
                i64::from(allocation.y),
                page[0],
                page[1],
            );
            if let Some(clip) = clip.ok().and_then(|clip| clip.intersection(context.clip)) {
                context.clip = clip;
                let mut children = files.children();
                if let Some((index, _)) = front.filter(|(index, _)| *index < children.len()) {
                    let last = children.remove(index);
                    children.push(last);
                }
                let last = children.len().saturating_sub(1);
                for (index, child) in children.into_iter().enumerate() {
                    if let Some((_, b)) = front.filter(|_| index == last)
                        && let Ok(back) = PixelRect::new(
                            i64::from(allocation.x) + b.x as i64 - i64::from(offset[0]),
                            i64::from(allocation.y) + b.y as i64 - i64::from(offset[1]),
                            b.width as u32,
                            b.height as u32,
                        )
                    {
                        let _ = context.fill(back, super::caption::NAME_BACK);
                    }
                    let a = child.widget_state().allocation();
                    if a.width > 0
                        && a.height > 0
                        && PixelRect::new(
                            i64::from(a.x) - 2,
                            i64::from(a.y) - 2,
                            (a.width + 4) as u32,
                            (a.height + 4) as u32,
                        )
                        .ok()
                        .and_then(|rect| rect.intersection(clip))
                        .is_none()
                    {
                        continue;
                    }
                    if let Err(error) = child.widget_state().draw(&context) {
                        drawn.borrow_mut().error = Some(error.to_string());
                    }
                }
            }
            true
        })?;
        let band = crate::drawing_area::DrawingArea::new();
        band.set_window_policy(crate::drawing_area::DrawingAreaWindowPolicy::ParentWindow)?;
        state.borrow_mut().overlay = Some(band.widget().downgrade());
        let selected = state.clone();
        band.connect_draw(move |_, canvas| {
            let s = selected.borrow();
            // Icon cells draw no CSS background, so the selection is painted here.
            for b in s.selection.selected_bounds() {
                let x = b.x - f64::from(s.offset[0]);
                let y = b.y - f64::from(s.offset[1]);
                canvas.fill_rectangle(
                    crate::vector_render::VectorClipRect::new(x, y, x + b.width, y + b.height)?,
                    crate::color::ProfiledColor::new(
                        [0.22, 0.48, 0.86],
                        0.40,
                        crate::color::RgbProfile::Srgb,
                    )
                    .expect("constant selection color"),
                )?;
            }
            for (b, light) in s.selection.focus_dashes() {
                let x = b.x - f64::from(s.offset[0]);
                let y = b.y - f64::from(s.offset[1]);
                canvas.fill_rectangle(
                    crate::vector_render::VectorClipRect::new(x, y, x + b.width, y + b.height)?,
                    crate::color::ProfiledColor::new(
                        if light { [1.0; 3] } else { [0.06, 0.09, 0.19] },
                        0.92,
                        crate::color::RgbProfile::Srgb,
                    )
                    .expect("constant focus color"),
                )?;
            }
            if let Some(b) = s.selection.band() {
                let x = b.x - f64::from(s.offset[0]);
                let y = b.y - f64::from(s.offset[1]);
                canvas.fill_rectangle(
                    crate::vector_render::VectorClipRect::new(x, y, x + b.width, y + b.height)?,
                    crate::color::ProfiledColor::new(
                        [0.20, 0.48, 0.86],
                        0.25,
                        crate::color::RgbProfile::Srgb,
                    )
                    .expect("constant selection color"),
                )?;
            }
            Ok(crate::drawing_area::DrawingAreaDrawControl::Handled)
        });
        Ok(Self {
            files,
            band,
            state,
            press: Rc::new(RefCell::new(None)),
            registry: Rc::new(RefCell::new(Registry::new(None)?)),
            im: crate::im_context::ImMulticontext::new(
                crate::im_context::ImModuleRegistry::get_default(),
            ),
            clock: Instant::now(),
            overrides: Rc::new(RefCell::new(None)),
        })
    }
    pub fn bind(&self, widget: &crate::widget::WidgetState) -> Result<()> {
        widget.set_events(
            widget
                .get_events()
                .union(crate::gdk_event::GdkEventMask::SCROLL)
                .union(crate::gdk_event::GdkEventMask::BUTTON_PRESS)
                .union(crate::gdk_event::GdkEventMask::BUTTON_RELEASE)
                .union(crate::gdk_event::GdkEventMask::POINTER_MOTION),
        )?;
        let press = crate::gesture::GestureMultiPress::new(widget)?;
        press.set_button(1);
        press
            .controller()
            .set_propagation_phase(crate::event_controller::PropagationPhase::Capture)?;
        let input = self.state.clone();
        let weak = self.files.downgrade();
        press.connect_released(move |event| {
            let Some(files) = weak.upgrade() else { return };
            let a = files.widget().allocation();
            let mut state = input.borrow_mut();
            let local = [
                event.position.x - f64::from(a.x),
                event.position.y - f64::from(a.y),
            ];
            if state.suspended
                || state.modifiers & 5 != 0
                || local[0] < 0.0
                || local[1] < 0.0
                || local[0] >= f64::from(state.page[0])
                || local[1] >= f64::from(state.page[1])
            {
                state.activation.cancel();
                return;
            }
            let point = [
                local[0] + f64::from(state.offset[0]),
                local[1] + f64::from(state.offset[1]),
            ];

            if let Some(id) = state.selection.click_target(point) {
                let ids = state.selection.ids();
                let (single, epoch, time) = (state.single, state.epoch, state.time);
                if let Some(ids) =
                    state
                        .activation
                        .release(single, event.count, &id, ids, epoch, time)
                {
                    Self::intent(&mut state, Action::Open, ids);
                    state.selection.clear_selection();
                }
            } else {
                state.activation.cancel();
            }
        });
        self.press.replace(Some(press));
        for kind in [
            WidgetEventKind::ButtonPress,
            WidgetEventKind::ButtonRelease,
            WidgetEventKind::Motion,
            WidgetEventKind::GrabBroken,
            WidgetEventKind::FocusOut,
            WidgetEventKind::Leave,
        ] {
            let weak = self.files.downgrade();
            let input = self.state.clone();
            let im = self.im.context();
            widget.connect_specific_event(kind, move |event| {
                let Some(files) = weak.upgrade() else {
                    return false;
                };
                let mut state = input.borrow_mut();
                // What a pointer event can change on screen; motion that changes none of
                // it must not repaint the full-screen icon area.
                let visible = |state: &State| {
                    (
                        state.selection.band(),
                        state.selection.ids(),
                        state.selection.cursor().map(str::to_owned),
                    )
                };
                let hover = state.hover.clone();
                let before = visible(&state);
                if matches!(
                    kind,
                    WidgetEventKind::GrabBroken
                        | WidgetEventKind::FocusOut
                        | WidgetEventKind::Leave
                ) {
                    state.hover = None;
                    if kind != WidgetEventKind::Leave {
                        state.selection.cancel();
                        state.activation.cancel();
                        state.keys.clear();
                        state.search.clear();
                        state.im_focused = false;
                        drop(state);
                        let _ = im.focus_out();
                        let _ = im.reset();
                        state = input.borrow_mut();
                    }
                } else if state.suspended {
                    return false;
                } else if let Some(p) = event.event.get_coords() {
                    let a = files.widget().allocation();
                    let local = [p.x - f64::from(a.x), p.y - f64::from(a.y)];
                    let inside = local[0] >= 0.0
                        && local[1] >= 0.0
                        && local[0] < f64::from(state.page[0])
                        && local[1] < f64::from(state.page[1]);
                    let point = [
                        local[0] + f64::from(state.offset[0]),
                        local[1] + f64::from(state.offset[1]),
                    ];
                    let modifiers = event.event.get_state().unwrap_or(0);
                    state.time = event.event.get_time();
                    state.point = [p.x.round() as i32, p.y.round() as i32];
                    match kind {
                        WidgetEventKind::ButtonPress if inside => {
                            state.search.clear();
                            state.modifiers = modifiers;
                            let button = event.event.get_button().unwrap_or(0);
                            let hit = state.selection.hit(point);
                            state.selection.press(button, modifiers, point);
                            if button == 2 || (button == 1 && modifiers & 5 == 5 && hit.is_none()) {
                                state.selection.cancel();
                                state.activation.cancel();
                                Self::intent(&mut state, Action::SecondaryMenu, vec![]);
                            } else if (button == 3 || button == 1 && modifiers & 1 != 0)
                                && hit.is_none()
                            {
                                state.selection.cancel();
                                state.activation.cancel();
                                Self::intent(&mut state, Action::PrimaryMenu, vec![]);
                            }
                        }
                        WidgetEventKind::ButtonRelease if inside => {
                            if event.event.get_button() == Some(3)
                                && state.selection.context_target(point).is_some()
                            {
                                let ids = state.selection.ids();
                                Self::intent(&mut state, Action::PrimaryMenu, ids);
                            }
                            state.selection.release(
                                event.event.get_button().unwrap_or(0),
                                modifiers,
                                point,
                            );
                        }
                        WidgetEventKind::ButtonRelease => {
                            state.selection.cancel();
                            state.activation.cancel();
                        }
                        WidgetEventKind::Motion if inside => {
                            state.selection.motion(point);
                            state.hover = state.selection.hit(point);
                        }
                        WidgetEventKind::Motion => {
                            state.selection.cancel();
                            state.activation.cancel();
                            state.hover = None;
                        }
                        _ => (),
                    }
                }
                let changed = kind != WidgetEventKind::Motion || visible(&state) != before;
                let hovered = state.hover != hover;
                drop(state);
                if !changed {
                    // Hover only underlines a label, which redraws itself.
                    if hovered {
                        Self::paint_selection(&input);
                    }
                    return false;
                }
                // Repaints only what changed, never the whole full-screen surface.
                Self::paint_selection(&input);
                false
            })?;
        }
        let state = self.state.clone();
        let files = self.files.downgrade();
        let clock = self.clock;
        self.im.context().connect_commit(move |text| {
            let mut s = state.borrow_mut();
            if s.suspended {
                return;
            }
            let labels = s.names.clone();
            if let Ok(Some(id)) = s
                .search
                .commit(text, clock.elapsed().as_millis() as u64, &labels)
            {
                s.selection.choose(&id, 0, false);
            }
            drop(s);
            Self::paint_selection(&state);
            if let Some(files) = files.upgrade() {
                let _ = Self::reveal(&files, &state);
            }
        });
        for release in [false, true] {
            let state = self.state.clone();
            let weak = self.files.downgrade();
            let registry = self.registry.clone();
            let im = self.im.context();
            let clock = self.clock;
            widget.connect_specific_event(
                if release {
                    WidgetEventKind::KeyRelease
                } else {
                    WidgetEventKind::KeyPress
                },
                move |event| {
                    let key = event.event.get_keyval().unwrap_or(0);
                    let modifiers = event.event.get_state().unwrap_or(0);
                    let mut s = state.borrow_mut();
                    if s.suspended {
                        return false;
                    }
                    if release {
                        s.keys.remove(&key);
                        drop(s);
                        return im.filter_keypress(&event.event).unwrap_or(false);
                    }
                    let repeated = !s.keys.insert(key);
                    s.time = event.event.get_time();
                    s.search.expire(clock.elapsed().as_millis() as u64);
                    let mode = match s.selection.mode() {
                        super::selection::Mode::None => 0,
                        super::selection::Mode::Single => 1,
                        super::selection::Mode::Multiple => 2,
                    };
                    if let Some(command) = registry.borrow().resolve(mode, key, modifiers) {
                        s.activation.cancel();
                        s.search.clear();
                        match command {
                            Key::Move(direction) => s.selection.navigate(direction, modifiers),
                            Key::Action(Action::SelectAll) => s.selection.select_all(),
                            Key::Action(Action::Clear) => s.selection.clear_selection(),
                            Key::Action(Action::Toggle) => s.selection.toggle_cursor(),
                            Key::Action(action) => {
                                if !repeated {
                                    let ids = s.selection.ids();
                                    if let Some(cursor) =
                                        s.selection.cursor().and_then(|id| s.selection.bounds(id))
                                    {
                                        if let Some(files) = weak.upgrade() {
                                            let a = files.widget().allocation();
                                            s.point = [
                                                a.x + cursor.x as i32 - s.offset[0]
                                                    + (cursor.width / 2.0) as i32,
                                                a.y + cursor.y as i32 - s.offset[1]
                                                    + (cursor.height / 2.0) as i32,
                                            ];
                                        }
                                    }
                                    Self::intent(&mut s, action, ids);
                                }
                            }
                        }
                        drop(s);
                        let _ = im.reset();
                        Self::paint_selection(&state);
                        if let Some(files) = weak.upgrade() {
                            let _ = Self::reveal(&files, &state);
                        }
                        return true;
                    }
                    let focus = !s.im_focused;
                    s.im_focused = true;
                    drop(s);
                    if modifiers & 12 == 0 {
                        if focus {
                            let _ = im.focus_in();
                        }
                        im.filter_keypress(&event.event).unwrap_or(false)
                    } else {
                        false
                    }
                },
            )?;
        }
        let weak = self.files.downgrade();
        let scrolled = self.state.clone();
        widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
            use crate::gdk_event::GdkScrollDirection as D;
            let Some(files) = weak.upgrade() else {
                return false;
            };
            let mut delta = event
                .event
                .get_scroll_deltas()
                .map(|d| [d.x, d.y])
                .unwrap_or_else(|| match event.event.get_scroll_direction() {
                    Some(D::Up) => [0.0, -1.0],
                    Some(D::Down) => [0.0, 1.0],
                    Some(D::Left) => [-1.0, 0.0],
                    Some(D::Right) => [1.0, 0.0],
                    _ => [0.0; 2],
                });
            if event.event.get_state().unwrap_or(0) & 1 != 0 {
                delta.swap(0, 1);
            }
            let changed = {
                let mut state = scrolled.borrow_mut();
                state.selection.cancel();
                state.activation.cancel();
                state.search.clear();
                state.hover = None;
                let before = state.offset;
                for axis in 0..2 {
                    if delta[axis].is_finite() {
                        let maximum = state.content[axis].saturating_sub(state.page[axis]) as i32;
                        state.offset[axis] = (f64::from(state.offset[axis]) + delta[axis] * 48.0)
                            .round()
                            .clamp(0.0, f64::from(maximum))
                            as i32;
                    }
                }
                before != state.offset
            };
            if changed {
                if let Err(error) = Self::move_children(&files, &scrolled) {
                    scrolled.borrow_mut().error = Some(error.to_string());
                }
            }
            changed
        })?;
        Ok(())
    }
    fn move_children(files: &Fixed, state: &RefCell<State>) -> Result<()> {
        let state = state.borrow();
        for &(id, x, y) in &state.children {
            let y = match state.raised {
                Some((raised, _, y)) if raised == id => y,
                _ => y,
            };
            files.move_child(id, x - state.offset[0], y - state.offset[1])?;
        }
        files.widget().queue_draw()?;
        Ok(())
    }
    pub fn configure(&self, page: [u32; 2], content: [u32; 2]) -> Result<()> {
        {
            let mut state = self.state.borrow_mut();
            if state.page == page && state.content == content {
                return Ok(());
            }
            state.page = page;
            state.content = content;
            for axis in 0..2 {
                state.offset[axis] =
                    state.offset[axis].min(content[axis].saturating_sub(page[axis]) as i32);
            }
        }
        self.files
            .widget()
            .set_size_request(page[0] as i32, page[1] as i32);
        self.band
            .widget()
            .set_size_request(page[0] as i32, page[1] as i32);
        Self::move_children(&self.files, &self.state)
    }
    pub fn begin(&self) {
        let mut state = self.state.borrow_mut();
        state.children.clear();
        state.raised = None;
    }
    pub fn add(&self, child: &crate::OwnedWidget, x: i32, y: i32) -> Result<()> {
        let offset = self.state.borrow().offset;
        let id = self.files.put(child, x - offset[0], y - offset[1])?;
        self.state.borrow_mut().children.push((id, x, y));
        Ok(())
    }
    /// Shows the whole name of the only selected icon, and the first lines of the others.
    fn unfold_name(state: &mut State) -> Result<()> {
        let alone = state.selection.alone().map(str::to_owned);
        for (id, label) in &state.labels {
            super::caption::unfold(label, alone.as_ref() == Some(id))?;
        }
        let index = state
            .widgets
            .iter()
            .position(|(id, _)| Some(id) == alone.as_ref());
        let mut raised = None;
        if let Some((index, id)) = index.zip(alone)
            && let Some(cell) = state.widgets[index].1.upgrade()
            && let Some(bounds) = state.selection.bounds(&id)
        {
            let height = cell.get_preferred_height_for_width(bounds.width as i32)?;
            let limit = f64::from(state.offset[1]) + f64::from(state.page[1]);
            state.selection.unfold(f64::from(height.natural), limit);
            let whole = state.selection.painted(&id).unwrap_or(bounds);
            raised = state
                .children
                .get(index)
                .filter(|_| whole.y != bounds.y)
                .map(|&(child, x, _)| (child, x, whole.y as i32));
        }
        if raised != state.raised
            && let Some(files) = state.files.as_ref().and_then(|files| files.upgrade())
        {
            let lowered = state.raised.take().and_then(|(old, ..)| {
                let child = state.children.iter().find(|(id, ..)| *id == old);
                child.copied()
            });
            let [left, top] = state.offset;
            for (id, x, y) in lowered.into_iter().chain(raised) {
                files.move_child(id, x - left, y - top)?;
            }
            state.raised = raised;
        }
        Ok(())
    }
    fn paint_selection(state: &RefCell<State>) {
        let mut state = state.borrow_mut();
        if let Err(error) = Self::unfold_name(&mut state) {
            state.error = Some(error.to_string());
        }
        let cursor = state.selection.cursor();
        let descendant = state
            .widgets
            .iter()
            .find(|(id, _)| Some(id.as_str()) == cursor)
            .and_then(|(_, w)| w.upgrade())
            .and_then(|w| w.get_accessible().ok());
        let same = match (&state.accessible_cursor, &descendant) {
            (Some(a), Some(b)) => a.same_object(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            if let Some(root) = state
                .accessible_root
                .as_ref()
                .and_then(|w| w.upgrade())
                .and_then(|w| w.get_accessible().ok())
            {
                root.notify_active_descendant(descendant.as_ref());
            }
            state.accessible_cursor = descendant;
        }
        for (id, label) in &state.labels {
            let underline = state.single && state.underline && state.hover.as_ref() == Some(id);
            let already = label.attributes().is_some();
            if underline != already {
                if underline {
                    let mut style = crate::text_attributes::TextTagStyle::default();
                    let _ = style.set_property(
                        "underline",
                        crate::text_attributes::TextTagValue::Underline(
                            crate::text_attributes::TextUnderline::Single,
                        ),
                    );
                    let attributes =
                        crate::widget::LabelAttributes::new(&[crate::widget::LabelAttribute {
                            start_byte: 0,
                            end_byte: usize::MAX,
                            style,
                        }]);
                    let _ = label.set_attributes(Some(&attributes));
                } else {
                    let _ = label.set_attributes(None);
                }
            }
        }
        for (id, weak) in &state.widgets {
            if let Some(widget) = weak.upgrade() {
                let is_cursor = state.selection.cursor() == Some(id.as_str());
                let is_selected = state.selection.selected(id);
                if let Ok(style) = widget.get_style_context() {
                    if style.has_class("desktop-cursor") != is_cursor {
                        if is_cursor {
                            let _ = style.add_class("desktop-cursor");
                        } else {
                            style.remove_class("desktop-cursor");
                        }
                    }
                    if style.has_class("desktop-selected") != is_selected {
                        let _ = super::accessibility::selected(&widget, is_selected);
                        if is_selected {
                            let _ = style.add_class("desktop-selected");
                        } else {
                            style.remove_class("desktop-selected");
                        }
                    }
                }
            }
        }
        // Repaint only marks that were added or removed, never unchanged boxes.
        let marks = state.marks();
        if marks != state.painted {
            let previous = std::mem::replace(&mut state.painted, marks.clone());
            let mut damage = Vec::new();
            for rect in &previous {
                if !marks.contains(rect) {
                    damage.push(*rect);
                }
            }
            for rect in &marks {
                if !previous.contains(rect) {
                    damage.push(*rect);
                }
            }
            let overlay = state.overlay.as_ref().and_then(|w| w.upgrade());
            drop(state);
            if let Some(overlay) = overlay {
                for [x, y, w, h] in damage {
                    let _ = overlay.queue_draw_area(x, y, w, h);
                }
            }
        }
    }
    pub fn selection(
        &self,
        mode: super::selection::Mode,
        items: Vec<(super::selection::Item, crate::widget::WidgetState)>,
    ) -> Result<()> {
        let inventory = items.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>();
        let changed = {
            let state = self.state.borrow();
            state.selection.mode() != mode || state.inventory != inventory
        };
        if changed {
            if let Some(press) = self.press.borrow().as_ref() {
                let _ = press.controller().reset();
            }
        }
        let mut state = self.state.borrow_mut();
        if state.selection.mode() != mode || state.inventory != inventory {
            state.epoch = state.epoch.wrapping_add(1);

            state.actions.clear();
            state.activation.cancel();
            state.search.clear();
            state.hover = None;
        }
        state
            .selection
            .reconcile(mode, inventory.clone())
            .map_err(std::io::Error::other)?;
        state.inventory = inventory;
        state.widgets = items
            .into_iter()
            .map(|(i, w)| (i.id, w.downgrade()))
            .collect();
        drop(state);
        Self::paint_selection(&self.state);
        Ok(())
    }
    pub fn cancel(&self) {
        if let Some(press) = self.press.borrow().as_ref() {
            let _ = press.controller().reset();
        }
        self.state.borrow_mut().selection.cancel();
        self.state.borrow_mut().actions.clear();
        self.state.borrow_mut().activation.cancel();
        self.state.borrow_mut().hover = None;
        self.state.borrow_mut().search.clear();
        self.state.borrow_mut().keys.clear();
        let _ = self.im.context().reset();
        Self::paint_selection(&self.state);
    }
    fn intent(state: &mut State, action: Action, ids: Vec<String>) {
        if state.actions.len() < 16 {
            state.actions.push(Intent {
                action,
                ids,
                point: state.point,
                time: state.time,
                epoch: state.epoch,
            });
        }
    }
    fn reveal(files: &Fixed, state: &RefCell<State>) -> Result<()> {
        let mut s = state.borrow_mut();
        if let Some(bounds) = s.selection.cursor().and_then(|id| s.selection.bounds(id)) {
            for (axis, start, size) in [(0, bounds.x, bounds.width), (1, bounds.y, bounds.height)] {
                let page = f64::from(s.page[axis]);
                let offset = f64::from(s.offset[axis]);
                let next = if start < offset {
                    start
                } else if start + size > offset + page {
                    start + size - page
                } else {
                    offset
                };
                s.offset[axis] = next
                    .max(0.0)
                    .min(f64::from(s.content[axis].saturating_sub(s.page[axis])))
                    as i32;
            }
        }
        drop(s);
        Self::move_children(files, state)
    }
    pub fn configure_input(
        &self,
        single: bool,
        underline: bool,
        labels: Vec<(String, String, crate::Label)>,
        overrides: Option<&[u8]>,
    ) -> Result<()> {
        if self.overrides.borrow().as_deref() != overrides {
            let registry = Registry::new(overrides)?;
            self.registry.replace(registry);
            self.overrides.replace(overrides.map(Vec::from));
        }
        let mut s = self.state.borrow_mut();
        if s.single != single {
            s.activation.cancel();
        }
        s.single = single;
        s.underline = underline;
        s.names = labels
            .iter()
            .map(|(id, name, _)| (id.clone(), name.clone()))
            .collect();
        s.labels = labels
            .into_iter()
            .map(|(id, _, label)| (id, label))
            .collect();
        drop(s);
        Self::paint_selection(&self.state);
        Ok(())
    }
    pub fn tick(&self) {
        self.state
            .borrow_mut()
            .search
            .expire(self.clock.elapsed().as_millis() as u64);
    }
    /// The place in the widget where the button went down.
    pub fn pressed_at(&self) -> Option<[f64; 2]> {
        let state = self.state.borrow();
        let [x, y] = state.selection.pressed_at()?;
        let origin = self.files.widget().allocation();
        Some([
            x - f64::from(state.offset[0] - origin.x),
            y - f64::from(state.offset[1] - origin.y),
        ])
    }

    pub fn drag_candidate(&self) -> Option<String> {
        let state = self.state.borrow();
        if state.suspended {
            return None;
        }
        state.selection.drag_candidate()
    }
    pub fn prepare_drag(&self, id: &str) -> Vec<String> {
        self.cancel();
        let mut state = self.state.borrow_mut();
        if !state.selection.selected(id) {
            state.selection.choose(id, 0, false);
        }
        let ids = state.selection.ids();
        drop(state);
        Self::paint_selection(&self.state);
        ids
    }
    pub fn offset(&self) -> [i32; 2] {
        self.state.borrow().offset
    }
    pub fn selected(&self) -> Vec<String> {
        self.state.borrow().selection.ids()
    }
    pub fn suspend(&self, value: bool) {
        self.state.borrow_mut().suspended = value;
        self.cancel();
    }
    pub fn take_actions(&self) -> Vec<Intent> {
        std::mem::take(&mut self.state.borrow_mut().actions)
    }
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.borrow();
        serde_json::json!({"shortcuts":self.registry.borrow().bindings().iter().map(|b|serde_json::json!({"path":b.path,"key":super::shortcut_settings::key_text(b.key)})).collect::<Vec<_>>(),"active_descendant":state.accessible_cursor.as_ref().and_then(|a|a.get_name()),"offset":state.offset,"content":state.content,"viewport":state.page,"error":state.error,"selection":state.selection.status(),"search":state.search.status(),"hover":state.hover,"underlined":state.single&&state.underline&&state.hover.is_some(),"single_click":state.single,"suspended":state.suspended})
    }
}

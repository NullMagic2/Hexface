//! A clipped, windowless icon layer. Scrolling never inserts an opaque native child
//! window over the independently painted wallpaper. All coordinates remain logical.
use super::Result;
use crate::{
    fixed::{Fixed, FixedChildId},
    geometry::PixelRect,
    widget::WidgetEventKind,
};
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
    actions: Vec<(String, u32)>,
    modifiers: u32,
}
#[derive(Clone)]
pub(super) struct Viewport {
    pub files: Fixed,
    pub band: crate::drawing_area::DrawingArea,
    state: Rc<RefCell<State>>,
    press: Rc<RefCell<Option<crate::gesture::GestureMultiPress>>>,
}
impl Viewport {
    pub fn new() -> Result<Self> {
        let files = Fixed::new();
        let state = Rc::new(RefCell::new(State::default()));
        let weak = files.downgrade();
        let drawn = state.clone();
        files.widget().connect_draw(move |event| {
            let Some(files) = weak.upgrade() else {
                return true;
            };
            let page = drawn.borrow().page;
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
                for child in files.children() {
                    if let Err(error) = child.widget_state().draw(&context) {
                        drawn.borrow_mut().error = Some(error.to_string());
                    }
                }
            }
            true
        })?;
        let band = crate::drawing_area::DrawingArea::new();
        band.set_window_policy(crate::drawing_area::DrawingAreaWindowPolicy::ParentWindow)?;
        let selected = state.clone();
        band.connect_draw(move |_, canvas| {
            let s = selected.borrow();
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
            if event.count != 2 {
                return;
            }
            let Some(files) = weak.upgrade() else { return };
            let a = files.widget().allocation();
            let mut state = input.borrow_mut();
            let point = [
                event.position.x - f64::from(a.x) + f64::from(state.offset[0]),
                event.position.y - f64::from(a.y) + f64::from(state.offset[1]),
            ];
            if state.modifiers & 5 == 0 {
                if let Some(id) = state.selection.click_target(point) {
                    if state.actions.len() < 16 {
                        state.actions.push((id, 1));
                    }
                }
            }
        });
        self.press.replace(Some(press));
        for kind in [
            WidgetEventKind::ButtonPress,
            WidgetEventKind::ButtonRelease,
            WidgetEventKind::Motion,
            WidgetEventKind::GrabBroken,
            WidgetEventKind::FocusOut,
        ] {
            let weak = self.files.downgrade();
            let input = self.state.clone();
            let band = self.band.downgrade();
            widget.connect_specific_event(kind, move |event| {
                let Some(files) = weak.upgrade() else {
                    return false;
                };
                let mut state = input.borrow_mut();
                if matches!(
                    kind,
                    WidgetEventKind::GrabBroken | WidgetEventKind::FocusOut
                ) {
                    state.selection.cancel();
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
                    match kind {
                        WidgetEventKind::ButtonPress if inside => {
                            let button = event.event.get_button().unwrap_or(0);
                            state.modifiers = modifiers;
                            state.selection.press(button, modifiers, point);
                            if modifiers & 5 == 0 && button == 3 {
                                if let Some(id) = state.selection.hit(point) {
                                    if state.actions.len() < 16 {
                                        state.actions.push((id, button));
                                    }
                                }
                            }
                        }
                        WidgetEventKind::ButtonRelease if inside => state.selection.release(
                            event.event.get_button().unwrap_or(0),
                            modifiers,
                            point,
                        ),
                        WidgetEventKind::ButtonRelease => state.selection.cancel(),
                        WidgetEventKind::Motion if inside => state.selection.motion(point),
                        WidgetEventKind::Motion => state.selection.cancel(),
                        _ => (),
                    }
                }
                drop(state);
                Self::paint_selection(&input);
                let _ = files.widget().queue_draw();
                if let Some(band) = band.upgrade() {
                    band.queue_draw();
                    let _ = band.widget().queue_draw();
                }
                false
            })?;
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
            .set_size_request(page[0] as i32, page[1] as i32)?;
        self.band
            .widget()
            .set_size_request(page[0] as i32, page[1] as i32)?;
        Self::move_children(&self.files, &self.state)
    }
    pub fn begin(&self) {
        self.state.borrow_mut().children.clear();
    }
    pub fn add(&self, child: &crate::OwnedWidget, x: i32, y: i32) -> Result<()> {
        let offset = self.state.borrow().offset;
        let id = self.files.put(child, x - offset[0], y - offset[1])?;
        self.state.borrow_mut().children.push((id, x, y));
        Ok(())
    }
    fn paint_selection(state: &RefCell<State>) {
        let state = state.borrow();
        for (id, weak) in &state.widgets {
            if let Some(widget) = weak.upgrade() {
                if let Ok(style) = widget.get_style_context() {
                    if state.selection.selected(id) {
                        let _ = style.add_class("desktop-selected");
                    } else {
                        let _ = style.remove_class("desktop-selected");
                    }
                }
            }
        }
    }
    pub fn selection(
        &self,
        mode: super::selection::Mode,
        items: Vec<(super::selection::Item, crate::widget::WidgetState)>,
    ) -> Result<()> {
        let mut state = self.state.borrow_mut();
        state
            .selection
            .reconcile(mode, items.iter().map(|(i, _)| i.clone()).collect())
            .map_err(std::io::Error::other)?;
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
        self.band.queue_draw();
        let _ = self.band.widget().queue_draw();
    }
    pub fn take_actions(&self) -> Vec<(String, u32)> {
        std::mem::take(&mut self.state.borrow_mut().actions)
    }
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.borrow();
        serde_json::json!({"offset":state.offset,"content":state.content,"viewport":state.page,"error":state.error,"selection":state.selection.status()})
    }
}

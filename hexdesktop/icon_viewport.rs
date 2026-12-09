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
}
#[derive(Clone)]
pub(super) struct Viewport {
    pub files: Fixed,
    state: Rc<RefCell<State>>,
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
        Ok(Self { files, state })
    }
    pub fn bind(&self, widget: &crate::widget::WidgetState) -> Result<()> {
        widget.set_events(
            widget
                .get_events()
                .union(crate::gdk_event::GdkEventMask::SCROLL),
        )?;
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
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.borrow();
        serde_json::json!({"offset":state.offset,"content":state.content,"viewport":state.page,"error":state.error})
    }
}

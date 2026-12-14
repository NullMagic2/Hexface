//! Desktop placement over the installed overlay. The toolkit owns child input,
//! painting and traversal, including overlapping layers in a single cell.
use super::Result;
use hextk::{
    BoxOrientation, OwnedWidget, PixelRect, WidgetBox, WidgetLayoutAxis, WidgetLayoutDirection,
    WidgetObject,
    overlay::{Overlay, OverlayChildId},
    widget::{WeakWidgetState, WidgetState},
};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};
pub type GridChildId = OverlayChildId;
pub type FixedChildId = OverlayChildId;
#[derive(Clone, Copy)]
pub struct GridAttachment {
    start: [usize; 2],
    span: [usize; 2],
}
impl GridAttachment {
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Result<Self> {
        if x < 0
            || y < 0
            || w < 1
            || h < 1
            || (x as u32).saturating_add(w) > 4096
            || (y as u32).saturating_add(h) > 4096
        {
            return Err(io::Error::other("Invalid grid span").into());
        }
        Ok(Self {
            start: [x as usize, y as usize],
            span: [w as usize, h as usize],
        })
    }
}
#[derive(Clone, Copy)]
enum Placement {
    Cell(GridAttachment),
    Point(i32, i32),
}
struct Child {
    id: OverlayChildId,
    widget: WeakWidgetState,
    place: Placement,
}
#[derive(Default)]
struct Layout {
    children: RefCell<Vec<Child>>,
    spacing: [Cell<u32>; 2],
    equal: [Cell<bool>; 2],
}
fn measure(w: &WidgetState, a: usize) -> u32 {
    let size = if a == 0 {
        w.get_preferred_width()
    } else {
        w.get_preferred_height()
    };
    size.map_or(1, |s| s.natural.clamp(1, 65535) as u32)
}
// An empty track takes no space, including its adjacent gap.
impl Layout {
    // Overlay children have separate native windows. Traverse their logical
    // order, including nested controls, without retaining the focus owner.
    fn tab(&self, backwards: bool) -> bool {
        let mut pending: Vec<_> = self
            .children
            .borrow()
            .iter()
            .rev()
            .filter_map(|c| c.widget.upgrade())
            .collect();
        let mut live = Vec::new();
        while let Some(w) = pending.pop() {
            if !w.is_effectively_visible() || !w.is_effectively_sensitive() {
                continue;
            }
            if w.can_focus() {
                live.push(w);
            } else if let Some(body) = w.owned_body() {
                if let Ok(children) = body.all_children() {
                    pending.extend(children.into_iter().rev().map(|c| c.widget_state()));
                }
            }
        }
        if backwards {
            live.reverse();
        }
        let start = live
            .iter()
            .position(WidgetState::is_focus)
            .map_or(0, |i| i + 1);
        live[start..]
            .iter()
            .any(|w| w.grab_focus().unwrap_or(false))
    }

    fn tracks(&self, a: usize, limit: Option<u32>) -> Vec<(u32, u32)> {
        let mut widths = Vec::<u32>::new();
        let mut expand = Vec::new();
        let axis = if a == 0 {
            WidgetLayoutAxis::Horizontal
        } else {
            WidgetLayoutAxis::Vertical
        };
        for child in self.children.borrow().iter() {
            let Placement::Cell(cell) = child.place else {
                continue;
            };
            let Some(w) = child
                .widget
                .upgrade()
                .filter(|w| w.is_visible() && !w.is_destroyed())
            else {
                continue;
            };
            let end = cell.start[a] + cell.span[a];
            if widths.len() < end {
                widths.resize(end, 0);
                expand.resize(end, false);
            }
            let each = measure(&w, a).div_ceil(cell.span[a] as u32);
            let stretch = w.compute_expand(axis).unwrap_or(false);
            for i in cell.start[a]..end {
                widths[i] = widths[i].max(each);
                expand[i] |= stretch;
            }
        }
        if self.equal[a].get() {
            let max = widths.iter().copied().max().unwrap_or(0);
            for n in &mut widths {
                if *n > 0 {
                    *n = max
                }
            }
        }
        let count = widths.iter().filter(|v| **v != 0).count() as u32;
        let gaps = count.saturating_sub(1);
        let gap = self.spacing[a]
            .get()
            .min(limit.unwrap_or(u32::MAX).saturating_sub(count) / gaps.max(1));
        let mut total: u32 = widths.iter().sum();
        let mut space = limit.map_or(total, |v| v.saturating_sub(gap * gaps));
        let mut extra = space.saturating_sub(total);
        let mut stretch = expand.iter().filter(|v| **v).count() as u32;
        let all = stretch == 0 || self.equal[a].get();
        if all {
            stretch = count
        }
        let mut offset = 0;
        widths
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                if n == 0 {
                    return (offset, offset);
                }
                let length = if space < total {
                    (u64::from(space) * u64::from(n) / u64::from(total)) as u32
                } else if all || expand[i] {
                    let gain = extra / stretch;
                    extra -= gain;
                    stretch -= 1;
                    n + gain
                } else {
                    n
                };
                total -= n;
                space = space.saturating_sub(length);
                let start = offset;
                offset += length;
                let end = offset;
                offset = offset.saturating_add(gap);
                (start, end)
            })
            .collect()
    }
    fn position(&self, id: OverlayChildId, b: PixelRect, rtl: bool) -> Option<PixelRect> {
        let children = self.children.borrow();
        let child = children.iter().find(|c| c.id == id)?;
        let w = child.widget.upgrade()?;
        match child.place {
            Placement::Point(x, y) => PixelRect::new(
                b.x() + i64::from(x),
                b.y() + i64::from(y),
                measure(&w, 0),
                measure(&w, 1),
            )
            .ok(),
            Placement::Cell(c) => {
                let span = |a, limit| {
                    let t = self.tracks(a, Some(limit));
                    let start = t.get(c.start[a])?.0;
                    let end = t.get(c.start[a] + c.span[a] - 1)?.1;
                    Some((start, end.saturating_sub(start)))
                };
                let (x, width) = span(0, b.width())?;
                let (y, height) = span(1, b.height())?;
                let x = if rtl {
                    b.width().saturating_sub(x + width)
                } else {
                    x
                };
                PixelRect::new(b.x() + i64::from(x), b.y() + i64::from(y), width, height).ok()
            }
        }
    }
    fn resize(&self, base: &WidgetState) {
        let axis = |a| {
            self.tracks(a, None)
                .last()
                .map_or(1, |t| t.1.clamp(1, 65535) as i32)
        };
        let _ = base.set_size_request(axis(0), axis(1));
        let _ = base.queue_resize();
    }
}
#[derive(Clone)]
struct Surface {
    overlay: Overlay,
    layout: Rc<Layout>,
    base: WidgetState,
}
impl Surface {
    fn new() -> Self {
        let overlay = Overlay::new();
        let base = OwnedWidget::new(WidgetBox::new(BoxOrientation::Horizontal, 0));
        overlay
            .add(&base)
            .expect("fresh overlay accepts its main child");
        let layout = Rc::new(Layout::default());
        let focus = layout.clone();
        overlay
            .widget()
            .connect_focus(move |request| {
                use hextk::widget::WidgetFocusDirection::*;
                match request.direction {
                    TabForward => focus.tab(false),
                    TabBackward => focus.tab(true),
                    _ => false,
                }
            })
            .expect("new overlay is live");
        let data = layout.clone();
        overlay.connect_get_child_position(move |q| {
            Ok(data.position(
                q.id,
                q.reference,
                q.direction == WidgetLayoutDirection::RightToLeft,
            ))
        });
        Self {
            overlay,
            layout,
            base: base.widget_state(),
        }
    }
    fn add(&self, o: &OwnedWidget, place: Placement) -> Result<OverlayChildId> {
        let id = self.overlay.add_overlay(o)?;
        let widget = o.widget_state();
        self.layout.children.borrow_mut().push(Child {
            id,
            widget: widget.downgrade(),
            place,
        });
        if matches!(place, Placement::Cell(_)) {
            let data = Rc::downgrade(&self.layout);
            let base = self.base.downgrade();
            widget.connect_notify(Some("visible"), move |_| {
                if let (Some(data), Some(base)) = (data.upgrade(), base.upgrade()) {
                    data.resize(&base)
                }
            });
            self.layout.resize(&self.base);
        }
        Ok(id)
    }
    fn update(&self, id: OverlayChildId, place: Placement) -> Result<()> {
        self.layout
            .children
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| io::Error::other("Unknown child"))?
            .place = place;
        if matches!(place, Placement::Cell(_)) {
            self.layout.resize(&self.base)
        }
        self.overlay.widget().queue_resize()?;
        Ok(())
    }
    fn remove(&self, id: OverlayChildId) -> Result<OwnedWidget> {
        let object = self.overlay.remove(id)?;
        self.layout.children.borrow_mut().retain(|c| c.id != id);
        self.layout.resize(&self.base);
        Ok(object)
    }
}
#[derive(Clone)]
pub struct Grid(Surface);
#[derive(Clone)]
pub struct Fixed(Surface);
macro_rules! surface {
    ($name:ident) => {
        impl WidgetObject for $name {
            fn widget_state(&self) -> WidgetState {
                self.widget()
            }
            fn show_all_children(
                &self,
            ) -> std::result::Result<Vec<OwnedWidget>, hextk::widget::WidgetError> {
                self.0.overlay.show_all_children()
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl $name {
            pub fn new() -> Self {
                Self(Surface::new())
            }
            pub fn widget(&self) -> WidgetState {
                self.0.overlay.widget()
            }
            pub fn remove(&self, id: OverlayChildId) -> Result<OwnedWidget> {
                self.0.remove(id)
            }
        }
    };
}
surface!(Grid);
surface!(Fixed);
#[derive(Clone)]
pub struct WeakFixed {
    overlay: hextk::overlay::WeakOverlay,
    layout: std::rc::Weak<Layout>,
    base: WeakWidgetState,
}
impl WeakFixed {
    pub fn upgrade(&self) -> Option<Fixed> {
        Some(Fixed(Surface {
            overlay: self.overlay.upgrade()?,
            layout: self.layout.upgrade()?,
            base: self.base.upgrade()?,
        }))
    }
}
impl Fixed {
    pub fn downgrade(&self) -> WeakFixed {
        WeakFixed {
            overlay: self.0.overlay.downgrade(),
            layout: Rc::downgrade(&self.0.layout),
            base: self.0.base.downgrade(),
        }
    }
    pub fn children(&self) -> Vec<OwnedWidget> {
        self.0
            .overlay
            .snapshot()
            .overlays()
            .iter()
            .map(|o| o.object.clone())
            .collect()
    }
    pub fn child_id(&self, o: &OwnedWidget) -> Option<FixedChildId> {
        let key = hextk::widget::WidgetParentCapture::capture(&o.widget_state());
        self.0
            .overlay
            .snapshot()
            .overlays()
            .iter()
            .find(|c| key.check(&c.widget).is_ok())
            .map(|c| c.id)
    }
    pub fn put(&self, o: &OwnedWidget, x: i32, y: i32) -> Result<FixedChildId> {
        self.0.add(o, Placement::Point(x, y))
    }
    pub fn move_child(&self, id: FixedChildId, x: i32, y: i32) -> Result<()> {
        self.0.update(id, Placement::Point(x, y))
    }
}
impl Grid {
    /// Wrap a file strip in document order when the viewport changes width.
    pub fn wrap_columns(&self, maximum: u32, minimum: u32) -> Result<()> {
        if maximum == 0 || minimum == 0 {
            return Err(io::Error::other("Invalid cell size").into());
        }
        let layout = Rc::downgrade(&self.0.layout);
        let base = self.0.base.downgrade();
        self.widget().connect_size_allocate(move |a| {
            let (Some(data), Some(base)) = (layout.upgrade(), base.upgrade()) else {
                return;
            };
            let columns = (a.width.max(1) as u32 / minimum).clamp(1, maximum) as usize;
            let mut changed = false;
            for (i, child) in data.children.borrow_mut().iter_mut().enumerate() {
                if let Placement::Cell(c) = &mut child.place {
                    let start = [i % columns, i / columns];
                    if start != c.start {
                        c.start = start;
                        changed = true;
                    }
                }
            }
            if changed {
                data.resize(&base);
            }
        })?;
        Ok(())
    }
    pub fn child_ids(&self) -> Vec<GridChildId> {
        self.0
            .layout
            .children
            .borrow()
            .iter()
            .map(|c| c.id)
            .collect()
    }
    pub fn attach_object(&self, o: OwnedWidget, c: GridAttachment) -> Result<GridChildId> {
        self.0.add(&o, Placement::Cell(c))
    }
    pub fn set_attachment(&self, id: GridChildId, c: GridAttachment) -> Result<()> {
        self.0.update(id, Placement::Cell(c))
    }
    fn spacing(&self, axis: usize, value: u32) -> Result<()> {
        if value > 65535 {
            return Err(io::Error::other("Grid spacing too large").into());
        }
        self.0.layout.spacing[axis].set(value);
        self.0.layout.resize(&self.0.base);
        Ok(())
    }
    pub fn set_row_spacing(&self, v: u32) -> Result<()> {
        self.spacing(1, v)
    }
    pub fn set_column_spacing(&self, v: u32) -> Result<()> {
        self.spacing(0, v)
    }
    pub fn set_row_homogeneous(&self, v: bool) {
        self.0.layout.equal[1].set(v);
        self.0.layout.resize(&self.0.base)
    }
    pub fn set_column_homogeneous(&self, v: bool) {
        self.0.layout.equal[0].set(v);
        self.0.layout.resize(&self.0.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hextk::Button;
    #[test]
    fn narrow_rtl_hidden_and_moved() -> Result<()> {
        let a = Button::new("One");
        let b = Button::new("Two");
        let grid = Grid::new();
        grid.set_column_spacing(3)?;
        grid.set_column_homogeneous(true);
        let first = grid.attach_object(
            OwnedWidget::new(a.clone()),
            GridAttachment::new(0, 0, 1, 1)?,
        )?;
        let second = grid.attach_object(
            OwnedWidget::new(b.clone()),
            GridAttachment::new(1, 0, 1, 1)?,
        )?;
        grid.widget().show_all()?;
        let rect = PixelRect::new(0, 0, 42, 20)?;
        let at = |id, rtl| grid.0.layout.position(id, rect, rtl).unwrap();
        assert_eq!(at(first, false).right() + 3, at(second, false).x());
        assert_eq!(at(first, true).right(), 42);
        b.widget().hide()?;
        assert_eq!(at(first, false), rect);
        let fixed = Fixed::new();
        let child = grid.remove(second)?;
        let id = fixed.put(&child, 0, 0)?;
        let weak = fixed.downgrade();
        assert_eq!(weak.upgrade().unwrap().child_id(&child), Some(id));
        assert_eq!(fixed.children().len(), 1);
        fixed.move_child(id, -3, 7)?;
        let p = fixed.0.layout.position(id, rect, false).unwrap();
        assert_eq!((p.x(), p.y()), (-3, 7));
        fixed.remove(id)?;
        assert!(fixed.move_child(id, 1, 1).is_err());
        Ok(())
    }
}

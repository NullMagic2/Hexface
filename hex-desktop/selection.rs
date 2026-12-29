//! Stable-identity pointer selection. Input recognition never opens or moves an item.
use serde_json::json;
use std::collections::BTreeSet;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    None,
    Single,
    Multiple,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Rect {
    pub fn contains(self, p: [f64; 2]) -> bool {
        p[0] >= self.x
            && p[1] >= self.y
            && p[0] < self.x + self.width
            && p[1] < self.y + self.height
    }
    pub fn intersects(self, b: Self) -> bool {
        self.x < b.x + b.width
            && b.x < self.x + self.width
            && self.y < b.y + b.height
            && b.y < self.y + self.height
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub bounds: Rect,
    pub order: (u16, u16, u16),
}
#[derive(Clone)]
struct Gesture {
    button: u32,
    start: [f64; 2],
    hit: Option<String>,
    base: BTreeSet<String>,
    toggle: bool,
    band_allowed: bool,
    moved: bool,
    band: Option<Rect>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub serial: u64,
    pub selected: Vec<String>,
}
pub struct Selection {
    mode: Mode,
    items: Vec<Item>,
    selected: BTreeSet<String>,
    anchor: Option<String>,
    cursor: Option<String>,
    gesture: Option<Gesture>,
    revision: u64,
    notifications: u64,
    change: Option<Change>,
    /// The only selected icon and its box with the whole name.
    unfolded: Option<(String, Rect)>,
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            mode: Mode::None,
            items: vec![],
            selected: BTreeSet::new(),
            anchor: None,
            cursor: None,
            gesture: None,
            revision: 0,
            notifications: 0,
            change: None,
            unfolded: None,
        }
    }
}
impl Selection {
    pub fn reconcile(&mut self, mode: Mode, mut items: Vec<Item>) -> Result<(), String> {
        if items.len() > 1024
            || items.iter().map(|i| &i.id).collect::<BTreeSet<_>>().len() != items.len()
            || items.iter().any(|i| {
                i.id.is_empty()
                    || i.id.len() > 16384
                    || [i.bounds.x, i.bounds.y, i.bounds.width, i.bounds.height]
                        .iter()
                        .any(|n| !n.is_finite() || n.abs() > 8_000_000.0)
                    || i.bounds.width <= 0.0
                    || i.bounds.height <= 0.0
            })
        {
            return Err("Invalid selection inventory".into());
        }
        items.sort_by_key(|i| i.order);
        let before = self.selected.clone();
        if self.mode != mode {
            self.selected.clear();
            self.anchor = None;
            self.cursor = None;
            self.gesture = None;
        }
        if self.items != items {
            self.gesture = None;
        }
        self.mode = mode;
        self.items = items;
        self.selected
            .retain(|id| self.items.iter().any(|i| &i.id == id));
        if self
            .anchor
            .as_ref()
            .is_some_and(|id| !self.items.iter().any(|i| &i.id == id))
        {
            self.anchor = None;
        }
        if self
            .cursor
            .as_ref()
            .is_some_and(|id| !self.items.iter().any(|i| &i.id == id))
        {
            self.cursor = None;
        }
        self.changed(before);
        Ok(())
    }
    fn changed(&mut self, before: BTreeSet<String>) {
        self.revision = self.revision.wrapping_add(1);
        if before != self.selected {
            self.notifications = self.notifications.wrapping_add(1);
            self.change = Some(Change {
                serial: self.notifications,
                selected: self.selected.iter().cloned().collect(),
            });
        }
    }
    pub fn hit(&self, p: [f64; 2]) -> Option<String> {
        self.items
            .iter()
            .find(|i| i.bounds.contains(p))
            .map(|i| i.id.clone())
    }
    /// One newest immutable notification, coalesced independently of pointer/layout traffic.
    pub fn take_change(&mut self) -> Option<Change> {
        self.change.take()
    }
    pub fn selected(&self, id: &str) -> bool {
        self.selected.contains(id)
    }
    /// True while a press is being tracked, so pointer motion can change the selection.
    pub fn tracking(&self) -> bool {
        self.gesture.is_some()
    }
    pub fn cancel(&mut self) {
        self.gesture = None;
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn press(&mut self, button: u32, modifiers: u32, point: [f64; 2]) {
        self.cancel();
        if self.mode == Mode::None
            || ![1, 3].contains(&button)
            || point
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 8_000_000.0)
        {
            return;
        }
        let before = self.selected.clone();
        let hit = self.hit(point);
        let ctrl = modifiers & 4 != 0;
        let shift = modifiers & 1 != 0;
        let multiple = self.mode == Mode::Multiple;
        let mut toggle = false;
        if let Some(id) = &hit {
            if self.selected.contains(id) {
                toggle = ctrl;
                self.cursor = Some(id.clone());
            } else {
                if !multiple || !ctrl {
                    self.selected.clear();
                    if !shift {
                        self.anchor = None;
                    }
                }
                self.cursor = Some(id.clone());
                if self.anchor.is_none() {
                    self.anchor = Some(id.clone());
                }
                if multiple && shift {
                    let start = self
                        .items
                        .iter()
                        .position(|i| Some(&i.id) == self.anchor.as_ref())
                        .unwrap_or(0);
                    let end = self.items.iter().position(|i| &i.id == id).unwrap();
                    self.selected.extend(
                        self.items[start.min(end)..=start.max(end)]
                            .iter()
                            .map(|i| i.id.clone()),
                    );
                } else {
                    self.selected.insert(id.clone());
                }
            }
        } else {
            if !multiple || !ctrl {
                self.selected.clear();
            }
            // Clicking the background ends a selection range but keeps the
            // keyboard position until the item disappears or focus moves.
            self.anchor = None;
        }
        self.gesture = Some(Gesture {
            button,
            start: point,
            hit: hit.clone(),
            base: self.selected.clone(),
            toggle,
            band_allowed: multiple && button == 1 && !shift && hit.is_none(),
            moved: false,
            band: None,
        });
        self.changed(before);
    }
    pub fn motion(&mut self, point: [f64; 2]) {
        if point
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 8_000_000.0)
        {
            self.cancel();
            return;
        }
        let before = self.selected.clone();
        let Some(g) = self.gesture.as_mut() else {
            return;
        };
        if (point[0] - g.start[0])
            .abs()
            .max((point[1] - g.start[1]).abs())
            >= 8.0
        {
            g.moved = true;
        }
        if g.moved && g.band_allowed {
            let rect = Rect {
                x: g.start[0].min(point[0]),
                y: g.start[1].min(point[1]),
                width: (point[0] - g.start[0]).abs() + 1.0,
                height: (point[1] - g.start[1]).abs() + 1.0,
            };
            g.band = Some(rect);
            self.selected = g.base.clone();
            self.selected.extend(
                self.items
                    .iter()
                    .filter(|i| i.bounds.intersects(rect))
                    .map(|i| i.id.clone()),
            );
        }
        self.changed(before);
    }
    pub fn release(&mut self, button: u32, modifiers: u32, point: [f64; 2]) {
        let before = self.selected.clone();
        let Some(g) = self.gesture.take() else { return };
        if button == 1
            && g.button == button
            && !g.moved
            && g.toggle
            && modifiers & 4 != 0
            && self.hit(point) == g.hit
        {
            if let Some(id) = g.hit {
                self.selected.remove(&id);
            }
        }
        self.changed(before);
    }
    pub fn ids(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| self.selected.contains(&i.id))
            .map(|i| i.id.clone())
            .collect()
    }
    // Both renderers use the same logical dash lengths. Limit work even
    // for very large virtual desktops or imported cell sizes.
    pub(super) fn focus_dashes(&self) -> impl Iterator<Item = (Rect, bool)> {
        let bounds = self.cursor().and_then(|id| self.painted(id));
        bounds
            .into_iter()
            .filter(|b| b.width >= 4.0 && b.height >= 4.0)
            .flat_map(|b| {
                [true, false].into_iter().flat_map(move |horizontal| {
                    let length = (if horizontal { b.width } else { b.height }) - 2.0;
                    let count = (length / 3.0).ceil().min(512.0) as usize;
                    let step = length / count as f64;
                    (0..count).flat_map(move |i| {
                        let offset = 1.0 + i as f64 * step;
                        [false, true].map(move |far| {
                            let rect = if horizontal {
                                Rect {
                                    x: b.x + offset,
                                    y: b.y + if far { b.height - 2.0 } else { 1.0 },
                                    width: step,
                                    height: 1.0,
                                }
                            } else {
                                Rect {
                                    x: b.x + if far { b.width - 2.0 } else { 1.0 },
                                    y: b.y + offset,
                                    width: 1.0,
                                    height: step,
                                }
                            };
                            (rect, i % 2 == 0)
                        })
                    })
                })
            })
    }
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }
    /// Cells of the selected icons, painted by the desktop's overlay layer.
    pub fn selected_bounds(&self) -> impl Iterator<Item = Rect> + '_ {
        self.items
            .iter()
            .filter(|i| self.selected.contains(&i.id))
            .filter_map(|i| self.painted(&i.id))
    }
    /// The only selected icon. Its whole name is shown.
    pub fn alone(&self) -> Option<&str> {
        let first = self.selected.first()?;
        (self.selected.len() == 1).then_some(first)
    }
    /// Sets how high the only selected icon is with its whole name. It moves up where it would
    /// reach below the limit.
    pub fn unfold(&mut self, height: f64, limit: f64) {
        self.unfolded = self.alone().and_then(|id| {
            let cell = self.bounds(id)?;
            let height = height.max(cell.height);
            let y = cell.y.min((limit - height).max(0.0));
            Some((id.to_owned(), Rect { y, height, ..cell }))
        });
    }
    /// The box in which an icon is painted, higher than its cell for a long whole name.
    pub fn painted(&self, id: &str) -> Option<Rect> {
        let whole = self.unfolded.as_ref().filter(|(whole, _)| whole == id);
        match whole.filter(|_| self.alone() == Some(id)) {
            Some((_, bounds)) => Some(*bounds),
            None => self.bounds(id),
        }
    }
    pub fn bounds(&self, id: &str) -> Option<Rect> {
        self.items.iter().find(|i| i.id == id).map(|i| i.bounds)
    }
    pub fn choose(&mut self, id: &str, modifiers: u32, range: bool) {
        if self.mode == Mode::None || !self.items.iter().any(|i| i.id == id) {
            return;
        }
        let before = self.selected.clone();
        let old = self.cursor.clone();
        self.cancel();
        if self.mode == Mode::Single || modifiers & 5 == 0 {
            self.selected.clear();
        }
        if self.mode == Mode::Multiple && modifiers & 1 != 0 && range {
            let start = self
                .items
                .iter()
                .position(|i| Some(&i.id) == old.as_ref())
                .unwrap_or(0);
            let end = self.items.iter().position(|i| i.id == id).unwrap();
            self.selected.extend(
                self.items[start.min(end)..=start.max(end)]
                    .iter()
                    .map(|i| i.id.clone()),
            );
        } else {
            self.selected.insert(id.into());
        }
        self.cursor = Some(id.into());
        self.anchor = Some(id.into());
        self.changed(before);
    }
    pub fn clear_selection(&mut self) {
        let before = self.selected.clone();
        self.selected.clear();
        self.cancel();
        self.changed(before);
    }
    pub fn select_all(&mut self) {
        let before = self.selected.clone();
        self.cancel();
        if self.mode == Mode::Multiple {
            self.selected
                .extend(self.items.iter().map(|i| i.id.clone()));
        } else if self.mode == Mode::Single {
            if let Some(i) = self.items.first() {
                self.selected = std::collections::BTreeSet::from([i.id.clone()]);
            }
        }
        self.changed(before);
    }
    pub fn toggle_cursor(&mut self) {
        let before = self.selected.clone();
        if let Some(id) = self.cursor.clone() {
            if !self.selected.remove(&id) {
                if self.mode == Mode::Single {
                    self.selected.clear();
                }
                self.selected.insert(id);
            }
        }
        self.cancel();
        self.changed(before);
    }
    pub fn navigate(&mut self, direction: super::input::Direction, modifiers: u32) {
        use super::input::Direction as D;
        if self.items.is_empty() || self.mode == Mode::None {
            return;
        }
        let row_major = !matches!(direction, D::Up | D::Down);
        let mut ordered = self.items.iter().collect::<Vec<_>>();
        if !row_major {
            ordered.sort_by_key(|i| (i.order.0, i.order.2, i.order.1));
        }
        let reverse = matches!(direction, D::Left | D::Up | D::End);
        let current = self
            .cursor
            .as_ref()
            .and_then(|id| ordered.iter().position(|i| &i.id == id));
        let index = match direction {
            D::Next => current.map_or(0, |i| (i + 1) % ordered.len()),
            D::Previous => current
                .unwrap_or(0)
                .checked_sub(1)
                .unwrap_or(ordered.len() - 1),
            D::Home => 0,
            D::End => ordered.len() - 1,
            _ => current
                .map(|at| {
                    if matches!(direction, D::Left | D::Up) {
                        at.saturating_sub(1)
                    } else {
                        (at + 1).min(ordered.len() - 1)
                    }
                })
                .unwrap_or(if reverse { ordered.len() - 1 } else { 0 }),
        };
        let id = ordered[index].id.clone();
        // Shift+Tab reverses direction without extending the selection.
        let modifiers = if matches!(direction, D::Next | D::Previous) {
            0
        } else {
            modifiers
        };
        self.choose(&id, modifiers, matches!(direction, D::Home | D::End));
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    /// Where the button went down. The first motion that starts a drag may be far from there.
    pub fn pressed_at(&self) -> Option<[f64; 2]> {
        self.gesture.as_ref().map(|gesture| gesture.start)
    }

    pub fn drag_candidate(&self) -> Option<String> {
        let g = self.gesture.as_ref()?;
        (g.button == 1 && g.moved && g.band.is_none())
            .then(|| g.hit.clone())
            .flatten()
    }
    pub fn context_target(&self, point: [f64; 2]) -> Option<String> {
        let g = self.gesture.as_ref()?;
        (!g.moved && g.button == 3 && self.hit(point) == g.hit)
            .then(|| g.hit.clone())
            .flatten()
    }
    pub fn click_target(&self, point: [f64; 2]) -> Option<String> {
        let g = self.gesture.as_ref()?;
        (!g.moved && g.button == 1 && self.hit(point) == g.hit)
            .then(|| g.hit.clone())
            .flatten()
    }
    pub fn band(&self) -> Option<Rect> {
        self.gesture.as_ref().and_then(|g| g.band)
    }
    pub fn status(&self) -> serde_json::Value {
        json!({"selected":self.selected,"anchor":self.anchor,"cursor":self.cursor,"revision":self.revision,"notifications":self.notifications,"gesture":self.gesture.as_ref().map(|g|if g.band.is_some(){"rubber-band"}else if g.moved{"icon-drag"}else{"pressed"}),"band":self.band().map(|b|[b.x,b.y,b.width,b.height])})
    }
}

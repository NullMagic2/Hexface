//! Desktop controls composed of the installed toolkit's native buttons, boxes and entries.
use super::Result;
use hextk::{
    BoxOrientation, Button, Entry, OwnedWidget, ToggleButton, WidgetBox, WidgetObject,
    adjustment::{Adjustment, AdjustmentSnapshot},
    gdk_window::GdkGravity,
    menu::Menu,
    signal::Signal,
    widget::{WidgetError, WidgetState},
    widget_box::WidgetBoxChildId,
};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::{Rc, Weak},
};
macro_rules! object {
    ($ty:ty,$inner:expr) => {
        impl WidgetObject for $ty {
            fn widget_state(&self) -> WidgetState {
                self.widget()
            }
            fn show_all_children(&self) -> std::result::Result<Vec<OwnedWidget>, WidgetError> {
                ($inner)(self).show_all_children()
            }
        }
    };
}
#[derive(Clone)]
pub struct MenuButton(ToggleButton, Rc<RefCell<Option<Menu>>>);
impl MenuButton {
    pub fn new() -> Self {
        let button = ToggleButton::new("");
        let menu = Rc::new(RefCell::new(None::<Menu>));
        let current = menu.clone();
        let weak = button.downgrade();
        let _ = button.connect_clicked(move |_| {
            if let Some(button) = weak.upgrade() {
                let popup = current.borrow().clone();
                if let Some(menu) = popup {
                    let _ = menu.popup_at_widget(
                        button.widget(),
                        GdkGravity::SouthWest,
                        GdkGravity::NorthWest,
                    );
                }
                let _ = button.set_active(false);
            }
        });
        Self(button, menu)
    }
    pub fn body(&self) -> ToggleButton {
        self.0.clone()
    }
    pub fn widget(&self) -> WidgetState {
        self.0.widget().clone()
    }
    pub fn set_popup(&self, m: Option<&Menu>) -> Result<()> {
        self.1.replace(m.cloned());
        Ok(())
    }
    pub fn set_caption(&self, s: &str) -> Result<()> {
        self.0.set_label(s)?;
        Ok(())
    }
    pub fn set_child(&self, o: Option<&OwnedWidget>) -> Result<()> {
        self.0.button().set_child(o)?;
        Ok(())
    }
}
object!(MenuButton, |b: &MenuButton| b.0.clone());
#[derive(Clone)]
pub struct SpinButton(Rc<Number>);
struct Number {
    root: WidgetBox,
    entry: Entry,
    adjustment: Adjustment,
    digits: Cell<u32>,
    sync: Cell<bool>,
}
pub struct Change {
    pub adjustment: AdjustmentSnapshot,
}
impl Number {
    fn refresh(&self) -> Result<()> {
        let digits = self.digits.get() as usize;
        self.sync.set(true);
        let r = self
            .entry
            .set_text(&format!("{:.*}", digits, self.adjustment.get_value()));
        self.sync.set(false);
        r?;
        Ok(())
    }
}
impl SpinButton {
    pub fn widget(&self) -> WidgetState {
        self.0.root.widget()
    }
    pub fn new(a: Option<Adjustment>, step: f64, digits: u32) -> Result<Self> {
        let a = match a {
            Some(a) => a,
            None => Adjustment::new(0., 0., 100., step, 10., 0.)?,
        };
        let root = WidgetBox::new(BoxOrientation::Horizontal, 2);
        let entry = Entry::new("")?;
        let state = Rc::new(Number {
            root,
            entry,
            adjustment: a,
            digits: Cell::new(digits.min(12)),
            sync: Cell::new(false),
        });
        state.entry.widget().set_size_request(68, -1)?;
        for (label, delta) in [("−", -1.), ("+", 1.)] {
            let b = Button::new(label);
            let weak = Rc::downgrade(&state);
            b.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    let a = &s.adjustment;
                    let _ = a.set_value(a.get_value() + delta * a.get_step_increment());
                    let _ = s.refresh();
                }
            })?;
            state.root.pack_start(OwnedWidget::new(b), false, true, 0)?;
            if delta < 0. {
                state
                    .root
                    .pack_start(OwnedWidget::new(state.entry.clone()), true, true, 0)?;
            }
        }
        state.refresh()?;
        let weak = Rc::downgrade(&state);
        state.entry.editable().connect_text_changed(move |_| {
            if let Some(s) = weak.upgrade().filter(|s| !s.sync.get()) {
                if let Ok(v) = s.entry.editable().text().parse::<f64>() {
                    if v.is_finite() {
                        let _ = s.adjustment.set_value(v);
                    }
                }
            }
        });
        Ok(Self(state))
    }
    pub fn with_range(lo: f64, hi: f64, step: f64) -> Result<Self> {
        Self::new(
            Some(Adjustment::new(lo, lo, hi, step, 10. * step, 0.)?),
            step,
            (-step.log10()).ceil() as u32,
        )
    }
    pub fn entry(&self) -> Entry {
        self.0.entry.clone()
    }
    pub fn update(&self) -> Result<()> {
        let v = self.value_as_int()?;
        self.set_value(v.into())
    }
    pub fn value(&self) -> f64 {
        self.0.adjustment.get_value()
    }
    pub fn value_as_int(&self) -> Result<i32> {
        let v = self.0.entry.editable().text().parse::<f64>()?;
        let a = &self.0.adjustment;
        if !v.is_finite() || v < a.get_lower() || v > a.get_upper() {
            return Err(io::Error::other("Number outside allowed range").into());
        }
        Ok(v.round() as i32)
    }
    pub fn set_value(&self, v: f64) -> Result<()> {
        self.0.adjustment.set_value(v)?;
        self.0.refresh()
    }
    pub fn set_range(&self, lo: f64, hi: f64) -> Result<()> {
        let a = &self.0.adjustment;
        if lo > a.get_upper() {
            a.set_upper(hi)?;
        }
        a.set_lower(lo)?;
        a.set_upper(hi)?;
        self.0.refresh()
    }
    pub fn set_digits(&self, d: u32) -> Result<()> {
        self.0.digits.set(d.min(12));
        self.0.refresh()
    }
    pub fn connect_value_changed(&self, f: impl Fn(&Change) + 'static) {
        self.0
            .adjustment
            .connect_value_changed(move |a| f(&Change { adjustment: *a }));
    }
}
object!(SpinButton, |s: &SpinButton| s.0.root.clone());

#[derive(Clone)]
pub struct ListBox(Rc<List>);
struct List {
    root: WidgetBox,
    rows: RefCell<Vec<Row>>,
    selection: Cell<Option<WidgetBoxChildId>>,
    selected: Signal<Option<Row>>,
    activated: Signal<Row>,
}
#[derive(Clone)]
pub struct Row {
    button: Button,
    id: WidgetBoxChildId,
    list: Weak<List>,
}
impl Row {
    pub fn widget(&self) -> WidgetState {
        self.button.widget().clone()
    }
    pub fn index(&self) -> i32 {
        self.list
            .upgrade()
            .and_then(|l| l.rows.borrow().iter().position(|r| r.id == self.id))
            .map_or(-1, |n| n as i32)
    }
}
pub struct WeakList(Weak<List>);
impl WeakList {
    pub fn upgrade(&self) -> Option<ListBox> {
        self.0.upgrade().map(ListBox)
    }
}
impl ListBox {
    pub fn new() -> Self {
        Self(Rc::new(List {
            root: WidgetBox::new(BoxOrientation::Vertical, 1),
            rows: Default::default(),
            selection: Cell::new(None),
            selected: Signal::new(),
            activated: Signal::new(),
        }))
    }
    pub fn widget(&self) -> WidgetState {
        self.0.root.widget()
    }
    pub fn downgrade(&self) -> WeakList {
        WeakList(Rc::downgrade(&self.0))
    }
    pub fn insert(&self, o: OwnedWidget, index: i32) -> Result<()> {
        let b = Button::new("");
        b.set_child(Some(&o))?;
        let id = self
            .0
            .root
            .pack_start(OwnedWidget::new(b.clone()), false, true, 0)?;
        let weak = self.downgrade();
        b.connect_clicked(move |_| {
            if let Some(list) = weak.upgrade() {
                let row = list.0.rows.borrow().iter().find(|r| r.id == id).cloned();
                if let Some(r) = row {
                    if list.0.selection.get() == Some(r.id) {
                        list.0.activated.emit(&r)
                    } else {
                        let _ = list.select_row(Some(&r));
                    }
                }
            }
        })?;
        let mut rows = self.0.rows.borrow_mut();
        let idx = (index as usize).min(rows.len());
        if idx < rows.len() {
            self.0.root.reorder_child(id, index)?;
        }
        rows.insert(
            idx,
            Row {
                button: b,
                id,
                list: Rc::downgrade(&self.0),
            },
        );
        Ok(())
    }
    pub fn remove(&self, r: &Row) -> Result<()> {
        self.0.root.remove(r.id)?;
        self.0.rows.borrow_mut().retain(|v| v.id != r.id);
        if self.0.selection.get() == Some(r.id) {
            self.0.selection.set(None);
        }
        Ok(())
    }
    pub fn row_at_index(&self, i: i32) -> Option<Row> {
        self.0.rows.borrow().get(i as usize).cloned()
    }
    pub fn select_row(&self, r: Option<&Row>) -> Result<()> {
        let id = r.map(|r| r.id);
        if self.0.selection.get() != id {
            if let Some(old) = self.selected_row() {
                old.widget().get_style_context()?.remove_class("selected");
            }
            if let Some(r) = r {
                r.widget().get_style_context()?.add_class("selected")?;
            }
            self.0.selection.set(id);
            self.0.selected.emit(&r.cloned());
        }
        Ok(())
    }
    pub fn selected_row(&self) -> Option<Row> {
        let id = self.0.selection.get()?;
        self.0.rows.borrow().iter().find(|r| r.id == id).cloned()
    }
    pub fn connect_row_selected(&self, f: impl Fn(&Option<Row>) + 'static) {
        self.0.selected.connect(f);
    }
    pub fn connect_row_activated(&self, f: impl Fn(&Row) + 'static) {
        self.0.activated.connect(f);
    }
}
object!(ListBox, |s: &ListBox| s.0.root.clone());

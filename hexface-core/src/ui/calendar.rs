//! Panel month view with ISO week numbers and month navigation.
use super::Result;
use crate::local_time::CivilDate;
use hextk::{
    BoxOrientation, Button, Label, OwnedWidget, WidgetBox, WidgetObject,
    widget::{WidgetError, WidgetState},
};
use std::{cell::Cell, rc::Rc};
#[derive(Clone, Copy)]
pub struct Date {
    pub year: u32,
    pub month: u32,
    pub day: u32,
}
#[derive(Clone)]
pub struct Calendar(Rc<Month>);
struct Month {
    root: WidgetBox,
    heading: Label,
    days: Label,
    date: Cell<Date>,
    marked: Cell<Option<u32>>,
}
impl WidgetObject for Calendar {
    fn widget_state(&self) -> WidgetState {
        self.widget()
    }
    fn show_all_children(&self) -> std::result::Result<Vec<OwnedWidget>, WidgetError> {
        self.0.root.show_all_children()
    }
}
impl Calendar {
    pub fn new() -> Result<Self> {
        let root = WidgetBox::new(BoxOrientation::Vertical, 4);
        let heading = Label::new("");
        let days = Label::new("");
        let header = WidgetBox::new(BoxOrientation::Horizontal, 4);
        let view = Self(Rc::new(Month {
            root,
            heading,
            days,
            date: Cell::new(Date {
                year: 1970,
                month: 0,
                day: 1,
            }),
            marked: Cell::new(None),
        }));
        for delta in [-1i32, 1] {
            let b = Button::new(if delta < 0 { "‹" } else { "›" });
            let weak = Rc::downgrade(&view.0);
            b.connect_clicked(move |_| {
                if let Some(m) = weak.upgrade() {
                    let view = Self(m);
                    let d = view.date();
                    let index = d.year as i32 * 12 + d.month as i32 + delta;
                    if (12..120000).contains(&index) {
                        let _ = view.select_month((index % 12) as u32, (index / 12) as u32);
                    }
                }
            })?;
            header.pack_start(OwnedWidget::new(b), false, true, 0)?;
            if delta < 0 {
                header.pack_start(OwnedWidget::new(view.0.heading.clone()), true, true, 0)?;
            }
        }
        view.0
            .root
            .pack_start(OwnedWidget::new(header), false, true, 0)?;
        view.0
            .root
            .pack_start(OwnedWidget::new(view.0.days.clone()), true, true, 0)?;
        view.refresh()?;
        Ok(view)
    }
    pub fn widget(&self) -> WidgetState {
        self.0.root.widget()
    }
    pub fn date(&self) -> Date {
        self.0.date.get()
    }
    pub fn select_month(&self, month: u32, year: u32) -> Result<()> {
        if month > 11 || !(1..=9999).contains(&year) {
            return Err("Invalid month".into());
        }
        self.0.marked.set(None);
        self.0.date.set(Date {
            year,
            month,
            day: 1,
        });
        self.refresh()
    }
    pub fn select_day(&self, day: u32) -> Result<()> {
        self.0.date.set(Date { day, ..self.date() });
        self.refresh()
    }
    pub fn clear_marks(&self) -> Result<()> {
        self.0.marked.set(None);
        self.refresh()
    }
    pub fn mark_day(&self, day: u32) -> Result<()> {
        self.0.marked.set(Some(day));
        self.refresh()
    }
    fn refresh(&self) -> Result<()> {
        let d = self.date();
        let first = CivilDate {
            year: d.year.into(),
            month: d.month + 1,
            day: 1,
        };
        let monday = first.days_since_epoch() - i64::from((first.weekday() + 6) % 7);
        self.0
            .heading
            .set_text(format!("{:04} · {:02}", d.year, d.month + 1))?;
        let mut label = String::from("Wk  Mo  Tu  We  Th  Fr  Sa  Su");
        for week in 0..6 {
            let start = monday + week * 7;
            let thursday = CivilDate::from_days_since_epoch(start + 3);
            let jan = CivilDate {
                year: thursday.year,
                month: 1,
                day: 1,
            };
            if start
                > first.days_since_epoch()
                    + i64::from(CivilDate::month_length(first.year, first.month))
                    - 1
            {
                break;
            }
            label.push_str(&format!(
                "\n{:02}",
                (start + 3 - jan.days_since_epoch()) / 7 + 1
            ));
            for day in start..start + 7 {
                let v = CivilDate::from_days_since_epoch(day);
                if v.month != first.month {
                    label.push_str("    ")
                } else if Some(v.day) == self.0.marked.get() {
                    label.push_str(&format!("[{:02}]", v.day))
                } else {
                    label.push_str(&format!("  {:02}", v.day))
                }
            }
        }
        self.0.days.set_text(label)?;
        Ok(())
    }
}

//! Per-user Start preferences live next to the other panel policy files.
//! Pins are desktop IDs, never cached launch commands.
use super::*;
use crate::scale::Scale;
use serde_json::{Value, json};

#[derive(Clone)]
pub(super) struct Preferences {
    pub accent: usize,
    pub opacity: i32,
    pub blur: i32,
    pub pins: Option<Vec<String>>,
}
impl Preferences {
    pub fn load(app: &App) -> Self {
        let data = crate::panel_applications::read_bounded(
            &app.config.with_extension("start.json"),
            65536,
        )
        .ok()
        .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
        .unwrap_or_default();
        Self {
            accent: data["accent"].as_u64().unwrap_or(0).min(2) as usize,
            opacity: data["opacity"].as_i64().unwrap_or(67).clamp(48, 100) as i32,
            blur: data["blur"].as_i64().unwrap_or(28).clamp(0, 60) as i32,
            pins: data["pins"].as_array().map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            }),
        }
    }
    fn save(&self, app: &App) -> Result<()> {
        let value =
            json!({"accent":self.accent,"opacity":self.opacity,"blur":self.blur,"pins":self.pins});
        crate::display_scaling::replace_private_file(
            &app.config.with_extension("start.json"),
            &serde_json::to_vec(&value)?,
        )?;
        Ok(())
    }
}
impl Item {
    pub(super) fn id(&self) -> String {
        if let Action::Desktop(id) = &self.action {
            id.clone()
        } else {
            format!("hexface:{}", self.name)
        }
    }
}
impl View {
    pub(super) fn toggle_pin(&self, i: usize) -> Result<()> {
        let Some(app) = self.app.upgrade() else {
            return Ok(());
        };
        let Some(id) = self
            .filtered
            .borrow()
            .get(self.page.get() * self.layout.get().capacity() + i)
            .copied()
        else {
            return Ok(());
        };
        let mut pins = self.pinned.borrow().clone();
        if pins.contains(&id) {
            pins.retain(|&n| n != id)
        } else {
            pins.push(id)
        }
        let mut prefs = self.prefs.borrow().clone();
        prefs.pins = Some(pins.iter().map(|&n| self.items[n].id()).collect());
        prefs.save(&app)?;
        self.prefs.replace(prefs);
        self.pinned.replace(pins);
        self.filter()
    }
    pub(super) fn setup_preferences(self: &Rc<Self>) -> Result<()> {
        let panel = WidgetBox::new(BoxOrientation::Vertical, 8);
        let row = WidgetBox::new(BoxOrientation::Horizontal, 8);
        let prefs = self.prefs.borrow().clone();
        let opacity = Scale::horizontal_with_range(48., 100., 1.)?;
        let blur = Scale::horizontal_with_range(0., 60., 1.)?;
        for (label, scale, value) in [
            ("Opacity", &opacity, prefs.opacity),
            ("Blur", &blur, prefs.blur),
        ] {
            let line = WidgetBox::new(BoxOrientation::Horizontal, 8);
            let title = Label::new(label);
            title.widget().set_size_request(86, 34);
            add(&line, OwnedWidget::new(title), false)?;
            settings_access::name(&scale.widget(), label)?;
            scale.set_digits(0);
            scale.set_value(value as f64)?;
            add(&line, OwnedWidget::new(scale.clone()), true)?;
            add(&panel, OwnedWidget::new(line), false)?;
        }
        for (i, name) in ["Berry", "Violet", "Frost"].into_iter().enumerate() {
            let b = Button::new(name);
            b.widget().set_size_request(92, 36);
            on_click(&b, self, move |v| {
                v.prefs.borrow_mut().accent = i;
                let _ = crate::theme::set_accent(
                    crate::panel_navigation::verano::accent_for_choice(i),
                );
                v.paint_tabs()
            })?;
            add(&row, OwnedWidget::new(b), true)?;
        }
        let done = Button::new("Done");
        done.widget().set_size_request(92, 36);
        on_click(&done, self, |v| v.toggle_preferences())?;
        add(&row, OwnedWidget::new(done), true)?;
        add(&panel, OwnedWidget::new(row), false)?;
        let id = self.root.put(&OwnedWidget::new(panel.clone()), 0, 0)?;
        self.controls_layout
            .borrow_mut()
            .push((Slot::Preferences, id, panel.widget()));
        self.controls.replace(Some((panel, opacity, blur)));
        Ok(())
    }
    pub(super) fn toggle_preferences(self: &Rc<Self>) -> Result<()> {
        let Some(app) = self.app.upgrade() else {
            return Ok(());
        };
        let controls = self.controls.borrow();
        let Some((panel, alpha, blur)) = controls.as_ref() else {
            return Ok(());
        };
        let editing = !panel.widget().is_visible();
        if editing {
            for tile in &self.tiles {
                tile.button.widget().hide()?;
            }
            self.more.widget().hide()?;
            self.empty.widget().hide()?;
            panel.widget().show_all()?;
            alpha.widget().grab_focus()?;
        } else {
            let mut prefs = self.prefs.borrow().clone();
            prefs.opacity = alpha.value().round() as i32;
            prefs.blur = blur.value().round() as i32;
            prefs.save(&app)?;
            self.background.replace(glass::background(
                &self.layout.get(),
                &self.placement.borrow(),
                prefs.opacity as f32 / 100.,
                prefs.blur,
                app.display.is_wayland(),
            )?);
            self.prefs.replace(prefs);
            panel.widget().hide()?;
            self.display()?;
            self.tabs[self.tab.get()].widget().grab_focus()?;
            self.root.widget().queue_draw()?;
        }
        Ok(())
    }
}

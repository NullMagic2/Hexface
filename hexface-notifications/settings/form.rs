//! Keep drafts separate from incoming Xfconf values. An apply writes only
//! changed properties, with the original value as a conflict check.
use super::*;
use prefs::*;
#[derive(Clone, Copy)]
enum Kind {
    Flag(bool),
    Number(u32, u32, u32),
    Choice(&'static [&'static str], usize),
    Pattern,
}
pub(super) struct Field {
    key: &'static str,
    initial: V,
    read: Box<dyn Fn() -> Result<V>>,
}
impl Ui {
    pub(super) fn form_changed(&self) -> Result<bool> {
        for f in self.fields.borrow().iter() {
            if (f.read)()? != f.initial {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn field(&self, root: &WidgetBox, key: &'static str, title: &str, kind: Kind) -> Result<()> {
        let row = line();
        let values = self.values.borrow();
        let old = values.get(key);
        let (widget, read): (OwnedWidget, Box<dyn Fn() -> Result<V>>) = match kind {
            Kind::Flag(default) => {
                let b = CheckButton::new(title);
                b.set_active(if let Some(V::Bool(v)) = old {
                    *v
                } else {
                    default
                })?;
                if key == "/mute-sounds"
                    && !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                        .any(|d| d.is_absolute() && d.join("pw-play").is_file())
                {
                    b.widget().set_sensitive(false)?;
                    label(&row, "Sound unavailable without pw-play")?;
                }
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::Bool(b.is_active()))),
                )
            }
            Kind::Number(min, max, default) => {
                let b = SpinButton::with_range(min as f64, max as f64, 1.)?;
                b.set_value(number(old).unwrap_or(default).clamp(min, max) as f64)?;
                let signed = matches!(old, Some(V::I32(_)));
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || {
                        let n = b.value_as_int()?;
                        Ok(if signed { V::I32(n) } else { V::U32(n as u32) })
                    }),
                )
            }
            Kind::Pattern => {
                let b = Entry::new(if let Some(V::String(v)) = old {
                    v
                } else {
                    "%a %H:%M:%S"
                })?;
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::String(b.get_text()?))),
                )
            }
            Kind::Choice(names, default) => {
                let b = ComboBoxText::new()?;
                for id in names {
                    let name = match *id {
                        "iso8601" => "ISO 8601".into(),
                        _ => {
                            let mut s = id.replace('-', " ");
                            s[..1].make_ascii_uppercase();
                            s
                        }
                    };
                    b.append(Some(id), &name)?;
                }
                let chosen = match old {
                    Some(V::String(s)) if names.contains(&s.as_str()) => s.clone(),
                    _ => names
                        .get(number(old).map(|v| v as usize).unwrap_or(default))
                        .unwrap_or(&names[default])
                        .to_string(),
                };
                b.set_active_id(Some(&chosen))?;
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::String(b.get_active_id().ok_or("Choose an option")?))),
                )
            }
        };
        let state = widget.widget_state();
        state.set_name(Some(&format!("notify-{}", &key[1..])))?;
        settings_access::name(&state, title)?;
        if !matches!(kind, Kind::Flag(_)) {
            label(&row, title)?
        }
        add(&row, widget, true)?;
        add(root, OwnedWidget::new(row), false)?;
        self.fields.borrow_mut().push(Field {
            key,
            initial: read()?,
            read,
        });
        Ok(())
    }
    pub(super) fn form(
        self: &Rc<Self>,
        page: Page,
        root: &WidgetBox,
        actions: &WidgetBox,
    ) -> Result<()> {
        use Kind::*;
        self.baseline.replace(self.values.borrow().clone());
        let specs = match page {
            Page::Behavior => vec![
                ("/do-not-disturb", "Do Not Disturb", Flag(false)),
                (
                    "/gauge-ignores-dnd",
                    "Show level bars, such as brightness, during Do Not Disturb",
                    Flag(true),
                ),
                ("/mute-sounds", "Mute notification sounds", Flag(false)),
            ],
            _ => vec![
                ("/log-max-size-enabled", "Limit the list", Flag(true)),
                (
                    "/log-max-size",
                    "Maximum entries",
                    Number(1, 1_000_000, 1000),
                ),
                ("/date-time-format", "Time format", Choice(TIMES, 0)),
                ("/date-time-custom-format", "Custom format", Pattern),
            ],
        };
        for (key, title, kind) in specs {
            self.field(root, key, title, kind)?
        }
        if page == Page::Logging {
            label(
                root,
                "Lowering the limit removes older entries. An invalid custom date format uses the local default.",
            )?
        }
        self.button(actions, "notify-apply", "Apply", |ui| ui.apply(false))?;
        if page != Page::Logging {
            self.button(actions, "notify-preview", "Apply and preview", |ui| {
                ui.apply(true)
            })?;
        }
        self.button(actions, "notify-reload", "Reload", |ui| {
            ui.redraw();
            Ok(())
        })?;
        self.button(actions, "notify-reset", "Reset page", |ui| {
            let changes = ui
                .fields
                .borrow()
                .iter()
                .filter(|f| ui.baseline.borrow().contains_key(f.key))
                .map(|f| (f.key, None))
                .collect();
            ui.send(Job::Save(ui.baseline.borrow().clone(), changes, false))
        })
    }
    fn apply(&self, preview: bool) -> Result<()> {
        let mut changes = Vec::new();
        for f in self.fields.borrow().iter() {
            let value = (f.read)()?;
            if value != f.initial {
                changes.push((f.key, Some(value)))
            }
        }
        self.send(Job::Save(self.baseline.borrow().clone(), changes, preview))
    }
}

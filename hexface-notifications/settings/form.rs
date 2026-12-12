//! Keep drafts separate from incoming Xfconf values. An apply writes only
//! changed properties, with the original value as a conflict check.
use super::*;
use prefs::*;
#[derive(Clone, Copy)]
enum Kind {
    Flag(bool),
    Number(u32, u32, u32),
    Opacity,
    Choice(&'static [&'static str], usize),
    Theme,
    Pattern,
}
pub(super) struct Field {
    key: &'static str,
    initial: V,
    read: Box<dyn Fn() -> Result<V>>,
}
fn choices(app: &App) -> BTreeSet<String> {
    let mut found = BTreeSet::from(["Default".to_owned()]);
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".themes"));
    for root in home
        .into_iter()
        .chain(app.directories.data.iter().map(|d| d.join("themes")))
    {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                if let Ok(name) = entry.file_name().into_string()
                    && name.len() <= 128
                    && !name.chars().any(char::is_control)
                    && entry
                        .path()
                        .join("xfce-notify-4.0/gtk.css")
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.len() <= 65536)
                {
                    found.insert(name);
                }
            }
        }
    }
    found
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
                let signed =
                    matches!(old, Some(V::I32(_))) || old.is_none() && key == "/expire-timeout";
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || {
                        let n = b.value_as_int()?;
                        Ok(if signed { V::I32(n) } else { V::U32(n as u32) })
                    }),
                )
            }
            Kind::Opacity => {
                let b = SpinButton::with_range(10., 100., 1.)?;
                b.set_value(
                    if let Some(V::Double(v)) = old
                        && v.is_finite()
                    {
                        (v * 100.).round().clamp(10., 100.)
                    } else {
                        90.
                    },
                )?;
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::Double(b.value_as_int()? as f64 / 100.))),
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
            Kind::Choice(_, _) | Kind::Theme => {
                let b = ComboBoxText::new()?;
                let chosen = if let Kind::Choice(names, default) = kind {
                    for id in names {
                        let name = match *id {
                            "full" => "All content".into(),
                            "icon-summary" => "Icon and summary".into(),
                            "icon-appname" => "Icon and application".into(),
                            "not-fully-shown" => "Hidden or redacted alerts".into(),
                            "iso8601" => "ISO 8601".into(),
                            _ => {
                                let mut s = id.replace('-', " ");
                                s[..1].make_ascii_uppercase();
                                s
                            }
                        };
                        b.append(Some(id), &name)?;
                    }
                    match old {
                        Some(V::String(s)) if names.contains(&s.as_str()) => s.clone(),
                        _ => names
                            .get(number(old).map(|v| v as usize).unwrap_or(default))
                            .unwrap_or(&names[default])
                            .to_string(),
                    }
                } else {
                    let current = match old {
                        Some(V::String(s)) if !s.is_empty() => s.clone(),
                        _ => "Default".into(),
                    };
                    let app = self.app.upgrade().ok_or("Settings closed")?;
                    let themes = choices(&app);
                    if !themes.contains(&current) {
                        b.append(
                            Some(&current),
                            &format!("{} (missing)", recent::plain(&current, 36)),
                        )?;
                    }
                    for theme in themes {
                        b.append(Some(&theme), &theme)?;
                    }
                    current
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
            Page::Appearance => vec![
                ("/theme", "Theme", Theme),
                ("/show-notifications-on", "Show on", Choice(OUTPUT, 0)),
                ("/notify-location", "Position", Choice(POSITION, 2)),
                ("/notification-display-fields", "Display", Choice(FIELDS, 0)),
                ("/initial-opacity", "Opacity (%)", Opacity),
                ("/min-width-enabled", "Set a minimum width", Flag(false)),
                ("/min-width", "Minimum width", Number(120, 1600, 150)),
                (
                    "/show-text-with-gauge",
                    "Show text with progress bars",
                    Flag(false),
                ),
            ],
            Page::Behavior => vec![
                ("/do-not-disturb", "Do Not Disturb", Flag(false)),
                (
                    "/gauge-ignores-dnd",
                    "Allow progress bars during quiet mode",
                    Flag(true),
                ),
                ("/mute-sounds", "Mute notification sounds", Flag(false)),
                (
                    "/expire-timeout-enabled",
                    "Automatically dismiss alerts",
                    Flag(true),
                ),
                ("/expire-timeout", "Timeout (seconds)", Number(0, 86400, 10)),
                (
                    "/expire-timeout-allow-override",
                    "Allow applications to change the timeout",
                    Flag(true),
                ),
                ("/do-fadeout", "Fade out", Flag(true)),
                ("/do-slideout", "Slide out", Flag(false)),
            ],
            _ => vec![
                (
                    "/notification-log",
                    "Save notification history",
                    Flag(false),
                ),
                ("/log-level", "Save", Choice(LEVEL, 0)),
                ("/log-level-apps", "Applications", Choice(APPS, 0)),
                ("/log-max-size-enabled", "Limit saved history", Flag(true)),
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

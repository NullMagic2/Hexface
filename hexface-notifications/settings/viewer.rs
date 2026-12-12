//! Identity follows the log ID and the sending application, never a row index.
use super::*;
use prefs::{DENIED, EXCLUDED, KNOWN, MUTED, membership, names};

impl Ui {
    fn change_sender(&self, id: &str, list: &'static str, present: bool) -> Result<()> {
        let before = self.values.borrow().clone();
        if !names(&before, KNOWN)?.iter().any(|v| v == id) {
            return Err("Application no longer registered".into());
        }
        let mut changes = Vec::new();
        for key in [KNOWN, MUTED, DENIED, EXCLUDED] {
            if (list == KNOWN || list == key)
                && let Some(v) = membership(&before, key, id, present)?
            {
                changes.push((key, Some(v)))
            }
        }
        self.send(Job::Save(before, changes, false))
    }
    pub(super) fn applications(self: &Rc<Self>, root: &WidgetBox) -> Result<()> {
        let app = self.app.upgrade().ok_or("Settings closed")?;
        let v = self.values.borrow();
        let ids = names(&v, KNOWN)?;
        if ids.is_empty() {
            return label(
                root,
                "Applications appear here after they send a notification.",
            );
        }
        let installed = DesktopAppRegistry::new(&app.directories)
            .applications()
            .into_iter()
            .map(|a| (a.id.trim_end_matches(".desktop").to_owned(), a))
            .collect::<BTreeMap<_, _>>();
        let scale = self.view.widget().get_scale_factor()?;
        let controls = [
            (MUTED, "Muted", names(&v, MUTED)?),
            (DENIED, "Allow critical", names(&v, DENIED)?),
            (EXCLUDED, "Save history", names(&v, EXCLUDED)?),
        ];
        for id in ids {
            let desktop = installed.get(id.strip_suffix(".desktop").unwrap_or(&id));
            let title = desktop.map(|a| a.name.as_str()).unwrap_or(&id);
            let icon = desktop.and_then(|a| a.icon.as_deref()).unwrap_or("");
            let row = line();
            if let Ok(i) = history_icon(&app, icon, 24, scale) {
                add(&row, OwnedWidget::new(i), false)?
            }
            let count = if self.owner.borrow().is_none() || self.failed.get() {
                "History unavailable".into()
            } else if self.pending.get() {
                "Counting…".into()
            } else {
                format!(
                    "{} saved",
                    self.counts.borrow().get(&id).copied().unwrap_or_default()
                )
            };
            let name = Label::new(format!("{}   ·   {count}", recent::plain(title, 50)));
            name.widget().set_tooltip_text(Some(&id))?;
            add(&row, OwnedWidget::new(name), true)?;
            let sender = id.clone();
            self.button(&row, "notify-remove-app", "Remove…", move |ui| {
                let body = column();
                label(
                    &body,
                    &format!(
                        "Remove {} and reset its notification rules? Saved alerts will remain.",
                        recent::plain(&sender, 64)
                    ),
                )?;
                let actions = line();
                ui.button(&actions, "notify-cancel-remove", "Cancel", |u| {
                    u.redraw();
                    Ok(())
                })?;
                let sender = sender.clone();
                ui.button(&actions, "notify-confirm-remove", "Remove", move |u| {
                    u.change_sender(&sender, KNOWN, false)
                })?;
                add(&body, OwnedWidget::new(actions), false)?;
                // Queue the replacement so we never destroy a button during its callback.
                ui.removal.replace(Some(body));
                ui.redraw();
                Ok(())
            })?;
            add(root, OwnedWidget::new(row), false)?;
            let rules = line();
            for (key, title, entries) in &controls {
                let present = entries.contains(&id);
                let enable = if *key == MUTED { present } else { !present };
                let b = CheckButton::new(*title);
                b.widget().set_name(Some(&format!(
                    "notify-app-{}",
                    key.rsplit('/').next().unwrap_or("rule")
                )))?;
                b.set_active(enable)?;
                settings_access::name(&b.widget(), &format!("{id} · {title}"))?;
                let weak = Rc::downgrade(self);
                let sender = id.clone();
                let key = *key;
                b.connect_clicked(move |_| {
                    if let Some(u) = weak.upgrade()
                        && let Err(e) = u.change_sender(&sender, key, !present)
                    {
                        let _ = u.status.set_text(e.to_string());
                        u.redraw()
                    }
                })?;
                add(&rules, OwnedWidget::new(b), false)?;
            }
            add(root, OwnedWidget::new(rules), false)?;
        }
        Ok(())
    }
    pub(super) fn accept_rows(&self, cursor: String, rows: Vec<Row>, more: bool) {
        let mut current = self.rows.borrow_mut();
        if cursor.is_empty() {
            current.clear()
        } else if current.last().is_none_or(|r| r.id != cursor) {
            return;
        }
        let old = current.len();
        let mut known: BTreeSet<_> = current.iter().map(|r| r.id.clone()).collect();
        current.extend(rows.into_iter().filter(|r| known.insert(r.id.clone())));
        self.more.set(more && current.len() > old);
        self.selected.borrow_mut().retain(|id| known.contains(id));
        self.redraw()
    }
    pub(super) fn older(&self) -> Result<()> {
        if !self.pending.get()
            && self.more.get()
            && let Some(row) = self.rows.borrow().last()
        {
            self.fetch(row.id.clone())?;
        }
        Ok(())
    }
    fn edit(&self, method: &'static str) -> Result<()> {
        let ids = if matches!(method, "Delete" | "MarkRead") {
            let selected = self.selected.borrow();
            if selected.is_empty() {
                return Err("Select one or more notifications.".into());
            }
            selected.iter().cloned().collect()
        } else {
            Vec::new()
        };
        let owner = self.owner.borrow().clone().ok_or("History unavailable")?;
        self.send(Job::Edit(owner, method, ids))?;
        if self.confirm.replace(false) {
            self.redraw()
        }
        self.token.set(self.token.get().wrapping_add(1));
        self.pending.set(false);
        self.more.set(false);
        Ok(())
    }
    pub(super) fn history(self: &Rc<Self>, root: &WidgetBox, actions: &WidgetBox) -> Result<()> {
        if self.owner.borrow().is_none() {
            return label(
                root,
                "The history service is offline. This page will reconnect automatically.",
            );
        }
        if self.failed.get() {
            label(root, "Could not read history.")?;
            return self.button(actions, "notify-retry", "Retry", |u| u.refresh());
        }
        if self.confirm.get() {
            label(root, "Permanently delete all saved notifications?")?;
            let icons = CheckButton::new("Remove unused Hexface icons from the cache");
            icons.widget().set_name(Some("notify-clean-icons"))?;
            icons.set_active(self.cleanup.get())?;
            let weak = Rc::downgrade(self);
            icons.connect_toggled(move |change| {
                if let Some(ui) = weak.upgrade() {
                    ui.cleanup.set(change.current)
                }
            })?;
            add(root, OwnedWidget::new(icons.clone()), false)?;
            self.button(actions, "notify-cancel", "Cancel", |u| {
                u.confirm.set(false);
                u.redraw();
                Ok(())
            })?;
            return self.button(actions, "notify-confirm", "Clear history", move |u| {
                u.edit(if icons.is_active() {
                    "Clear"
                } else {
                    "ClearKeepIcons"
                })
            });
        }
        let app = self.app.upgrade().ok_or("Settings closed")?;
        let rows = self.rows.borrow();
        if rows.is_empty() {
            return label(
                root,
                if self.pending.get() {
                    "Loading history…"
                } else {
                    "No saved notifications. Choose Logging to change what is saved."
                },
            );
        }
        self.button(actions, "notify-mark", "Mark read", |u| u.edit("MarkRead"))?;
        self.button(actions, "notify-delete", "Delete", |u| u.edit("Delete"))?;
        self.button(actions, "notify-all", "Mark all read", |u| {
            u.edit("MarkAllRead")
        })?;
        self.button(actions, "notify-clear", "Clear…", |u| {
            u.cleanup.set(true);
            u.confirm.set(true);
            u.offset.set(Some(0.));
            u.redraw();
            Ok(())
        })?;
        let values = self.values.borrow();
        let pref = |key: &str, default: &'static str| match values.get(key) {
            Some(V::String(s)) => s.as_str(),
            _ => default,
        };
        let mode = pref("/date-time-format", "locale-default");
        let pattern = pref("/date-time-custom-format", "%a %H:%M:%S");
        let scale = self.view.widget().get_scale_factor()?;
        let now = recent::now();
        let today = recent::day(now);
        let mut day = None;
        for r in rows.iter() {
            let date = recent::day(r.seconds).unwrap_or_else(|| "Unknown date".into());
            if day.as_ref() != Some(&date) {
                label(
                    root,
                    if today.as_ref() == Some(&date) {
                        "Today"
                    } else {
                        &date
                    },
                )?;
                day = Some(date)
            }
            let row = line();
            let mark = CheckButton::new(if r.unread { "●" } else { "" });
            mark.widget().set_name(Some("notify-select"))?;
            mark.set_active(self.selected.borrow().contains(&r.id))?;
            let id = r.id.clone();
            let weak = Rc::downgrade(self);
            mark.connect_toggled(move |event| {
                if let Some(ui) = weak.upgrade() {
                    let mut selected = ui.selected.borrow_mut();
                    if event.current {
                        selected.insert(id.clone());
                    } else {
                        selected.remove(&id);
                    }
                }
            })?;
            let stamp = recent::stamp(r.seconds, now, mode, pattern);
            let hint = format!("{} · {}\n{}\n{}", r.app, stamp, r.summary, r.body);
            settings_access::name(
                &mark.widget(),
                &format!("{} · {hint}", if r.unread { "Unread" } else { "Read" }),
            )?;
            add(&row, OwnedWidget::new(mark), false)?;
            if let Ok(i) = history_icon(&app, &r.icon, 28, scale) {
                add(&row, OwnedWidget::new(i), false)?
            }
            let title = format!(
                "{}   ·   {}\n{}\n{}",
                recent::plain(&r.app, 34),
                stamp,
                recent::plain(&r.summary, 54),
                recent::plain(&r.body, 72)
            );
            let preview = Label::new(title);
            preview.set_line_wrap(true)?;
            preview.widget().set_tooltip_text(Some(&hint))?;
            add(&row, OwnedWidget::new(preview), true)?;
            add(root, OwnedWidget::new(row), false)?;
        }
        if self.more.get() {
            self.button(root, "notify-more", "Older notifications", |u| u.older())?
        }
        Ok(())
    }
}

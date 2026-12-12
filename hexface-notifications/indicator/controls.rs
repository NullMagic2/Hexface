use super::*;
use client::{FILTER, HIDE, LIMIT, PROMPT, READ, SIZE, TODAY};
use hex_toolkit::{
    CheckButton, ComboBoxText, SpinButton,
    xfconf::{XfconfChannel, XfconfValue as V},
};

impl Indicator {
    pub(super) fn clear(self: &Rc<Self>, app: &Rc<App>, owner: String) -> Result<()> {
        if self.state.borrow().options.skip_prompt {
            return self.send(app, Command::Clear(owner));
        }
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Delete all saved notifications? This cannot be undone.",
            )),
            false,
        )?;
        let cancel = Button::new("Cancel");
        let clear = Button::new("Clear history");
        clear
            .widget()
            .set_name(Some("notification-confirm-clear"))?;
        add(&root, OwnedWidget::new(cancel.clone()), false)?;
        add(&root, OwnedWidget::new(clear.clone()), false)?;
        let window = app.dialog("Clear notification history", &root)?;
        let w = window.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.widget().destroy();
            }
        })?;
        let (weak, host, w) = (Rc::downgrade(self), Rc::downgrade(app), window.downgrade());
        clear.connect_clicked(move |_| {
            if let (Some(i), Some(app), Some(w)) = (weak.upgrade(), host.upgrade(), w.upgrade()) {
                app.report(i.send(&app, Command::Clear(owner.clone())));
                w.widget().destroy();
            }
        })?;
        self.dialogs.borrow_mut().push(window);
        Ok(())
    }
    pub(super) fn about(&self, app: &Rc<App>) -> Result<()> {
        let root = column();
        let text = Label::new(&format!(
            "Hexface Notifications {}\nRecent alerts and Do Not Disturb\nMiddle-click the bell to switch quiet mode.",
            env!("CARGO_PKG_VERSION")
        ));
        text.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(text), false)?;
        let close = Button::new("Close");
        add(&root, OwnedWidget::new(close.clone()), false)?;
        let window = app.dialog("About Notifications", &root)?;
        let w = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.widget().destroy();
            }
        })?;
        self.dialogs.borrow_mut().push(window);
        Ok(())
    }
    pub(super) fn preferences(app: &Rc<App>, id: u64) -> Result<Window> {
        let root = column();
        let mut channel = XfconfChannel::connect_session("xfce4-notifyd")?;
        channel.refresh()?;
        let initial = Options::read(Some(&channel));
        let number =
            |name: &str, title: &str, min: f64, max: f64, value: f64| -> Result<SpinButton> {
                let spin = SpinButton::with_range(min, max, 1.)?;
                spin.widget().set_name(Some(name))?;
                spin.set_value(value)?;
                add(&root, OwnedWidget::new(Label::new(title)), false)?;
                add(&root, OwnedWidget::new(spin.clone()), false)?;
                Ok(spin)
            };
        let limit = number(
            "notification-limit",
            "Maximum entries (0 for unlimited)",
            0.,
            100.,
            initial.limit as f64,
        )?;
        let size = number(
            "notification-icon-size",
            "History icon size",
            8.,
            256.,
            initial.size as f64,
        )?;
        let check = |text: &str, value: bool| -> Result<CheckButton> {
            let c = CheckButton::new(text);
            c.set_active(value)?;
            add(&root, OwnedWidget::new(c.clone()), false)?;
            Ok(c)
        };
        let today = check("Only show today’s notifications", initial.today)?;
        let unread = check("Only show unread notifications", initial.unread_only)?;
        let hide = check("Hide the indicator when all are read", initial.hide)?;
        let skip = check("Clear without confirmation", initial.skip_prompt)?;
        let read = ComboBoxText::new()?;
        for (id, text) in [
            ("do-nothing", "Leave read status unchanged"),
            ("mark-shown-read", "Mark displayed entries read"),
            ("mark-all-read", "Mark all entries read"),
        ] {
            read.append(Some(id), text)?;
        }
        read.set_active_id(Some(&initial.read))?;
        add(
            &root,
            OwnedWidget::new(Label::new("When opening the menu")),
            false,
        )?;
        add(&root, OwnedWidget::new(read.clone()), false)?;
        let status = Label::new("These preferences apply to all notification indicators.");
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply");
        apply.widget().set_name(Some("notification-apply"))?;
        add(&root, OwnedWidget::new(apply.clone()), false)?;
        let window = app.dialog("Notification indicator preferences", &root)?;
        let (host, w) = (Rc::downgrade(app), window.downgrade());
        apply.connect_clicked(move |_| {
            let (Some(app), Some(w)) = (host.upgrade(), w.upgrade()) else {
                return;
            };
            let result = (|| -> Result<()> {
                let registry = hex_toolkit::panel_plugins::PanelPluginRegistry::load(
                    &hex_toolkit::panel_plugins::PanelPluginRegistry::path_for(&app.config),
                )?;
                if !registry
                    .instances
                    .iter()
                    .any(|item| item.id == id && item.settings == PluginSettings::Notifications)
                {
                    return Err("Indicator removed".into());
                }
                let mut c = XfconfChannel::connect_session("xfce4-notifyd")?;
                c.refresh()?;
                let mut current = Options::read(Some(&c));
                current.quiet = initial.quiet;
                current.format.clone_from(&initial.format);
                current.custom.clone_from(&initial.custom);
                if current != initial {
                    return Err(
                        "Indicator preferences changed. Reopen this window to reload them.".into(),
                    );
                }
                let values = [
                    (LIMIT, V::I32(limit.value_as_int()?)),
                    (SIZE, V::I32(size.value_as_int()?)),
                    (TODAY, V::Bool(today.is_active())),
                    (HIDE, V::Bool(hide.is_active())),
                    (PROMPT, V::Bool(skip.is_active())),
                    (
                        FILTER,
                        V::String(
                            if unread.is_active() {
                                "show-unread"
                            } else {
                                "show-all"
                            }
                            .into(),
                        ),
                    ),
                    (
                        READ,
                        V::String(read.get_active_id().ok_or("Choose a read policy")?),
                    ),
                ];
                let mut changes = Vec::new();
                for (key, mut value) in values {
                    if let (Some(V::U32(_)), V::I32(n)) = (c.cached(key), &value) {
                        value = V::U32(*n as u32);
                    }
                    if c.cached(key) != Some(&value) {
                        if c.is_locked(key)? {
                            return Err(format!("The preference {key} is locked").into());
                        }
                        changes.push((key, value));
                    }
                }
                for (key, value) in changes {
                    c.set(key, value)?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => {
                    w.widget().destroy();
                }
                Err(e) => {
                    let _ = status.set_text(&e.to_string());
                }
            }
        })?;
        Ok(window)
    }
}

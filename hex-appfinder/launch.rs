//! Activation is tied to one view, a specific catalog identity and a single
//! request. A failed dispatch keeps the entry editable. Persistence is secondary.
use super::*;
use crate::entry::EntryIconPosition::Primary;
use crate::panel_applications::{
    ApplicationEntry, LaunchPlan, find_program, launch_plan, parse_arguments, terminal_argv,
};
use crate::session_manager::LaunchNotification;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Pending {
    key: String,
    action: Option<String>,
    dismiss: bool,
    original: Arc<Catalog>,
    reply: mpsc::Receiver<Arc<Catalog>>,
}

enum Target<'a> {
    Desktop(&'a ApplicationEntry, Option<&'a str>),
    History(&'a str),
    Typed(&'a str),
}

impl App {
    pub(in crate::session_host) fn renew_finder(&self, window: &Window, id: &str) -> Result<()> {
        let xid = window
            .widget()
            .get_window()
            .ok_or("Finder closed")?
            .native_window()
            .id();
        let views = self.finder_views.borrow();
        let view = views
            .iter()
            .find(|v| {
                v.window
                    .widget()
                    .get_window()
                    .is_some_and(|w| w.native_window().id() == xid)
            })
            .ok_or("Finder closed")?;
        self.runtime.context().wait_future(
            window.set_startup_id((!id.is_empty()).then_some(id)),
            NATIVE_TIMEOUT,
        )??;
        view.pending.take();
        view.submit.set(false);
        view.startup.replace(id.to_owned());
        Ok(())
    }
}

impl View {
    pub(super) fn dispatch_submit(&self, app: &Rc<App>, model: &Catalog) -> Result<()> {
        if !self.submit.replace(false) || closed_window(&self.window) {
            return Ok(());
        }
        if self.expanded.get() {
            let choice = self.choice.borrow().clone();
            if let Some(key) = choice {
                self.activate(app, &key)?;
            } else {
                let text = self.query.get_text()?;
                self.dispatch(app, model, Target::Typed(&text), true);
            }
        } else {
            let text = self.query.get_text()?;
            if !text.trim().is_empty() {
                self.dispatch(app, model, Target::Typed(&text), true);
            }
        }
        Ok(())
    }

    pub(super) fn activate(&self, app: &Rc<App>, key: &str) -> Result<()> {
        let original = self.snapshot.borrow().clone();
        if let Some(original) = original {
            self.queue_launch(app, key, original, None, true)?;
        }
        Ok(())
    }

    pub(super) fn queue_launch(
        &self,
        app: &Rc<App>,
        key: &str,
        original: Arc<Catalog>,
        action: Option<String>,
        dismiss: bool,
    ) -> Result<()> {
        if !self.expanded.get()
            || closed_window(&self.window)
            || self.pending.borrow().is_some()
            || self.dirty.get()
            || !self.matches.borrow().iter().any(|id| id == key)
        {
            return Ok(());
        }
        self.submit.set(false);
        self.clear_error();
        self.select(app, &original, Some(key.to_owned()))?;
        let worker = app.finder_catalog.borrow();
        let reply = worker
            .as_ref()
            .ok_or("Finder catalog unavailable")?
            .validate();
        match reply {
            Ok(reply) => {
                self.pending.replace(Some(Pending {
                    key: key.into(),
                    original,
                    action,
                    dismiss,
                    reply,
                }));
            }
            Err(e) => self.failed(app, &e.to_string()),
        }
        Ok(())
    }

    pub(super) fn finish_activation(&self, app: &Rc<App>, model: &Arc<Catalog>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let checked = match pending.reply.try_recv() {
            Ok(checked) => checked,
            Err(mpsc::TryRecvError::Empty) => {
                self.pending.replace(Some(pending));
                return;
            }
            Err(_) => return self.failed(app, "Application lookup interrupted"),
        };
        let id = &pending.key;
        if self.dirty.get() || !self.matches.borrow().contains(id) {
            return;
        }
        // The worker can publish a new sample between this tick's snapshot
        // and the validation reply. Compare the selected identity in all three.
        let target = if let Some(command) = id.strip_prefix("/cmd:") {
            if pending.action.is_some() || !checked.commands.iter().any(|c| c == command) {
                return;
            }
            Target::History(command)
        } else {
            let Some(item) = checked.items.get(id) else {
                return;
            };
            if [&pending.original, model].iter().any(|catalog| {
                catalog
                    .items
                    .get(id)
                    .is_none_or(|old| old.entry != item.entry)
            }) {
                if pending.action.is_some() {
                    self.failed(app, "This launcher changed. Choose the action again.");
                }
                return;
            }
            Target::Desktop(&item.entry, pending.action.as_deref())
        };
        self.dispatch(app, model, target, pending.dismiss);
    }

    fn dispatch(&self, app: &Rc<App>, model: &Catalog, target: Target<'_>, dismiss: bool) {
        let mut save_history = model.prefs.save_history;
        let mut expanded = None;
        if let Target::Typed(text) | Target::History(text) = target {
            match model
                .prefs
                .actions
                .resolve_for_launch(text, &mut save_history)
            {
                Ok(Some((command, save))) => {
                    expanded = Some(command);
                    save_history &= save;
                }
                Ok(None) if self.expanded.get() && matches!(target, Target::Typed(_)) => return,
                Ok(None) => (),
                Err(e) => return self.failed(app, &e.to_string()),
            }
        }
        let result = (|| -> Result<()> {
            if app.display.is_closed() {
                return Err("Display disconnected".into());
            }
            app.runtime
                .context()
                .wait_future(app.display.sync(), NATIVE_TIMEOUT)??;
            let display = app.display.get_name();
            let id = self.startup.borrow();
            match target {
                Target::Desktop(entry, action) => desktop(entry, action, display, &id),
                Target::Typed(text) | Target::History(text) => {
                    // A daemon's own environment may still describe its initial
                    // invocation. Expand request-specific variables from this view.
                    let mut cmd =
                        run_command(expanded.as_deref().unwrap_or(text), &|key| match key {
                            "DISPLAY" => Some(display.to_owned()),
                            "DESKTOP_STARTUP_ID" => Some(id.clone()),
                            "XDG_ACTIVATION_TOKEN" => None,
                            _ => std::env::var(key).ok(),
                        })?;
                    spawn(&mut cmd, display, &id, None)
                }
            }
        })();
        if let Err(error) = result {
            return self.failed(app, &error.to_string());
        }
        self.startup.take();
        self.clear_error();
        let save = match target {
            Target::Desktop(entry, _) => storage::record(&entry.id, search::now()),
            Target::Typed(text) => storage::save_command(text, save_history),
            Target::History(_) => Ok(()),
        };
        if let Err(e) = save {
            eprintln!("Finder launch already succeeded. Could not update cache: {e}");
        }
        if dismiss {
            self.window.widget().destroy();
        }
    }

    fn failed(&self, app: &Rc<App>, message: &str) {
        self.error.set(true);
        let _ = describe(&self.preview.widget(), Role(2), "Launch failed", message);
        if let Ok(a) = self.query.widget().get_accessible() {
            a.set_description(Some(message));
        }
        let _ = self.preview.set_text("Launch failed");
        let _ = self.preview.widget().show();
        let _ = self.query.set_icon_from_icon_name(
            Primary,
            Some("dialog-error"),
            Some(icons::provider(app)),
        );
        let _ = self.query.set_icon_tooltip_text(Primary, Some(message));
        app.error_for(message, Some(&self.window));
    }

    pub(super) fn clear_error(&self) {
        if self.error.replace(false) {
            let _ = describe(
                &self.preview.widget(),
                Role::STATUSBAR,
                "Selection",
                "Current application or command",
            );
            if let Ok(a) = self.query.widget().get_accessible() {
                a.set_description(Some("Ctrl+L selects text. Enter launches. Escape closes."));
            }
            let _ = self.preview.set_text("");
            let _ = self.preview.widget().set_visible(self.expanded.get());
            let _ = self.query.set_icon_tooltip_text(Primary, None);
            let _ = self.query.set_icon_from_icon_name(Primary, None, None);
        }
    }
}

pub(in crate::session_host) fn run_command(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Command> {
    let args = parse_arguments(text, Some(lookup))?;
    let mut assignments = Vec::new();
    for (n, arg) in args.iter().enumerate() {
        if let Some((key, value)) = arg.split_once('=') {
            if key.is_empty()
                || !key.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                })
            {
                return Err("Invalid environment variable name".into());
            }
            assignments.push((key, value));
        } else if arg.is_empty() {
            break;
        } else {
            let mut cmd = Command::new(arg);
            cmd.envs(assignments).args(&args[n + 1..]);
            return Ok(cmd);
        }
    }
    Err("Enter a program to run".into())
}

fn desktop(
    entry: &ApplicationEntry,
    action: Option<&str>,
    display: &str,
    startup: &str,
) -> Result<()> {
    let mut cmd = desktop_command(entry, action)?;
    spawn(
        &mut cmd,
        display,
        startup,
        entry.startup_notify.then_some(entry.name.as_str()),
    )
}

pub(in crate::session_host) fn desktop_command(
    entry: &ApplicationEntry,
    action: Option<&str>,
) -> Result<Command> {
    // Xfce Appfinder executes Exec, including for bus-capable entries, and
    // substitutes a desktop-file URI for %k. Preserve panel dispatch semantics.
    let mut app = entry.clone();
    app.dbus = false;
    app.path = crate::hex_desktop::policy::file_uri(&entry.path)?.into();
    let LaunchPlan::Commands(plans) = launch_plan(&app, &[], action)? else {
        return Err("Missing Exec".into());
    };
    let [plan] = plans.as_slice() else {
        return Err("Expected a single launch".into());
    };
    let argv = if plan.terminal {
        terminal_argv(plan.argv.clone(), find_program)?
    } else {
        plan.argv.clone()
    };
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    if let Some(path) = &plan.directory {
        cmd.current_dir(path);
    }
    if entry.prefers_non_default_gpu {
        cmd.env("__NV_PRIME_RENDER_OFFLOAD", "1")
            .env("__GLX_VENDOR_LIBRARY_NAME", "nvidia")
            .env("__VK_LAYER_NV_optimus", "NVIDIA_only");
    }
    Ok(cmd)
}

fn spawn(cmd: &mut Command, display: &str, startup: &str, notify: Option<&str>) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    cmd.env("DISPLAY", display)
        .env_remove("DESKTOP_STARTUP_ID")
        .env_remove("XDG_ACTIVATION_TOKEN");
    let mut id = startup.to_owned();
    let mut notice = None;
    if let Some(name) = notify {
        if id.is_empty() {
            id = format!(
                "hex-appfinder-{}-{}_TIME0",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
        }
        let mut wire = LaunchNotification::connect(display)?;
        wire.begin(&id, name, &cmd.get_program().to_string_lossy())?;
        notice = Some(wire);
    }
    if !id.is_empty() {
        cmd.env("DESKTOP_STARTUP_ID", &id);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            if let Some(wire) = notice.as_mut() {
                let _ = wire.remove(&id);
            }
            return Err(e.into());
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("finder-child".into())
        .spawn(move || {
            if let Some(mut wire) = notice {
                // Match session autostart's deadline. Long-running applications
                // should not keep a launch indicator or a second X connection.
                let started = Instant::now();
                while started.elapsed() < std::time::Duration::from_secs(30)
                    && matches!(child.try_wait(), Ok(None))
                {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                let _ = wire.remove(&id);
            }
            let _ = child.wait();
        })
    {
        eprintln!("Finder child already started. Could not monitor exit: {e}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn run_keeps_expansions_literal_and_assignments_local() {
        let cmd = run_command(
            r#"A="a b=c" B= "/app path" '~' ~/file "${VALUE}" '$VALUE' \$VALUE "" x=y ; *"#,
            &|k| match k {
                "VALUE" => Some("a b'\"$HOME".into()),
                "HOME" => Some("/home/a b".into()),
                _ => None,
            },
        )
        .unwrap();
        assert_eq!(cmd.get_program(), "/app path");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "~",
                "/home/a b/file",
                "a b'\"$HOME",
                "$VALUE",
                "$VALUE",
                "",
                "x=y",
                ";",
                "*"
            ]
        );
        assert_eq!(
            cmd.get_envs().map(|(_, v)| v.unwrap()).collect::<Vec<_>>(),
            ["a b=c", ""]
        );
    }

    #[test]
    fn invalid_commands_never_get_a_program() {
        for text in [
            "",
            "ENV=only",
            "2BAD=x app",
            "=x app",
            "a-b=x app",
            "'' arg",
            "app '",
            "app \\",
            "app ${x",
            "app $MISSING",
            "a\0b",
        ] {
            assert!(run_command(text, &|_| None).is_err(), "{text:?}");
        }
    }
}

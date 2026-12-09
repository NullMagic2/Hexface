//! Module: hexface.apps.default_applications
//! Purpose: Offer native default-application selection, MIME presets and user override reset.
//! Created: 2026-12-07
//! Architecture: Dedicated worker observations preserve UI responsiveness and reject stale edits.
//! Entry IDs remain data; installed SDK catalogs supply localized names and subsequent launches.
use super::*;
use hex_toolkit::default_applications::{AssociationObservation, DefaultApplications, PREFERRED};
use hex_toolkit::{ComboBoxText, Entry};
use std::sync::mpsc;
const POLL_MS: u64 = 100;
struct Request {
    generation: u64,
    types: Vec<String>,
    save: Option<(AssociationObservation, Option<String>)>,
}
impl App {
    pub(super) fn default_applications(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let preset = ComboBoxText::new()?;
        preset
            .widget()
            .set_name(Some("default-applications-preset"))?;
        preset.append(
            Some("custom"),
            &settings_access::text("MIME type or scheme handler"),
        )?;
        for (name, _) in PREFERRED {
            preset.append(Some(name), &settings_access::text(name))?;
        }
        preset.set_active_id(Some("custom"))?;
        add(
            &root,
            OwnedWidget::new(Label::new(settings_access::text(
                "Preferred application category",
            ))),
            false,
        )?;
        add(&root, OwnedWidget::new(preset.clone()), false)?;
        settings_access::name(
            &preset.widget(),
            &settings_access::text("Preferred application category"),
        )?;
        let mime = Entry::new("text/plain")?;
        mime.widget().set_name(Some("default-applications-mime"))?;
        settings_access::name(
            &mime.widget(),
            &settings_access::text("MIME type or scheme handler"),
        )?;
        add(
            &root,
            OwnedWidget::new(Label::new(settings_access::text(
                "MIME type or scheme handler",
            ))),
            false,
        )?;
        add(&root, OwnedWidget::new(mime.clone()), false)?;
        let current = Label::new("Loading current association…");
        current.set_line_wrap(true)?;
        current
            .widget()
            .set_name(Some("default-applications-current"))?;
        add(&root, OwnedWidget::new(current.clone()), false)?;
        let apps = ComboBoxText::new()?;
        apps.widget()
            .set_name(Some("default-applications-choice"))?;
        settings_access::name(
            &apps.widget(),
            &settings_access::text("Default application"),
        )?;
        add(
            &root,
            OwnedWidget::new(Label::new(settings_access::text("Default application"))),
            false,
        )?;
        add(&root, OwnedWidget::new(apps.clone()), false)?;
        let apply = Button::new(settings_access::text("Apply"));
        apply
            .widget()
            .set_name(Some("default-applications-apply"))?;
        let reset = Button::new(settings_access::text("Reset user associations"));
        reset
            .widget()
            .set_name(Some("default-applications-reset"))?;
        let reload = Button::new(settings_access::text("Reload"));
        reload
            .widget()
            .set_name(Some("default-applications-reload"))?;
        for b in [&apply, &reset] {
            b.widget().set_sensitive(false)?;
        }
        for b in [&apply, &reset, &reload] {
            add(&root, OwnedWidget::new(b.clone()), false)?;
        }
        let status = Label::new(
            "Choose an installed application. Reset removes only the selected types' user overrides and restores system lookup. Terminal selection is currently unavailable.",
        );
        status.set_line_wrap(true)?;
        status
            .widget()
            .set_name(Some("default-applications-status"))?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let window = self.dialog(
            &format!("Default Applications — {DESKTOP_SESSION_NAME}"),
            &root,
        )?;
        let (send, requests) = mpsc::sync_channel::<Request>(8);
        let (update, results) = mpsc::channel();
        let directories = self.directories.clone();
        std::thread::spawn(move || {
            while let Ok(request) = requests.recv() {
                let result = (|| {
                    let editor =
                        DefaultApplications::new(directories.clone()).map_err(|e| e.to_string())?;
                    match request.save {
                        Some((before, id)) => editor.choose(&before, id.as_deref()),
                        None => editor.observe(&request.types),
                    }
                    .map_err(|e| e.to_string())
                })();
                if update.send((request.generation, result)).is_err() {
                    break;
                }
            }
        });
        let observation = Rc::new(RefCell::new(None::<AssociationObservation>));
        let generation = Rc::new(Cell::new(0u64));
        let load: Rc<dyn Fn()> = Rc::new({
            let (send, preset, mime, status, apply, reset, generation, observation) = (
                send.clone(),
                preset.clone(),
                mime.clone(),
                status.clone(),
                apply.clone(),
                reset.clone(),
                generation.clone(),
                observation.clone(),
            );
            move || {
                generation.set(generation.get().wrapping_add(1));
                *observation.borrow_mut() = None;
                let _ = apply.widget().set_sensitive(false);
                let _ = reset.widget().set_sensitive(false);
                let category = preset.get_active_id().unwrap_or_else(|| "custom".into());
                let types = PREFERRED
                    .iter()
                    .find(|(name, _)| *name == category)
                    .map(|(_, types)| types.iter().map(|m| m.to_string()).collect())
                    .unwrap_or_else(|| {
                        vec![mime.get_text().unwrap_or_default().trim().to_string()]
                    });
                let _ = mime.widget().set_sensitive(category == "custom");
                if let Err(e) = send.try_send(Request {
                    generation: generation.get(),
                    types,
                    save: None,
                }) {
                    let _ = status.set_text(format!("Reload unavailable: {e}"));
                }
            }
        });
        let changed = load.clone();
        preset.connect_changed(move |_| changed());
        let changed = load.clone();
        mime.connect_activate(move |_| changed());
        let changed = load.clone();
        reload.connect_clicked(move |_| changed())?;
        let (stale, apply_button, reset_button) =
            (observation.clone(), apply.clone(), reset.clone());
        mime.editable().connect_text_changed(move |_| {
            *stale.borrow_mut() = None;
            let _ = apply_button.widget().set_sensitive(false);
            let _ = reset_button.widget().set_sensitive(false);
        });
        for (button, is_reset) in [(&apply, false), (&reset, true)] {
            let (send, observation, generation, apps, status, apply, reset) = (
                send.clone(),
                observation.clone(),
                generation.clone(),
                apps.clone(),
                status.clone(),
                apply.clone(),
                reset.clone(),
            );
            button.connect_clicked(move |_| {
                let outcome = (|| -> Result<()> {
                    let before = observation
                        .borrow()
                        .clone()
                        .ok_or("Reload associations before applying")?;
                    let id = if is_reset {
                        None
                    } else {
                        Some(apps.get_active_id().ok_or("Choose an application first")?)
                    };
                    send.try_send(Request {
                        generation: generation.get(),
                        types: before.types.clone(),
                        save: Some((before, id)),
                    })?;
                    apply.widget().set_sensitive(false)?;
                    reset.widget().set_sensitive(false)?;
                    status.set_text("Saving user associations…")?;
                    Ok(())
                })();
                if let Err(e) = outcome {
                    let _ = status.set_text(e.to_string());
                }
            })?;
        }
        let weak = window.downgrade();
        let serial = generation.clone();
        self.session_application.main_loop().timeout_add(POLL_MS,move||{
            if weak.upgrade().is_none_or(|w|closed_window(&w)){return false}
            while let Ok((sequence,result))=results.try_recv(){if sequence!=serial.get(){continue}match result {
                Ok(view)=>{let _=apps.remove_all();for app in &view.applications {let _=apps.append(Some(&app.id),&app.name);}let id=view.current.values().next().and_then(|v|v.as_deref());if let Some(id)=id{let _=apps.set_active_id(Some(id));}let _=current.set_text(view.current.iter().map(|(mime,id)|format!("{mime}: {}",id.as_deref().unwrap_or("No valid association"))).collect::<Vec<_>>().join("\n"));let _=apply.widget().set_sensitive(!view.applications.is_empty());let _=reset.widget().set_sensitive(true);let _=status.set_text(if view.applications.is_empty(){"No available application can open files or URIs. Install one, then Reload. Reset is still available."}else{"Choose an application and Apply. Reset removes selected user associations, including desktop-specific overrides; unrelated types are preserved."});*observation.borrow_mut()=Some(view);},
                Err(error)=>{let _=status.set_text(format!("Default applications unavailable: {error}. Reload before retrying."));let _=apply.widget().set_sensitive(false);let _=reset.widget().set_sensitive(false);},
            }}true
        })?;
        load();
        Ok(())
    }
}

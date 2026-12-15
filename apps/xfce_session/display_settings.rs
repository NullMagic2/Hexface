//! Module: hexface.apps.display_settings
//! Purpose: Present native RandR mode/placement controls and guarded Keep/Revert confirmation.
//! Created: 2026-12-07
//! Architecture: A worker owns capabilities and the independent transaction guardian. Native
//! controls use logical sizes; confirmation is clamped to an active physical output after apply.

use super::*;
use hex_toolkit::display_modes::*;
use hex_toolkit::display_transaction::DisplayController;
use hex_toolkit::{CheckButton, ComboBoxText, Entry, SpinButton};
const ESCAPE_KEY: u32 = 0xff1b;
const WINDOW_PAD: u32 = 10;
#[derive(Clone)]
struct OutputControls {
    id: u32,
    mode: ComboBoxText,
    x: SpinButton,
    y: SpinButton,
    rotation: ComboBoxText,
    reflect_x: CheckButton,
    reflect_y: CheckButton,
}

fn selected(rows: &[OutputControls], primary: &ComboBoxText) -> Result<Vec<Choice>> {
    rows.iter()
        .map(|row| {
            Ok(Choice {
                output: row.id,
                mode: row
                    .mode
                    .get_active_id()
                    .filter(|s| s != "off")
                    .map(|s| s.parse())
                    .transpose()?,
                x: crate::settings_controls::coordinate(&row.x)?,
                y: crate::settings_controls::coordinate(&row.y)?,
                rotation: row
                    .rotation
                    .get_active_id()
                    .ok_or("Select an available rotation")?
                    .parse::<u16>()?
                    | if row.reflect_x.is_active() {
                        REFLECT_X
                    } else {
                        0
                    }
                    | if row.reflect_y.is_active() {
                        REFLECT_Y
                    } else {
                        0
                    },
                primary: primary.get_active_id().as_deref() == Some(&row.id.to_string()),
            })
        })
        .collect()
}

impl App {
    pub(super) fn display_modes_dialog(self: &Rc<Self>) -> Result<()> {
        let controller = Rc::new(DisplayController::connect(
            std::env::current_exe()?,
            self.display.get_name().into(),
            self.config.clone(),
        )?);
        let root = column();
        let status = Label::new("Reading display capabilities…");
        status.widget().set_name(Some("display-modes-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply display changes");
        apply.widget().set_name(Some("display-modes-apply"))?;
        apply.widget().set_sensitive(false)?;
        add(&root, OwnedWidget::new(apply.clone()), false)?;
        let primary = ComboBoxText::new()?;
        primary.widget().set_name(Some("display-modes-primary"))?;
        add(&root, OwnedWidget::new(Label::new("Primary output")), false)?;
        add(&root, OwnedWidget::new(primary.clone()), false)?;
        let mirror = Button::new("Mirror enabled outputs");
        mirror.widget().set_name(Some("display-modes-mirror"))?;
        let extend = Button::new("Place enabled outputs side by side");
        extend.widget().set_name(Some("display-modes-extend"))?;
        add(&root, OwnedWidget::new(mirror.clone()), false)?;
        add(&root, OwnedWidget::new(extend.clone()), false)?;
        let fields = column();
        let rows = Rc::new(RefCell::new(Vec::<OutputControls>::new()));
        let displayed = Rc::new(RefCell::new(None::<Snapshot>));
        add(&root, OwnedWidget::new(fields.clone()), true)?;
        let profile_box = column();
        add(
            &profile_box,
            OwnedWidget::new(Label::new("Saved layouts and automatic display behavior")),
            false,
        )?;
        let profile_name = Entry::new("")?;
        profile_name
            .widget()
            .set_name(Some("display-profile-name"))?;
        add(
            &profile_box,
            OwnedWidget::new(Label::new("Name for the current confirmed layout")),
            false,
        )?;
        add(&profile_box, OwnedWidget::new(profile_name.clone()), false)?;
        let profile_choice = ComboBoxText::new()?;
        profile_choice
            .widget()
            .set_name(Some("display-profile-choice"))?;
        add(
            &profile_box,
            OwnedWidget::new(profile_choice.clone()),
            false,
        )?;
        for (title, id, action) in [
            ("Save current confirmed layout", "display-profile-save", 0),
            ("Apply saved layout", "display-profile-apply", 1),
            ("Delete saved layout", "display-profile-delete", 2),
        ] {
            let button = Button::new(title);
            button.widget().set_name(Some(id))?;
            let (controller, name, selected, displayed) = (
                controller.clone(),
                profile_name.clone(),
                profile_choice.clone(),
                displayed.clone(),
            );
            button.connect_clicked(move |_| {
                let result = match action {
                    0 => name
                        .get_text()
                        .map_err(|e| std::io::Error::other(e.to_string()))
                        .and_then(|name| controller.save_profile(name)),
                    1 => displayed
                        .borrow()
                        .clone()
                        .ok_or_else(|| std::io::Error::other("No display snapshot"))
                        .and_then(|snapshot| {
                            controller.apply_profile(
                                snapshot,
                                selected.get_active_id().unwrap_or_default(),
                            )
                        }),
                    _ => controller.delete_profile(selected.get_active_id().unwrap_or_default()),
                };
                if let Err(e) = result {
                    controller.validation_error(e.to_string());
                }
            })?;
            add(&profile_box, OwnedWidget::new(button), false)?;
        }
        let automatic = CheckButton::new_with_label("Apply matching profiles automatically");
        let lid =
            CheckButton::new_with_label("Follow laptop lid when an external screen is usable");
        let behavior = ComboBoxText::new()?;
        for (id, text) in [
            ("preserve", "Preserve new outputs"),
            ("extend", "Extend onto new outputs"),
            ("mirror", "Mirror connected outputs"),
        ] {
            behavior.append(Some(id), text)?;
        }
        add(&profile_box, OwnedWidget::new(automatic.clone()), false)?;
        add(&profile_box, OwnedWidget::new(lid.clone()), false)?;
        add(&profile_box, OwnedWidget::new(behavior.clone()), false)?;
        let save_behavior = Button::new("Save automatic behavior");
        let (service, auto_copy, lid_copy, behavior_copy) = (
            controller.clone(),
            automatic.clone(),
            lid.clone(),
            behavior.clone(),
        );
        save_behavior.connect_clicked(move |_| {
            let result = hex_toolkit::display_profiles::NewDisplay::parse(
                &behavior_copy.get_active_id().unwrap_or_default(),
            )
            .and_then(|behavior| {
                service.configure_profiles(auto_copy.is_active(), behavior, lid_copy.is_active())
            });
            if let Err(e) = result {
                service.validation_error(e.to_string());
            }
        })?;
        add(&profile_box, OwnedWidget::new(save_behavior), false)?;
        let notice = Label::new(
            "Automatic options require the native settings service.\nExisting settings services are never replaced.",
        );
        add(&profile_box, OwnedWidget::new(notice), false)?;
        add(&root, OwnedWidget::new(profile_box.clone()), false)?;
        let (service, rows_copy, primary_copy, displayed_copy, status_copy) = (
            controller.clone(),
            rows.clone(),
            primary.clone(),
            displayed.clone(),
            status.clone(),
        );
        apply.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let snapshot = displayed_copy
                    .borrow()
                    .clone()
                    .ok_or("No stable display capabilities")?;
                let choices = selected(&rows_copy.borrow(), &primary_copy)?;
                service.apply(snapshot, choices)?;
                Ok(())
            })();
            if let Err(e) = result {
                service.validation_error(e.to_string());
                let _ = status_copy.set_text(e.to_string());
            }
        })?;
        let (rows_copy, displayed_copy, status_copy, service) = (
            rows.clone(),
            displayed.clone(),
            status.clone(),
            controller.clone(),
        );
        mirror.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let data = displayed_copy.borrow();
                let snapshot = data.as_ref().ok_or("No display capabilities")?;
                let rows = rows_copy.borrow();
                let enabled = rows
                    .iter()
                    .filter(|r| r.mode.get_active_id().as_deref() != Some("off"))
                    .collect::<Vec<_>>();
                let mut common = snapshot
                    .modes
                    .keys()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>();
                for row in &enabled {
                    let output = snapshot
                        .outputs
                        .iter()
                        .find(|o| o.id == row.id)
                        .ok_or("Output disappeared")?;
                    common.retain(|m| output.modes.contains(m));
                }
                let mode = common
                    .iter()
                    .max_by_key(|m| {
                        let m = &snapshot.modes[m];
                        u64::from(m.width) * u64::from(m.height)
                    })
                    .ok_or("No common supported mirror mode")?;
                for row in enabled {
                    row.mode.set_active_id(Some(&mode.to_string()))?;
                    row.x.set_value(0.0)?;
                    row.y.set_value(0.0)?;
                    row.rotation
                        .set_active_id(Some(&ROTATE_NORMAL.to_string()))?;
                    row.reflect_x.set_active(false)?;
                    row.reflect_y.set_active(false)?;
                }
                Ok(())
            })();
            if let Err(e) = result {
                service.validation_error(e.to_string());
                let _ = status_copy.set_text(e.to_string());
            }
        })?;
        let (rows_copy, displayed_copy, status_copy, service) = (
            rows.clone(),
            displayed.clone(),
            status.clone(),
            controller.clone(),
        );
        extend.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let data = displayed_copy.borrow();
                let snapshot = data.as_ref().ok_or("No display capabilities")?;
                let mut x = 0i32;
                for row in rows_copy.borrow().iter() {
                    if let Some(mode) = row.mode.get_active_id().filter(|s| s != "off") {
                        let mode = snapshot
                            .modes
                            .get(&mode.parse()?)
                            .ok_or("Mode disappeared")?;
                        if f64::from(x) > row.x.range().1 {
                            return Err("Extended layout exceeds display limits".into());
                        }
                        row.x.set_value(f64::from(x))?;
                        row.y.set_value(0.0)?;
                        let rotation = row
                            .rotation
                            .get_active_id()
                            .unwrap_or_default()
                            .parse::<u16>()?;
                        x += i32::from(if rotation == ROTATE_LEFT || rotation == ROTATE_RIGHT {
                            mode.height
                        } else {
                            mode.width
                        });
                    }
                }
                Ok(())
            })();
            if let Err(e) = result {
                service.validation_error(e.to_string());
                let _ = status_copy.set_text(e.to_string());
            }
        })?;
        let window = self.dialog(&format!("Displays — {DESKTOP_SESSION_NAME}"), &root)?;
        let weak_window = window.downgrade();
        let service = controller.clone();
        window.widget().connect_specific_event(
            hex_toolkit::widget::WidgetEventKind::KeyPress,
            move |event| {
                if event.event.get_keyval() == Some(ESCAPE_KEY) {
                    let _ = service.revert();
                    if let Some(w) = weak_window.upgrade() {
                        w.widget().destroy();
                    }
                    true
                } else {
                    false
                }
            },
        )?;
        let weak_window = window.downgrade();
        let weak_app = Rc::downgrade(self);
        let mut confirmation: Option<DisplayConfirmation> = None;
        let mut confirmation_requested = false;
        let mut shown_profiles = None;
        self.session_application
            .main_loop()
            .timeout_add(UPDATE_MS, move || {
                let Some(window) = weak_window.upgrade().filter(|w| !closed_window(w)) else {
                    let _ = controller.revert();
                    if let Some(dialog) = confirmation.take() {
                        dialog.window.widget().destroy();
                    }
                    return false;
                };
                let Some(app) = weak_app.upgrade() else {
                    return false;
                };
                let state = controller.state();
                if state.profiles != shown_profiles {
                    if let Some(catalog) = &state.profiles {
                        let active = profile_choice.get_active_id();
                        profile_choice.remove_all();
                        for profile in &catalog.profiles {
                            let _ = profile_choice.append(Some(&profile.name), &profile.name);
                        }
                        let _ = profile_choice.set_active_id(
                            active
                                .as_deref()
                                .or_else(|| catalog.profiles.first().map(|p| p.name.as_str())),
                        );
                        let _ = automatic.set_active(catalog.automatic);
                        let _ = lid.set_active(catalog.lid);
                        let _ = behavior.set_active_id(Some(catalog.new_display.name()));
                    }
                    shown_profiles = state.profiles.clone();
                }
                let pending = state.phase == "pending";
                let applying = state.phase == "applying";
                let message = if pending {
                    format!(
                        "{} Reverting in {} seconds.",
                        state.message, state.remaining
                    )
                } else {
                    state.message.clone()
                };
                if status.text() != message {
                    let _ = status.set_text(message);
                }
                let _ = apply
                    .widget()
                    .set_sensitive(state.snapshot.is_some() && !pending && !applying);
                let _ = fields.widget().set_sensitive(!pending && !applying);
                let _ = profile_box.widget().set_sensitive(!pending && !applying);
                let _ = primary.widget().set_sensitive(!pending && !applying);
                let _ = mirror.widget().set_sensitive(!pending && !applying);
                let _ = extend.widget().set_sensitive(!pending && !applying);
                if let Some(snapshot) = state.snapshot {
                    if displayed.borrow().as_ref() != Some(&snapshot) {
                        match build_outputs(&fields, &primary, &snapshot) {
                            Ok(next) => {
                                *rows.borrow_mut() = next;
                                *displayed.borrow_mut() = Some(snapshot.clone());
                            }
                            Err(e) => {
                                let _ = status.set_text(e.to_string());
                            }
                        }
                    }
                    if pending && !confirmation_requested {
                        confirmation_requested = true;
                        match display_confirmation(&app, &window, &controller, &snapshot) {
                            Ok(dialog) => confirmation = Some(dialog),
                            Err(error) => {
                                app.report(Err(error));
                                let _ = controller.revert();
                            }
                        }
                    }
                }
                if pending {
                    if let Some(dialog) = &confirmation {
                        if closed_window(&dialog.window) {
                            let _ = controller.revert();
                        } else {
                            let text = format!(
                                "Reverting in {} seconds unless you keep these settings.",
                                state.remaining
                            );
                            if dialog.message.text() != text {
                                let _ = dialog.message.set_text(text);
                            }
                            let _ = dialog.keep.widget().set_sensitive(state.remaining > 0);
                        }
                    }
                } else {
                    if let Some(dialog) = confirmation.take() {
                        dialog.window.widget().destroy();
                    }
                    confirmation_requested = false;
                }
                true
            })?;
        Ok(())
    }
}

struct DisplayConfirmation {
    window: Window,
    message: Label,
    keep: Button,
}

fn display_confirmation(
    app: &Rc<App>,
    parent: &Window,
    controller: &Rc<DisplayController>,
    snapshot: &Snapshot,
) -> Result<DisplayConfirmation> {
    const HEIGHT: i64 = 150;
    app.runtime.context().wait_future(
        app.display.refresh_outputs(Default::default()),
        NATIVE_TIMEOUT,
    )??;
    let crtc = snapshot
        .outputs
        .iter()
        .find(|o| o.id == snapshot.primary)
        .and_then(|o| {
            snapshot
                .crtcs
                .iter()
                .find(|c| c.id == o.crtc && c.mode != 0)
        })
        .or_else(|| snapshot.crtcs.iter().find(|c| c.mode != 0))
        .ok_or("No active confirmation output")?;
    let mode = snapshot
        .modes
        .get(&crtc.mode)
        .ok_or("Confirmation output mode disappeared")?;
    let (width, height) = if crtc.rotation & (ROTATE_LEFT | ROTATE_RIGHT) != 0 {
        (mode.height, mode.width)
    } else {
        (mode.width, mode.height)
    };
    let window = Window::with_environment(&app.runtime.window_environment())?;
    window.set_title(Some("Keep display settings? — Hexface"))?;
    window.set_transient_for(Some(parent))?;
    window.set_modal(true)?;
    let scale = app
        .display
        .get_primary_monitor()
        .ok_or("No confirmation monitor")?
        .snapshot()
        .scale;
    let logical_width = scale
        .unscale_edge(i64::from(width))?
        .saturating_sub(i64::from(WINDOW_PAD) * 2)
        .clamp(1, DIALOG_MAX_EDGE);
    let logical_height = scale
        .unscale_edge(i64::from(height))?
        .saturating_sub(i64::from(WINDOW_PAD) * 2)
        .clamp(1, HEIGHT);
    window.set_default_size(logical_width as i32, logical_height as i32)?;
    let root = column();
    let message = Label::new("Reverting in 10 seconds unless you keep these settings.");
    message.widget().set_name(Some("display-confirm-status"))?;
    message.set_line_wrap(true)?;
    add(&root, OwnedWidget::new(message.clone()), false)?;
    let keep = Button::new("Keep these settings");
    keep.widget().set_name(Some("display-modes-keep"))?;
    let service = controller.clone();
    keep.connect_clicked(move |_| {
        let _ = service.keep();
    })?;
    let revert = Button::new("Revert changes");
    revert.widget().set_name(Some("display-modes-revert"))?;
    let service = controller.clone();
    revert.connect_clicked(move |_| {
        let _ = service.revert();
    })?;
    add(&root, OwnedWidget::new(keep.clone()), false)?;
    add(&root, OwnedWidget::new(revert), false)?;
    window.set_child(Some(&OwnedWidget::new(root)))?;
    let service = controller.clone();
    let weak = window.downgrade();
    window.widget().connect_specific_event(
        hex_toolkit::widget::WidgetEventKind::KeyPress,
        move |event| {
            if event.event.get_keyval() == Some(ESCAPE_KEY) {
                let _ = service.revert();
                if let Some(window) = weak.upgrade() {
                    window.widget().destroy();
                }
                true
            } else {
                false
            }
        },
    )?;
    if let Err(error) = window.widget().show_all() {
        window.widget().destroy();
        return Err(error.into());
    }
    let Some(adapter) = window.native_adapter() else {
        window.widget().destroy();
        return Err("Confirmation native window unavailable".into());
    };
    let bounds = hex_toolkit::geometry::PixelRect::new(
        i64::from(crtc.x) + i64::from(WINDOW_PAD),
        i64::from(crtc.y) + i64::from(WINDOW_PAD),
        u32::try_from(scale.snap_edge(logical_width)?)?
            .min(u32::from(width).saturating_sub(WINDOW_PAD * 2).max(1)),
        u32::try_from(scale.snap_edge(logical_height)?)?
            .min(u32::from(height).saturating_sub(WINDOW_PAD * 2).max(1)),
    )?;
    if let Err(error) = app
        .runtime
        .context()
        .wait_future(adapter.set_physical_bounds(Some(bounds)), NATIVE_TIMEOUT)
        .map_err(Box::<dyn std::error::Error>::from)
        .and_then(|r| r.map_err(Box::<dyn std::error::Error>::from))
    {
        window.widget().destroy();
        return Err(format!("Unable to place display confirmation: {error}").into());
    }
    app.dialogs
        .borrow_mut()
        .retain(|window| !closed_window(window));
    app.dialogs.borrow_mut().push(window.clone());
    Ok(DisplayConfirmation {
        window,
        message,
        keep,
    })
}

fn build_outputs(
    fields: &WidgetBox,
    primary: &ComboBoxText,
    snapshot: &Snapshot,
) -> Result<Vec<OutputControls>> {
    shell::clear(fields)?;
    primary.remove_all();
    primary.append(Some("auto"), "First enabled output")?;
    let mut rows = Vec::new();
    for output in snapshot.outputs.iter().filter(|o| o.connected) {
        primary.append(Some(&output.id.to_string()), &output.name)?;
        let current = snapshot
            .crtcs
            .iter()
            .find(|c| c.id == output.crtc && c.mode != 0);
        add(fields, OwnedWidget::new(Label::new(&output.name)), false)?;
        let mode = ComboBoxText::new()?;
        mode.widget()
            .set_name(Some(&format!("display-mode-{}", output.name)))?;
        mode.append(Some("off"), "Disabled")?;
        for id in &output.modes {
            if let Some(m) = snapshot.modes.get(id) {
                mode.append(
                    Some(&id.to_string()),
                    &format!(
                        "{} × {} · {:.3} Hz",
                        m.width,
                        m.height,
                        f64::from(m.refresh_millihz) / 1000.0
                    ),
                )?;
            }
        }
        mode.set_active_id(Some(
            &current
                .map(|c| c.mode.to_string())
                .unwrap_or_else(|| "off".into()),
        ))?;
        add(fields, OwnedWidget::new(mode.clone()), false)?;
        let x =
            crate::settings_controls::position(snapshot.maximum[0], current.map_or(0, |c| c.x))?;
        let y =
            crate::settings_controls::position(snapshot.maximum[1], current.map_or(0, |c| c.y))?;
        for (axis, entry) in [("X", &x), ("Y", &y)] {
            entry
                .widget()
                .set_name(Some(&format!("display-position-{}-{axis}", output.name)))?;
            add(
                fields,
                OwnedWidget::new(Label::new(format!("{axis} position (physical pixels)"))),
                false,
            )?;
            add(fields, OwnedWidget::new(entry.clone()), false)?;
        }
        let rotation = ComboBoxText::new()?;
        rotation
            .widget()
            .set_name(Some(&format!("display-rotation-{}", output.name)))?;
        let available = snapshot
            .crtcs
            .iter()
            .filter(|c| output.crtcs.contains(&c.id))
            .fold(0, |mask, c| mask | c.rotations);
        for (value, label) in [
            (ROTATE_NORMAL, "Normal"),
            (ROTATE_LEFT, "90° left"),
            (ROTATE_INVERTED, "180°"),
            (ROTATE_RIGHT, "90° right"),
        ] {
            if available & value != 0 {
                rotation.append(Some(&value.to_string()), label)?;
            }
        }
        rotation.set_active_id(Some(
            &(current.map_or(ROTATE_NORMAL, |c| c.rotation) & 15).to_string(),
        ))?;
        add(fields, OwnedWidget::new(rotation.clone()), false)?;
        let reflect_x = CheckButton::new("Reflect horizontally");
        let reflect_y = CheckButton::new("Reflect vertically");
        for (flag, button) in [(REFLECT_X, &reflect_x), (REFLECT_Y, &reflect_y)] {
            button.set_active(current.is_some_and(|c| c.rotation & flag != 0))?;
            button.widget().set_sensitive(available & flag != 0)?;
            add(fields, OwnedWidget::new(button.clone()), false)?;
        }
        rows.push(OutputControls {
            id: output.id,
            mode,
            x,
            y,
            rotation,
            reflect_x,
            reflect_y,
        });
    }
    primary.set_active_id(Some(&snapshot.primary.to_string()))?;
    if primary.active().is_none() {
        primary.set_active_id(Some("auto"))?;
    }
    Ok(rows)
}

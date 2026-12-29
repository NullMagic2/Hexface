//! Module: hexface.session_manager.logout
//! Purpose: Provide native action selection and strict xfce4-session-logout option compatibility.
//! Created: 2026-12-09
//! Architecture: The manager serializes the dialog and rechecks selection. CLI clients pin its
//! unique D-Bus owner and report admission only; no display, helper or shell fallback runs.
use super::*;
use crate::application::ApplicationRuntime;
use crate::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};
use crate::event_controller::{EventControllerKey, PropagationPhase};
use crate::session_actions::SessionAction;
use crate::widget_box::WidgetBox;
use crate::{BoxOrientation, Button, CheckButton, Label, OwnedWidget, Window};
use std::cell::RefCell;
use std::rc::Rc;

const CLI_TIMEOUT: Duration = Duration::from_secs(40);
const SPACING: i16 = 8;
const MARGIN: i16 = 12;
const WINDOW_WIDTH: i32 = 460;
const WINDOW_HEIGHT: i32 = 560;
const KEY_ESCAPE: u32 = 0xff1b;
const KEY_RETURN: u32 = 0xff0d;
const KEY_KP_ENTER: u32 = 0xff8d;
const KEY_UP: u32 = 0xff52;
const KEY_DOWN: u32 = 0xff54;
const KEY_HOME: u32 = 0xff50;
const KEY_END: u32 = 0xff57;

type Failure = Box<dyn std::error::Error>;

pub fn action_key(action: SessionAction) -> &'static str {
    match action {
        SessionAction::Logout => "logout",
        SessionAction::Restart => "restart",
        SessionAction::Shutdown => "shutdown",
        SessionAction::Lock => "lock",
        SessionAction::Suspend => "suspend",
        SessionAction::Hibernate => "hibernate",
        SessionAction::HybridSleep => "hybrid_sleep",
        SessionAction::SwitchUser => "switch_user",
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogoutOptions {
    pub action: Option<SessionAction>,
    pub fast: bool,
    pub help: bool,
    pub version: bool,
}

impl LogoutOptions {
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> io::Result<Self> {
        let mut result = Self {
            action: None,
            fast: false,
            help: false,
            version: false,
        };
        let mut seen = BTreeSet::new();
        let mut expanded = Vec::new();
        for arg in arguments {
            if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 2 {
                expanded.extend(arg[1..].chars().map(|c| format!("-{c}")));
            } else {
                expanded.push(arg);
            }
        }
        for arg in expanded {
            let name = match arg.as_str() {
                "--logout" | "-l" => "logout",
                "--halt" | "-h" => "halt",
                "--reboot" | "-r" => "reboot",
                "--suspend" | "-s" => "suspend",
                "--hibernate" | "-i" => "hibernate",
                "--hybrid-sleep" | "-b" => "hybrid-sleep",
                "--switch-user" | "-u" => "switch-user",
                "--fast" | "-f" => "fast",
                "--version" | "-V" => "version",
                "--help" | "--help-all" | "-?" => "help",
                _ => return Err(invalid(format!("Unsupported logout option: {arg}"))),
            };
            if !seen.insert(name) {
                return Err(invalid("Duplicate logout option"));
            }
            let action = match name {
                "logout" => Some(SessionAction::Logout),
                "halt" => Some(SessionAction::Shutdown),
                "reboot" => Some(SessionAction::Restart),
                "suspend" => Some(SessionAction::Suspend),
                "hibernate" => Some(SessionAction::Hibernate),
                "hybrid-sleep" => Some(SessionAction::HybridSleep),
                "switch-user" => Some(SessionAction::SwitchUser),
                "fast" => {
                    result.fast = true;
                    None
                }
                "help" => {
                    result.help = true;
                    None
                }
                "version" => {
                    result.version = true;
                    None
                }
                _ => unreachable!(),
            };
            if let Some(action) = action {
                if result.action.replace(action).is_some() {
                    return Err(invalid("Choose exactly one logout action"));
                }
            }
        }
        if (result.help || result.version)
            && (result.action.is_some() || result.fast || result.help && result.version)
        {
            return Err(invalid("Information options cannot include action intent"));
        }
        Ok(result)
    }

    pub fn request(&self) -> (&'static str, Vec<B>) {
        let save = !self.fast;
        match self.action {
            None => ("Logout", vec![B::Bool(true), B::Bool(save)]),
            Some(SessionAction::Logout) => ("Logout", vec![B::Bool(false), B::Bool(save)]),
            Some(SessionAction::Shutdown) => ("Shutdown", vec![B::Bool(save)]),
            Some(SessionAction::Restart) => ("Restart", vec![B::Bool(save)]),
            Some(action) => (action.method(), vec![]),
        }
    }

    pub fn dispatch(&self, bus: &mut DesktopBusConnection) -> io::Result<()> {
        if self.help || self.version {
            return Err(invalid("Information request has no action"));
        }
        let owner = bus.get_name_owner(SERVICE).map_err(other)?;
        let (member, args) = self.request();
        let reply = bus
            .call_timeout(&owner, PATH, INTERFACE, member, args, CLI_TIMEOUT)
            .map_err(other)?;
        if reply.kind != BusMessageKind::MethodReturn
            || reply.sender.as_deref() != Some(&owner)
            || !reply.body.is_empty()
        {
            return Err(invalid(format!(
                "Logout request rejected: {}",
                reply.error_name.unwrap_or_else(|| "invalid reply".into())
            )));
        }
        if bus.get_name_owner(SERVICE).is_ok_and(|now| now != owner) {
            return Err(invalid("Manager changed during logout request"));
        }
        Ok(())
    }
}

pub fn logout_command(arguments: impl IntoIterator<Item = String>) -> Result<(), Failure> {
    let options = LogoutOptions::parse(arguments)?;
    if options.help {
        println!(
            "Hexface session logout\n--logout (-l)  --halt (-h)  --reboot (-r)\n--suspend (-s)  --hibernate (-i)  --hybrid-sleep (-b)\n--switch-user (-u)  --fast (-f)  --version (-V)  --help\nWithout an action, ask the manager to show its native logout dialog.\n--fast disables session saving; it does not bypass authorization."
        );
        return Ok(());
    }
    if options.version {
        println!(
            "Hexface session logout {} (xfce4-session 4.20 option compatibility)",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    options.dispatch(&mut DesktopBusConnection::connect_session().map_err(other)?)?;
    println!("Session request accepted");
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogoutChoice {
    pub request_id: u64,
    pub action: Option<SessionAction>,
    pub allow_save: bool,
    pub caption: String,
}

struct DialogState {
    id: u64,
    requested_save: bool,
    capabilities: RefCell<Value>,
    choice: RefCell<Option<LogoutChoice>>,
}

pub struct LogoutDialog {
    pub window: Window,
    pub actions: Vec<(SessionAction, Button)>,
    pub cancel: Button,
    pub save: CheckButton,
    status: Label,
    state: Rc<DialogState>,
    keys: EventControllerKey,
}

impl LogoutDialog {
    pub fn new(
        runtime: &ApplicationRuntime,
        intent: &EndSessionIntent,
        capabilities: Value,
    ) -> Result<Self, Failure> {
        if intent.phase != EndSessionPhase::AwaitingDialog {
            return Err(invalid("Logout dialog requires an awaiting request").into());
        }
        let state = Rc::new(DialogState {
            id: intent.id,
            requested_save: intent.requested_save,
            capabilities: RefCell::new(capabilities),
            choice: RefCell::new(None),
        });
        let window = Window::with_environment(&runtime.window_environment())?;
        window.set_title(Some("Hexface · End session"))?;
        window.widget().set_name(Some("hexface-logout-dialog"))?;
        crate::session_host::window_kit::class(&window.widget(), "hexface-question")?;
        window.set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT);
        if let Some(display) = runtime.display_manager().get_default_display() {
            crate::desktop_ui::fit_initial(&window, &display)?;
        }
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        root.widget()
            .set_margins(crate::widget_layout::WidgetMargins {
                left: MARGIN,
                right: MARGIN,
                top: MARGIN,
                bottom: MARGIN,
            });
        let heading = Label::new("Choose a session action");
        crate::session_host::window_kit::class(&heading.widget(), "hexface-dialog-title")?;
        root.pack_start(OwnedWidget::new(heading), false, true, 0)?;
        let save = CheckButton::new("Save session for the next login");
        save.widget().set_name(Some("logout-save-session"))?;
        save.set_active(intent.requested_save && intent.save_session)?;
        save.widget()
            .set_sensitive(intent.requested_save && intent.save_session)?;
        root.pack_start(OwnedWidget::new(save.clone()), false, true, 0)?;
        let mut actions = Vec::new();
        for action in SessionAction::ALL {
            let button = Button::new(action.caption());
            button
                .widget()
                .set_name(Some(&format!("logout-{}", action.method())))?;
            let weak = Rc::downgrade(&state);
            let save = save.clone();
            button.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    let cap = state.capabilities.borrow();
                    let row = &cap[action_key(action)];
                    if row["available"] == true {
                        *state.choice.borrow_mut() = Some(LogoutChoice {
                            request_id: state.id,
                            action: Some(action),
                            allow_save: state.requested_save && save.is_active(),
                            caption: row["label"].as_str().unwrap_or(action.caption()).into(),
                        });
                    }
                }
            })?;
            root.pack_start(OwnedWidget::new(button.clone()), false, true, 0)?;
            actions.push((action, button));
        }
        let status = Label::new("Choose an available action.");
        status.set_line_wrap(true)?;
        root.pack_start(OwnedWidget::new(status.clone()), false, true, 0)?;
        let cancel = Button::new("Cancel");
        cancel.widget().set_name(Some("logout-cancel"))?;
        let footer = WidgetBox::new(BoxOrientation::Horizontal, 12);
        footer.pack_end(OwnedWidget::new(cancel.clone()), false, false, 0)?;
        root.pack_start(OwnedWidget::new(footer), false, true, 0)?;
        let weak = Rc::downgrade(&state);
        cancel.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                *s.choice.borrow_mut() = Some(LogoutChoice {
                    request_id: s.id,
                    action: None,
                    allow_save: false,
                    caption: String::new(),
                });
            }
        })?;
        let weak = Rc::downgrade(&state);
        window.widget().connect_changed(move |change| {
            if matches!(change, crate::widget::WidgetChange::Destroyed) {
                if let Some(s) = weak.upgrade() {
                    if s.choice.borrow().is_none() {
                        *s.choice.borrow_mut() = Some(LogoutChoice {
                            request_id: s.id,
                            action: None,
                            allow_save: false,
                            caption: String::new(),
                        });
                    }
                }
            }
        })?;
        super::ui::attach(runtime, &window, OwnedWidget::new(root))?;
        let keys = EventControllerKey::new(&window.widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let mut buttons = actions.iter().map(|(_, b)| b.clone()).collect::<Vec<_>>();
        buttons.push(cancel.clone());
        keys.connect_key_pressed(move |event| {
            if event.keyval == KEY_ESCAPE {
                let _ = buttons.last().unwrap().clicked();
                return true;
            }
            let current = buttons
                .iter()
                .position(|b| b.widget().is_focus())
                .unwrap_or(buttons.len() - 1);
            if matches!(event.keyval, KEY_RETURN | KEY_KP_ENTER) {
                if buttons[current].widget().is_sensitive() {
                    let _ = buttons[current].clicked();
                }
                return true;
            }
            let indices = buttons
                .iter()
                .enumerate()
                .filter(|(_, b)| b.widget().is_sensitive())
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let index = indices
                .iter()
                .position(|i| *i == current)
                .unwrap_or(indices.len() - 1);
            let selected = match event.keyval {
                KEY_HOME => Some(indices[0]),
                KEY_END => indices.last().copied(),
                KEY_UP => Some(indices[index.saturating_sub(1)]),
                KEY_DOWN => Some(indices[(index + 1).min(indices.len() - 1)]),
                _ => None,
            };
            if let Some(i) = selected {
                let _ = buttons[i].widget().grab_focus();
                true
            } else {
                false
            }
        });
        let result = Self {
            window,
            actions,
            cancel,
            save,
            status,
            state,
            keys,
        };
        let capabilities = result.state.capabilities.borrow().clone();
        result.refresh(capabilities)?;
        result.cancel.widget().grab_focus()?;
        Ok(result)
    }

    pub fn refresh(&self, capabilities: Value) -> Result<(), Failure> {
        for (action, button) in &self.actions {
            let row = &capabilities[action_key(*action)];
            let label = row["label"].as_str().unwrap_or(action.caption());
            button.set_label(label)?;
            button.widget().get_accessible()?.set_name(Some(label));
            button.widget().set_sensitive(row["available"] == true)?;
        }
        *self.state.capabilities.borrow_mut() = capabilities;
        Ok(())
    }

    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        Ok(())
    }
    pub fn take_choice(&self) -> Option<LogoutChoice> {
        self.state.choice.borrow_mut().take()
    }
    pub fn selection_error(&self, message: &str) -> Result<(), Failure> {
        self.status.set_text(message)?;
        Ok(())
    }
    pub fn key_controller(&self) -> &EventControllerKey {
        &self.keys
    }
}

impl Drop for LogoutDialog {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

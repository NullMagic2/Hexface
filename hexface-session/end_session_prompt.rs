//! Module: hexface.session_manager.end_session_prompt
//! Purpose: Present native confirmation for one generation-qualified end-session request.
//! Created: 2026-12-09
//! Architecture: Installed HexTk owns UI, accessibility, keyboard input and display scaling.
//! The view returns confirmation intent; the manager rechecks policy and inhibitors before saving.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::{EndSessionIntent, EndSessionPhase, invalid};
use crate::application::ApplicationRuntime;
use crate::event_controller::{EventControllerKey, PropagationPhase};
use crate::widget_box::WidgetBox;
use crate::{BoxOrientation, Button, CheckButton, Label, OwnedWidget, Window};
use std::cell::RefCell;
use std::rc::Rc;

type Failure = Box<dyn std::error::Error>;
const SPACING: i16 = 8;
const MARGIN: i16 = 12;
const WINDOW_WIDTH: i32 = 440;
const WINDOW_HEIGHT: i32 = 220;
const KEY_ESCAPE: u32 = 0xff1b;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndSessionPromptResult {
    pub request_id: u64,
    pub confirmed: bool,
    pub allow_save: bool,
}

struct PromptState {
    request_id: u64,
    requested_save: bool,
    result: RefCell<Option<EndSessionPromptResult>>,
}

pub struct EndSessionPrompt {
    pub window: Window,
    pub confirm: Button,
    pub cancel: Button,
    pub save: CheckButton,
    state: Rc<PromptState>,
    keys: EventControllerKey,
}

impl EndSessionPrompt {
    pub fn new(runtime: &ApplicationRuntime, intent: &EndSessionIntent) -> Result<Self, Failure> {
        if intent.phase != EndSessionPhase::AwaitingDialog {
            return Err(invalid("End-session prompt requires an awaiting request").into());
        }
        let state = Rc::new(PromptState {
            request_id: intent.id,
            requested_save: intent.requested_save,
            result: RefCell::new(None),
        });
        let window = Window::with_environment(&runtime.window_environment())?;
        window
            .widget()
            .set_name(Some("hexface-end-session-prompt"))?;
        window.set_title(Some("Hexface · End session"))?;
        window.set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT)?;
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        root.widget()
            .set_margins(crate::widget_layout::WidgetMargins {
                left: MARGIN,
                right: MARGIN,
                top: MARGIN,
                bottom: MARGIN,
            })?;
        let heading = Label::new(format!("{} from this session?", &intent.caption));
        heading.set_line_wrap(true)?;
        root.pack_start(OwnedWidget::new(heading), false, true, 0)?;
        let description = Label::new("Your applications may ask you to save unfinished work.");
        description.set_line_wrap(true)?;
        root.pack_start(OwnedWidget::new(description), false, true, 0)?;
        let save = CheckButton::new("Save session for the next login");
        save.widget().set_name(Some("end-session-save"))?;
        save.set_active(intent.requested_save && intent.save_session)?;
        save.widget()
            .set_sensitive(intent.requested_save && intent.save_session)?;
        root.pack_start(OwnedWidget::new(save.clone()), false, true, 0)?;
        let buttons = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let cancel = Button::new("Cancel");
        let confirm = Button::new(&intent.caption);
        for button in [&cancel, &confirm] {
            buttons.pack_start(OwnedWidget::new(button.clone()), true, true, 0)?;
        }
        root.pack_start(OwnedWidget::new(buttons), false, true, 0)?;
        super::ui::attach(runtime, &window, OwnedWidget::new(root))?;
        confirm.widget().set_can_default(true)?;
        window.set_default_button(Some(&confirm))?;
        window
            .widget()
            .desktop_accessible()?
            .set_name(Some("Hexface end session"));
        confirm
            .widget()
            .desktop_accessible()?
            .set_name(Some(&intent.caption));
        cancel.widget().desktop_accessible()?.set_name(Some("Cancel"));
        save.widget()
            .desktop_accessible()?
            .set_name(Some("Save session for the next login"));
        let weak = Rc::downgrade(&state);
        let selected_save = save.clone();
        confirm.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                *state.result.borrow_mut() = Some(EndSessionPromptResult {
                    request_id: state.request_id,
                    confirmed: true,
                    allow_save: state.requested_save && selected_save.is_active(),
                });
            }
        })?;
        let weak = Rc::downgrade(&state);
        cancel.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                *state.result.borrow_mut() = Some(EndSessionPromptResult {
                    request_id: state.request_id,
                    confirmed: false,
                    allow_save: false,
                });
            }
        })?;
        let weak = Rc::downgrade(&state);
        window.widget().connect_changed(move |change| {
            if matches!(change, crate::widget::WidgetChange::Destroyed) {
                if let Some(state) = weak.upgrade() {
                    let mut result = state.result.borrow_mut();
                    if result.is_none() {
                        *result = Some(EndSessionPromptResult {
                            request_id: state.request_id,
                            confirmed: false,
                            allow_save: false,
                        });
                    }
                }
            }
        })?;
        let keys = EventControllerKey::new(&window.widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let weak = Rc::downgrade(&state);
        keys.connect_key_pressed(move |event| {
            if event.keyval != KEY_ESCAPE {
                return false;
            }
            if let Some(state) = weak.upgrade() {
                *state.result.borrow_mut() = Some(EndSessionPromptResult {
                    request_id: state.request_id,
                    confirmed: false,
                    allow_save: false,
                });
            }
            true
        });
        Ok(Self {
            window,
            confirm,
            cancel,
            save,
            state,
            keys,
        })
    }

    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        self.cancel.widget().grab_focus()?;
        Ok(())
    }

    pub fn take_result(&self) -> Option<EndSessionPromptResult> {
        self.state.result.borrow_mut().take()
    }

    pub fn key_controller(&self) -> &EventControllerKey {
        &self.keys
    }
}

impl Drop for EndSessionPrompt {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

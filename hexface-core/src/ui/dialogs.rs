use super::Result;
use super::accessibility::WidgetAccessibility;
use hextk::{
    CheckButton, OwnedWidget, Window,
    dialog::{DialogFlags, DialogWindow, MessageButtons, MessageDialog, MessageType, ResponseId},
    widget::WidgetChange,
    window::{WeakWindow, WindowPosition},
};
use std::{cell::Cell, rc::Rc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    Dismiss,
    Cancel,
    Confirm,
    CloseTab,
    CloseWindow,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub response: Response,
    pub checked: bool,
}
#[derive(Debug, Clone, Copy)]
pub enum Notice {
    Information,
    Warning,
    Error,
}
pub struct Prompt {
    message: MessageDialog,
    buttons: Vec<(ResponseId, Response)>,
    check: Option<CheckButton>,
    answer: Rc<Cell<Option<Answer>>>,
    parent: Option<WeakWindow>,
}
impl Prompt {
    pub fn notice(
        parent: Option<&Window>,
        severity: Notice,
        title: &str,
        primary: &str,
        detail: &str,
    ) -> Result<Self> {
        let kind = match severity {
            Notice::Information => MessageType::Info,
            Notice::Warning => MessageType::Warning,
            Notice::Error => MessageType::Error,
        };
        Self::build(
            parent,
            kind,
            title,
            primary,
            detail,
            &[("Close", ResponseId::CLOSE, Response::Dismiss)],
            None,
        )
    }
    pub fn confirm(
        parent: Option<&Window>,
        title: &str,
        primary: &str,
        detail: &str,
        accept: &str,
    ) -> Result<Self> {
        Self::build(
            parent,
            MessageType::Question,
            title,
            primary,
            detail,
            &[
                ("Cancel", ResponseId::CANCEL, Response::Cancel),
                (accept, ResponseId::YES, Response::Confirm),
            ],
            None,
        )
    }
    pub fn close_tabs(
        parent: Option<&Window>,
        count: Option<usize>,
        remember: Option<bool>,
    ) -> Result<Self> {
        let count = count.map_or("multiple".into(), |n| n.to_string());
        let detail = format!(
            "This window has {count} tabs open. Closing the window will close all its tabs."
        );
        Self::build(
            parent,
            MessageType::Warning,
            "Warning",
            "Close window with multiple tabs?",
            &detail,
            &[
                ("Cancel", ResponseId::CANCEL, Response::Cancel),
                ("Close Tab", ResponseId::CLOSE, Response::CloseTab),
                ("Close Window", ResponseId::YES, Response::CloseWindow),
            ],
            remember.map(|v| ("Do not ask me again", v)),
        )
    }
    pub(super) fn online(parent: Option<&Window>) -> Result<Self> {
        let prompt = Self::build(
            parent,
            MessageType::Question,
            "Read the manual",
            "Read the manual online?",
            "The documentation will open in your web browser.",
            &[
                ("Cancel", ResponseId::CANCEL, Response::Cancel),
                ("Read Online", ResponseId::YES, Response::Confirm),
            ],
            Some(("Always open the online documentation", false)),
        )?;
        prompt.set_default(ResponseId::YES)?;
        Ok(prompt)
    }
    fn set_default(&self, id: ResponseId) -> Result<()> {
        let dialog = self.dialog();
        dialog.set_default_response(id)?;
        dialog
            .window()
            .set_focus(dialog.get_widget_for_response(id).as_ref())?;
        Ok(())
    }
    fn build(
        parent: Option<&Window>,
        kind: MessageType,
        title: &str,
        primary: &str,
        detail: &str,
        actions: &[(&str, ResponseId, Response)],
        option: Option<(&str, bool)>,
    ) -> Result<Self> {
        if parent.is_some_and(|p| p.widget().is_destroyed()) {
            return Err("The parent window is closed".into());
        }
        let message = MessageDialog::with_flags(
            parent,
            DialogFlags {
                modal: true,
                destroy_with_parent: true,
                use_header_bar: false,
            },
            kind,
            MessageButtons::None,
            primary,
        )?;
        message.set_secondary_text(Some(detail))?;
        let dialog = message.dialog();
        let window = dialog.window();
        window.set_title(Some(title))?;
        window.set_position(if parent.is_some() {
            WindowPosition::CenterOnParent
        } else {
            WindowPosition::Center
        })?;
        let accessible = window.widget().desktop_accessible()?;
        accessible.set_name(Some(primary));
        accessible.set_description(Some(detail));
        let mut buttons = vec![];
        for &(label, id, response) in actions {
            let button = dialog.add_button(label, id)?;
            button.widget().desktop_accessible()?.set_name(Some(label));
            buttons.push((id, response));
        }
        let check = if let Some((label, checked)) = option {
            let toggle = CheckButton::new_with_label(label);
            toggle.set_active(checked)?;
            toggle.widget().desktop_accessible()?.set_name(Some(label));
            dialog.get_content_area().pack_start(
                OwnedWidget::new(toggle.clone()),
                false,
                true,
                5,
            )?;
            Some(toggle)
        } else {
            None
        };
        let answer = Rc::new(Cell::new(None));
        let result = answer.clone();
        let options = buttons.clone();
        let toggle = check.clone();
        let parent = parent.map(Window::downgrade);
        let owner = parent.clone();
        dialog.connect_response(move |(dialog, id)| {
            if result.get().is_some() {
                return;
            }
            let response = if alive(&owner) {
                options
                    .iter()
                    .find(|(key, _)| key == id)
                    .map_or(Response::Cancel, |(_, r)| *r)
            } else {
                Response::Cancel
            };
            result.set(Some(Answer {
                response,
                checked: response != Response::Cancel
                    && toggle.as_ref().is_some_and(CheckButton::is_active),
            }));
            dialog.window().widget().destroy();
        });
        let result = answer.clone();
        window.widget().connect_changed(move |change| {
            if matches!(change, WidgetChange::Destroyed) && result.get().is_none() {
                result.set(Some(Answer {
                    response: Response::Cancel,
                    checked: false,
                }));
            }
        })?;
        let weak = dialog.downgrade();
        dialog.connect_close_phase(false, move |request| {
            request.stop_emission();
            if let Some(d) = weak.upgrade() {
                let _ = d.response(ResponseId::CANCEL);
            }
        });
        let prompt = Self {
            message,
            buttons,
            check,
            answer,
            parent,
        };
        prompt.set_default(actions[0].1)?;
        Ok(prompt)
    }
    pub fn dialog(&self) -> DialogWindow {
        self.message.dialog()
    }
    pub fn choices(&self) -> impl Iterator<Item = Response> + '_ {
        self.buttons.iter().map(|(_, r)| *r)
    }
    pub fn checkbox(&self) -> Option<&CheckButton> {
        self.check.as_ref()
    }
    pub fn show(&self) -> Result<()> {
        self.show_on(None)
    }
    pub fn show_on(&self, runtime: Option<&hextk::application::ApplicationRuntime>) -> Result<()> {
        let window = self.dialog().window();
        if !alive(&self.parent) {
            window.widget().destroy();
            return Err("The parent window is closed".into());
        }
        if let Some(runtime) = runtime {
            super::placement::present(runtime, &window)?;
        } else {
            window.widget().show_all()?;
        }
        if let Some(focus) = window.get_focus() {
            focus.widget_state().grab_focus()?;
        }
        Ok(())
    }
    pub fn answer(&self) -> Option<Answer> {
        if !alive(&self.parent) && self.answer.get().is_none() {
            self.dialog().window().widget().destroy();
        }
        self.answer.get()
    }
}
fn alive(owner: &Option<WeakWindow>) -> bool {
    owner
        .as_ref()
        .is_none_or(|weak| weak.upgrade().is_some_and(|w| !w.widget().is_destroyed()))
}
impl Drop for Prompt {
    fn drop(&mut self) {
        self.dialog().window().widget().destroy();
    }
}

//! A filename change updates the linked button immediately. The one-second
//! warning is advisory and belongs only to the current edit.
use super::accessibility::WidgetAccessibility;
use super::{Result, placement::label_control};
use hextk::{
    Button, Label, MainLoop, MainSourceId,
    accelerator::ACCEL_CONTROL,
    entry::{Entry, EntryIconPosition},
    widget::{WidgetChange, WidgetEventKind},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Validity {
    Empty,
    Separator,
    TooLong,
    Rejected(&'static str),
    Valid,
    Whitespace,
}
impl Validity {
    pub fn allowed(self) -> bool {
        matches!(self, Self::Valid | Self::Whitespace)
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Enter a name",
            Self::Separator => "A filename cannot contain a directory separator",
            Self::TooLong => "Filename is too long",
            Self::Rejected(message) => message,
            Self::Valid => "",
            Self::Whitespace => "Filenames should not start or end with a space",
        }
    }
}
pub fn validate(text: &str, maximum: Option<usize>) -> Validity {
    if text.is_empty() {
        Validity::Empty
    } else if text.contains(['/', '\0']) {
        Validity::Separator
    } else if maximum.is_some_and(|limit| text.chars().count() > limit) {
        Validity::TooLong
    } else if text.trim() != text {
        Validity::Whitespace
    } else {
        Validity::Valid
    }
}

type Extra = fn(&str) -> Option<&'static str>;
struct State {
    entry: Entry,
    hint: Label,
    submit: Button,
    original: Option<String>,
    maximum: Option<usize>,
    extra: Extra,
    changed: Box<dyn Fn(Validity)>,
    current: Cell<Validity>,
    main_loop: MainLoop,
    pending: Cell<Option<MainSourceId>>,
    generation: Cell<u64>,
}
impl State {
    fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(id) = self.pending.take() {
            self.main_loop.source_remove(id);
        }
    }
    fn show(&self, status: Validity) -> Result<()> {
        let message = status.message();
        self.hint.set_text(message)?;
        self.entry
            .widget()
            .desktop_accessible()?
            .set_description((!message.is_empty()).then_some(message));
        let icon = match status {
            Validity::Whitespace => Some("dialog-warning"),
            Validity::Valid | Validity::Empty => None,
            _ => Some("dialog-error"),
        };
        self.entry
            .set_icon_from_icon_name(EntryIconPosition::Secondary, icon, None)?;
        Ok(())
    }
    fn refresh(self: &Rc<Self>) -> Result<()> {
        self.cancel();
        let text = self.entry.get_text()?;
        let mut status = validate(&text, self.maximum);
        if status.allowed() {
            if let Some(reason) = (self.extra)(&text) {
                status = Validity::Rejected(reason);
            }
        }
        self.current.set(status);
        self.submit.widget().set_sensitive(status.allowed())?;
        self.entry.set_activates_default(status.allowed());
        if status == Validity::Whitespace {
            self.show(Validity::Valid)?;
            let weak = Rc::downgrade(self);
            let generation = self.generation.get();
            self.pending
                .set(Some(self.main_loop.timeout_add(1000, move || {
                    if let Some(state) = weak.upgrade().filter(|s| s.generation.get() == generation)
                    {
                        state.pending.take();
                        if !state.entry.widget().is_destroyed() {
                            let _ = state.show(Validity::Whitespace);
                        }
                    }
                    false
                })?));
        } else {
            self.show(status)?;
        }
        (self.changed)(status);
        Ok(())
    }
    fn undo(&self) -> Result<bool> {
        let Some(original) = self.original.as_deref() else {
            return Ok(false);
        };
        self.entry.set_text(original)?;
        Ok(true)
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}
pub struct FilenameInput {
    state: Rc<State>,
    changed: hextk::HandlerId,
    keys: hextk::HandlerId,
    destroy: hextk::HandlerId,
}
impl FilenameInput {
    pub fn new(
        main_loop: &MainLoop,
        label: &Label,
        submit: &Button,
        original: Option<&str>,
        maximum: Option<usize>,
        changed: impl Fn(Validity) + 'static,
    ) -> Result<Self> {
        Self::with_policy(
            main_loop,
            label,
            submit,
            original,
            maximum,
            |_| None,
            changed,
        )
    }
    /// A file manager can impose a stricter basename or byte limit.
    pub fn with_policy(
        main_loop: &MainLoop,
        label: &Label,
        submit: &Button,
        original: Option<&str>,
        maximum: Option<usize>,
        extra: Extra,
        changed: impl Fn(Validity) + 'static,
    ) -> Result<Self> {
        let entry = Entry::new(original.unwrap_or(""))?;
        label_control(label, &entry.widget())?;
        let hint = Label::new("");
        hint.set_line_wrap(true)?;
        let state = Rc::new(State {
            entry: entry.clone(),
            hint,
            submit: submit.clone(),
            original: original.map(String::from),
            maximum,
            extra,
            changed: Box::new(changed),
            current: Cell::new(Validity::Empty),
            main_loop: main_loop.clone(),
            pending: Cell::new(None),
            generation: Cell::new(0),
        });
        state.refresh()?;
        let weak = Rc::downgrade(&state);
        let changed = entry.editable().connect_text_changed(move |_| {
            if let Some(state) = weak.upgrade() {
                if state.refresh().is_err() {
                    state.entry.set_activates_default(false);
                    let _ = state.submit.widget().set_sensitive(false);
                    state
                        .current
                        .set(Validity::Rejected("Unable to validate the filename"));
                }
            }
        });
        let weak = Rc::downgrade(&state);
        let keys =
            entry
                .widget()
                .connect_specific_event(WidgetEventKind::KeyPress, move |event| {
                    event.event.get_keyval() == Some(u32::from(b'z'))
                        && event.event.get_state().unwrap_or_default() & ACCEL_CONTROL != 0
                        && weak
                            .upgrade()
                            .is_some_and(|state| state.undo().unwrap_or(false))
                })?;
        let weak = Rc::downgrade(&state);
        let destroy = entry.widget().connect_changed(move |e| {
            if matches!(e, WidgetChange::Destroyed) {
                if let Some(s) = weak.upgrade() {
                    s.cancel();
                }
            }
        })?;
        Ok(Self {
            state,
            changed,
            keys,
            destroy,
        })
    }
    pub fn entry(&self) -> &Entry {
        &self.state.entry
    }
    pub fn hint(&self) -> &Label {
        &self.state.hint
    }
    pub fn validity(&self) -> Validity {
        self.state.current.get()
    }
    pub fn warning_pending(&self) -> bool {
        self.state.pending.get().is_some()
    }
    pub fn undo(&self) -> Result<bool> {
        self.state.undo()
    }
}
impl Drop for FilenameInput {
    fn drop(&mut self) {
        self.state.cancel();
        self.entry()
            .editable()
            .disconnect_text_changed(self.changed);
        self.entry().widget().disconnect_event(self.keys);
        self.entry().widget().disconnect_changed(self.destroy);
    }
}

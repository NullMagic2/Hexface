//! Capture one physical press/release pair. Wayland editors use only events
//! delivered to their focused surface. X11 additionally owns a keyboard lease.
use super::*;
use hextk::{
    GdkNativeDisplay, HandlerId, Label, MainContext,
    accelerator::{ACCEL_ALT, ACCEL_SHIFT, accelerator_get_label},
    gdk_device::{GdkGrabStatus, GdkSeat, GdkSeatCapabilities},
    widget::{WidgetChange, WidgetEventKind as Kind, WidgetState},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Waiting,
    Pressed(AcceleratorKey),
    Accepted(AcceleratorKey),
    Cancelled,
    Unavailable,
}
impl Outcome {
    pub fn finished(self) -> bool {
        !matches!(self, Self::Waiting | Self::Pressed(_))
    }
}
pub struct Recorder {
    state: Outcome,
    code: u16,
    policy: AcceleratorPolicy,
}
impl Recorder {
    pub fn new(policy: AcceleratorPolicy) -> Self {
        Self {
            state: Outcome::Waiting,
            policy,
            code: 0,
        }
    }
    pub fn outcome(&self) -> Outcome {
        self.state
    }
    pub fn cancel(&mut self) {
        if !self.state.finished() {
            self.state = Outcome::Cancelled
        }
    }
    pub fn unavailable(&mut self) {
        if !self.state.finished() {
            self.state = Outcome::Unavailable
        }
    }
    pub fn press(&mut self, code: u16, mut keyval: u32, state: u32, mut consumed: u32) {
        if self.state.finished() {
            return;
        }
        if keyval == 0xff1b {
            self.cancel();
            return;
        }
        if self.state != Outcome::Waiting || code == 0 {
            return;
        }
        if keyval == 0xff15 && state & ACCEL_ALT != 0 {
            keyval = 0xff61;
            consumed = 0;
        }
        let mut modifiers = state & self.policy.get_default_mod_mask() & !(consumed & !ACCEL_SHIFT);
        if keyval == 0xfe20 {
            keyval = 0xff09;
            modifiers |= ACCEL_SHIFT;
        }
        let key = AcceleratorKey {
            keyval: hextk::keysym::lower_keyval(keyval),
            modifiers,
        };
        if matches!(
            keyval,
            0xffe1..=0xffee | 0xff7f | 0xfe03 | 0xfe11 | 0xff14 | 0xff7e | 0
        ) {
            return;
        }
        let text = self.policy.name(key);
        if accelerator(&text).ok() != Some(key) {
            return;
        }
        self.state = Outcome::Pressed(key);
        self.code = code;
    }
    pub fn release(&mut self, code: u16) {
        if code == self.code {
            if let Outcome::Pressed(key) = self.state {
                self.state = Outcome::Accepted(key)
            }
        }
    }
}
struct State {
    recorder: RefCell<Recorder>,
    preview: Label,
    release: Cell<Option<Box<dyn FnOnce()>>>,
}
impl State {
    fn update(&self, edit: impl FnOnce(&mut Recorder)) {
        let outcome = {
            let mut r = self.recorder.borrow_mut();
            if r.outcome().finished() {
                return;
            }
            edit(&mut r);
            r.outcome()
        };
        if outcome.finished() {
            if let Some(release) = self.release.take() {
                release();
            }
        }
        let text = match outcome {
            Outcome::Pressed(k) | Outcome::Accepted(k) => accelerator_get_label(k),
            Outcome::Waiting => "Press a shortcut".into(),
            Outcome::Cancelled => "Cancelled".into(),
            Outcome::Unavailable => "Keyboard unavailable".into(),
        };
        let _ = self.preview.set_text(&text);
    }
}
// Do not let a delayed release retire a newer grab on the same UI thread.
thread_local! {static GRABBED:Cell<bool>=const{Cell::new(false)};}
struct Lease;
impl Drop for Lease {
    fn drop(&mut self) {
        GRABBED.set(false);
    }
}
pub struct Capture {
    widget: WidgetState,
    state: Rc<State>,
    events: Vec<(WidgetState, HandlerId)>,
    changed: Option<HandlerId>,
    seat: Option<(GdkSeat, HandlerId, GdkNativeDisplay, HandlerId)>,
}
impl Capture {
    /// The owner provides a dedicated focusable editor and its visible prompt.
    pub fn focused(
        widget: &WidgetState,
        preview: &Label,
        policy: AcceleratorPolicy,
    ) -> crate::ui::Result<Self> {
        if !widget.has_focus() {
            return Err("Focus the shortcut editor first".into());
        }
        let state = Rc::new(State {
            recorder: RefCell::new(Recorder::new(policy)),
            preview: preview.clone(),
            release: Cell::new(None),
        });
        let mut editor = Self {
            widget: widget.clone(),
            state: state.clone(),
            events: vec![],
            changed: None,
            seat: None,
        };
        for kind in [
            Kind::KeyPress,
            Kind::KeyRelease,
            Kind::FocusOut,
            Kind::GrabBroken,
            Kind::Unmap,
        ] {
            let weak = Rc::downgrade(&state);
            // Intercept the key before a window accelerator can run. Still require
            // actual focus on the dedicated editor for every press and release.
            let source = if matches!(kind, Kind::KeyPress | Kind::KeyRelease) {
                widget.get_toplevel()?
            } else {
                widget.clone()
            };
            let focus = widget.clone();
            let handler = source.connect_specific_event(kind, move |e| {
                let Some(state) = weak.upgrade() else {
                    return false;
                };
                if state.recorder.borrow().outcome().finished() {
                    return false;
                }
                let key = e.event.get_keycode().unwrap_or_default();

                match kind {
                    Kind::GrabBroken => state.update(Recorder::unavailable),
                    Kind::Unmap | Kind::FocusOut => state.update(Recorder::cancel),
                    _ if !focus.has_focus() => state.update(Recorder::cancel),
                    Kind::KeyPress => state.update(|r| {
                        r.press(
                            key,
                            e.event.get_keyval().unwrap_or(0),
                            e.event.get_state().unwrap_or(0),
                            0,
                        )
                    }),
                    Kind::KeyRelease => state.update(|r| r.release(key)),
                    _ => return false,
                }
                matches!(kind, Kind::KeyPress | Kind::KeyRelease)
            })?;
            editor.events.push((source, handler));
        }
        let weak = Rc::downgrade(&state);
        editor.changed = Some(widget.connect_changed(move |change| {
            if matches!(change, WidgetChange::Destroyed) {
                if let Some(state) = weak.upgrade() {
                    state.update(Recorder::cancel);
                }
            }
        })?);
        state.update(|_| {});
        Ok(editor)
    }
    pub async fn x11(
        widget: &WidgetState,
        preview: &Label,
        policy: AcceleratorPolicy,
        display: &GdkNativeDisplay,
        context: &MainContext,
    ) -> crate::ui::Result<Self> {
        if GRABBED.replace(true) {
            return Err("Keyboard capture already active".into());
        }
        let lease = Lease;
        let mut editor = Self::focused(widget, preview, policy)?;
        let window = widget.get_window().ok_or("Unmapped shortcut editor")?;
        let seat = display.get_default_seat().ok_or("No input seat")?;
        let keyboard = seat.get_keyboard().ok_or("No keyboard")?;
        let weak = Rc::downgrade(&editor.state);
        let id = keyboard.clone();
        let removed = seat.connect_device_removed(move |device| {
            if device == &id {
                if let Some(state) = weak.upgrade() {
                    state.update(Recorder::unavailable);
                }
            }
        });
        let weak = Rc::downgrade(&editor.state);
        let id = seat.id();
        let lost = display.connect_seat_removed(move |s| {
            if s.id() == id {
                if let Some(state) = weak.upgrade() {
                    state.update(Recorder::unavailable);
                }
            }
        });
        editor.seat = Some((seat.clone(), removed, display.clone(), lost));
        let status = seat
            .grab(
                &window,
                GdkSeatCapabilities::KEYBOARD,
                false,
                None,
                None,
                None,
            )
            .await;
        if !matches!(status, Ok(GdkGrabStatus::Success)) {
            editor.state.update(Recorder::unavailable);
            return Err("Could not acquire keyboard".into());
        }
        if editor.outcome().finished() || !widget.has_focus() {
            keyboard.ungrab_async(0).await?;
            return Err("Shortcut editor lost focus".into());
        }
        let context = context.clone();
        editor.state.release.set(Some(Box::new(move || {
            context.spawn_local(async move {
                let _ = keyboard.ungrab_async(0).await;
                drop(lease);
            });
        })));
        Ok(editor)
    }
    pub fn outcome(&self) -> Outcome {
        self.state.recorder.borrow().outcome()
    }
    pub fn cancel(&self) {
        self.state.update(Recorder::cancel)
    }
    pub fn keyboard_removed(&self) {
        self.state.update(Recorder::unavailable)
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.cancel();
        for (source, id) in self.events.drain(..) {
            source.disconnect_event(id);
        }
        if let Some(id) = self.changed.take() {
            self.widget.disconnect_changed(id);
        }
        if let Some((seat, id, display, handler)) = self.seat.take() {
            seat.disconnect(id);
            display.disconnect(handler);
        }
    }
}

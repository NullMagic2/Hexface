//! Module: hexface.mixer
//! Purpose: Put a speaker in the panel that opens the volumes of all programs.
//! Created: 2026-12-22
//! Architecture: Each speaker follows the sound server through a client with a thread of its
//! own. The panel repaints it when the client has news. A timer runs only while the popup is
//! open. Weak callbacks cannot outlive the speaker.
use super::*;
use crate::session_host::{
    shell::start_menu::PanelAnchor,
    window_kit::{self, MIDDLE_BUTTON},
};
use client::{Client, Command, State};
use hex_toolkit::{
    ScaleFactor,
    panel_plugins::PluginSettings,
    widget::{WidgetEventKind, WidgetStateFlags},
};
use popup::Popup;
use server::{Device, Strip, Target};
use std::rc::Weak;
use text::text;

mod client;
mod popup;
mod server;
mod strip;
mod text;

/// The popup follows its levels at this pace.
const POPUP_MS: u64 = 33;
const FULL: u32 = 100;
/// What one step of the wheel changes, in percent.
const WHEEL_STEP: f64 = 5.;
/// The part of the panel icon size that the speaker takes, in percent.
const SPEAKER_PART: u32 = 80;

const SPEAKER: &str = r#"<path d="M4 9.3v5.400h3.300l4.700 4V5.300l-4.700 4Z"/>"#;
/// From quiet to loud.
const WAVES: [&str; 2] = [
    r#"<path d="M15 9.300a4 4 0 0 1 0 5.400"/>"#,
    r#"<path d="M17.600 6.800a7.500 7.500 0 0 1 0 10.400"/>"#,
];
const SILENCE: &str = r#"<path d="M15.500 9.500l5 5M20.500 9.500l-5 5"/>"#;

/// A speaker with a wave for each half of the volume, or a cross.
fn speaker(strip: Option<&Strip>) -> String {
    let waves = match strip.filter(|strip| !strip.muted) {
        None => return format!("{SPEAKER}{SILENCE}"),
        Some(strip) => strip.percent.div_ceil(FULL / WAVES.len() as u32),
    };
    let waves = WAVES.iter().take(waves as usize).copied();
    [SPEAKER].into_iter().chain(waves).collect()
}

fn output(state: &State) -> Option<&Strip> {
    let mut strips = state.strips.iter();
    strips.find(|strip| strip.target == Target::Output)
}

#[derive(Clone, PartialEq)]
struct Paint {
    scale: ScaleFactor,
    edge: u32,
    output: Option<Strip>,
}

pub(super) struct Mixer {
    pub button: Button,
    id: u64,
    client: Client,
    painted: RefCell<Option<Paint>>,
    popup: RefCell<Option<Rc<Popup>>>,
    /// A click asked for the popup, which the timer then opens.
    opening: Cell<bool>,
}

impl Drop for Mixer {
    fn drop(&mut self) {
        if let Some(popup) = self.popup.get_mut().take() {
            popup.close();
        }
    }
}

impl Mixer {
    pub fn new(app: &Rc<App>, id: u64) -> Result<Rc<Self>> {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_name(Some(&format!("plugin-mixer-{id}")))?;
        window_kit::class(&widget, "notification-bell")?;
        widget.set_can_focus(true)?;
        widget.set_focus_on_click(false)?;
        let this = Rc::new(Self {
            button: button.clone(),
            id,
            client: Client::start()?,
            painted: Default::default(),
            popup: Default::default(),
            opening: Cell::new(false),
        });
        let (weak, host) = (Rc::downgrade(&this), Rc::downgrade(app));
        this.button.connect_clicked(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                if this.is_open() {
                    this.close();
                } else {
                    app.report(this.open(&app));
                }
            }
        })?;
        let weak = Rc::downgrade(&this);
        widget.connect_specific_event(WidgetEventKind::ButtonPress, move |press| {
            let middle = press.event.get_button() == Some(MIDDLE_BUTTON);
            if let Some(this) = weak.upgrade().filter(|_| middle)
                && let Some(output) = output(&this.client.state())
            {
                this.client
                    .send(Command::Mute(Target::Output, !output.muted));
            }
            middle
        })?;
        let weak = Rc::downgrade(&this);
        widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
            use hex_toolkit::gdk_event::GdkScrollDirection as Direction;
            let steps = match event.event.get_scroll_direction() {
                Some(Direction::Up) => 1.,
                Some(Direction::Down) => -1.,
                _ => event.event.get_scroll_deltas().map_or(0., |by| -by.y),
            };
            if let Some(this) = weak.upgrade()
                && let Some(output) = output(&this.client.state())
            {
                let volume = f64::from(output.percent) + steps * WHEEL_STEP;
                // A volume above the full one, set by another program, may only go down.
                let most = f64::from(output.percent.max(FULL));
                let volume = volume.clamp(0., most).round() as u32;
                this.client.send(Command::Volume(Target::Output, volume));
            }
            true
        })?;
        Ok(this)
    }

    pub fn is_open(&self) -> bool {
        self.opening.get() || self.popup.borrow().is_some()
    }

    /// Whether the sound server has news for the speaker.
    pub fn stirred(&self) -> bool {
        self.client.stirred()
    }

    pub fn close(&self) {
        self.opening.set(false);
        let popup = self.popup.take();
        if let Some(popup) = popup {
            popup.close();
        }
        self.client.send(Command::Meters(false));
        let widget = self.button.widget();
        let _ = widget.unset_state_flags(WidgetStateFlags::CHECKED);
    }

    fn open(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        if !app.menu_current(self.id, &PluginSettings::Mixer)? {
            return Ok(());
        }
        self.opening.set(true);
        self.client.send(Command::Meters(true));
        let widget = self.button.widget();
        widget.set_state_flags(WidgetStateFlags::CHECKED, false)?;
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        app.session_application
            .main_loop()
            .timeout_add(POPUP_MS, move || {
                let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) else {
                    return false;
                };
                let result = this.tick(&app);
                if result.is_err() {
                    this.close();
                }
                app.report(result);
                this.is_open()
            })?;
        Ok(())
    }

    fn tick(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        if app.busy.get() {
            return Ok(());
        }
        let place = self.place(app);
        let popup = self.popup.borrow().clone();
        match (popup, place) {
            (Some(popup), Some(place)) if !popup.closed() && popup.in_place(&place) => {
                popup.update(app, &self.client.state())
            }
            (None, Some(place)) if self.opening.get() => {
                let popup = Popup::open(self, app, place)?;
                self.opening.set(false);
                self.popup.replace(Some(popup));
                Ok(())
            }
            _ => {
                self.close();
                Ok(())
            }
        }
    }

    fn place(&self, app: &App) -> Option<PanelAnchor> {
        let surfaces = app.surfaces.try_borrow().ok()?;
        let surface = surfaces
            .values()
            .find(|surface| surface.mixers.contains_key(&self.id))?;
        surface.anchor(&self.button.widget())
    }

    fn refresh(&self, scale: ScaleFactor, edge: u32) -> Result<()> {
        let state = self.client.state();
        let paint = Paint {
            scale,
            edge,
            output: output(&state).cloned(),
        };
        if self.painted.borrow().as_ref() == Some(&paint) {
            return Ok(());
        }
        let drawing = speaker(paint.output.as_ref());
        let size = (edge * SPEAKER_PART / FULL).max(1);
        let drawing = indicator::images::panel_outline(&drawing, size)?;
        drawing.widget().show()?;
        if let Some(old) = self.button.set_child(Some(&OwnedWidget::new(drawing)))? {
            old.widget_state().destroy();
        }
        let widget = self.button.widget();
        widget.set_size_request(edge as i32, edge as i32);
        let name = match &paint.output {
            None => text().unavailable.to_owned(),
            Some(output) if output.muted => format!("{} · {}", output.name, text().muted),
            Some(output) => format!("{} · {}%", output.name, output.percent),
        };
        widget.get_accessible()?.set_name(Some(&name));
        widget.set_tooltip_text(Some(&name))?;
        self.painted.replace(Some(paint));
        Ok(())
    }
}

impl OutputSurfaces {
    pub(super) fn refresh_mixers(&self, app: &App) -> Result<()> {
        let Some(placement) = &self.placement else {
            return Ok(());
        };
        let height = app.panel_height_for(&self.panel_key);
        let layout = app.panel_layout_for(&self.panel_key);
        let edge = layout.effective_icon_size(height).clamp(8, 128) as u32;
        for mixer in self.mixers.values() {
            mixer.refresh(placement.scale, edge)?;
        }
        Ok(())
    }
}

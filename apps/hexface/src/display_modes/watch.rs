//! A separate event queue avoids consuming input or window events from HexTk.
//! RandR GetScreenInfo can ask the driver to rescan every connector. Keep it
//! off the periodic task, notification and wallpaper update paths.
use crate::desktop_shell::SwayEventWatch;
use crate::gdk_desktop::GdkNativeDisplay;
use std::time::{Duration, Instant};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        randr::{ConnectionExt as _, NotifyMask},
        xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask},
    },
    rust_connection::RustConnection,
};

enum OutputEvents {
    X11(RustConnection, RootAtoms),
    Sway(SwayEventWatch),
}

struct RootAtoms {
    properties: Vec<u32>,
    /// The XSETTINGS selection, which carries the scale: its owner announces itself with
    /// MANAGER and publishes on a window of its own.
    settings: u32,
    manager: u32,
}

/// Follow what the settings manager publishes; it can be gone already.
fn follow_settings(x: &RustConnection, owner: u32) {
    let events = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    if owner != 0
        && let Ok(request) = x.change_window_attributes(owner, &events)
    {
        let _ = request.check();
    }
}

pub(crate) struct OutputWatch {
    events: Option<OutputEvents>,
    last: Option<Instant>,
    pending: bool,
}

impl OutputWatch {
    pub(crate) fn new_for_display(display: &GdkNativeDisplay) -> Self {
        let events = if display.is_wayland() {
            SwayEventWatch::connect(&["output"]).map(OutputEvents::Sway)
        } else {
            Self::subscribe(display.get_name()).map(|(x, p)| OutputEvents::X11(x, p))
        };
        Self {
            events,
            last: None,
            pending: false,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn new(display: &str) -> Self {
        Self {
            events: Self::subscribe(display).map(|(x, p)| OutputEvents::X11(x, p)),
            last: None,
            pending: false,
        }
    }

    fn subscribe(display: &str) -> Option<(RustConnection, RootAtoms)> {
        let (x, screen) = x11rb::connect(Some(display)).ok()?;
        let root = x.setup().roots.get(screen)?.root;
        let mut properties = vec![u32::from(AtomEnum::RESOURCE_MANAGER)];
        for name in [
            b"_NET_WORKAREA".as_slice(),
            b"_ICC_PROFILE",
            b"_HEXTK_OUTPUT_WORKAREAS",
            b"_XSETTINGS_SETTINGS",
        ] {
            properties.push(x.intern_atom(false, name).ok()?.reply().ok()?.atom);
        }
        let selection = format!("_XSETTINGS_S{screen}");
        let settings = x
            .intern_atom(false, selection.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let manager = x.intern_atom(false, b"MANAGER").ok()?.reply().ok()?.atom;
        x.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        )
        .ok()?
        .check()
        .ok()?;
        x.randr_select_input(
            root,
            NotifyMask::SCREEN_CHANGE
                | NotifyMask::CRTC_CHANGE
                | NotifyMask::OUTPUT_CHANGE
                | NotifyMask::OUTPUT_PROPERTY,
        )
        .ok()?
        .check()
        .ok()?;
        follow_settings(
            &x,
            x.get_selection_owner(settings).ok()?.reply().ok()?.owner,
        );
        Some((
            x,
            RootAtoms {
                properties,
                settings,
                manager,
            },
        ))
    }

    pub(crate) fn retry(&mut self) {
        self.last = None;
    }

    fn poll_events(&mut self) {
        let mut broken = false;
        match &mut self.events {
            Some(OutputEvents::X11(x, atoms)) => {
                for _ in 0..256 {
                    match x.poll_for_event() {
                        Ok(Some(
                            Event::RandrNotify(_)
                            | Event::RandrScreenChangeNotify(_)
                            | Event::ConfigureNotify(_),
                        )) => self.pending = true,
                        Ok(Some(Event::PropertyNotify(e))) => {
                            self.pending |= atoms.properties.contains(&e.atom);
                        }
                        Ok(Some(Event::ClientMessage(e))) if e.type_ == atoms.manager => {
                            let [_, selection, owner, ..] = e.data.as_data32();
                            if selection == atoms.settings {
                                follow_settings(x, owner);
                                self.pending = true;
                            }
                        }
                        Ok(Some(_)) => (),
                        Ok(None) => break,
                        Err(_) => {
                            broken = true;
                            break;
                        }
                    }
                }
            }
            Some(OutputEvents::Sway(watch)) => match watch.changed() {
                Some(true) => self.pending = true,
                Some(false) => (),
                None => {
                    broken = true;
                    self.pending = true;
                }
            },
            None => (),
        }
        if broken {
            self.events = None;
        }
    }

    pub(crate) fn is_due(&mut self) -> bool {
        self.poll_events();
        // Also catch missed notifications and legacy servers without RandR events.
        let fallback = if self.events.is_some() {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(1)
        };
        self.pending || self.last.is_none_or(|last| last.elapsed() >= fallback)
    }

    pub(crate) fn due(&mut self) -> bool {
        if self.is_due() {
            self.pending = false;
            self.last = Some(Instant::now());
            true
        } else {
            false
        }
    }
}

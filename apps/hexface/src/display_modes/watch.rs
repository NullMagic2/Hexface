//! A separate event queue avoids consuming input or window events from HexTk.
//! RandR GetScreenInfo can ask the driver to rescan every connector. Keep it
//! off the periodic task, notification and wallpaper update paths.
use std::time::{Duration, Instant};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        randr::{ConnectionExt as _, Notify, NotifyMask},
        xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask},
    },
    rust_connection::RustConnection,
};

pub struct OutputWatch {
    /// Connection, root properties that matter, output properties to ignore.
    events: Option<(RustConnection, Vec<u32>, Vec<u32>)>,
    last: Option<Instant>,
    pending: bool,
}

impl OutputWatch {
    pub fn new(display: &str) -> Self {
        Self {
            events: Self::subscribe(display),
            last: None,
            pending: false,
        }
    }

    fn subscribe(display: &str) -> Option<(RustConnection, Vec<u32>, Vec<u32>)> {
        let (x, screen) = x11rb::connect(Some(display)).ok()?;
        let root = x.setup().roots.get(screen)?.root;
        let mut properties = vec![u32::from(AtomEnum::RESOURCE_MANAGER)];
        for name in [
            b"_NET_WORKAREA".as_slice(),
            b"_ICC_PROFILE",
            b"_HEXTK_OUTPUT_WORKAREAS",
        ] {
            properties.push(x.intern_atom(false, name).ok()?.reply().ok()?.atom);
        }
        // Xorg rewrites these whenever a client makes it probe the connectors. They
        // describe the hardware, so reacting to them would probe again, endlessly.
        let mut probed = Vec::new();
        for name in [b"EDID".as_slice(), b"non-desktop"] {
            probed.push(x.intern_atom(false, name).ok()?.reply().ok()?.atom);
        }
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
        Some((x, properties, probed))
    }

    pub(crate) fn retry(&mut self) {
        self.last = None;
    }

    fn poll_events(&mut self) {
        if let Some((x, properties, probed)) = &self.events {
            for _ in 0..256 {
                match x.poll_for_event() {
                    Ok(Some(Event::RandrNotify(e)))
                        if e.sub_code == Notify::OUTPUT_PROPERTY
                            && probed.contains(&e.u.as_op().atom) => {}
                    Ok(Some(
                        Event::RandrNotify(_)
                        | Event::RandrScreenChangeNotify(_)
                        | Event::ConfigureNotify(_),
                    )) => self.pending = true,
                    Ok(Some(Event::PropertyNotify(e))) => {
                        self.pending |= properties.contains(&e.atom);
                    }
                    Ok(Some(_)) => (),
                    Ok(None) => break,
                    Err(_) => {
                        self.events = None;
                        break;
                    }
                }
            }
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

    pub fn due(&mut self) -> bool {
        if self.is_due() {
            self.pending = false;
            self.last = Some(Instant::now());
            true
        } else {
            false
        }
    }
}

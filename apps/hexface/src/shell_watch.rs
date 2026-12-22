//! Observe root and client changes on an independent connection. Never consume
//! input belonging to the toolkit or select an exclusive WM event mask.
use crate::desktop_shell::SwayEventWatch;
use crate::gdk_desktop::GdkNativeDisplay;
use std::collections::BTreeSet;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{ChangeWindowAttributesAux, ConnectionExt, EventMask},
    },
    rust_connection::RustConnection,
};

enum ShellWatchBackend {
    X11 {
        wire: RustConnection,
        root: u32,
        properties: BTreeSet<u32>,
        clients: BTreeSet<u32>,
    },
    Sway(SwayEventWatch),
}

pub(crate) struct ShellWatch {
    backend: ShellWatchBackend,
}
impl ShellWatch {
    pub(crate) fn new_for_display(display: &GdkNativeDisplay, tasks: bool) -> Option<Self> {
        if display.is_wayland() {
            let topics: &[&str] = if tasks {
                &["window", "workspace", "shutdown"]
            } else {
                &["workspace", "shutdown"]
            };
            return SwayEventWatch::connect(topics).map(|watch| Self {
                backend: ShellWatchBackend::Sway(watch),
            });
        }
        Self::new(display.get_name(), tasks)
    }

    pub(crate) fn new(display: &str, tasks: bool) -> Option<Self> {
        let (wire, screen) = x11rb::connect(Some(display)).ok()?;
        let root = wire.setup().roots.get(screen)?.root;
        let mut names = vec![
            "_NET_WORKAREA",
            "_NET_SUPPORTED",
            "_NET_CURRENT_DESKTOP",
            "_NET_DESKTOP_NAMES",
            "_NET_NUMBER_OF_DESKTOPS",
            "_NET_SUPPORTING_WM_CHECK",
        ];
        let mut mask = EventMask::PROPERTY_CHANGE;
        if tasks {
            mask |= EventMask::SUBSTRUCTURE_NOTIFY;
            names.extend([
                "_NET_CLIENT_LIST",
                "_NET_CLIENT_LIST_STACKING",
                "_NET_ACTIVE_WINDOW",
                "_NET_SHOWING_DESKTOP",
                "_NET_WM_NAME",
                "WM_NAME",
                "WM_CLASS",
                "WM_HINTS",
                "_NET_WM_ICON",
                "_NET_WM_STATE",
                "_NET_WM_DESKTOP",
                "_NET_WM_WINDOW_TYPE",
                "WM_STATE",
                "_NET_WM_ICON_NAME",
                "_NET_WM_VISIBLE_NAME",
            ]);
        }
        wire.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(mask))
            .ok()?
            .check()
            .ok()?;
        let mut properties = BTreeSet::new();
        for name in names {
            properties.insert(
                wire.intern_atom(false, name.as_bytes())
                    .ok()?
                    .reply()
                    .ok()?
                    .atom,
            );
        }
        Some(Self {
            backend: ShellWatchBackend::X11 {
                wire,
                root,
                properties,
                clients: BTreeSet::new(),
            },
        })
    }

    pub(crate) fn observe(&mut self, clients: impl Iterator<Item = u32>) {
        let ShellWatchBackend::X11 {
            wire,
            clients: tracked,
            ..
        } = &mut self.backend
        else {
            return;
        };
        let next: BTreeSet<_> = clients.collect();
        for &id in tracked.symmetric_difference(&next) {
            let mask = if next.contains(&id) {
                EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY
            } else {
                EventMask::NO_EVENT
            };
            // A window may disappear between the snapshot and subscription.
            if let Ok(cookie) =
                wire.change_window_attributes(id, &ChangeWindowAttributesAux::new().event_mask(mask))
            {
                let _ = cookie.check();
            }
        }
        *tracked = next;
    }

    pub(crate) fn changed(&mut self) -> bool {
        match &mut self.backend {
            ShellWatchBackend::Sway(watch) => watch.changed().unwrap_or(true),
            ShellWatchBackend::X11 {
                wire,
                root,
                properties,
                clients,
            } => {
                let mut dirty = false;
                for _ in 0..512 {
                    match wire.poll_for_event() {
                        Ok(Some(Event::PropertyNotify(e))) => dirty |= properties.contains(&e.atom),
                        Ok(Some(
                            Event::MapNotify(_)
                            | Event::UnmapNotify(_)
                            | Event::DestroyNotify(_)
                            | Event::ReparentNotify(_),
                        )) => dirty = true,
                        Ok(Some(Event::ConfigureNotify(e))) => {
                            dirty |= e.window == *root || clients.contains(&e.window)
                        }
                        Ok(Some(_)) => (),
                        Ok(None) => return dirty,
                        Err(_) => return true,
                    }
                }
                true
            }
        }
    }
}

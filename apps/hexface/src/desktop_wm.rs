//! Shared frame geometry and reservation wire format. The event loop lives in hexface-wm.
use crate::{PixelRect, ScaleFactor};
pub use hexface_wm::{run_managed, run_on};
pub const PANEL_RESERVATION_PROPERTY: &[u8] = b"_HEXTK_PANEL_RESERVATION";
pub const WORKAREA_VERSION: u32 = 1;
pub const WORKAREA_RECORD_WORDS: usize = 8;
pub const FRAME_BORDER_LOGICAL: i64 = 4;
pub const FRAME_TITLE_LOGICAL: i64 = 32;
pub type DesktopWmResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopWmOutput {
    pub name: String,
    pub bounds: PixelRect,
    pub scale: ScaleFactor,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesktopFrameExtents {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

impl DesktopFrameExtents {
    pub fn for_scale(scale: ScaleFactor, decorated: bool, fullscreen: bool) -> Self {
        if !decorated || fullscreen {
            return Self::default();
        }
        let border = scale
            .snap_edge(FRAME_BORDER_LOGICAL)
            .expect("bounded frame border") as u32;
        let title = scale
            .snap_edge(FRAME_TITLE_LOGICAL)
            .expect("bounded frame title") as u32;
        Self {
            left: border,
            right: border,
            top: title,
            bottom: border,
        }
    }

    pub fn outer(self, client: PixelRect) -> PixelRect {
        rect(
            client.x() - i64::from(self.left),
            client.y() - i64::from(self.top),
            client.width().saturating_add(self.left + self.right),
            client.height().saturating_add(self.top + self.bottom),
        )
    }

    pub fn inner(self, frame: PixelRect) -> PixelRect {
        rect(
            frame.x() + i64::from(self.left),
            frame.y() + i64::from(self.top),
            frame.width().saturating_sub(self.left + self.right).max(1),
            frame.height().saturating_sub(self.top + self.bottom).max(1),
        )
    }

    pub fn words(self) -> Vec<u32> {
        vec![self.left, self.right, self.top, self.bottom]
    }
}

pub use hexface_wm::workarea::{
    DesktopReservation, DesktopReservationEdge, desktop_workarea, strut_reservations,
};
use hexface_wm::workarea::{rect, wire_rect};

/// Resolve a published per-output rectangle only when its complete record and native bounds
/// agree. An invalid extension is ignored so another WM's standard workarea remains usable.
pub fn published_workarea(words: &[u32], bounds: PixelRect) -> Option<PixelRect> {
    if words.first() != Some(&WORKAREA_VERSION) || (words.len() - 1) % WORKAREA_RECORD_WORDS != 0 {
        return None;
    }
    if (words.len() - 1) / WORKAREA_RECORD_WORDS > crate::x11::outputs::MAX_X11_OUTPUTS {
        return None;
    }
    let mut found = None;
    for record in words[1..].chunks_exact(WORKAREA_RECORD_WORDS) {
        let output = wire_rect(&record[..4])?;
        let area = wire_rect(&record[4..])?;
        if output.intersection(area) != Some(area) || area.is_empty() {
            return None;
        }
        if output == bounds {
            if found.is_some() {
                return None;
            }
            found = Some(area);
        }
    }
    found
}

pub fn run(
    display: String,
    duration: Option<std::time::Duration>,
    path: Option<std::path::PathBuf>,
) -> DesktopWmResult<()> {
    use crate::x11::{X11Connection, X11Display};
    let bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    let workspace_seed = if bus {
        crate::workspaces::capture_workspace_seed().unwrap_or_else(|e| {
            eprintln!("Workspace preferences: {e}");
            None
        })
    } else {
        None
    };
    let count = match workspace_seed.as_ref() {
        Some(seed) => {
            let mut x = X11Connection::connect(
                X11Display::parse(&display)?,
                hextk::toolkit_init::xauthority_cookie(&display).as_ref(),
                std::time::Duration::from_secs(3),
            )?;
            let root = x.peer_window(x.screen().root)?;
            seed.initial_count(&mut x, root)?
        }
        None => crate::workspaces::ACTIVE_WORKSPACE_LIMIT,
    };
    hexface_wm::run_with_services(display, duration, path, count, move |display, support| {
        let workspaces = if bus {
            Some(crate::workspaces::WorkspaceService::start_seeded(
                display,
                support,
                workspace_seed,
            )?)
        } else {
            None
        };
        let compositor = crate::compositor::CompositorService::start(display, support);
        let switcher = crate::x11_switcher::Service::start(display)
            .map_err(|e| eprintln!("Window switcher unavailable: {e}"))
            .ok();
        let trigger = switcher.as_ref().map(|service| service.trigger());
        Ok(((workspaces, compositor, switcher), trigger))
    })
}

//! Module: hexface.wm.show_desktop
//! Purpose: Show the wallpaper by putting every window away, then bring back exactly those.
//! Created: 2026-12-22
//! Architecture: The EWMH root state _NET_SHOWING_DESKTOP is the only interface. Windows are put
//! away like minimized ones, so the panel and workspaces need no special case.
use super::{Manager, Result, Window};
use x11rb::{NONE, protocol::xproto::ConnectionExt as _};

/// The windows to bring back, and the one that had the focus.
pub(super) struct PutAway {
    windows: Vec<Window>,
    active: Window,
}

impl Manager {
    pub(super) fn show_desktop(&mut self, show: bool) -> Result<()> {
        if show == self.put_away.is_some() {
            return Ok(());
        }
        self.finish(false)?;
        if show {
            self.put_away()
        } else {
            self.bring_back()
        }
    }

    fn put_away(&mut self) -> Result<()> {
        let mut windows = self.order.clone();
        windows.retain(|id| !self.clients[id].hidden && !self.skips_taskbar(*id));
        self.keep_pictures(&windows);
        for id in &windows {
            self.clients.get_mut(id).unwrap().hidden = true;
            self.conn.unmap_window(self.clients[id].frame)?;
            self.state(*id)?;
        }
        let active = self.active;
        self.put_away = Some(PutAway { windows, active });
        self.card(self.root, self.a._NET_SHOWING_DESKTOP, &[1])?;
        self.focus(NONE)
    }

    fn bring_back(&mut self) -> Result<()> {
        let Some(PutAway { windows, active }) = self.put_away.take() else {
            return Ok(());
        };
        for id in windows {
            let Some(c) = self.clients.get_mut(&id) else {
                continue;
            };
            c.hidden = false;
            if c.on_desktop(self.desktop) {
                self.conn.map_window(c.frame)?;
            }
            self.state(id)?;
        }
        self.card(self.root, self.a._NET_SHOWING_DESKTOP, &[0])?;
        self.fallback(active)
    }

    /// Opening or picking a window ends the view. The others stay minimized.
    pub(super) fn leave_desktop(&mut self, chosen: Window) -> Result<()> {
        if self.put_away.is_none() || self.skips_taskbar(chosen) {
            return Ok(());
        }
        self.put_away = None;
        self.card(self.root, self.a._NET_SHOWING_DESKTOP, &[0])
    }

    fn skips_taskbar(&self, id: Window) -> bool {
        self.words(id, self.a._NET_WM_STATE)
            .contains(&self.a._NET_WM_STATE_SKIP_TASKBAR)
    }
}

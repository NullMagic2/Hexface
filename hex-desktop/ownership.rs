//! Module: hexface.hex_desktop.ownership
//! Purpose: Own the X11 desktop-manager selections and qualified root identity.
//! Created: 2026-12-09
//! Architecture: SDK-authenticated NativeWire fills the missing atomic core-X11 transaction
//! API. One short, deadline-bounded server grab covers each compare/write; no UI work runs
//! while grabbed. Connection teardown also releases its unmapped manager window.
//! Provenance: xfdesktop 4.20.3 xfdesktop-x11.c (GPL-2.0-or-later) is the behavior reference;
//! core request layouts follow X.Org Xproto.h. No C library or binding is used.
use crate::native_wire::{NativeWire, put16, put32, u32_at};
use std::io;
use std::time::{Duration, Instant};
const CREATE_WINDOW: u8 = 1;
const DESTROY_WINDOW: u8 = 4;
const INTERN_ATOM: u8 = 16;
const CHANGE_PROPERTY: u8 = 18;
const DELETE_PROPERTY: u8 = 19;
const GET_PROPERTY: u8 = 20;
const SET_SELECTION_OWNER: u8 = 22;
const GET_SELECTION_OWNER: u8 = 23;
const SEND_EVENT: u8 = 25;
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const GET_FOCUS: u8 = 43;
const GET_GEOMETRY: u8 = 14;
const WINDOW: u32 = 33;
const STRING: u32 = 31;
const STRUCTURE_NOTIFY: u32 = 1 << 17;
const PROPERTY_CHANGE: u32 = 1 << 22;
const BATCH_TIMEOUT: Duration = Duration::from_secs(2);
fn invalid(message: &str) -> io::Error {
    io::Error::other(message)
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_le_bytes()).collect()
}

pub(super) struct DesktopOwner {
    wire: NativeWire,
    manager: u32,
    selections: [u32; 2],
    properties: [u32; 2],
    announcement: u32,
    desktop: Option<u32>,
    released: bool,
    revoked: bool,
}
impl DesktopOwner {
    pub(super) fn acquire(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        let screen = wire.screen;
        let mut intern = |name: &str| -> io::Result<u32> {
            let mut body = Vec::new();
            put16(
                &mut body,
                u16::try_from(name.len()).map_err(io::Error::other)?,
            );
            put16(&mut body, 0);
            body.extend(name.as_bytes());
            let atom = wire.request(INTERN_ATOM, 0, body)?.u32(8)?;
            if atom == 0 {
                return Err(invalid("Desktop atom was not admitted"));
            }
            Ok(atom)
        };
        let selections = [
            intern(&format!("_NET_DESKTOP_MANAGER_S{screen}"))?,
            intern(&format!("XFDESKTOP_SELECTION_{screen}"))?,
        ];
        let properties = [
            intern("XFCE_DESKTOP_WINDOW")?,
            intern("NAUTILUS_DESKTOP_WINDOW_ID")?,
        ];
        let announcement = intern("MANAGER")?;
        let class = intern("WM_CLASS")?;
        let title = intern("WM_NAME")?;
        // This dedicated connection has allocated no resources; reserve its first XID.
        let bit = wire.resource_mask & wire.resource_mask.wrapping_neg();
        if bit == 0 {
            return Err(invalid("No desktop selection window resource ID"));
        }
        let manager = wire.resource_base | bit;
        let mut body = words(&[manager, wire.root]);
        for value in [(-100i16) as u16, (-100i16) as u16, 1, 1, 0, 1] {
            put16(&mut body, value);
        }
        put32(&mut body, wire.visual);
        put32(&mut body, (1 << 9) | (1 << 11));
        put32(&mut body, 1);
        put32(&mut body, STRUCTURE_NOTIFY | PROPERTY_CHANGE);
        wire.send(CREATE_WINDOW, wire.depth, body)?;
        wire.request(GET_FOCUS, 0, vec![])?;
        wire.captured_events = Some(Vec::new());
        let mut owner = Self {
            wire,
            manager,
            selections,
            properties,
            announcement,
            desktop: None,
            released: false,
            revoked: false,
        };
        owner.property(manager, class, STRING, 8, b"xfdesktop\0Xfdesktop\0")?;
        owner.property(manager, title, STRING, 8, b"Hex-desktop Manager Selection")?;
        owner.transaction(|this| {
            for selection in this.selections {
                if this.selection_owner(selection)? != 0 {
                    return Err(invalid(
                        "Another desktop manager already owns an X11 desktop selection",
                    ));
                }
            }
            for selection in this.selections {
                this.wire
                    .send(SET_SELECTION_OWNER, 0, words(&[this.manager, selection, 0]))?;
            }
            this.require_ownership()?;
            // Frozen xfdesktop announces its XFDESKTOP selection using CurrentTime (zero).
            let mut event = vec![33, 32, 0, 0];
            put32(&mut event, this.wire.root);
            put32(&mut event, this.announcement);
            event.extend(words(&[0, this.selections[1], this.manager, 0, 0]));
            let mut body = words(&[this.wire.root, STRUCTURE_NOTIFY]);
            body.extend(event);
            this.wire.send(SEND_EVENT, 0, body)?;
            this.sync()
        })?;
        Ok(owner)
    }
    fn transaction<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> io::Result<T> {
        self.wire.batch_deadline = Some(Instant::now() + BATCH_TIMEOUT);
        let result = self
            .wire
            .send(GRAB_SERVER, 0, vec![])
            .and_then(|_| operation(self));
        let ungrab = self
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.sync());
        self.wire.batch_deadline = None;
        match result {
            Err(error) => Err(error),
            Ok(value) => ungrab.map(|_| value),
        }
    }
    fn sync(&mut self) -> io::Result<()> {
        self.wire.request(GET_FOCUS, 0, vec![]).map(drop)
    }
    fn selection_owner(&mut self, selection: u32) -> io::Result<u32> {
        self.wire
            .request(GET_SELECTION_OWNER, 0, words(&[selection]))?
            .u32(8)
    }
    fn require_ownership(&mut self) -> io::Result<()> {
        let mut current = !self.released && !self.revoked;
        for selection in self.selections {
            current &= self.selection_owner(selection)? == self.manager;
        }
        if let Some(events) = self.wire.captured_events.as_mut() {
            for event in events.drain(..) {
                // SelectionClear revokes the lease even if another client later hands it back.
                if event[0] == 29
                    && u32_at(&event, 8)? == self.manager
                    && self.selections.contains(&u32_at(&event, 12)?)
                {
                    self.revoked = true;
                }
            }
        }
        if !current || self.revoked {
            return Err(invalid("X11 desktop-manager ownership was lost"));
        }
        Ok(())
    }
    pub(super) fn check(&mut self) -> io::Result<()> {
        // SelectionClear is delivered to this connection even without
        // selecting an event mask. Preserve the synchronous ownership check
        // for actual publication and for queued events/disconnection.
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        if !self.revoked && !self.released
            && self.wire.captured_events.as_ref().is_some_and(Vec::is_empty)
            && matches!(poll(&mut [PollFd::new(&self.wire.stream, PollFlags::IN)], Some(&Timespec::default())), Ok(0))
        {
            return Ok(());
        }
        self.require_ownership()
    }
    fn property(
        &mut self,
        window: u32,
        atom: u32,
        kind: u32,
        format: u8,
        data: &[u8],
    ) -> io::Result<()> {
        let unit = usize::from(format / 8);
        if !matches!(format, 8 | 32) || data.len() % unit != 0 {
            return Err(invalid("Desktop property format"));
        }
        let mut body = words(&[window, atom, kind]);
        body.extend([format, 0, 0, 0]);
        put32(
            &mut body,
            u32::try_from(data.len() / unit).map_err(io::Error::other)?,
        );
        body.extend(data);
        self.wire.send(CHANGE_PROPERTY, 0, body).map(drop)
    }
    fn remove_own_properties(&mut self) -> io::Result<()> {
        let Some(desktop) = self.desktop else {
            return Ok(());
        };
        for property in self.properties {
            let reply =
                self.wire
                    .request(GET_PROPERTY, 0, words(&[self.wire.root, property, 0, 0, 1]))?;
            if reply.0[1] == 32
                && reply.u32(8)? == WINDOW
                && reply.u32(12)? == 0
                && reply.u32(16)? == 1
                && reply.u32(32)? == desktop
            {
                self.wire
                    .send(DELETE_PROPERTY, 0, words(&[self.wire.root, property]))?;
            }
        }
        Ok(())
    }
    pub(super) fn publish(&mut self, desktop: Option<u32>) -> io::Result<()> {
        self.transaction(|this| {
            this.require_ownership()?;
            if let Some(desktop) = desktop {
                if this
                    .wire
                    .request(GET_GEOMETRY, 0, words(&[desktop]))?
                    .u32(8)?
                    != this.wire.root
                {
                    return Err(invalid("Desktop identity belongs to a different X11 root"));
                }
                this.desktop = Some(desktop);
                for property in this.properties {
                    this.property(this.wire.root, property, WINDOW, 32, &words(&[desktop]))?;
                }
            } else {
                this.remove_own_properties()?;
                this.desktop = None;
            }
            this.sync()
        })
    }
    pub(super) fn refresh_identity(&mut self) -> io::Result<()> {
        self.publish(self.desktop)
    }
    pub(super) fn lease(&self) -> super::publication::Lease {
        super::publication::Lease {
            manager: self.manager,
            root: self.wire.root,
            screen: self.wire.screen,
        }
    }
    pub(super) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({"root":self.wire.root,"screen":self.wire.screen,"selection_window":self.manager,"desktop_window":self.desktop})
    }
    fn release(&mut self) -> io::Result<()> {
        if self.released {
            return Ok(());
        }
        let result = self.transaction(|this| {
            this.remove_own_properties()?;
            for selection in this.selections {
                if this.selection_owner(selection)? == this.manager {
                    this.wire
                        .send(SET_SELECTION_OWNER, 0, words(&[0, selection, 0]))?;
                }
            }
            this.wire.send(DESTROY_WINDOW, 0, words(&[this.manager]))?;
            this.sync()
        });
        self.released = true;
        result
    }
}
impl Drop for DesktopOwner {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

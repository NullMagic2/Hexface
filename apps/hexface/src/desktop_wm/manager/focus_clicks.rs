//! Module: hexface.desktop_wm.focus_clicks
//! Purpose: Observe client clicks with owned synchronous grabs and replay them unchanged.
//! Created: 2026-12-07
//! Architecture: An exclusive SDK-authenticated wire connection fills the installed SDK's
//! missing GrabButton/AllowEvents API. Only its own successful tuples are retired; foreign
//! conflicts are diagnosed, while server-side replay preserves client press/release delivery.
use crate::native_wire::{NativeWire, WireRequestError, put16, put32, u16_at, u32_at};
use std::collections::BTreeSet;
use std::io;
const GRAB_BUTTON: u8 = 28;
const UNGRAB_BUTTON: u8 = 29;
const UNGRAB_POINTER: u8 = 27;
const ALLOW_EVENTS: u8 = 35;
const GET_FOCUS: u8 = 43;
const ANY_MODIFIER: u16 = 1 << 15;
const BUTTON_PRESS: u8 = 4;
const BUTTON_MASK: u16 = 1 << 2;
const REPLAY_POINTER: u8 = 2;
const ASYNC_POINTER: u8 = 0;
const ASYNC_KEYBOARD: u8 = 1;
const MAX_CLICKS: usize = 64;
const BAD_WINDOW: u8 = 3;
const BAD_ACCESS: u8 = 10;
pub(super) struct ClientPress {
    pub(super) window: u32,
    pub(super) time: u32,
    pub(super) button: u8,
    pub(super) state: u16,
    pub(super) x: i16,
    pub(super) y: i16,
}

pub(super) struct FocusClicks {
    wire: NativeWire,
    owned: BTreeSet<u32>,
}
impl FocusClicks {
    pub(super) fn connect(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        wire.captured_events = Some(Vec::new());
        Ok(Self {
            wire,
            owned: BTreeSet::new(),
        })
    }
    pub(super) fn add(&mut self, window: u32) -> io::Result<()> {
        if self.owned.contains(&window) {
            return Ok(());
        }
        let mut granted = false;
        for button in 1..=3 {
            let mut b = Vec::new();
            put32(&mut b, window);
            put16(&mut b, BUTTON_MASK);
            b.extend([0, ASYNC_KEYBOARD]);
            put32(&mut b, 0);
            put32(&mut b, 0);
            b.extend([button, 0]);
            put16(&mut b, ANY_MODIFIER);
            self.wire.send(GRAB_BUTTON, 0, b)?;
            let barrier = self.wire.send(GET_FOCUS, 0, vec![])?;
            match self.wire.reply(barrier) {
                Ok(_) => granted = true,
                Err(e)
                    if e.get_ref()
                        .and_then(|e| e.downcast_ref::<WireRequestError>())
                        .is_some_and(|e| {
                            e.major == GRAB_BUTTON && matches!(e.code, BAD_WINDOW | BAD_ACCESS)
                        }) =>
                {
                    eprintln!("Hexface client click grab refused: {e}")
                }
                Err(e) => return Err(e),
            }
        }
        if granted {
            self.owned.insert(window);
        }
        Ok(())
    }
    pub(super) fn remove(&mut self, window: u32, destroyed: bool) -> io::Result<()> {
        if self.owned.remove(&window) && !destroyed {
            let mut b = Vec::new();
            put32(&mut b, window);
            put16(&mut b, ANY_MODIFIER);
            put16(&mut b, 0);
            self.wire.send(UNGRAB_BUTTON, 0, b)?;
            let barrier = self.wire.send(GET_FOCUS, 0, vec![])?;
            match self.wire.reply(barrier) {
                Ok(_) => (),
                Err(e)
                    if e.get_ref()
                        .and_then(|e| e.downcast_ref::<WireRequestError>())
                        .is_some_and(|e| e.code == BAD_WINDOW && e.major == UNGRAB_BUTTON) =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    pub(super) fn poll(&mut self) -> io::Result<Vec<ClientPress>> {
        self.wire.request(GET_FOCUS, 0, vec![])?;
        let events = self
            .wire
            .captured_events
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        let mut clicks = Vec::new();
        for e in events {
            if e.first() == Some(&BUTTON_PRESS) && clicks.len() < MAX_CLICKS {
                clicks.push(ClientPress {
                    window: u32_at(&e, 12)?,
                    time: u32_at(&e, 4)?,
                    button: e[1],
                    state: u16_at(&e, 28)?,
                    x: u16_at(&e, 20)? as i16,
                    y: u16_at(&e, 22)? as i16,
                });
            }
        }
        Ok(clicks)
    }
    pub(super) fn handoff(&mut self, time: u32) -> io::Result<()> {
        let mut b = Vec::new();
        put32(&mut b, time);
        self.wire.send(ALLOW_EVENTS, ASYNC_POINTER, b.clone())?;
        self.wire.send(UNGRAB_POINTER, 0, b)?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        Ok(())
    }
    pub(super) fn replay(&mut self, time: u32) -> io::Result<()> {
        let mut b = Vec::new();
        put32(&mut b, time);
        self.wire.send(ALLOW_EVENTS, REPLAY_POINTER, b)?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        Ok(())
    }
    pub(super) fn thaw(&mut self) -> io::Result<()> {
        let mut b = Vec::new();
        put32(&mut b, 0);
        self.wire.send(ALLOW_EVENTS, ASYNC_POINTER, b)?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        Ok(())
    }
}

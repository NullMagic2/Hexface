//! Module: hexface.desktop_wm.protocol_wire
//! Purpose: Query real XSync counters and qualify explicit client disconnects on the server.
//! Created: 2026-12-08
//! Architecture: Installed SDK authenticates an exclusive bounded wire stream. X.Org SYNC3.1
//! Initialize/QueryCounter layouts are used; no counter is created, changed or destroyed by the WM.
use crate::native_wire::{NativeWire, WireRequestError, put16, put32};
use std::io;
const QUERY_EXTENSION: u8 = 98;
const INITIALIZE: u8 = 0;
const QUERY_COUNTER: u8 = 5;

pub(super) struct SyncCounters {
    wire: NativeWire,
    opcode: u8,
    error: u8,
}

impl SyncCounters {
    pub(super) fn connect(display: &str) -> io::Result<Option<Self>> {
        let mut wire = NativeWire::connect(display)?;
        let name = b"SYNC";
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name);
        let r = wire.request(QUERY_EXTENSION, 0, b)?;
        if r.0[8] == 0 {
            return Ok(None);
        }
        let opcode = r.0[9];
        let error = r.0[11];
        let r = wire.request(opcode, INITIALIZE, vec![3, 1, 0, 0])?;
        if (r.0[8], r.0[9]) < (3, 0) {
            return Ok(None);
        }
        Ok(Some(Self {
            wire,
            opcode,
            error,
        }))
    }
    pub(super) fn query(&mut self, counter: u32) -> io::Result<Option<i64>> {
        let mut b = Vec::new();
        put32(&mut b, counter);
        let serial = self.wire.send(self.opcode, QUERY_COUNTER, b)?;
        match self.wire.reply(serial) {
            Ok(r) => Ok(Some(
                ((r.u32(8)? as i32 as i64) << 32) | i64::from(r.u32(12)?),
            )),
            Err(e)
                if e.get_ref()
                    .and_then(|e| e.downcast_ref::<WireRequestError>())
                    .is_some_and(|e| e.major == self.opcode && e.code == self.error) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

/// The server grab makes marker validation and KillClient one qualified native operation.
/// Closing this exclusive stream releases the grab on every transport/error path.
pub(super) fn guarded_kill(
    display: &str,
    window: u32,
    property: u32,
    cardinal: u32,
    expected: [u32; 3],
) -> io::Result<bool> {
    const GRAB_SERVER: u8 = 36;
    const UNGRAB_SERVER: u8 = 37;
    const GET_PROPERTY: u8 = 20;
    const KILL_CLIENT: u8 = 113;
    const GET_FOCUS: u8 = 43;
    let mut wire = NativeWire::connect(display)?;
    wire.send(GRAB_SERVER, 0, vec![])?;
    let result = (|| -> io::Result<bool> {
        let mut b = Vec::new();
        for word in [window, property, cardinal, 0, 3] {
            put32(&mut b, word);
        }
        let reply = wire.request(GET_PROPERTY, 0, b)?;
        if reply.0[1] != 32
            || reply.u32(8)? != cardinal
            || reply.u32(12)? != 0
            || reply.u32(16)? != 3
        {
            return Ok(false);
        }
        for (i, value) in expected.into_iter().enumerate() {
            if reply.u32(32 + i * 4)? != value {
                return Ok(false);
            }
        }
        let mut b = Vec::new();
        put32(&mut b, window);
        wire.send(KILL_CLIENT, 0, b)?;
        Ok(true)
    })();
    let release = wire
        .send(UNGRAB_SERVER, 0, vec![])
        .and_then(|_| wire.request(GET_FOCUS, 0, vec![]).map(drop));
    let result = result?;
    release?;
    Ok(result)
}

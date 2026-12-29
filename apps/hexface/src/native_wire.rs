//! Module: hexface.native_wire
//! Purpose: Bound application-owned X11 requests absent from the installed SDK API.
//! Created: 2026-12-07
//! Architecture: SDK authentication/setup hands one exclusive stream to RandR and keyboard
//! and focus/compositor adapters. Reply framing, checked errors and deadlines share this owner.

use crate::x11::{X11Connection, X11Display};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const HEADER: usize = 32;
pub(crate) const WORD: usize = 4;
pub(crate) const REPLY_VALUE: usize = 8;
pub(crate) const EXTENSION_PRESENT: usize = 8;
pub(crate) const EXTENSION_OPCODE: usize = 9;
// Core X11 request opcodes shared across wire adapters.
pub(crate) const CREATE_WINDOW: u8 = 1;
pub(crate) const DESTROY_WINDOW: u8 = 4;
pub(crate) const GET_GEOMETRY: u8 = 14;
pub(crate) const INTERN_ATOM: u8 = 16;
pub(crate) const CHANGE_PROPERTY: u8 = 18;
pub(crate) const DELETE_PROPERTY: u8 = 19;
pub(crate) const GET_PROPERTY: u8 = 20;
pub(crate) const SET_SELECTION: u8 = 22;
pub(crate) const GET_SELECTION: u8 = 23;
pub(crate) const GRAB_SERVER: u8 = 36;
pub(crate) const UNGRAB_SERVER: u8 = 37;
pub(crate) const GET_FOCUS: u8 = 43;
pub(crate) const QUERY_EXTENSION: u8 = 98;
const MAX_BATCH: usize = 16 * 1024;
const PACKET_SEQUENCE: usize = 2;
const PACKET_LENGTH: usize = 4;
const PACKET_REPLY: u8 = 1;
const PACKET_ERROR: u8 = 0;
const PACKET_GENERIC_EVENT: u8 = 35;
const EVENT_TYPE_MASK: u8 = 0x7f;
const ERROR_MAJOR: usize = 10;
const ERROR_MINOR: usize = 8;
const MAX_REPLY: usize = 4 * 1024 * 1024;
const MAX_EVENTS: usize = 4096;
const MAX_CAPTURE_BYTES: usize = 64 * 1024;
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}
#[derive(Debug)]
pub(crate) struct WireRequestError {
    pub(crate) code: u8,
    pub(crate) major: u8,
    pub(crate) minor: u16,
}

impl std::fmt::Display for WireRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "X11 request rejected (code {}, major {}, minor {})",
            self.code, self.major, self.minor
        )
    }
}

impl std::error::Error for WireRequestError {}

pub(crate) struct Reply(pub(crate) Vec<u8>);
impl Reply {
    pub(crate) fn u16(&self, at: usize) -> io::Result<u16> {
        u16_at(&self.0, at)
    }

    pub(crate) fn u32(&self, at: usize) -> io::Result<u32> {
        u32_at(&self.0, at)
    }
}

pub(crate) fn u16_at(bytes: &[u8], at: usize) -> io::Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(at..at + 2)
            .ok_or_else(|| invalid("Short X11 halfword"))?
            .try_into()
            .unwrap(),
    ))
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + WORD)
            .ok_or_else(|| invalid("Short X11 word"))?
            .try_into()
            .unwrap(),
    ))
}

pub(crate) fn put16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend(value.to_le_bytes());
}

pub(crate) fn put32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend(value.to_le_bytes());
}

pub(crate) struct NativeWire {
    pub(crate) stream: UnixStream,
    pub(crate) captured_events: Option<Vec<Vec<u8>>>,
    /// Requests held back until the next reply or `flush`, for callers that send many.
    pub(crate) batch: Option<Vec<u8>>,
    sequence: u64,
    pub(crate) root: u32,
    pub(crate) visual: u32,
    pub(crate) depth: u8,
    pub(crate) minimum_keycode: u8,
    pub(crate) maximum_keycode: u8,
    pub(crate) screen: u16,
    /// Screen size from the connection setup, which the server keeps current.
    pub(crate) screen_mm: (u16, u16),
    pub(crate) resource_base: u32,
    pub(crate) resource_mask: u32,
    maximum_request: usize,
    pub(crate) batch_deadline: Option<Instant>,
}

impl NativeWire {
    pub(crate) fn connect(display: &str) -> io::Result<Self> {
        let native = X11Display::parse(display).map_err(io::Error::other)?;
        let stream = UnixStream::connect(native.socket_path())?;
        let cookie = crate::toolkit_init::xauthority_cookie(display);
        let sdk = X11Connection::from_stream(
            stream.try_clone()?,
            native.screen,
            cookie.as_ref(),
            IO_TIMEOUT,
        )
        .map_err(io::Error::other)?;
        let this = Self {
            stream,
            captured_events: None,
            batch: None,
            sequence: sdk
                .request_serial_snapshot()
                .map_err(io::Error::other)?
                .next_sequence()
                - 1,
            root: sdk.screen().root,
            screen_mm: sdk
                .setup()
                .screen_metadata
                .get(usize::from(native.screen))
                .map_or((0, 0), |screen| (screen.width_mm, screen.height_mm)),
            visual: sdk.screen().visual.id,
            depth: sdk.screen().visual.depth,
            minimum_keycode: sdk.setup().minimum_keycode,
            maximum_keycode: sdk.setup().maximum_keycode,
            screen: native.screen,
            resource_base: sdk.setup().resource_id_base,
            resource_mask: sdk.setup().resource_id_mask,
            maximum_request: usize::from(sdk.setup().maximum_request_words) * WORD,
            batch_deadline: None,
        };
        drop(sdk);
        this.stream.set_read_timeout(Some(IO_TIMEOUT))?;
        this.stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(this)
    }
    pub(crate) fn send(&mut self, major: u8, minor: u8, mut body: Vec<u8>) -> io::Result<u16> {
        while body.len() % WORD != 0 {
            body.push(0);
        }
        let length = body.len() + WORD;
        if length > self.maximum_request {
            return Err(invalid("X11 request bound"));
        }
        let mut data = vec![major, minor];
        put16(
            &mut data,
            u16::try_from(length / WORD).map_err(|_| invalid("X11 request length"))?,
        );
        data.extend(body);
        self.sequence += 1;
        match &mut self.batch {
            Some(batch) => {
                batch.extend(data);
                if batch.len() >= MAX_BATCH {
                    self.flush()?;
                }
            }
            None => self.write(&data)?,
        }
        Ok(self.sequence as u16)
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        let Some(mut batch) = self.batch.take() else {
            return Ok(());
        };
        let result = if batch.is_empty() {
            Ok(())
        } else {
            self.write(&batch)
        };
        batch.clear();
        self.batch = Some(batch);
        result
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.stream.write_all(data).inspect_err(|_| {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        })
    }

    pub(crate) fn request(&mut self, major: u8, minor: u8, body: Vec<u8>) -> io::Result<Reply> {
        let wanted = self.send(major, minor, body)?;
        let result = self.reply(wanted);
        if result.is_err() {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
        result
    }

    pub(crate) fn reply(&mut self, wanted: u16) -> io::Result<Reply> {
        self.flush()?;
        let deadline = self
            .batch_deadline
            .unwrap_or(Instant::now() + IO_TIMEOUT)
            .min(Instant::now() + IO_TIMEOUT);
        let mut earlier_error = None;
        for _ in 0..MAX_EVENTS {
            let mut header = [0; HEADER];
            self.read_before(&mut header, deadline)?;
            let sequence = u16_at(&header, PACKET_SEQUENCE)?;
            if header[0] == PACKET_ERROR {
                let error = io::Error::other(WireRequestError {
                    code: header[1],
                    major: header[ERROR_MAJOR],
                    minor: u16_at(&header, ERROR_MINOR)?,
                });
                if sequence == wanted {
                    return Err(error);
                }
                earlier_error = Some(error);
                continue;
            }
            if header[0] == PACKET_REPLY || header[0] & EVENT_TYPE_MASK == PACKET_GENERIC_EVENT {
                let extra = usize::try_from(u32_at(&header, PACKET_LENGTH)?)
                    .ok()
                    .and_then(|n| n.checked_mul(WORD))
                    .filter(|n| *n <= MAX_REPLY)
                    .ok_or_else(|| invalid("X11 reply bound"))?;
                let mut bytes = header.to_vec();
                bytes.resize(HEADER + extra, 0);
                self.read_before(&mut bytes[HEADER..], deadline)?;
                if header[0] == PACKET_REPLY {
                    if sequence != wanted {
                        return Err(invalid("Unexpected X11 reply sequence"));
                    }
                    return match earlier_error {
                        Some(error) => Err(error),
                        None => Ok(Reply(bytes)),
                    };
                }
                self.capture(bytes)?;
            } else {
                self.capture(header.to_vec())?;
            }
        }
        Err(invalid("X11 event bound"))
    }

    fn capture(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        if let Some(events) = &mut self.captured_events {
            if events.len() >= MAX_EVENTS
                || events.iter().map(Vec::len).sum::<usize>() + bytes.len() > MAX_CAPTURE_BYTES
            {
                return Err(invalid("Captured X11 event bound"));
            }
            events.push(bytes);
        }
        Ok(())
    }

    pub(crate) fn read_before(
        &mut self,
        mut bytes: &mut [u8],
        deadline: Instant,
    ) -> io::Result<()> {
        while !bytes.is_empty() {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "X11 reply deadline"))?;
            self.stream.set_read_timeout(Some(remaining))?;
            match self.stream.read(bytes) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "X11 server closed",
                    ));
                }
                Ok(n) => {
                    let rest = bytes;
                    bytes = &mut rest[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

//! Module: hexface.capture.wire
//! Purpose: Speak the Wayland wire protocol for the few objects screen capture needs.
//! Created: 2026-12-22
//! Architecture: The connection owns its socket, object numbers and queued events. Numbers are
//! reused only after the compositor confirms their deletion, so a long recording never grows
//! its object table. Interfaces and event meanings belong to the wayland module.
use super::Result;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg},
};
use std::{
    collections::VecDeque,
    io::{ErrorKind, IoSlice, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const DISPLAY: u32 = 1;
const SYNC: u16 = 0;
const DISPLAY_ERROR: u16 = 0;
const DISPLAY_DELETE: u16 = 1;
const HEADER: usize = 8;
const CHUNK: usize = 16 * 1024;
const REPLY: Duration = Duration::from_secs(10);

pub struct Message {
    pub object: u32,
    pub opcode: u16,
    body: Vec<u8>,
    at: usize,
}

impl Message {
    pub fn word(&mut self) -> Result<u32> {
        let bytes = self
            .body
            .get(self.at..self.at + 4)
            .ok_or("Truncated Wayland event")?;
        self.at += 4;
        Ok(u32::from_ne_bytes(bytes.try_into().unwrap()))
    }

    pub fn int(&mut self) -> Result<i32> {
        self.word().map(|word| word as i32)
    }

    pub fn text(&mut self) -> Result<String> {
        let length = self.word()? as usize;
        let end = self.at.checked_add(length).ok_or("Invalid Wayland text")?;
        let bytes = self
            .body
            .get(self.at..end)
            .ok_or("Truncated Wayland text")?;
        self.at = end.next_multiple_of(4);
        Ok(String::from_utf8_lossy(bytes.strip_suffix(b"\0").unwrap_or(bytes)).into_owned())
    }
}

pub enum Argument<'a> {
    Word(u32),
    Int(i32),
    Text(&'a str),
}

pub struct Connection {
    stream: UnixStream,
    input: Vec<u8>,
    events: VecDeque<Message>,
    next: u32,
    free: Vec<u32>,
}

impl Connection {
    pub fn connect() -> Result<Self> {
        let name =
            PathBuf::from(std::env::var_os("WAYLAND_DISPLAY").ok_or("WAYLAND_DISPLAY is not set")?);
        let path = if name.is_absolute() {
            name
        } else {
            PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?)
                .join(name)
        };
        Self::open(&path)
    }

    /// Connects to the compositor that listens at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(path)
            .map_err(|e| format!("Cannot reach the Wayland display {}: {e}", path.display()))?;
        Ok(Self {
            stream,
            input: Vec::new(),
            events: VecDeque::new(),
            next: DISPLAY + 1,
            free: Vec::new(),
        })
    }

    pub fn allocate(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        })
    }

    pub fn request(&mut self, object: u32, opcode: u16, arguments: &[Argument]) -> Result<()> {
        self.send(object, opcode, arguments, None)
    }

    pub fn send(
        &mut self,
        object: u32,
        opcode: u16,
        arguments: &[Argument],
        descriptor: Option<BorrowedFd<'_>>,
    ) -> Result<()> {
        let mut bytes = vec![0; HEADER];
        for argument in arguments {
            match argument {
                Argument::Word(word) => bytes.extend(word.to_ne_bytes()),
                Argument::Int(int) => bytes.extend(int.to_ne_bytes()),
                Argument::Text(text) => {
                    bytes.extend((text.len() as u32 + 1).to_ne_bytes());
                    bytes.extend(text.as_bytes());
                    bytes.push(0);
                    bytes.resize(bytes.len().next_multiple_of(4), 0);
                }
            }
        }
        bytes[..4].copy_from_slice(&object.to_ne_bytes());
        let size = (bytes.len() as u32) << 16 | u32::from(opcode);
        bytes[4..HEADER].copy_from_slice(&size.to_ne_bytes());
        let mut sent = 0;
        if let Some(descriptor) = descriptor {
            let descriptors = [descriptor];
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            control.push(SendAncillaryMessage::ScmRights(&descriptors));
            sent = sendmsg(
                &self.stream,
                &[IoSlice::new(&bytes)],
                &mut control,
                SendFlags::NOSIGNAL,
            )
            .map_err(|e| self.lost(&e))?;
        }
        self.stream
            .write_all(&bytes[sent..])
            .map_err(|e| self.lost(&e))
    }

    fn lost(&self, error: &dyn std::fmt::Display) -> String {
        format!("The Wayland connection closed: {error}")
    }

    /// The next event, or None once the deadline passes. Compositor errors end the connection.
    pub fn next(&mut self, deadline: Instant) -> Result<Option<Message>> {
        loop {
            while let Some(mut event) = self.events.pop_front() {
                match (event.object, event.opcode) {
                    (DISPLAY, DISPLAY_ERROR) => {
                        let (object, code) = (event.word()?, event.word()?);
                        return Err(format!(
                            "Wayland error {code} on object {object}: {}",
                            event.text()?
                        ));
                    }
                    (DISPLAY, DISPLAY_DELETE) => {
                        let number = event.word()?;
                        self.free.push(number);
                    }
                    _ => return Ok(Some(event)),
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let wait = Timespec {
                tv_sec: left.as_secs() as i64,
                tv_nsec: left.subsec_nanos().into(),
            };
            let mut ready = [PollFd::from_borrowed_fd(self.stream.as_fd(), PollFlags::IN)];
            match poll(&mut ready, Some(&wait)) {
                Ok(0) => return Ok(None),
                Ok(_) => self.read()?,
                Err(rustix::io::Errno::INTR) => (),
                Err(error) => return Err(self.lost(&error)),
            }
        }
    }

    fn read(&mut self) -> Result<()> {
        let mut chunk = [0; CHUNK];
        match self.stream.read(&mut chunk) {
            Ok(0) => return Err("The Wayland connection closed".into()),
            Ok(count) => self.input.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => return Ok(()),
            Err(error) => return Err(self.lost(&error)),
        }
        let mut at = 0;
        while let Some(header) = self.input.get(at..at + HEADER) {
            let object = u32::from_ne_bytes(header[..4].try_into().unwrap());
            let word = u32::from_ne_bytes(header[4..].try_into().unwrap());
            let size = (word >> 16) as usize;
            if size < HEADER {
                return Err("Invalid Wayland event".into());
            }
            let Some(body) = self.input.get(at + HEADER..at + size) else {
                break;
            };
            self.events.push_back(Message {
                object,
                opcode: word as u16,
                body: body.to_vec(),
                at: 0,
            });
            at += size;
        }
        self.input.drain(..at);
        Ok(())
    }

    /// Waits until the compositor has handled every request so far, passing on other events.
    pub fn settle(&mut self, mut event: impl FnMut(Message) -> Result<()>) -> Result<()> {
        let callback = self.allocate();
        self.request(DISPLAY, SYNC, &[Argument::Word(callback)])?;
        let deadline = Instant::now() + REPLY;
        loop {
            let message = self
                .next(deadline)?
                .ok_or("The Wayland compositor does not answer")?;
            if message.object == callback {
                return Ok(());
            }
            event(message)?;
        }
    }
}

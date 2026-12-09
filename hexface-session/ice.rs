//! Module: hexface.session_manager.ice
//! Purpose: Own a bounded local authenticated ICE listener and XSMP wire codec in Rust.
//! Created: 2026-12-08
//! Architecture: X.Org ICE 1.0/XSMP 1.0 layouts are pinned in the protocol audit. Nonblocking
//! peers negotiate their own byte order; typed requests feed the shared registry/coordinator.
use super::{
    MAX_NAME_BYTES, MAX_PROPERTIES, MAX_PROPERTY_LIST, MAX_REQUEST_BYTES, SaveParameters,
    SessionEnvironment, SmProperties, SmValue, invalid,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const HEADER: usize = 8;
const COOKIE_BYTES: usize = 16;
const SERVER_MAJOR: u8 = 1;
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);
const PARTIAL_TIMEOUT: Duration = Duration::from_secs(5);
const COOKIE_AUTH: &str = "MIT-MAGIC-COOKIE-1";
const MAX_VERSIONS: usize = 16;
const OUTPUT_BUDGET: usize = MAX_REQUEST_BYTES * 2;
const IO_CHUNK: usize = 4096;
const ERROR_BAD_MINOR: u16 = 0x8000;
const ERROR_NO_AUTH: u16 = 1;
const ERROR_NO_VERSION: u16 = 2;
const ERROR_UNKNOWN_PROTOCOL: u16 = 8;
const ERROR_BAD_STATE: u16 = 0x8001;
const ERROR_BAD_VALUE: u16 = 0x8003;
const ERROR_AUTH: u16 = 4;
const ICE_ORDER: u8 = 1;
const ICE_SETUP: u8 = 2;
const ICE_AUTH_REQUIRED: u8 = 3;
const ICE_AUTH_REPLY: u8 = 4;
const ICE_REPLY: u8 = 6;
const ICE_PROTOCOL_SETUP: u8 = 7;
const ICE_PROTOCOL_REPLY: u8 = 8;
const ICE_PING: u8 = 9;
const ICE_PING_REPLY: u8 = 10;
const ICE_CLOSE: u8 = 11;
const ICE_NO_CLOSE: u8 = 12;
pub const SM_REGISTER_REPLY: u8 = 2;
pub const SM_SAVE: u8 = 3;
pub const SM_DIE: u8 = 9;
pub const SM_INTERACT: u8 = 6;
pub const SM_CANCELLED: u8 = 10;
pub const SM_PROPERTIES_REPLY: u8 = 15;
pub const SM_PHASE_TWO: u8 = 17;
pub const SM_COMPLETE: u8 = 18;

#[derive(Debug)]
struct NegotiationError {
    class: u16,
    reason: String,
}
impl std::fmt::Display for NegotiationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.reason)
    }
}
impl std::error::Error for NegotiationError {}
fn negotiation(class: u16, reason: impl Into<String>) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        NegotiationError {
            class,
            reason: reason.into(),
        },
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IceOrder {
    Little,
    Big,
}

impl IceOrder {
    fn u16(self, bytes: &[u8]) -> u16 {
        let b = [bytes[0], bytes[1]];
        match self {
            Self::Little => u16::from_le_bytes(b),
            Self::Big => u16::from_be_bytes(b),
        }
    }
    fn u32(self, bytes: &[u8]) -> u32 {
        let b = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match self {
            Self::Little => u32::from_le_bytes(b),
            Self::Big => u32::from_be_bytes(b),
        }
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
    order: IceOrder,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8], order: IceOrder) -> Self {
        Self {
            bytes,
            at: 0,
            order,
        }
    }
    fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| invalid("Truncated ICE data"))?;
        let result = &self.bytes[self.at..end];
        self.at = end;
        Ok(result)
    }
    fn u32(&mut self) -> io::Result<usize> {
        Ok(self.order.u32(self.take(4)?) as usize)
    }
    fn align(&mut self, alignment: usize) -> io::Result<()> {
        self.take((alignment - self.at % alignment) % alignment)?;
        Ok(())
    }
    fn text(bytes: &[u8]) -> io::Result<String> {
        if bytes.contains(&0) {
            return Err(invalid("NUL in ICE text"));
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| invalid("Non-UTF8 ICE text"))
    }
    fn string(&mut self) -> io::Result<String> {
        let count = self.order.u16(self.take(2)?) as usize;
        if count > MAX_NAME_BYTES {
            return Err(invalid("ICE string budget"));
        }
        let value = Self::text(self.take(count)?)?;
        self.align(4)?;
        Ok(value)
    }
    fn array(&mut self) -> io::Result<Vec<u8>> {
        let count = self.u32()?;
        if count > MAX_REQUEST_BYTES {
            return Err(invalid("XSMP array budget"));
        }
        let value = self.take(count)?.to_vec();
        self.align(HEADER)?;
        Ok(value)
    }
    fn arrays(&mut self) -> io::Result<Vec<Vec<u8>>> {
        let count = self.u32()?;
        self.take(4)?;
        if count > MAX_PROPERTY_LIST {
            return Err(invalid("XSMP list count"));
        }
        (0..count).map(|_| self.array()).collect()
    }
    fn finish(&mut self) -> io::Result<()> {
        self.align(HEADER)?;
        if self.at != self.bytes.len() {
            return Err(invalid("Trailing ICE data"));
        }
        Ok(())
    }
}

fn pad(bytes: &mut Vec<u8>, alignment: usize) {
    bytes.resize(bytes.len().div_ceil(alignment) * alignment, 0);
}
fn string(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u16).to_le_bytes());
    bytes.extend_from_slice(value.as_bytes());
    pad(bytes, 4);
}
pub fn xsmp_array(bytes: &mut Vec<u8>, value: &[u8]) {
    bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
    bytes.extend_from_slice(value);
    pad(bytes, HEADER);
}
fn arrays(bytes: &mut Vec<u8>, values: &[Vec<u8>]) {
    bytes.extend_from_slice(&(values.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    for value in values {
        xsmp_array(bytes, value);
    }
}
fn frame(major: u8, minor: u8, data: [u8; 2], mut body: Vec<u8>) -> Vec<u8> {
    pad(&mut body, HEADER);
    let mut bytes = vec![major, minor, data[0], data[1]];
    bytes.extend_from_slice(&((body.len() / HEADER) as u32).to_le_bytes());
    bytes.extend(body);
    bytes
}

pub fn encode_properties(properties: &SmProperties) -> io::Result<Vec<u8>> {
    let entries = SmProperties::from_bus(&properties.to_bus(None))?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    for (name, value) in entries {
        let (kind, values) = value.to_xsmp();
        xsmp_array(&mut bytes, name.as_bytes());
        xsmp_array(&mut bytes, kind.as_bytes());
        arrays(&mut bytes, &values);
    }
    if bytes.len() > OUTPUT_BUDGET - HEADER {
        return Err(invalid("XSMP property reply budget"));
    }
    Ok(bytes)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XsmpRequest {
    Register(String),
    Set(Vec<(String, SmValue)>),
    Delete(Vec<String>),
    Get,
    Close(Vec<String>),
    Save {
        parameters: SaveParameters,
        global: bool,
    },
    Interact(u8),
    InteractDone(bool),
    PhaseTwo,
    Done(bool),
}

fn boolean(value: u8) -> io::Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("Invalid XSMP boolean")),
    }
}

fn decode(minor: u8, data: [u8; 2], body: &[u8], order: IceOrder) -> io::Result<XsmpRequest> {
    let mut cursor = Cursor::new(body, order);
    let request = match minor {
        1 => XsmpRequest::Register(Cursor::text(&cursor.array()?)?),
        4 => {
            let fields = cursor.take(HEADER)?;
            XsmpRequest::Save {
                parameters: SaveParameters {
                    save_type: fields[0],
                    shutdown: boolean(fields[1])?,
                    interaction: fields[2],
                    fast: boolean(fields[3])?,
                }
                .validate()?,
                global: boolean(fields[4])?,
            }
        }
        5 if data[0] <= 1 => XsmpRequest::Interact(data[0]),
        7 => XsmpRequest::InteractDone(boolean(data[0])?),
        8 => XsmpRequest::Done(boolean(data[0])?),
        11 | 13 => {
            let names = cursor
                .arrays()?
                .iter()
                .map(|value| Cursor::text(value))
                .collect::<io::Result<Vec<_>>>()?;
            if minor == 11 {
                XsmpRequest::Close(names)
            } else {
                XsmpRequest::Delete(names)
            }
        }
        12 => {
            let count = cursor.u32()?;
            cursor.take(4)?;
            if count > MAX_PROPERTIES {
                return Err(invalid("XSMP property count"));
            }
            let mut values = Vec::new();
            for _ in 0..count {
                let name = Cursor::text(&cursor.array()?)?;
                let kind = Cursor::text(&cursor.array()?)?;
                let data = cursor.arrays()?;
                values.push((name, SmValue::from_xsmp(&kind, &data)?));
            }
            XsmpRequest::Set(values)
        }
        14 => XsmpRequest::Get,
        16 => XsmpRequest::PhaseTwo,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported XSMP opcode",
            ));
        }
    };
    cursor.finish()?;
    Ok(request)
}

#[derive(Clone, Debug)]
pub enum IceEvent {
    Request {
        connection: u64,
        sequence: u32,
        minor: u8,
        request: XsmpRequest,
    },
    Disconnected(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Order,
    Setup,
    ConnectionAuth,
    Protocol,
    ProtocolAuth,
    Ready,
}

struct Peer {
    stream: UnixStream,
    order: Option<IceOrder>,
    stage: Stage,
    input: Vec<u8>,
    output: Vec<u8>,
    written: usize,
    sequence: u32,
    version: u8,
    protocol_major: u8,
    born: Instant,
    partial: Option<Instant>,
    closing: bool,
}

impl Peer {
    fn new(stream: UnixStream, now: Instant) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            order: None,
            stage: Stage::Order,
            input: Vec::new(),
            output: frame(0, ICE_ORDER, [0, 0], Vec::new()),
            written: 0,
            sequence: 0,
            version: 0,
            protocol_major: 0,
            born: now,
            partial: None,
            closing: false,
        })
    }
    fn queue(&mut self, value: Vec<u8>) -> io::Result<()> {
        if self.output.len() - self.written + value.len() > OUTPUT_BUDGET {
            return Err(invalid("ICE output backpressure budget"));
        }
        if self.written > 0 {
            self.output.drain(..self.written);
            self.written = 0;
        }
        self.output.extend(value);
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        while self.written < self.output.len() {
            match self.stream.write(&self.output[self.written..]) {
                Ok(0) => return Err(invalid("ICE connection closed")),
                Ok(count) => self.written += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        if self.written == self.output.len() {
            self.output.clear();
            self.written = 0;
        }
        Ok(())
    }
    fn error(
        &mut self,
        major: u8,
        minor: u8,
        sequence: u32,
        class: u16,
        fatal: bool,
        reason: &str,
    ) -> io::Result<()> {
        let mut body = vec![minor, if fatal { 2 } else { 0 }, 0, 0];
        body.extend_from_slice(&sequence.to_le_bytes());
        if major == 0 && matches!(class, 3..=6 | ERROR_UNKNOWN_PROTOCOL) {
            string(&mut body, reason);
        }
        if class == ERROR_BAD_VALUE {
            body.extend_from_slice(&[0; 8]);
        }
        self.queue(frame(major, 0, class.to_le_bytes(), body))?;
        self.closing |= fatal;
        Ok(())
    }
    fn reply(&mut self, protocol: bool) -> io::Result<()> {
        let mut body = Vec::new();
        string(&mut body, "Hexface");
        string(&mut body, env!("CARGO_PKG_VERSION"));
        self.queue(frame(
            0,
            if protocol {
                ICE_PROTOCOL_REPLY
            } else {
                ICE_REPLY
            },
            [self.version, if protocol { SERVER_MAJOR } else { 0 }],
            body,
        ))?;
        self.stage = if protocol {
            Stage::Ready
        } else {
            Stage::Protocol
        };
        Ok(())
    }
    fn setup(&mut self, data: [u8; 2], body: &[u8], protocol: bool) -> io::Result<()> {
        let mut cursor = Cursor::new(body, self.order.unwrap());
        let fixed = cursor.take(HEADER)?;
        let (versions, auths) = if protocol {
            if data[0] == 0 || data[1] > 1 {
                return Err(invalid("Invalid ICE protocol opcode/authentication"));
            }
            self.protocol_major = data[0];
            let protocol = cursor.string()?;
            if protocol != "XSMP" {
                return Err(negotiation(ERROR_UNKNOWN_PROTOCOL, protocol));
            }
            (fixed[0] as usize, fixed[1] as usize)
        } else {
            if fixed[0] > 1 {
                return Err(invalid("Invalid ICE authentication flag"));
            }
            (data[0] as usize, data[1] as usize)
        };
        if versions == 0 || versions > MAX_VERSIONS || auths > MAX_VERSIONS {
            return Err(invalid("ICE negotiation count"));
        }
        cursor.string()?;
        cursor.string()?;
        let names = (0..auths)
            .map(|_| cursor.string())
            .collect::<io::Result<Vec<_>>>()?;
        let mut selected = None;
        for index in 0..versions {
            let major = cursor.order.u16(cursor.take(2)?);
            let minor = cursor.order.u16(cursor.take(2)?);
            if major == 1 && minor == 0 && selected.is_none() {
                selected = Some(index as u8);
            }
        }
        cursor.finish()?;
        self.version = selected
            .ok_or_else(|| negotiation(ERROR_NO_VERSION, "No compatible ICE/XSMP version"))?;
        let index = names
            .iter()
            .position(|name| name == COOKIE_AUTH)
            .ok_or_else(|| negotiation(ERROR_NO_AUTH, "Cookie authentication required"))?;
        self.queue(frame(
            0,
            ICE_AUTH_REQUIRED,
            [index as u8, 0],
            vec![0; HEADER],
        ))?;
        self.stage = if protocol {
            Stage::ProtocolAuth
        } else {
            Stage::ConnectionAuth
        };
        Ok(())
    }
    fn control(
        &mut self,
        minor: u8,
        data: [u8; 2],
        body: &[u8],
        ice_cookie: &[u8],
        sm_cookie: &[u8],
    ) -> io::Result<()> {
        match (self.stage, minor) {
            (Stage::Setup, ICE_SETUP) => self.setup(data, body, false),
            (Stage::Protocol, ICE_PROTOCOL_SETUP) => self.setup(data, body, true),
            (Stage::ConnectionAuth | Stage::ProtocolAuth, ICE_AUTH_REPLY) => {
                let mut cursor = Cursor::new(body, self.order.unwrap());
                let fixed = cursor.take(HEADER)?;
                let count = cursor.order.u16(fixed) as usize;
                let cookie = cursor.take(count)?;
                cursor.finish()?;
                let expected = if self.stage == Stage::ProtocolAuth {
                    sm_cookie
                } else {
                    ice_cookie
                };
                if cookie.len() != expected.len()
                    || cookie
                        .iter()
                        .zip(expected)
                        .fold(0, |sum, (a, b)| sum | (a ^ b))
                        != 0
                {
                    return Err(invalid("ICE authentication rejected"));
                }
                self.reply(self.stage == Stage::ProtocolAuth)
            }
            (Stage::Ready | Stage::Protocol, ICE_PING) if body.is_empty() => {
                self.queue(frame(0, ICE_PING_REPLY, [0, 0], Vec::new()))
            }
            (Stage::Ready, ICE_CLOSE) if body.is_empty() => {
                self.queue(frame(0, ICE_NO_CLOSE, [0, 0], Vec::new()))
            }
            (_, 0) => {
                self.closing = true;
                Ok(())
            }
            _ => Err(invalid("ICE control message in an illegal state")),
        }
    }
    fn read(&mut self, now: Instant) -> io::Result<()> {
        let mut bytes = [0; IO_CHUNK];
        if self.input.len() < MAX_REQUEST_BYTES + HEADER {
            let remaining = bytes
                .len()
                .min(MAX_REQUEST_BYTES + HEADER - self.input.len());
            match self.stream.read(&mut bytes[..remaining]) {
                Ok(0) => return Err(invalid("ICE peer disconnected")),
                Ok(count) => {
                    if self.input.is_empty() {
                        self.partial = Some(now);
                    }
                    self.input.extend_from_slice(&bytes[..count]);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                Err(error) => return Err(error),
            }
        }
        if (self.stage != Stage::Ready && now.duration_since(self.born) >= SETUP_TIMEOUT)
            || self
                .partial
                .is_some_and(|start| now.duration_since(start) >= PARTIAL_TIMEOUT)
        {
            return Err(invalid("ICE setup/partial frame deadline"));
        }
        Ok(())
    }
    fn next(&mut self) -> io::Result<Option<(u8, u8, [u8; 2], Vec<u8>)>> {
        if self.input.len() < HEADER {
            return Ok(None);
        }
        if self.stage == Stage::Order {
            if self.input[..2] != [0, ICE_ORDER]
                || self.input[3..HEADER].iter().any(|byte| *byte != 0)
            {
                return Err(invalid("Invalid ICE byte order exchange"));
            }
            self.order = Some(match self.input[2] {
                0 => IceOrder::Little,
                1 => IceOrder::Big,
                _ => return Err(invalid("Invalid ICE byte order")),
            });
            self.stage = Stage::Setup;
        }
        let length = (self.order.unwrap().u32(&self.input[4..HEADER]) as usize)
            .checked_mul(HEADER)
            .filter(|length| *length <= MAX_REQUEST_BYTES)
            .ok_or_else(|| invalid("ICE frame byte budget"))?;
        let total = HEADER + length;
        if self.input.len() < total {
            return Ok(None);
        }
        let major = self.input[0];
        let minor = self.input[1];
        let data = [self.input[2], self.input[3]];
        let body = self.input[HEADER..total].to_vec();
        self.input.drain(..total);
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| invalid("ICE sequence exhausted"))?;
        if self.input.is_empty() {
            self.partial = None;
        }
        if minor == ICE_ORDER && major == 0 && self.sequence == 1 {
            return Ok(Some((0, ICE_ORDER, data, Vec::new())));
        }
        Ok(Some((major, minor, data, body)))
    }
}

#[derive(Clone, Copy)]
struct Receipt {
    device: u64,
    inode: u64,
}
impl Receipt {
    fn read(path: &Path) -> io::Result<Self> {
        let m = fs::symlink_metadata(path)?;
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
        })
    }
    fn matches(self, path: &Path) -> bool {
        Self::read(path)
            .is_ok_and(|current| current.device == self.device && current.inode == self.inode)
    }
}

pub struct IceServer {
    listener: UnixListener,
    root: PathBuf,
    root_receipt: Receipt,
    socket: PathBuf,
    socket_receipt: Receipt,
    authority: PathBuf,
    authority_receipt: Receipt,
    endpoint: String,
    ice_cookie: [u8; COOKIE_BYTES],
    sm_cookie: [u8; COOKIE_BYTES],
    peers: BTreeMap<u64, Peer>,
    next: u64,
    limit: usize,
    batch: usize,
    rejected: u64,
    last_error: Option<String>,
}

impl IceServer {
    pub fn start(
        environment: &mut SessionEnvironment,
        limit: usize,
        batch: usize,
    ) -> io::Result<Self> {
        if limit == 0
            || limit > super::MAX_CLIENTS
            || batch == 0
            || batch > super::MAX_REQUESTS_PER_TICK
        {
            return Err(invalid("ICE resource bounds"));
        }
        let mut random = [0; COOKIE_BYTES * 2];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let nonce = random[..COOKIE_BYTES]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let base = environment
            .get("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        if !base.is_absolute() {
            return Err(invalid("ICE runtime directory must be absolute"));
        }
        let root = base.join(format!("hexface-ice-{nonce}"));
        DirBuilder::new().mode(0o700).create(&root)?;
        let root_receipt = Receipt::read(&root)?;
        let mut socket_receipt = None;
        let mut authority_receipt = None;
        let result = (|| {
            let socket = root.join("socket");
            let listener = UnixListener::bind(&socket)?;
            socket_receipt = Some(Receipt::read(&socket)?);
            listener.set_nonblocking(true)?;
            let host = fs::read_to_string("/proc/sys/kernel/hostname")?;
            let host = host.trim();
            if host.is_empty()
                || host.len() > MAX_NAME_BYTES
                || host
                    .chars()
                    .any(|c| c.is_control() || matches!(c, ':' | '/' | ','))
            {
                return Err(invalid("Invalid ICE hostname"));
            }
            let endpoint = format!("unix/{host}:{}", socket.display());
            let authority = root.join("authority");
            let ice_cookie: [u8; COOKIE_BYTES] =
                random[COOKIE_BYTES..COOKIE_BYTES * 2].try_into().unwrap();
            // Installed libSM 1.2.6 delegates both authentication stages to libICE's ICE-key
            // lookup. Both private authority records therefore describe this same lease cookie.
            let sm_cookie = ice_cookie;
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&authority)?;
            let metadata = file.metadata()?;
            authority_receipt = Some(Receipt {
                device: metadata.dev(),
                inode: metadata.ino(),
            });
            for (protocol, cookie) in [("ICE", ice_cookie), ("XSMP", sm_cookie)] {
                for value in [
                    protocol.as_bytes(),
                    &[][..],
                    endpoint.as_bytes(),
                    COOKIE_AUTH.as_bytes(),
                    &cookie[..],
                ] {
                    file.write_all(&(value.len() as u16).to_be_bytes())?;
                    file.write_all(value)?;
                }
            }
            file.sync_all()?;
            let service = Self {
                listener,
                root: root.clone(),
                root_receipt,
                socket_receipt: socket_receipt.unwrap(),
                socket,
                authority_receipt: authority_receipt.unwrap(),
                authority: authority.clone(),
                endpoint: endpoint.clone(),
                ice_cookie,
                sm_cookie,
                peers: BTreeMap::new(),
                next: 0,
                limit,
                batch,
                rejected: 0,
                last_error: None,
            };
            environment.set("SESSION_MANAGER", endpoint)?;
            environment.set("ICEAUTHORITY", authority)?;
            Ok(service)
        })();
        if result.is_err() {
            let socket = root.join("socket");
            let authority = root.join("authority");
            if socket_receipt.is_some_and(|receipt| receipt.matches(&socket)) {
                let _ = fs::remove_file(socket);
            }
            if authority_receipt.is_some_and(|receipt| receipt.matches(&authority)) {
                let _ = fs::remove_file(authority);
            }
            if root_receipt.matches(&root) {
                let _ = fs::remove_dir(&root);
            }
        }
        result
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn authority(&self) -> &Path {
        &self.authority
    }
    pub fn value(&self) -> Value {
        json!({"endpoint":self.endpoint,"authority":self.authority,"transport":"local-unix-only","authentication":COOKIE_AUTH,"connections":self.peers.len(),"rejected":self.rejected,"last_error":self.last_error,"tcp":false})
    }

    pub fn poll(&mut self, now: Instant) -> Vec<IceEvent> {
        for _ in 0..self.batch {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.peers.len() >= self.limit {
                        self.rejected = self.rejected.saturating_add(1);
                        continue;
                    }
                    if let Some(next) = self.next.checked_add(1) {
                        self.next = next;
                        if let Ok(peer) = Peer::new(stream, now) {
                            self.peers.insert(next, peer);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let mut events = Vec::new();
        let mut closed = Vec::new();
        for (id, peer) in &mut self.peers {
            let work = (|| -> io::Result<()> {
                peer.flush()?;
                if peer.closing {
                    return Ok(());
                }
                peer.read(now)?;
                for _ in 0..self.batch {
                    let Some((major, minor, data, body)) = peer.next()? else {
                        break;
                    };
                    if major == 0 {
                        if minor == ICE_ORDER && peer.sequence == 1 {
                            continue;
                        }
                        if let Err(error) =
                            peer.control(minor, data, &body, &self.ice_cookie, &self.sm_cookie)
                        {
                            self.last_error =
                                Some(format!("{:?}, control {minor}: {error}", peer.stage));
                            let class = error
                                .get_ref()
                                .and_then(|error| error.downcast_ref::<NegotiationError>())
                                .map(|error| error.class)
                                .unwrap_or(ERROR_AUTH);
                            peer.error(0, minor, peer.sequence, class, true, &error.to_string())?;
                            self.rejected = self.rejected.saturating_add(1);
                            break;
                        }
                    } else if peer.stage == Stage::Ready && major == peer.protocol_major {
                        match decode(minor, data, &body, peer.order.unwrap()) {
                            Ok(request) => events.push(IceEvent::Request {
                                connection: *id,
                                sequence: peer.sequence,
                                minor,
                                request,
                            }),
                            Err(error) => {
                                let class = if error.kind() == io::ErrorKind::Unsupported {
                                    ERROR_BAD_MINOR
                                } else {
                                    ERROR_BAD_VALUE
                                };
                                peer.error(
                                    SERVER_MAJOR,
                                    minor,
                                    peer.sequence,
                                    class,
                                    true,
                                    "Invalid XSMP frame",
                                )?;
                                break;
                            }
                        }
                    } else {
                        peer.error(
                            0,
                            minor,
                            peer.sequence,
                            ERROR_BAD_STATE,
                            true,
                            "Illegal ICE state",
                        )?;
                        break;
                    }
                }
                peer.flush()
            })();
            if let Err(error) = &work {
                self.last_error = Some(format!("{:?}: {error}", peer.stage));
            }
            if work.is_err() || (peer.closing && peer.output.is_empty()) {
                closed.push(*id);
            }
        }
        for id in closed {
            self.peers.remove(&id);
            events.push(IceEvent::Disconnected(id));
        }
        events
    }

    pub fn send(
        &mut self,
        connection: u64,
        minor: u8,
        data: [u8; 2],
        body: Vec<u8>,
    ) -> io::Result<()> {
        let peer = self
            .peers
            .get_mut(&connection)
            .filter(|peer| peer.stage == Stage::Ready && !peer.closing)
            .ok_or_else(|| invalid("Unknown authenticated ICE connection"))?;
        peer.queue(frame(SERVER_MAJOR, minor, data, body))?;
        peer.flush()
    }

    pub fn error(
        &mut self,
        connection: u64,
        minor: u8,
        sequence: u32,
        bad_state: bool,
    ) -> io::Result<()> {
        let peer = self
            .peers
            .get_mut(&connection)
            .ok_or_else(|| invalid("Unknown ICE connection"))?;
        peer.error(
            SERVER_MAJOR,
            minor,
            sequence,
            if bad_state {
                ERROR_BAD_STATE
            } else {
                ERROR_BAD_VALUE
            },
            false,
            "Invalid XSMP request",
        )?;
        peer.flush()
    }

    pub fn close(&mut self, connection: u64) {
        self.peers.remove(&connection);
    }
}

impl Drop for IceServer {
    fn drop(&mut self) {
        self.peers.clear();
        if self.socket_receipt.matches(&self.socket) {
            let _ = fs::remove_file(&self.socket);
        }
        if self.authority_receipt.matches(&self.authority) {
            let _ = fs::remove_file(&self.authority);
        }
        if self.root_receipt.matches(&self.root) {
            let _ = fs::remove_dir(&self.root);
        }
    }
}

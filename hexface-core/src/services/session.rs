//! Local XSMP client for the Hexface ICE transport. Only the worker waits for
//! registration or messages. Applications choose how to serialize state.
use super::*;
use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    thread,
};
const CLIENT: u8 = 42;
const COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";
const LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(2);
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub address: String,
    pub authority: PathBuf,
}
impl Endpoint {
    pub fn environment() -> io::Result<Self> {
        let address = std::env::var("SESSION_MANAGER").map_err(|_| io::ErrorKind::NotFound)?;
        let authority = std::env::var_os("ICEAUTHORITY")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ICEauthority")))
            .ok_or(io::ErrorKind::NotFound)?;
        Self::local(&address, authority)
    }
    pub fn local(address: &str, authority: PathBuf) -> io::Result<Self> {
        let address = address
            .split(',')
            .find(|v| socket(v).is_some())
            .ok_or(io::ErrorKind::Unsupported)?
            .into();
        Ok(Self { address, authority })
    }
    fn cookies(&self) -> io::Result<[Vec<u8>; 2]> {
        let mut raw = Vec::new();
        let file = fs::File::open(&self.authority)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("ICE authority file"));
        }
        file.take(LIMIT as u64 + 1).read_to_end(&mut raw)?;
        if raw.len() > LIMIT {
            return Err(invalid("oversized ICE authority"));
        }
        let mut bytes = raw.as_slice();
        let mut result = [vec![], vec![]];
        while !bytes.is_empty() {
            let mut field = || -> io::Result<&[u8]> {
                let (prefix, rest) = bytes
                    .split_at_checked(2)
                    .ok_or_else(|| invalid("ICE authority length"))?;
                let len = u16::from_be_bytes([prefix[0], prefix[1]]) as usize;
                let (value, rest) = rest
                    .split_at_checked(len)
                    .ok_or_else(|| invalid("ICE authority field"))?;
                bytes = rest;
                Ok(value)
            };
            let protocol = field()?;
            let _ = field()?;
            let id = field()?;
            let auth = field()?;
            let cookie = field()?;
            if id == self.address.as_bytes() && auth == COOKIE {
                match protocol {
                    b"ICE" => result[0] = cookie.to_vec(),
                    b"XSMP" => result[1] = cookie.to_vec(),
                    _ => (),
                }
            }
        }
        if result.iter().any(Vec::is_empty) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(result)
    }
    pub fn connect_async(self, previous: String) -> thread::JoinHandle<io::Result<Client>> {
        thread::spawn(move || self.connect(&previous))
    }
    pub fn connect(&self, previous: &str) -> io::Result<Client> {
        let path = socket(&self.address).ok_or(io::ErrorKind::Unsupported)?;
        let cookies = self.cookies()?;
        let stream = UnixStream::connect(path)?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        let mut c = Client {
            stream,
            id: String::new(),
            server: 0,
            state: State::Idle,
        };
        c.send(0, 1, 0, 0, vec![])?;
        let order = c.read()?;
        if order[..3] != [0, 1, 0] {
            return Err(invalid("unsupported ICE byte order"));
        }
        for (layer, cookie) in cookies.into_iter().enumerate() {
            let mut body = vec![0; 8];
            if layer == 1 {
                body[..2].copy_from_slice(&[1, 1]);
                string(&mut body, b"XSMP")
            }
            for s in [b"Hexface".as_slice(), b"1", COOKIE] {
                string(&mut body, s)
            }
            body.extend([1, 0, 0, 0]);
            if layer == 0 {
                c.send(0, 2, 1, 1, body)?
            } else {
                c.send(0, 7, CLIENT, 0, body)?
            }
            if c.read()?[..3] != [0, 3, 0] {
                return Err(invalid("unexpected ICE challenge"));
            }
            let mut response = (cookie.len() as u16).to_le_bytes().to_vec();
            response.resize(8, 0);
            response.extend(cookie);
            c.send(0, 4, 0, 0, response)?;
            let reply = c.read()?;
            if reply[..3] != [0, if layer == 0 { 6 } else { 8 }, 0] {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if layer == 1 {
                c.server = reply[3]
            }
        }
        if c.server == 0 {
            return Err(invalid("missing XSMP opcode"));
        }
        let mut requested = previous;
        loop {
            let mut b = vec![];
            array(&mut b, requested.as_bytes())?;
            c.send(CLIENT, 1, 0, 0, b)?;
            let reply = c.read()?;
            if !requested.is_empty()
                && reply[..4] == [c.server, 0, 3, 128]
                && reply.get(8..10) == Some(&[1, 0])
            {
                requested = "";
                continue;
            }
            if reply[..2] != [c.server, 2] || reply.len() < 12 {
                return Err(invalid("XSMP registration refused"));
            }
            let length = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize;
            let id = reply
                .get(12..)
                .and_then(|s| s.get(..length))
                .and_then(|s| std::str::from_utf8(s).ok())
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .ok_or_else(|| invalid("XSMP client id"))?;
            c.id = id.into();
            return Ok(c);
        }
    }
}
fn socket(address: &str) -> Option<&str> {
    let (transport, path) = address.split_once(':')?;
    ((transport.starts_with("unix/") || transport.starts_with("local/")) && path.starts_with('/'))
        .then_some(path)
}
fn pad(b: &mut Vec<u8>, unit: usize) {
    b.resize(b.len().div_ceil(unit) * unit, 0)
}
fn string(b: &mut Vec<u8>, s: &[u8]) {
    b.extend((s.len() as u16).to_le_bytes());
    b.extend(s);
    pad(b, 4)
}
fn array(b: &mut Vec<u8>, s: &[u8]) -> io::Result<()> {
    if s.len() > LIMIT || b.len() + s.len() + 4 > LIMIT {
        return Err(invalid("XSMP property size"));
    }
    b.extend((s.len() as u32).to_le_bytes());
    b.extend(s);
    pad(b, 8);
    Ok(())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Save {
        kind: u8,
        shutdown: bool,
        interaction: u8,
        fast: bool,
    },
    Interact,
    PhaseTwo,
    Complete,
    Cancelled,
    Die,
    Disconnected,
}
#[derive(Debug, PartialEq)]
enum State {
    Idle,
    Saving(u8),
    WaitingInteraction(u8),
    Interacting(u8),
    WaitingPhase,
    PhaseTwo,
    Finished,
    Closed,
}
pub struct Client {
    stream: UnixStream,
    id: String,
    server: u8,
    state: State,
}
impl Client {
    pub fn id(&self) -> &str {
        &self.id
    }
    fn send(&mut self, major: u8, minor: u8, a: u8, b: u8, mut body: Vec<u8>) -> io::Result<()> {
        pad(&mut body, 8);
        let mut frame = vec![major, minor, a, b];
        frame.extend(((body.len() / 8) as u32).to_le_bytes());
        frame.extend(body);
        self.stream.write_all(&frame)
    }
    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut h = [0; 8];
        self.stream.read_exact(&mut h[..1])?;
        self.stream.set_read_timeout(Some(TIMEOUT))?;
        self.stream.read_exact(&mut h[1..])?;
        let blocks = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
        if blocks > LIMIT / 8 {
            return Err(invalid("oversized ICE frame"));
        }
        let mut frame = h.to_vec();
        frame.resize(8 + blocks * 8, 0);
        self.stream.read_exact(&mut frame[8..])?;
        Ok(frame)
    }
    pub fn state_file(&self, cache: &Path, program: &str) -> io::Result<PathBuf> {
        if !cache.is_absolute() || program.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let dir = cache.join("sessions");
        crate::utils::files::mkdir_hierarchy(&dir, 0o700)?;
        Ok(dir.join(format!("{program}-{}.state", self.id).replace('/', "_")))
    }
    pub fn save_state(&self, cache: &Path, program: &str, state: &str) -> io::Result<PathBuf> {
        let path = self.state_file(cache, program)?;
        crate::config::persistence::replace(&path, state, || Ok(()))?;
        Ok(path)
    }
    /// Supply complete argv vectors, including any client ID option understood by the application.
    pub fn publish(
        &mut self,
        restart: &[String],
        clone: &[String],
        style: u8,
        priority: u8,
    ) -> io::Result<()> {
        if style > 3
            || restart.first().is_none_or(String::is_empty)
            || clone.first().is_none_or(String::is_empty)
            || restart.iter().chain(clone).any(|s| s.contains('\0'))
            || self.state == State::Closed
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut b = vec![0; 8];
        let mut count = 0u32;
        let mut property = |name: &str, kind: &str, values: &[&[u8]]| -> io::Result<()> {
            array(&mut b, name.as_bytes())?;
            array(&mut b, kind.as_bytes())?;
            b.extend((values.len() as u32).to_le_bytes());
            b.extend([0; 4]);
            for v in values {
                array(&mut b, v)?
            }
            count += 1;
            Ok(())
        };
        property("Program", "ARRAY8", &[restart[0].as_bytes()])?;
        property(
            "ProcessID",
            "ARRAY8",
            &[std::process::id().to_string().as_bytes()],
        )?;
        if let Ok(user) = std::env::var("USER") {
            property("UserID", "ARRAY8", &[user.as_bytes()])?
        }
        if let Ok(cwd) = std::env::current_dir() {
            property(
                "CurrentDirectory",
                "ARRAY8",
                &[cwd.as_os_str().as_encoded_bytes()],
            )?
        }
        for (name, argv) in [("RestartCommand", restart), ("CloneCommand", clone)] {
            property(
                name,
                "LISTofARRAY8",
                &argv.iter().map(|v| v.as_bytes()).collect::<Vec<_>>(),
            )?
        }
        property("RestartStyleHint", "CARD8", &[&[style]])?;
        property("_GSM_Priority", "CARD8", &[&[priority]])?;
        b[..4].copy_from_slice(&count.to_le_bytes());
        self.send(CLIENT, 12, 0, 0, b)
    }
    pub fn next_event(&mut self) -> io::Result<Event> {
        use State::*;
        if self.state == Closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        loop {
            self.stream.set_read_timeout(None)?;
            let f = match self.read() {
                Ok(f) => f,
                Err(e) => {
                    self.state = Closed;
                    return match e.kind() {
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => {
                            Ok(Event::Disconnected)
                        }
                        _ => Err(e),
                    };
                }
            };
            if f[..2] == [0, 9] {
                self.send(0, 10, 0, 0, vec![])?;
                continue;
            }
            if f[..2] == [0, 11] {
                self.state = Closed;
                return Ok(Event::Disconnected);
            }
            if f[0] != self.server {
                return Err(invalid("unexpected ICE protocol"));
            }
            let (state, event) = match f[1] {
                3 if f.len() == 16
                    && matches!(self.state, Idle | Finished)
                    && f[8] <= 2
                    && f[9] <= 1
                    && f[10] <= 2
                    && f[11] <= 1 =>
                {
                    (
                        Saving(f[10]),
                        Event::Save {
                            kind: f[8],
                            shutdown: f[9] != 0,
                            interaction: f[10],
                            fast: f[11] != 0,
                        },
                    )
                }
                6 => {
                    let WaitingInteraction(style) = self.state else {
                        return Err(invalid("unsolicited XSMP interaction"));
                    };
                    (Interacting(style), Event::Interact)
                }
                17 if self.state == WaitingPhase => (PhaseTwo, Event::PhaseTwo),
                18 => (Idle, Event::Complete),
                10 => (Idle, Event::Cancelled),
                9 => (Closed, Event::Die),
                _ => return Err(invalid("unexpected XSMP event")),
            };
            self.state = state;
            return Ok(event);
        }
    }
    pub fn run(
        &mut self,
        mut callback: impl FnMut(&mut Self, Event) -> io::Result<()>,
    ) -> io::Result<()> {
        while self.state != State::Closed {
            let event = self.next_event()?;
            callback(self, event)?
        }
        Ok(())
    }
    pub fn interact(&mut self, error_only: bool) -> io::Result<()> {
        let State::Saving(style) = self.state else {
            return Err(invalid("no active save"));
        };
        if style == 0 || style == 1 && !error_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.send(CLIENT, 5, u8::from(!error_only), 0, vec![])?;
        self.state = State::WaitingInteraction(style);
        Ok(())
    }
    pub fn interaction_done(&mut self, cancel: bool) -> io::Result<()> {
        let State::Interacting(style) = self.state else {
            return Err(invalid("no interaction"));
        };
        self.send(CLIENT, 7, cancel.into(), 0, vec![])?;
        self.state = State::Saving(style);
        Ok(())
    }
    pub fn phase_two(&mut self) -> io::Result<()> {
        if !matches!(self.state, State::Saving(_)) {
            return Err(invalid("no first phase"));
        }
        self.send(CLIENT, 16, 0, 0, vec![])?;
        self.state = State::WaitingPhase;
        Ok(())
    }
    pub fn done(&mut self, success: bool) -> io::Result<()> {
        if !matches!(self.state, State::Saving(_) | State::PhaseTwo) {
            return Err(invalid("no active save"));
        }
        self.send(CLIENT, 8, success.into(), 0, vec![])?;
        self.state = State::Finished;
        Ok(())
    }
    pub fn close(&mut self) -> io::Result<()> {
        if self.state != State::Closed {
            self.state = State::Closed;
            self.send(CLIENT, 11, 0, 0, vec![0; 8])?
        }
        self.stream.shutdown(std::net::Shutdown::Both)
    }
}

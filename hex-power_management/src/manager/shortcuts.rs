//! Only the dedicated login supplies this socket. Do not discover SWAYSOCK
//! or install shortcuts in a compositor managed by somebody else.
use super::{controls::Frame, input::Key, *};
use serde_json::Value;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};

const KEYS: [(&str, Key); 9] = [
    ("XF86PowerOff", Key::Power),
    ("XF86Sleep", Key::Sleep),
    ("XF86Hibernate", Key::Hibernate),
    ("XF86Battery", Key::Battery),
    ("XF86MonBrightnessUp", Key::Up),
    ("XF86MonBrightnessDown", Key::Down),
    ("XF86KbdBrightnessUp", Key::KeyboardUp),
    ("XF86KbdBrightnessDown", Key::KeyboardDown),
    ("XF86KbdLightOnOff", Key::Cycle),
];
const BINDING: u32 = 0x80000005;
const LIMIT: usize = 256 * 1024;
#[derive(Default)]
pub struct Shortcuts {
    link: Option<Link>,
    retry: Option<Instant>,
}
struct Link {
    stream: UnixStream,
    bytes: Vec<u8>,
    held: [bool; 9],
    last: [Option<Instant>; 9],
}
impl Link {
    fn connect(path: PathBuf) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        let limit = Some(Duration::from_millis(300));
        stream.set_write_timeout(limit)?;
        stream.set_read_timeout(limit)?;
        let mut s = Self {
            stream,
            bytes: vec![],
            held: [false; 9],
            last: [None; 9],
        };
        if s.request(2, r#"["binding","shutdown","workspace"]"#)?["success"] != true {
            return Err(other("compositor refused subscription"));
        }
        Ok(s)
    }
    fn packet(&mut self) -> io::Result<Option<(u32, Value)>> {
        if self.bytes.len() < 14 {
            return Ok(None);
        }
        let word = |i: usize| u32::from_ne_bytes(self.bytes[i..i + 4].try_into().unwrap());
        let len = word(6) as usize;
        let kind = word(10);
        if &self.bytes[..6] != b"i3-ipc" || len > LIMIT {
            return Err(invalid("Sway packet"));
        }
        if self.bytes.len() < 14 + len {
            return Ok(None);
        }
        let body = serde_json::from_slice(&self.bytes[14..14 + len]).map_err(other)?;
        self.bytes.drain(..14 + len);
        Ok(Some((kind, body)))
    }
    fn read(&mut self) -> io::Result<()> {
        let mut b = [0u8; 8192];
        let n = self.stream.read(&mut b)?;
        if n == 0 || self.bytes.len() + n > LIMIT + 8192 {
            return Err(other("compositor link lost"));
        }
        self.bytes.extend_from_slice(&b[..n]);
        Ok(())
    }
    fn request(&mut self, kind: u32, text: &str) -> io::Result<Value> {
        self.stream.set_nonblocking(false)?;
        self.stream.write_all(
            &[
                &b"i3-ipc"[..],
                &(text.len() as u32).to_ne_bytes(),
                &kind.to_ne_bytes(),
                text.as_bytes(),
            ]
            .concat(),
        )?;
        // Pending events belong to the previous binding generation.
        for _ in 0..128 {
            if let Some((k, v)) = self.packet()? {
                if k == kind {
                    return Ok(v);
                }
                if k == 0x80000006 || v["change"] == "reload" {
                    self.held.fill(false);
                    return Err(other("compositor changed"));
                }
            } else {
                self.read()?
            }
        }
        Err(other("compositor queue full"))
    }
    fn configure(&mut self, wanted: [bool; 9]) -> io::Result<()> {
        let mut cmds = Vec::new();
        let mut changed = vec![];
        for (i, (symbol, _)) in KEYS.iter().enumerate() {
            if wanted[i] == self.held[i] {
                continue;
            }
            changed.push((i, cmds.len()));
            if wanted[i] {
                let flags = if (4..8).contains(&i) {
                    ""
                } else {
                    "--no-repeat "
                };
                cmds.push(format!("bindsym {flags}{symbol} nop hexface-power-{i}"))
            } else {
                cmds.push(format!("unbindsym {symbol}"))
            }
            // Linux KEY_SUSPEND is commonly labelled XF86Suspend by XKB.
            if i == Key::Hibernate as usize {
                cmds.push(if wanted[i] {
                    format!("bindsym --no-repeat XF86Suspend nop hexface-power-{i}")
                } else {
                    "unbindsym XF86Suspend".into()
                });
            }
        }
        if cmds.is_empty() {
            return Ok(());
        }
        let result = self.request(0, &cmds.join("; "))?;
        for (i, j) in changed {
            let mut accepted = result[j]["success"] == true;
            if i == Key::Hibernate as usize && wanted[i] {
                let alias = result[j + 1]["success"] == true;
                if accepted != alias {
                    let undo = if accepted {
                        "unbindsym XF86Hibernate"
                    } else {
                        "unbindsym XF86Suspend"
                    };
                    self.request(0, undo)?;
                }
                accepted &= alias;
            }
            self.held[i] = wanted[i] && accepted;
            self.last[i] = None;
        }
        Ok(())
    }
    fn events(&mut self) -> io::Result<Vec<Key>> {
        self.stream.set_nonblocking(true)?;
        let mut keys = vec![];
        for _ in 0..128 {
            let Some((kind, v)) = self.packet()? else {
                match self.read() {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(keys),
                    other => other?,
                }
                continue;
            };
            if kind == 0x80000006 || v["change"] == "reload" {
                self.held.fill(false);
                return Err(other("compositor restart"));
            }
            if kind != BINDING || v["change"] != "run" {
                continue;
            }
            let Some(command) = v["binding"]["command"].as_str() else {
                continue;
            };
            let Some(i) = command
                .strip_prefix("nop hexface-power-")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < 9 && self.held[i])
            else {
                continue;
            };
            let gap = if (4..8).contains(&i) { 55 } else { 350 };
            if self.last[i].is_some_and(|t| t.elapsed() < Duration::from_millis(gap)) {
                continue;
            }
            self.last[i] = Some(Instant::now());
            keys.push(KEYS[i].1);
        }
        Err(other("compositor event overflow"))
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.configure([false; 9]);
    }
}
impl Shortcuts {
    pub fn poll(&mut self, wanted: [bool; 9], frame: &mut Frame) {
        let Some(path) = std::env::var_os("HEXFACE_POWER_SWAY_IPC") else {
            return;
        };
        if self.link.is_none() && self.retry.is_some_and(|t| t > Instant::now()) {
            return;
        }
        let run = || -> io::Result<()> {
            if self.link.is_none() {
                self.link = Some(Link::connect(path.into())?)
            }
            let Some(link) = self.link.as_mut() else {
                return Ok(());
            };
            let previous = link.held;
            link.configure(wanted)?;
            let events = link.events()?;
            frame
                .keys
                .extend(events.into_iter().filter(|k| previous[*k as usize]));
            frame.grabbed = link.held;
            Ok(())
        };
        if let Err(e) = run() {
            self.link = None;
            self.retry = Some(Instant::now() + RETRY);
            eprintln!("Wayland shortcut delegation: {e}");
        }
    }
}

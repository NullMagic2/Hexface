//! Small, independent Wayland client for the two optional power protocols.
//! These interfaces exchange no file descriptors. Object IDs monotonically
//! increase, so late events cannot refer to a replacement with the same name.
use super::{
    controls::{Frame, Mode, external},
    *,
};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};
const IDLE: &str = "ext_idle_notifier_v1";
const POWER_MANAGER: &str = "zwlr_output_power_manager_v1";
fn word(buf: &[u8], at: usize) -> io::Result<u32> {
    let data = buf
        .get(at..at + 4)
        .ok_or_else(|| invalid("short Wayland message"))?;
    Ok(u32::from_ne_bytes(data.try_into().map_err(other)?))
}
fn string(buf: &[u8], at: usize) -> io::Result<(&str, usize)> {
    let n = word(buf, at)? as usize;
    let bytes = buf
        .get(at + 4..at + 4 + n)
        .and_then(|s| s.strip_suffix(&[0]))
        .ok_or_else(|| invalid("Wayland string"))?;
    Ok((
        std::str::from_utf8(bytes).map_err(other)?,
        at + 4 + n.next_multiple_of(4),
    ))
}
#[derive(Default)]
struct Output {
    name: String,
    power: Option<u32>,
    on: Option<bool>,
    pending: Option<(bool, Instant)>,
    failed: bool,
    ours: bool,
}
impl Output {
    fn status(&self) -> &'static str {
        if self.failed {
            "failed"
        } else if self.pending.is_some() {
            "pending"
        } else {
            match self.on {
                None => "unknown",
                Some(true) => "on",
                Some(false) => "off",
            }
        }
    }
}
struct Global {
    object: u32,
    kind: String,
    version: u32,
}
pub struct Wayland {
    socket: UnixStream,
    buffer: Vec<u8>,
    serial: u32,
    globals: BTreeMap<u32, Global>,
    outputs: BTreeMap<u32, Output>,
    alarms: BTreeMap<u32, (u32, bool)>,
    times: Vec<u32>,
    rebuild: bool,
    reset: bool,
    sleeping: bool,
    idle_only: bool,
}
impl Wayland {
    pub fn open(display: &str) -> io::Result<Self> {
        let mut path = PathBuf::from(display);
        if !path.is_absolute() {
            path = PathBuf::from(
                std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| other("no runtime directory"))?,
            )
            .join(path);
        }
        Self::new(UnixStream::connect(path)?)
    }
    #[cfg(feature = "native-wayland")]
    pub(super) fn for_saver(display: &str) -> io::Result<Self> {
        let mut w = Self::open(display)?;
        w.idle_only = true;
        Ok(w)
    }
    fn new(socket: UnixStream) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let mut client = Self {
            socket,
            buffer: vec![],
            serial: 2,
            globals: BTreeMap::new(),
            outputs: BTreeMap::new(),
            alarms: BTreeMap::new(),
            times: vec![],
            rebuild: true,
            reset: true,
            sleeping: false,
            idle_only: false,
        };
        client.send(1, 1, &[2])?;
        Ok(client)
    }
    fn alloc(&mut self) -> io::Result<u32> {
        if self.serial >= 0xfeffffff {
            return Err(other("Wayland ID space exhausted"));
        }
        self.serial += 1;
        Ok(self.serial)
    }
    fn send(&mut self, id: u32, op: u32, body: &[u32]) -> io::Result<()> {
        let mut msg = Vec::new();
        for n in [id, (((body.len() + 2) * 4) as u32) << 16 | op]
            .iter()
            .chain(body)
        {
            msg.extend(n.to_ne_bytes())
        }
        self.socket.write_all(&msg)
    }
    fn find(&self, kind: &str) -> Option<u32> {
        self.globals
            .values()
            .find(|g| g.kind == kind)
            .map(|g| g.object)
    }
    fn bind(&mut self, data: &[u8]) -> io::Result<()> {
        let name = word(data, 0)?;
        let (kind, end) = string(data, 4)?;
        if self.idle_only && matches!(kind, POWER_MANAGER | "wl_output") {
            return Ok(());
        }
        let version = word(data, end)?.min(match kind {
            "wl_output" => 4,
            "wl_seat" => 5,
            IDLE | POWER_MANAGER if self.find(kind).is_none() => 1,
            _ => return Ok(()),
        });
        if self.globals.len() >= 128 || version == 0 || self.globals.contains_key(&name) {
            return Err(invalid("invalid registry"));
        }
        let object = self.alloc()?;
        let mut args = vec![name, kind.len() as u32 + 1];
        let mut bytes = kind.as_bytes().to_vec();
        bytes.resize((kind.len() + 1).next_multiple_of(4), 0);
        for chunk in bytes.chunks_exact(4) {
            args.push(word(chunk, 0)?)
        }
        args.extend([version, object]);
        self.send(2, 0, &args)?;
        self.globals.insert(
            name,
            Global {
                object,
                version,
                kind: kind.into(),
            },
        );
        if kind == "wl_output" {
            self.outputs.insert(object, Output::default());
        }
        if matches!(kind, IDLE | "wl_seat") {
            self.rebuild = true;
        }
        Ok(())
    }
    fn clear_alarms(&mut self) -> io::Result<()> {
        for id in std::mem::take(&mut self.alarms).keys() {
            self.send(*id, 0, &[])?
        }
        self.reset = true;
        Ok(())
    }
    fn remove(&mut self, name: u32) -> io::Result<()> {
        let Some(g) = self.globals.remove(&name) else {
            return Ok(());
        };
        match g.kind.as_str() {
            IDLE | "wl_seat" => {
                self.clear_alarms()?;
                self.rebuild = true;
                if g.kind == IDLE {
                    self.send(g.object, 0, &[])?
                } else if g.version >= 5 {
                    self.send(g.object, 3, &[])?
                }
            }
            "wl_output" => {
                if let Some(id) = self.outputs.remove(&g.object).and_then(|o| o.power) {
                    self.send(id, 1, &[])?
                }
                if g.version >= 3 {
                    self.send(g.object, 0, &[])?
                }
            }
            POWER_MANAGER => {
                self.mode(Mode::On)?;
                for id in self.outputs.keys().copied().collect::<Vec<_>>() {
                    let o = self
                        .outputs
                        .get_mut(&id)
                        .ok_or_else(|| invalid("lost output"))?;
                    let power = o.power;
                    *o = Output {
                        name: std::mem::take(&mut o.name),
                        ..Default::default()
                    };
                    if let Some(power) = power {
                        self.send(power, 1, &[])?
                    }
                }
                self.send(g.object, 1, &[])?;
                self.reset = true;
            }
            _ => (),
        }
        Ok(())
    }
    fn event(&mut self, id: u32, op: u32, data: &[u8]) -> io::Result<()> {
        match (id, op) {
            (1, 0) => return Err(other("Wayland display error")),
            (2, 0) => return self.bind(data),
            (2, 1) => return self.remove(word(data, 0)?),
            _ => (),
        }
        if let Some((_, idle)) = self.alarms.get_mut(&id) {
            match op {
                0 => *idle = true,
                1 => {
                    self.reset |= *idle;
                    *idle = false
                }
                _ => return Err(invalid("idle event")),
            }
        } else if let Some(output) = self.outputs.get_mut(&id) {
            if op == 4 {
                output.name = string(data, 0)?.0.into()
            }
        } else if let Some(output) = self.outputs.values_mut().find(|o| o.power == Some(id)) {
            match op {
                0 if !output.failed => {
                    let on = match word(data, 0)? {
                        0 => false,
                        1 => true,
                        _ => return Err(invalid("output mode")),
                    };
                    output.on = Some(on);
                    if output.pending.is_some_and(|(v, _)| v == on) {
                        output.pending = None;
                    }
                    if on && output.pending.is_none() {
                        output.ours = false
                    }
                }
                1 => {
                    output.pending = None;
                    output.on = None;
                    output.failed = true;
                    output.power = None;
                    self.send(id, 1, &[])?;
                }
                _ => (),
            }
        }
        Ok(())
    }
    fn read(&mut self) -> io::Result<()> {
        let mut buf = [0; 8192];
        for _ in 0..16 {
            match self.socket.read(&mut buf) {
                Ok(0) => return Err(other("Wayland disconnected")),
                Ok(n) => self.buffer.extend(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        let mut pos = 0;
        while self.buffer.len() - pos >= 8 {
            let id = word(&self.buffer, pos)?;
            let header = word(&self.buffer, pos + 4)?;
            let len = (header >> 16) as usize;
            if len < 8 || len % 4 != 0 {
                return Err(invalid("Wayland message size"));
            }
            if self.buffer.len() < pos + len {
                break;
            }
            let data = self.buffer[pos + 8..pos + len].to_vec();
            self.event(id, header & 65535, &data)?;
            pos += len;
        }
        self.buffer.drain(..pos);
        Ok(())
    }
    pub fn poll(&mut self, times: &[u32], refresh: bool) -> io::Result<Frame> {
        self.read()?;
        if let Some(manager) = self.find(POWER_MANAGER) {
            for output in self
                .outputs
                .iter()
                .filter_map(|(&id, o)| (o.power.is_none() && !o.failed).then_some(id))
                .collect::<Vec<_>>()
            {
                let power = self.alloc()?;
                self.send(manager, 0, &[power, output])?;
                if let Some(o) = self.outputs.get_mut(&output) {
                    o.power = Some(power);
                }
            }
        }
        if refresh || self.rebuild || self.times != times {
            self.clear_alarms()?;
            self.times = times.into();
            self.rebuild = false;
            if let Some(notifier) = self.find(IDLE) {
                let seats: Vec<_> = self
                    .globals
                    .values()
                    .filter(|g| g.kind == "wl_seat")
                    .map(|g| g.object)
                    .collect();
                for seat in seats {
                    for &time in times {
                        let id = self.alloc()?;
                        self.send(notifier, 1, &[id, time, seat])?;
                        self.alarms.insert(id, (time, false));
                    }
                }
            }
        }
        let idle = times
            .iter()
            .copied()
            .filter(|&t| {
                !self.alarms.is_empty()
                    && self.alarms.values().all(|&(time, idle)| time != t || idle)
            })
            .max()
            .unwrap_or(0);
        for o in self.outputs.values_mut() {
            if o.pending.is_some_and(|(_, at)| at.elapsed() > RETRY) {
                o.failed = true;
                o.on = None;
                o.pending = None;
            }
        }
        Ok(Frame {
            idle,
            reset: std::mem::take(&mut self.reset),
            external: self.layout(),
            ..Default::default()
        })
    }
    pub fn fresh_layout(&mut self) -> Option<bool> {
        self.read().ok()?;
        self.layout()
    }
    pub fn layout(&self) -> Option<bool> {
        external(self.outputs.values().map(|o| o.name.as_str()))
    }
    pub fn idle_supported(&self) -> bool {
        self.find(IDLE).is_some() && self.find("wl_seat").is_some()
    }
    pub fn power_supported(&self) -> bool {
        self.find(POWER_MANAGER).is_some()
            && self.outputs.values().any(|o| !o.failed && o.on.is_some())
    }
    pub fn failed(&self) -> bool {
        self.outputs.values().any(|o| o.failed)
    }
    pub fn status(&self) -> B {
        list(
            "a{sv}",
            self.outputs
                .iter()
                .map(|(&id, o)| {
                    fields([
                        ("Object", B::U32(id)),
                        ("Name", text(&o.name)),
                        ("State", text(o.status())),
                    ])
                })
                .collect(),
        )
    }
    pub fn mode(&mut self, mode: Mode) -> io::Result<()> {
        let sleep = mode != Mode::On;
        if sleep == self.sleeping {
            return Ok(());
        }
        self.sleeping = sleep;
        let mut requests = vec![];
        for o in self.outputs.values_mut() {
            let Some(id) = o.power else { continue };
            // Never wake a display which was off before this cycle. A late
            // acknowledgement must not cancel a pending wake.
            let change = if sleep {
                !o.failed && o.on == Some(true) && o.pending.is_none()
            } else {
                o.ours
            };
            if change {
                requests.push(id);
                o.ours = sleep;
                o.pending = Some((!sleep, Instant::now()));
            }
        }
        for id in requests {
            self.send(id, 0, &[u32::from(!sleep)])?
        }
        Ok(())
    }
}
impl Drop for Wayland {
    fn drop(&mut self) {
        let _ = self.mode(Mode::On);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn global(w: &mut Wayland, name: u32, kind: &str) {
        let mut buf = name.to_ne_bytes().to_vec();
        buf.extend(((kind.len() + 1) as u32).to_ne_bytes());
        buf.extend(kind.as_bytes());
        buf.push(0);
        buf.resize(buf.len().next_multiple_of(4), 0);
        buf.extend(5u32.to_ne_bytes());
        w.bind(&buf).unwrap();
    }
    #[test]
    fn idle_seat_and_global_replacement() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let mut w = Wayland::new(socket).unwrap();
        global(&mut w, 1, "wl_seat");
        assert!(!w.idle_supported());
        global(&mut w, 2, IDLE);
        global(&mut w, 3, "wl_seat");
        let times = [30, 50];
        w.poll(&times, false).unwrap();
        let alarms: Vec<_> = w.alarms.keys().copied().collect();
        assert_eq!(alarms.len(), 4);
        w.event(alarms[0], 0, &[]).unwrap();
        assert_eq!(w.poll(&times, false).unwrap().idle, 0);
        w.event(alarms[2], 0, &[]).unwrap();
        assert_eq!(w.poll(&times, false).unwrap().idle, 30);
        w.remove(3).unwrap();
        assert!(w.poll(&times, false).unwrap().reset);
        w.event(alarms[0], 0, &[]).unwrap();
        assert_eq!(w.poll(&times, false).unwrap().idle, 0);
        w.remove(2).unwrap();
        assert!(!w.idle_supported());
        global(&mut w, 4, IDLE);
        w.poll(&times, false).unwrap();
        assert_eq!(w.alarms.len(), 2);
        let id = *w.alarms.keys().next().unwrap();
        w.event(id, 0, &[]).unwrap();
        w.event(id, 1, &[]).unwrap();
        assert!(w.poll(&times, false).unwrap().reset);
        assert!(!w.poll(&times, false).unwrap().reset);
    }
    #[test]
    fn output_ack_failure_and_replacement() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        let mut w = Wayland::new(socket).unwrap();
        global(&mut w, 1, POWER_MANAGER);
        for n in 2..5 {
            global(&mut w, n, "wl_output");
        }
        w.poll(&[], false).unwrap();
        let ids: Vec<_> = w.outputs.values().map(|o| o.power.unwrap()).collect();
        for (i, &id) in ids.iter().enumerate() {
            w.event(id, 0, &u32::from(i != 2).to_ne_bytes()).unwrap();
        }
        w.mode(Mode::Off).unwrap();
        assert_eq!(
            w.outputs.values().map(Output::status).collect::<Vec<_>>(),
            ["pending", "pending", "off"]
        );
        w.event(ids[0], 0, &0u32.to_ne_bytes()).unwrap();
        w.event(ids[1], 1, &[]).unwrap();
        assert!(w.failed());
        w.remove(2).unwrap();
        global(&mut w, 2, "wl_output");
        w.poll(&[], false).unwrap();
        w.event(ids[0], 0, &0u32.to_ne_bytes()).unwrap();
        w.mode(Mode::On).unwrap();
        assert_eq!(
            w.outputs.values().map(Output::status).collect::<Vec<_>>(),
            ["failed", "off", "unknown"]
        );
    }
    #[test]
    #[ignore = "run only inside tools/run_wayland_fixture.py"]
    fn private_compositor() {
        assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
        let mut w = Wayland::open(&std::env::var("WAYLAND_DISPLAY").unwrap()).unwrap();
        let mut wait = |mode: Mode, target: &str| {
            w.mode(mode).unwrap();
            let start = Instant::now();
            loop {
                let frame = w.poll(&[150], false).unwrap();
                if frame.idle == 150
                    && w.outputs.len() == 2
                    && w.outputs.values().all(|o| o.status() == target)
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(4),
                    "idle={} outputs={:?}",
                    frame.idle,
                    w.status()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(Mode::On, "on");
        wait(Mode::Off, "off");
        wait(Mode::On, "on");
    }
}

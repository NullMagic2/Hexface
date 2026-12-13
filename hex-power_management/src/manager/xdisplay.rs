//! Dedicated authenticated connection. Every checked void request has its own
//! fence so a rejected grab or DPMS request cannot poison the next reply.
use super::{
    controls::{Frame, Mode, external},
    input::Key,
    *,
};
use crate::native_wire::{NativeWire, Reply, put16, u32_at};
use std::collections::BTreeSet;

pub(super) fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|n| n.to_le_bytes()).collect()
}
pub(super) fn query(w: &mut NativeWire, op: u8, minor: u8, body: Vec<u8>) -> io::Result<Reply> {
    let seq = w.send(op, minor, body)?;
    w.reply(seq)
}
pub(super) fn checked(w: &mut NativeWire, op: u8, minor: u8, body: Vec<u8>) -> io::Result<()> {
    w.send(op, minor, body)?;
    query(w, 43, 0, vec![]).map(drop)
}
pub(super) fn extension(w: &mut NativeWire, name: &str) -> io::Result<(u8, u8)> {
    let mut data = words(&[name.len() as u32]);
    data.extend(name.as_bytes());
    let r = query(w, 98, 0, data)?;
    if r.0[8] == 0 {
        return Err(other("extension unavailable"));
    }
    Ok((r.0[9], r.0[10]))
}
struct Alarms {
    op: u8,
    event: u8,
    counter: u32,
    serial: u32,
    armed: BTreeMap<u32, u32>,
    idle: u32,
}
impl Alarms {
    fn open(w: &mut NativeWire) -> io::Result<Self> {
        let (op, base) = extension(w, "SYNC")?;
        query(w, op, 0, vec![3, 1, 0, 0])?;
        let r = query(w, op, 1, vec![])?;
        let mut pos = 32;
        for _ in 0..r.u32(8)?.min(4096) {
            let len = r.u16(pos + 12)? as usize;
            if r.0.get(pos + 14..pos + 14 + len) == Some(b"IDLETIME") {
                return Ok(Self {
                    op,
                    event: base
                        .checked_add(1)
                        .ok_or_else(|| invalid("SYNC event base"))?,
                    counter: r.u32(pos)?,
                    serial: 0,
                    armed: BTreeMap::new(),
                    idle: 0,
                });
            }
            pos += (14 + len).next_multiple_of(4);
        }
        Err(other("no IDLETIME counter"))
    }
    fn configure(&mut self, w: &mut NativeWire, times: &[u32]) -> io::Result<()> {
        for id in std::mem::take(&mut self.armed).keys() {
            w.send(self.op, 11, words(&[*id]))?;
        }
        self.idle = 0;
        if let Some(&first) = times.first() {
            // One negative transition resets all stages. A retired alarm's
            // XID is never assigned to a later generation on this connection.
            for &time in times.iter().chain([&0]) {
                self.serial += 1;
                if self.serial & !w.resource_mask != 0 {
                    return Err(other("alarm ID space exhausted"));
                }
                let id = w.resource_base | self.serial;
                let (value, kind) = if time == 0 { (first - 1, 1) } else { (time, 0) };
                w.send(
                    self.op,
                    8,
                    words(&[id, 63, self.counter, 0, 0, value, kind, 0, 0, 1]),
                )?;
                self.armed.insert(id, time);
            }
            self.sample(w, times)?;
        } else {
            query(w, 43, 0, vec![])?;
        }
        Ok(())
    }
    fn sample(&mut self, w: &mut NativeWire, times: &[u32]) -> io::Result<()> {
        let r = query(w, self.op, 5, words(&[self.counter]))?;
        let now = if r.u32(8)? != 0 { u32::MAX } else { r.u32(12)? };
        self.idle = times
            .iter()
            .copied()
            .filter(|t| *t <= now)
            .max()
            .unwrap_or(0);
        Ok(())
    }
}
trait DpmsServer {
    fn set(&mut self, op: u8, minor: u8, data: Vec<u8>) -> io::Result<()>;
    fn info(&mut self, op: u8) -> io::Result<(u16, bool)>;
}
impl DpmsServer for NativeWire {
    fn set(&mut self, op: u8, minor: u8, data: Vec<u8>) -> io::Result<()> {
        checked(self, op, minor, data)
    }
    fn info(&mut self, op: u8) -> io::Result<(u16, bool)> {
        let state = query(self, op, 7, vec![])?;
        Ok((state.u16(8)?, state.0[10] != 0))
    }
}
struct Dpms {
    op: u8,
    timeouts: Vec<u8>,
    level: u16,
    enabled: bool,
}
impl Dpms {
    fn open(w: &mut NativeWire) -> io::Result<Self> {
        let (op, _) = extension(w, "DPMS")?;
        query(w, op, 0, vec![1, 0, 1, 0])?;
        if query(w, op, 1, vec![])?.0[8] == 0 {
            return Err(other("DPMS incapable"));
        }
        let t = query(w, op, 2, vec![])?;
        let (level, enabled) = w.info(op)?;
        Ok(Self {
            op,
            timeouts: t.0[8..14].to_vec(),
            level,
            enabled,
        })
    }
    fn manage(&self, w: &mut impl DpmsServer, enable: bool) -> io::Result<()> {
        w.set(self.op, 3, vec![0; 8])?;
        let result = w
            .set(self.op, if enable { 4 } else { 5 }, vec![])
            .and_then(|_| {
                if w.info(self.op)?.1 != enable {
                    return Err(other("DPMS ownership rejected"));
                }
                Ok(())
            });
        if result.is_err() {
            self.restore(w)
        }
        result
    }
    fn force(&self, w: &mut impl DpmsServer, level: u16) -> io::Result<()> {
        w.set(self.op, 6, level.to_le_bytes().to_vec())?;
        if w.info(self.op)? != (level, true) {
            return Err(other("DPMS mode rejected"));
        }
        Ok(())
    }
    fn restore(&self, w: &mut impl DpmsServer) {
        let _ = w.set(self.op, 3, self.timeouts.clone());
        let _ = w.set(self.op, if self.enabled { 4 } else { 5 }, vec![]);
        if self.enabled && self.level != 0 {
            let _ = self.force(w, self.level);
        }
    }
}
pub struct XDisplay {
    wire: NativeWire,
    sync: Option<Alarms>,
    dpms: Option<Dpms>,
    saver: Vec<u8>,
    managed: Option<bool>,
    power: Mode,
    randr: Option<u8>,
    layout: Option<bool>,
    next_layout: Instant,
    grabbed: BTreeMap<u8, Key>,
    held: BTreeSet<u8>,
    next_grab: Instant,
    wanted: [bool; 9],
    times: Vec<u32>,
    config_failed: bool,
    pub failed: bool,
}
impl XDisplay {
    pub fn open(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        wire.captured_events = Some(vec![]);
        let sync = Alarms::open(&mut wire).ok();
        let dpms = Dpms::open(&mut wire).ok();
        let saver = wire.request(108, 0, vec![])?.0[8..14].to_vec();
        let randr = extension(&mut wire, "RANDR").ok().and_then(|(op, _)| {
            let r = query(&mut wire, op, 0, words(&[1, 3])).ok()?;
            (r.u32(12).ok()? >= 3).then_some(op)
        });
        Ok(Self {
            wire,
            sync,
            dpms,
            saver,
            managed: None,
            power: Mode::On,
            randr,
            layout: None,
            next_layout: Instant::now(),
            grabbed: BTreeMap::new(),
            held: BTreeSet::new(),
            next_grab: Instant::now(),
            wanted: [false; 9],
            times: vec![],
            config_failed: false,
            failed: false,
        })
    }
    pub(super) fn reset_idle(&mut self) -> io::Result<()> {
        checked(&mut self.wire, 115, 0, vec![])
    }
    pub(super) fn idle_at_least(&mut self, threshold: u32) -> io::Result<bool> {
        let Some(s) = &self.sync else {
            return Ok(false);
        };
        let r = query(&mut self.wire, s.op, 5, words(&[s.counter]))?;
        Ok(r.u32(8)? != 0 || r.u32(12)? >= threshold)
    }
    pub(super) fn saver_idle(&mut self) -> io::Result<Option<u32>> {
        let Some(s) = &self.sync else { return Ok(None) };
        let r = query(&mut self.wire, s.op, 5, words(&[s.counter]))?;
        self.wire.captured_events = Some(vec![]);
        Ok(Some(if r.u32(8)? == 0 { r.u32(12)? } else { u32::MAX }))
    }
    pub fn idle_supported(&self) -> bool {
        self.sync.is_some()
    }
    pub fn power_supported(&self) -> bool {
        self.dpms.is_some()
    }
    pub fn layout(&mut self) -> io::Result<bool> {
        let op = self.randr.ok_or_else(|| other("no RandR"))?;
        let w = &mut self.wire;
        let r = query(w, op, 25, words(&[w.root]))?;
        let offset = 32 + 4 * r.u16(16)? as usize;
        let mut names = vec![];
        for i in 0..r.u16(18)?.min(64) as usize {
            let info = query(w, op, 9, words(&[r.u32(offset + 4 * i)?, r.u32(12)?]))?;
            if info.0[1] != 0 {
                return Err(other("stale output"));
            }
            if info.0[24] != 0 {
                continue;
            }
            let start =
                36 + 4 * (info.u16(26)? as usize + info.u16(28)? as usize + info.u16(32)? as usize);
            let name = info
                .0
                .get(start..start + info.u16(34)? as usize)
                .ok_or_else(|| invalid("output name"))?;
            names.push(String::from_utf8_lossy(name).into_owned())
        }
        external(names.iter().map(String::as_str)).ok_or_else(|| other("unknown layout"))
    }
    fn keys(&mut self, wanted: [bool; 9]) -> io::Result<()> {
        let w = &mut self.wire;
        let first = w.minimum_keycode;
        let count = w
            .maximum_keycode
            .checked_sub(first)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| invalid("keyboard range"))?;
        let r = query(w, 101, 0, vec![first, count, 0, 0])?;
        let stride = r.0[1] as usize * 4;
        let mut map = BTreeMap::new();
        for n in 0..count {
            if let Some(key) = Key::from_symbol(r.u32(32 + n as usize * stride)?) {
                if wanted[key as usize] {
                    map.insert(first + n, key);
                }
            }
        }
        let root = w.root;
        for (&code, &key) in &self.grabbed {
            if map.get(&code) != Some(&key) {
                checked(w, 34, code, words(&[root, 0x8000]))?;
            }
        }
        self.grabbed.retain(|code, key| map.get(code) == Some(key));
        let down = query(w, 44, 0, vec![])?;
        for (&code, &key) in &map {
            if self.grabbed.contains_key(&code) {
                continue;
            }
            let mut data = words(&[root]);
            put16(&mut data, 0x8000);
            data.extend([code, 1, 1, 0, 0, 0]);
            if checked(w, 33, 0, data).is_ok() {
                self.grabbed.insert(code, key);
                if pressed(&down, code) {
                    self.held.insert(code);
                }
            }
        }
        if wanted[4]
            && [Key::Up, Key::Down]
                .iter()
                .any(|k| !self.grabbed.values().any(|g| g == k))
        {
            for (&code, &key) in &self.grabbed {
                if matches!(key, Key::Up | Key::Down) {
                    checked(w, 34, code, words(&[root, 0x8000]))?;
                }
            }
            self.grabbed
                .retain(|_, key| !matches!(key, Key::Up | Key::Down));
        }
        self.wanted = wanted;
        self.next_grab = Instant::now() + RETRY;
        Ok(())
    }
    pub fn poll(
        &mut self,
        times: &[u32],
        wanted: [bool; 9],
        manage: Option<bool>,
        refresh: bool,
    ) -> io::Result<Frame> {
        let mut frame = Frame::default();
        if self.managed != manage {
            self.restore();
            if let Some(enable) = manage {
                self.managed = manage;
                let mut saver = self.saver.clone();
                saver[..2].fill(0);
                if self.sync.is_some() {
                    checked(&mut self.wire, 107, 0, saver)?;
                }
                if let Some(d) = &self.dpms {
                    // Our idle alarms own the deadlines. Disable the independent
                    // server countdown to prevent racing an inhibitor.
                    if self.sync.is_some() {
                        self.config_failed = d.manage(&mut self.wire, enable).is_err();
                        self.failed = self.config_failed;
                    }
                }
            }
        }
        if refresh || self.times != times {
            if let Some(s) = &mut self.sync {
                s.configure(&mut self.wire, times)?
            }
            self.times = times.into();
            frame.reset = true;
        }
        let previous = self.wanted;
        let changing = previous != wanted;
        if changing || Instant::now() >= self.next_grab {
            self.keys(wanted)?;
        }
        if refresh || Instant::now() >= self.next_layout {
            self.layout = self.layout().ok();
            self.next_layout = Instant::now() + Duration::from_millis(750);
        }
        frame.external = self.layout;
        for k in self.grabbed.values() {
            frame.grabbed[*k as usize] = true;
        }
        let down = self.wire.request(44, 0, vec![])?;
        let events = self
            .wire
            .captured_events
            .replace(vec![])
            .unwrap_or_default();
        let mut sample = false;
        for (i, e) in events.iter().enumerate() {
            match e[0] {
                34 => self.next_grab = Instant::now(),
                2 => {
                    if let Some(&key) = self.grabbed.get(&e[1]) {
                        if self.held.insert(e[1]) && previous[key as usize] {
                            frame.keys.push(key)
                        }
                    }
                }
                3 => {
                    let repeat = events
                        .get(i + 1)
                        .is_some_and(|n| n[0] == 2 && n[1] == e[1] && n[4..8] == e[4..8]);
                    if !repeat && !pressed(&down, e[1]) {
                        self.held.remove(&e[1]);
                    }
                }
                event => {
                    if let Some(s) = &self.sync {
                        if event == s.event && e[28] != 2 {
                            if let Some(time) = s.armed.get(&u32_at(e, 4)?) {
                                sample = true;
                                frame.reset |= *time == 0;
                            }
                        }
                    }
                }
            }
        }
        self.held.retain(|c| pressed(&down, *c));
        if let Some(s) = &mut self.sync {
            if sample {
                s.sample(&mut self.wire, times)?
            }
            frame.idle = s.idle;
        }
        Ok(frame)
    }
    pub fn mode(&mut self, mode: Mode) -> io::Result<()> {
        let result = self.change(mode);
        self.failed = self.config_failed || result.is_err();
        result
    }
    fn change(&mut self, mode: Mode) -> io::Result<()> {
        if mode == self.power {
            return Ok(());
        }
        let w = &mut self.wire;
        if mode >= Mode::Standby && (self.config_failed || self.managed != Some(true)) {
            return Err(other("DPMS management unavailable"));
        }
        if mode >= Mode::Standby || self.power >= Mode::Standby {
            let dpms = self
                .dpms
                .as_ref()
                .ok_or_else(|| other("DPMS unavailable"))?;
            let level = match mode {
                Mode::Standby => 1,
                Mode::Suspend => 2,
                Mode::Off => 3,
                _ => 0,
            };
            dpms.force(w, level)?;
        }
        if mode == Mode::Blank || (mode == Mode::On && self.power != Mode::On) {
            checked(w, 115, u8::from(mode == Mode::Blank), vec![])?;
        }
        self.power = mode;
        Ok(())
    }
    fn restore(&mut self) {
        if self.managed.take().is_none() {
            return;
        }
        let _ = self.change(Mode::On);
        if self.sync.is_none() {
            return;
        }
        let w = &mut self.wire;
        let _ = checked(w, 107, 0, self.saver.clone());
        if let Some(d) = &self.dpms {
            d.restore(w);
        }
    }
}
fn pressed(map: &Reply, code: u8) -> bool {
    map.0[8 + code as usize / 8] & (1 << (code % 8)) != 0
}
impl Drop for XDisplay {
    fn drop(&mut self) {
        self.restore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Server {
        timeouts: Vec<u8>,
        enabled: bool,
        level: u16,
        reject: bool,
    }
    impl DpmsServer for Server {
        fn set(&mut self, op: u8, minor: u8, data: Vec<u8>) -> io::Result<()> {
            assert_eq!(op, 140);
            match minor {
                3 => self.timeouts = data,
                4 => self.enabled = true,
                5 => self.enabled = false,
                6 if self.reject => (),
                6 => self.level = u16::from_le_bytes([data[0], data[1]]),
                _ => unreachable!(),
            }
            Ok(())
        }
        fn info(&mut self, _: u8) -> io::Result<(u16, bool)> {
            Ok((self.level, self.enabled))
        }
    }
    #[test]
    fn disabled_server_and_rejected_mode() {
        let saved = Dpms {
            op: 140,
            enabled: false,
            level: 0,
            timeouts: vec![60, 0, 90, 0, 120, 0],
        };
        let mut server = Server::default();
        saved.manage(&mut server, true).unwrap();
        assert!(server.enabled);
        assert_eq!(server.timeouts, vec![0; 8]);
        for level in [1, 2, 3, 0] {
            saved.force(&mut server, level).unwrap();
        }
        server.reject = true;
        assert!(saved.force(&mut server, 3).is_err());
        saved.restore(&mut server);
        assert!(!server.enabled);
        assert_eq!(server.timeouts, saved.timeouts);
    }
}

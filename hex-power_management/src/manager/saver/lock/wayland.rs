//! ext-session-lock-v1. A layer surface is never a lock. The compositor
//! must confirm ownership, and each live output must receive a configured,
//! opaque buffer before we send the ready receipt.
use super::*;
use super::{
    keyboard::Keyboard,
    wire::{Wire, word},
};
use std::{
    os::unix::{fs::FileExt, net::UnixStream},
    path::PathBuf,
};
#[derive(Default)]
struct Output {
    binding: u32,
    surface: u32,
    role: u32,
    viewport: u32,
    fractional: u32,
    scale: u32,
    width: u32,
    height: u32,
    serial: Option<u32>,
    painted: bool,
    origin: [i32; 2],
}
impl Output {
    fn pixels(&self) -> io::Result<(u32, u32, u32)> {
        let scale = self.scale.clamp(60, 480);
        let w = (self.width as u64 * scale as u64).div_ceil(120);
        let h = (self.height as u64 * scale as u64).div_ceil(120);
        if w == 0 || h == 0 || w > 16384 || h > 16384 || w * h > 33554432 {
            return Err(other("lock surface bounds"));
        }
        Ok((w as u32, h as u32, scale))
    }
}
#[derive(Default)]
struct Seat {
    object: u32,
    kbd: u32,
    pointer: u32,
    touch: u32,
    contact: Option<(u32, u32)>,
    map: Option<Keyboard>,
    hover: u32,
    x: i32,
    y: i32,
}
pub(super) struct Lock {
    wire: Wire,
    compositor: u32,
    shm: u32,
    manager: u32,
    viewporter: u32,
    fractional: u32,
    seats: BTreeMap<u32, Seat>,
    outputs: BTreeMap<u32, Output>,
    lock: u32,
    locked: bool,
    active: u32,
    sync: u32,
}
impl Lock {
    pub(super) fn keyboard(&mut self) -> Option<&mut Keyboard> {
        let mut maps = self.seats.values_mut().filter_map(|s| s.map.as_mut());
        let first = maps.next()?;
        if maps.next().is_some() {
            None
        } else {
            Some(first)
        }
    }
    pub fn open() -> io::Result<Self> {
        let mut path = PathBuf::from(
            std::env::var_os("WAYLAND_DISPLAY").ok_or_else(|| other("missing compositor"))?,
        );
        if !path.is_absolute() {
            path = PathBuf::from(
                std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| other("no runtime directory"))?,
            )
            .join(path)
        }
        Self::connect(UnixStream::connect(path)?)
    }
    fn connect(socket: UnixStream) -> io::Result<Self> {
        let wire = Wire::open(socket)?;
        let mut s = Self {
            wire,
            compositor: 0,
            shm: 0,
            manager: 0,
            viewporter: 0,
            fractional: 0,
            seats: BTreeMap::new(),
            outputs: BTreeMap::new(),
            lock: 0,
            locked: false,
            active: 0,
            sync: 0,
        };
        s.wire.send(1, 1, &[2])?;
        s.barrier()?;
        if s.manager == 0 || s.compositor == 0 || s.shm == 0 || s.outputs.is_empty() {
            return Err(other("session lock unavailable"));
        }
        s.lock = s.wire.id()?;
        s.wire.send(s.manager, 1, &[s.lock])?;
        s.attach()?;
        Ok(s)
    }
    fn barrier(&mut self) -> io::Result<()> {
        self.sync = self.wire.id()?;
        self.wire.send(1, 0, &[self.sync])?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.sync != 0 {
            self.pump(&mut vec![])?;
            if Instant::now() > deadline {
                return Err(other("compositor sync timeout"));
            }
            std::thread::sleep(Duration::from_millis(3))
        }
        Ok(())
    }
    fn bind(&mut self, data: &[u8]) -> io::Result<()> {
        let name = word(data, 0)?;
        let n = word(data, 1)? as usize;
        if n == 0 || n > 256 {
            return Err(invalid("registry name"));
        }
        let iface = std::str::from_utf8(
            data.get(8..7 + n)
                .ok_or_else(|| invalid("short registry name"))?,
        )
        .map_err(other)?;
        let end = 2 + n.div_ceil(4);
        let version = word(data, end)?;
        let cap = match iface {
            "wl_compositor" if version >= 3 => 3,
            "wl_shm"
            | "ext_session_lock_manager_v1"
            | "wp_viewporter"
            | "wp_fractional_scale_manager_v1" => 1,
            "wl_output" => 3,
            "wl_seat" => 5,
            _ => return Ok(()),
        };
        if self.outputs.len() + self.seats.len() >= 64 {
            return Err(other("lock device limit"));
        }
        let id = self.wire.id()?;
        let mut args = (0..end)
            .map(|i| word(data, i))
            .collect::<io::Result<Vec<_>>>()?;
        args.extend([cap.min(version), id]);
        self.wire.send(2, 0, &args)?;
        match iface {
            "wl_compositor" => self.compositor = id,
            "wl_shm" => self.shm = id,
            "ext_session_lock_manager_v1" => self.manager = id,
            "wp_viewporter" => self.viewporter = id,
            "wp_fractional_scale_manager_v1" => self.fractional = id,
            "wl_output" => {
                self.outputs.insert(
                    name,
                    Output {
                        binding: id,
                        scale: 120,
                        ..Default::default()
                    },
                );
            }
            "wl_seat" => {
                self.seats.insert(
                    name,
                    Seat {
                        object: id,
                        ..Default::default()
                    },
                );
            }
            _ => (),
        }
        Ok(())
    }
    fn attach(&mut self) -> io::Result<()> {
        for (&name, o) in &mut self.outputs {
            if o.surface != 0 {
                continue;
            }
            o.surface = self.wire.id()?;
            self.wire.send(self.compositor, 0, &[o.surface])?;
            o.role = self.wire.id()?;
            self.wire
                .send(self.lock, 1, &[o.role, o.surface, o.binding])?;
            if self.viewporter != 0 && self.fractional != 0 {
                o.viewport = self.wire.id()?;
                self.wire
                    .send(self.viewporter, 1, &[o.viewport, o.surface])?;
                o.fractional = self.wire.id()?;
                self.wire
                    .send(self.fractional, 1, &[o.fractional, o.surface])?;
            }
            if self.active == 0 {
                self.active = name;
            }
        }
        Ok(())
    }
    fn remove(&mut self, name: u32) -> io::Result<()> {
        self.seats.remove(&name);
        if let Some(o) = self.outputs.remove(&name) {
            for id in [o.role, o.fractional, o.viewport, o.surface] {
                if id != 0 {
                    self.wire.send(id, 0, &[])?;
                }
            }
            if self.active == name {
                self.active = self.outputs.keys().next().copied().unwrap_or(0)
            }
        }
        Ok(())
    }
    fn pump(&mut self, events: &mut Vec<Event>) -> io::Result<bool> {
        let mut dirty = false;
        for _ in 0..256 {
            let Some((id, op, data)) = self.wire.read()? else {
                break;
            };
            let get = |i| word(&data, i);
            if id == 1 {
                if op == 0 {
                    return Err(other("Wayland session lock protocol error"));
                }
            } else if id == self.sync {
                self.sync = 0
            } else if id == 2 {
                match op {
                    0 => self.bind(&data)?,
                    1 => self.remove(get(0)?)?,
                    _ => (),
                }
                dirty = true;
            } else if id == self.lock {
                match op {
                    0 => self.locked = true,
                    1 => return Err(other("compositor refused or closed the lock")),
                    _ => return Err(invalid("lock event")),
                }
            } else if let Some(o) = self
                .outputs
                .values_mut()
                .find(|o| o.role == id || o.binding == id || o.fractional == id)
            {
                if id == o.role && op == 0 {
                    o.serial = Some(get(0)?);
                    o.width = get(1)?;
                    o.height = get(2)?;
                    o.painted = false;
                    dirty = true
                } else if id == o.fractional && op == 0 {
                    o.scale = get(0)?.clamp(60, 480);
                    dirty = true
                } else if id == o.binding && op == 3 && o.fractional == 0 {
                    o.scale = get(0)?.clamp(1, 4) * 120;
                    dirty = true
                }
            } else if let Some(s) = self
                .seats
                .values_mut()
                .find(|s| s.object == id || s.kbd == id || s.pointer == id || s.touch == id)
            {
                if id == s.object && op == 0 {
                    let caps = get(0)?;
                    if caps & 2 != 0 && s.kbd == 0 {
                        s.kbd = self.wire.id()?;
                        self.wire.send(id, 1, &[s.kbd])?
                    }
                    if caps & 1 != 0 && s.pointer == 0 {
                        s.pointer = self.wire.id()?;
                        self.wire.send(id, 0, &[s.pointer])?
                    }
                    if caps & 4 != 0 && s.touch == 0 {
                        s.touch = self.wire.id()?;
                        self.wire.send(id, 2, &[s.touch])?;
                    }
                    if caps & 4 == 0 {
                        if s.contact.take().is_some() {
                            events.push(Event::Release);
                        }
                        s.touch = 0;
                    }
                    if caps & 2 == 0 {
                        s.kbd = 0;
                        s.map = None;
                        events.push(Event::Modifiers(false, String::new(), Default::default()));
                        events.push(Event::Reset)
                    }
                    if caps & 1 == 0 {
                        s.pointer = 0;
                    }
                } else if id == s.kbd {
                    match op {
                        0 => {
                            let file = self
                                .wire
                                .files
                                .pop_front()
                                .ok_or_else(|| invalid("missing keymap file"))?;
                            let n = get(1)? as usize;
                            s.map = None;
                            if get(0)? == 1 && n <= 4 * 1024 * 1024 {
                                let mut buf = vec![0; n];
                                // Other programs share the position of this file.
                                file.read_exact_at(&mut buf, 0)?;
                                s.map = Keyboard::from_wayland(&buf).ok();
                            }
                            events.push(Event::Reset);
                            events.push(s.map.as_mut().map_or_else(
                                || Event::Modifiers(false, String::new(), Default::default()),
                                |k| k.modifiers(0, 0, 0, 0),
                            ))
                        }
                        3 if get(3)? == 1 => {
                            if let Some(k) = &s.map {
                                events.push(k.key(get(2)?.saturating_add(8)))
                            }
                        }
                        4 => {
                            if let Some(k) = &mut s.map {
                                events.push(k.modifiers(get(1)?, get(2)?, get(3)?, get(4)?))
                            }
                        }
                        _ => (),
                    }
                } else if id == s.touch && op == 0 && s.contact.is_none() {
                    let surface = get(2)?;
                    if let Some((&name, o)) =
                        self.outputs.iter().find(|(_, o)| o.surface == surface)
                    {
                        events.push(Event::Wake);
                        if self.active != name {
                            self.active = name;
                            dirty = true;
                        } else if o.painted && o.origin == [0, 0] {
                            s.contact = Some((get(3)?, name));
                            let coord =
                                |v: u32| (v as i32 as i64 * o.scale as i64 / (120 * 256)) as u32;
                            events.push(Event::Click(coord(get(4)?), coord(get(5)?)));
                        }
                    }
                } else if id == s.touch {
                    if let Some((contact, output)) = s.contact {
                        if op == 4 || (op == 1 && get(2)? == contact) {
                            s.contact = None;
                            events.push(Event::Release);
                        } else if op == 2 && get(1)? == contact && output == self.active {
                            if let Some(o) = self.outputs.get(&output) {
                                let coord = |v: u32| {
                                    (v as i32 as i64 * o.scale as i64 / (120 * 256)) as i32
                                };
                                events.push(Event::Motion(coord(get(2)?), coord(get(3)?)));
                            }
                        }
                    }
                } else if id == s.pointer {
                    match op {
                        0 => {
                            s.hover = get(1)?;
                            s.x = get(2)? as i32 / 256;
                            s.y = get(3)? as i32 / 256
                        }
                        1 => {
                            s.hover = 0;
                            events.push(Event::Release);
                        }
                        2 => {
                            s.x = get(1)? as i32 / 256;
                            s.y = get(2)? as i32 / 256;
                            events.push(Event::Wake);
                            if let Some(o) = self
                                .outputs
                                .get(&self.active)
                                .filter(|o| o.surface == s.hover)
                            {
                                events.push(Event::Motion(
                                    s.x * o.scale as i32 / 120,
                                    s.y * o.scale as i32 / 120,
                                ));
                            }
                        }
                        3 if get(3)? == 0 && get(2)? == 272 => events.push(Event::Release),
                        3 if get(3)? == 1 && get(2)? == 272 => {
                            if let Some((&name, o)) =
                                self.outputs.iter().find(|(_, o)| o.surface == s.hover)
                            {
                                events.push(Event::Wake);
                                if self.active != name {
                                    self.active = name;
                                    dirty = true
                                } else {
                                    let x =
                                        (s.x as i64 * o.scale as i64 / 120) - o.origin[0] as i64;
                                    let y =
                                        (s.y as i64 * o.scale as i64 / 120) - o.origin[1] as i64;
                                    if x >= 0 && y >= 0 {
                                        events.push(Event::Click(x as u32, y as u32))
                                    }
                                }
                            }
                        }
                        _ => (),
                    }
                }
            }
        }
        Ok(dirty)
    }
    pub fn poll(&mut self, events: &mut Vec<Event>) -> io::Result<bool> {
        let dirty = self.pump(events)?;
        self.attach()?;
        Ok(dirty)
    }
    pub fn ready(&self) -> bool {
        self.locked
            && self.sync == 0
            && !self.outputs.is_empty()
            && self
                .outputs
                .values()
                .all(|o| o.painted && o.serial.is_none())
    }
    pub fn draw(&mut self, p: &mut Prompt) -> io::Result<()> {
        let mut configured = false;
        for (&name, o) in &mut self.outputs {
            if o.width == 0 || o.height == 0 {
                continue;
            }
            if name != self.active && o.painted && o.origin == [-1, -1] {
                continue;
            }
            let (w, h, scale) = o.pixels()?;
            let pixels = if name == self.active {
                o.origin = [0, 0];
                p.render(w, h, scale)?.data
            } else {
                o.origin = [-1, -1];
                vec![0xff100e22; (w * h) as usize]
            };
            let file = wire::frame(&pixels)?;
            let pool = self.wire.id()?;
            self.wire
                .packet(self.shm, 0, &[pool, w * h * 4], Some(&file))?;
            let buffer = self.wire.id()?;
            self.wire.send(pool, 0, &[buffer, 0, w, h, w * 4, 1])?;
            self.wire.send(pool, 1, &[])?;
            if let Some(serial) = o.serial.take() {
                configured = true;
                self.wire.send(o.role, 1, &[serial])?;
            }
            if o.viewport != 0 {
                self.wire.send(o.viewport, 2, &[o.width, o.height])?
            } else {
                self.wire.send(o.surface, 8, &[scale / 120])?
            }
            self.wire.send(o.surface, 1, &[buffer, 0, 0])?;
            self.wire.send(o.surface, 2, &[0, 0, o.width, o.height])?;
            self.wire.send(o.surface, 6, &[])?;
            self.wire.send(buffer, 0, &[])?;
            o.painted = true;
        }
        // The compositor must process every new configuration and commit
        // before the saver can observe a confirmed lock.
        if configured {
            self.sync = self.wire.id()?;
            self.wire.send(1, 0, &[self.sync])?;
        }
        Ok(())
    }
    pub fn unlock(&mut self) -> io::Result<()> {
        if !self.locked {
            return Err(other("unconfirmed lock"));
        }
        self.wire.send(self.lock, 2, &[])?;
        self.lock = 0;
        self.barrier()
    }
}
#[cfg(test)]
#[test]
#[ignore = "disposable headless compositor only"]
fn private_wayland_lock() -> io::Result<()> {
    assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
    assert_eq!(std::env::var("WLR_BACKENDS").as_deref(), Ok("headless"));
    let mut l = Lock::open()?;
    // The headless compositor has no physical keyboard. Exercise the
    // actual lock buffers and scaling with the fixture's second XKB group.
    let mut c = Controller::new("Private fixture".into());
    c.prompt.keyboard_allowed = true;
    c.event(keyboard::fixture()?.select(1).unwrap());
    c.event(Event::Keyboard);
    c.event(Event::Move(1, 0));
    let mut p = c.prompt;
    let wait = |l: &mut Lock, p: &mut Prompt, count: usize, want: u32| -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if l.poll(&mut vec![])? {
                l.draw(p)?;
            }
            if l.ready() && l.outputs.len() == count && l.outputs.values().any(|o| o.scale == want)
            {
                break;
            }
            if Instant::now() > deadline {
                return Err(other(format!(
                    "timeout locked={} outputs={:?}",
                    l.locked,
                    l.outputs
                        .values()
                        .map(|o| (o.width, o.height, o.scale, o.painted))
                        .collect::<Vec<_>>()
                )));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            l.outputs.values().filter(|o| o.origin != [-1, -1]).count(),
            1
        );
        Ok(())
    };
    assert!(!l.ready());
    wait(&mut l, &mut p, 2, 120)?;
    l.active = *l.outputs.keys().next_back().unwrap();
    l.draw(&mut p)?;
    let sway = std::env::var("HEXTK_SWAYMSG").map_err(other)?;
    for (command, n, scale) in [
        ("scale 1.25 transform 90", 2, 150),
        ("scale 2", 2, 240),
        ("disable", 1, 120),
    ] {
        assert!(
            Command::new(&sway)
                .arg(format!("output HEADLESS-2 {command}"))
                .status()?
                .success()
        );
        wait(&mut l, &mut p, n, scale)?;
    }
    l.unlock()
}

#[cfg(test)]
#[test]
fn refusal_pending_and_disconnect() -> io::Result<()> {
    // Feed compositor events without a display server.
    let (socket, peer) = UnixStream::pair()?;
    let mut server = Wire::open(peer)?;
    server.send(3, 0, &[1])?;
    assert!(Lock::connect(socket).is_err()); // no lock manager
    let (socket, peer) = UnixStream::pair()?;
    let disconnect = peer.try_clone()?;
    let mut server = Wire::open(peer)?;
    let mut l = Lock {
        wire: Wire::open(socket)?,
        compositor: 4,
        shm: 5,
        manager: 6,
        viewporter: 0,
        fractional: 0,
        seats: BTreeMap::new(),
        outputs: BTreeMap::from([(
            1,
            Output {
                role: 9,
                surface: 8,
                binding: 7,
                scale: 120,
                ..Default::default()
            },
        )]),
        lock: 10,
        locked: false,
        active: 1,
        sync: 0,
    };
    assert!(l.unlock().is_err());
    server.send(10, 0, &[])?;
    l.poll(&mut vec![])?;
    assert!(!l.ready());
    server.send(9, 0, &[1, 100, 80])?;
    l.poll(&mut vec![])?;
    assert!(!l.ready());
    l.draw(&mut Prompt::default())?;
    assert!(!l.ready());
    server.send(l.sync, 0, &[1])?;
    l.poll(&mut vec![])?;
    assert!(l.ready());
    server.send(10, 1, &[])?;
    assert!(l.poll(&mut vec![]).is_err());
    // Explicit EOF even when another concurrent test is between fork and exec.
    disconnect.shutdown(std::net::Shutdown::Both)?;
    drop(server);
    assert!(l.poll(&mut vec![]).is_err());
    Ok(())
}

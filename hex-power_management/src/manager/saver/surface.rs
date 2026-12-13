//! Visual surfaces only. These never grab the keyboard or represent a lock.
use super::super::{
    wayland::Wayland,
    xdisplay::{XDisplay, checked, extension, query, words},
};
use super::*;
use crate::native_wire::{NativeWire, put16, put32};
use hextk::wayland::{Client, Event};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub struct Target {
    pub id: u32,
    pub window: Option<u32>,
    pub width: u32,
    pub height: u32,
}
pub struct Sample {
    pub expired: bool,
    pub activity: bool,
    pub fullscreen: bool,
    pub supported: bool,
}
pub enum Surface {
    X(Box<X>),
    W(Box<W>),
}
impl Surface {
    pub fn open() -> io::Result<Self> {
        if let Ok(name) = std::env::var("WAYLAND_DISPLAY") {
            let client = Client::connect_environment(Duration::from_millis(1200))?;
            return Ok(Self::W(Box::new(W {
                client,
                idle: Wayland::for_saver(&name)?,
                windows: BTreeMap::new(),
                paint: BTreeSet::new(),
            })));
        }
        if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") {
            return Err(other("missing Wayland socket"));
        }
        let display = std::env::var("DISPLAY").map_err(other)?;
        Ok(Self::X(Box::new(X::open(&display)?)))
    }
    pub fn sample(&mut self, delay: u32) -> io::Result<Sample> {
        match self {
            Self::X(x) => x.sample(delay),
            Self::W(w) => w.sample(delay),
        }
    }
    // Do not publish ActiveChanged until a real surface has been mapped
    // or the first configured Wayland buffer has been submitted.
    pub fn activate(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            if !self.show(true)?.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(other("no configured screensaver output"));
            }
            std::thread::sleep(Duration::from_millis(8));
            if let Self::W(w) = self {
                w.events()?;
            }
        }
    }
    pub fn show(&mut self, active: bool) -> io::Result<Vec<Target>> {
        match self {
            Self::X(x) => x.show(active),
            Self::W(w) => w.show(active),
        }
    }
    pub fn blank(&mut self, target: Target) -> io::Result<()> {
        match self {
            Self::X(x) => {
                if let Some(id) = target.window {
                    checked(&mut x.w, 61, 0, words(&[id, 0, 0]))?
                }
                Ok(())
            }
            Self::W(w) => {
                w.paint.insert(target.id);
                Ok(())
            }
        }
    }
}

pub struct W {
    client: Client,
    idle: Wayland,
    windows: BTreeMap<u32, u32>,
    paint: BTreeSet<u32>,
}
impl W {
    fn sample(&mut self, delay: u32) -> io::Result<Sample> {
        // The short alarm also observes the first input after a manual start.
        let frame = self.idle.poll(&[100, delay], false)?;
        let activity = self.events()?;
        // zwlr_foreign_toplevel_handle_v1 states 2 and 3 are activated
        // and fullscreen. Ignore background fullscreen applications.
        let fullscreen = self
            .client
            .toplevels()
            .iter()
            .any(|w| w.states.contains(&2) && w.states.contains(&3));
        Ok(Sample {
            activity: frame.reset || activity,
            expired: frame.idle >= delay,
            fullscreen,
            supported: self.idle.idle_supported(),
        })
    }
    fn events(&mut self) -> io::Result<bool> {
        use hextk::wayland::input::InputEvent;
        let mut activity = false;
        for e in self.client.poll()? {
            match e {
                Event::Configure(t) => {
                    self.paint.insert(t.output);
                }
                Event::Closed(id) => self.windows.retain(|_, v| *v != id),
                Event::Input(
                    InputEvent::Button { pressed: true, .. }
                    | InputEvent::Motion { .. }
                    | InputEvent::Key { pressed: true, .. },
                ) => activity = true,
                _ => (),
            }
        }
        Ok(activity)
    }
    fn show(&mut self, active: bool) -> io::Result<Vec<Target>> {
        if !active {
            // A compositor can still have configure events in flight while a
            // visual is stopping. Retire this generation as a whole, keeping
            // the separate idle connection and its seat alarms intact.
            if !self.windows.is_empty() {
                self.client.shutdown();
                self.windows.clear();
                self.paint.clear();
                self.client = Client::connect_environment(Duration::from_millis(500))?;
            }
            return Ok(vec![]);
        }
        let outputs = self.client.outputs();
        let mut targets = vec![];
        for (&output, &surface) in &self.windows {
            if !outputs.iter().any(|o| o.global == output) {
                let _ = self.client.retire_surface(surface);
                self.paint.remove(&output);
            }
        }
        self.windows
            .retain(|o, _| outputs.iter().any(|x| x.global == *o));
        for output in outputs.iter().filter(|o| o.complete) {
            let id = output.global;
            let surface = match self.windows.get(&id) {
                Some(&s) => s,
                None => {
                    let s = self.client.create_overlay(id, "hexface-screensaver")?;
                    self.windows.insert(id, s);
                    self.paint.insert(id);
                    s
                }
            };
            let Some(t) = self.client.configured(surface) else {
                continue;
            };
            let [width, height] = t.geometry.pixels;
            if self.paint.contains(&id) {
                let count = width as u64 * height as u64;
                if count > 33554432 {
                    return Err(other("oversized saver surface"));
                }
                self.client.set_overlay_input(
                    &t,
                    &[[0, 0, t.geometry.logical[0], t.geometry.logical[1]]],
                )?;
                match self.client.present(&t, &vec![0xff000000; count as usize]) {
                    Ok(()) => {
                        self.paint.remove(&id);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(e) => return Err(e),
                }
            }
            targets.push(Target {
                id,
                window: None,
                width,
                height,
            })
        }
        Ok(targets)
    }
}

type Rect = [u16; 4];
pub struct X {
    w: NativeWire,
    idle: XDisplay,
    previous: Option<u32>,
    atoms: [u32; 3],
    randr: Option<u8>,
    serial: u32,
    windows: BTreeMap<u32, (Rect, u32)>,
    next: Instant,
}
fn atom(w: &mut NativeWire, name: &str) -> io::Result<u32> {
    let mut data = words(&[name.len() as u32]);
    data.extend(name.as_bytes());
    query(w, 16, 0, data)?.u32(8)
}
fn property(w: &mut NativeWire, window: u32, key: u32, kind: u32) -> io::Result<Vec<u32>> {
    let r = query(w, 20, 0, words(&[window, key, kind, 0, 256]))?;
    if r.u32(8)? != kind || r.0[1] != 32 {
        return Ok(vec![]);
    }
    (0..r.u32(16)?.min(256))
        .map(|i| r.u32(32 + i as usize * 4))
        .collect()
}
impl X {
    pub(super) fn open(display: &str) -> io::Result<Self> {
        let mut w = NativeWire::connect(display)?;
        let idle = XDisplay::open(display)?;
        let atoms = [
            atom(&mut w, "_NET_ACTIVE_WINDOW")?,
            atom(&mut w, "_NET_WM_STATE")?,
            atom(&mut w, "_NET_WM_STATE_FULLSCREEN")?,
        ];
        let randr = extension(&mut w, "RANDR").ok().and_then(|(op, _)| {
            let r = query(&mut w, op, 0, words(&[1, 3])).ok()?;
            (r.u32(12).ok()? >= 3).then_some(op)
        });
        Ok(Self {
            w,
            idle,
            atoms,
            randr,
            previous: None,
            serial: 0,
            windows: BTreeMap::new(),
            next: Instant::now(),
        })
    }
    fn sample(&mut self, delay: u32) -> io::Result<Sample> {
        let now = self.idle.saver_idle()?;
        let activity = matches!((self.previous,now),(Some(a),Some(b)) if b<a);
        self.previous = now;
        let root = self.w.root;
        let focus = property(&mut self.w, root, self.atoms[0], 33)?
            .first()
            .copied()
            .unwrap_or(0);
        let fullscreen = focus != 0
            && property(&mut self.w, focus, self.atoms[1], 4)
                .is_ok_and(|v| v.contains(&self.atoms[2]));
        Ok(Sample {
            expired: now.is_some_and(|v| v >= delay),
            activity,
            fullscreen,
            supported: now.is_some(),
        })
    }
    pub(super) fn layout(&mut self) -> io::Result<BTreeMap<u32, Rect>> {
        let root = self.w.root;
        let mut result = BTreeMap::new();
        if let Some(op) = self.randr {
            let r = query(&mut self.w, op, 25, words(&[root]))?;
            for i in 0..r.u16(16)?.min(64) as usize {
                let id = r.u32(32 + 4 * i)?;
                let info = query(&mut self.w, op, 20, words(&[id, r.u32(12)?]))?;
                if info.0[1] != 0 {
                    return Err(other("stale CRTC"));
                }
                let rect = [info.u16(12)?, info.u16(14)?, info.u16(16)?, info.u16(18)?];
                if rect[2] > 0 && rect[3] > 0 {
                    result.insert(id, rect);
                }
            }
        }
        if result.is_empty() {
            let r = query(&mut self.w, 14, 0, words(&[root]))?;
            result.insert(root, [0, 0, r.u16(16)?, r.u16(18)?]);
        }
        Ok(result)
    }
    fn show(&mut self, active: bool) -> io::Result<Vec<Target>> {
        if !active || self.windows.is_empty() || self.next <= Instant::now() {
            let layout = if active {
                self.layout()?
            } else {
                BTreeMap::new()
            };
            for (&key, &(rect, id)) in &self.windows {
                if layout.get(&key) != Some(&rect) {
                    checked(&mut self.w, 4, 0, words(&[id]))?;
                }
            }
            self.windows
                .retain(|key, (r, _)| layout.get(key) == Some(r));
            for (key, rect) in layout {
                if self.windows.contains_key(&key) {
                    continue;
                }
                self.serial += 1;
                if self.serial & !self.w.resource_mask != 0 {
                    return Err(other("saver XID space exhausted"));
                }
                let id = self.w.resource_base | self.serial;
                let mut body = words(&[id, self.w.root]);
                for n in rect.into_iter().chain([0, 1]) {
                    put16(&mut body, n)
                }
                put32(&mut body, self.w.visual);
                body.extend(words(&[2 | 512, 0, 1]));
                let depth = self.w.depth;
                checked(&mut self.w, 1, depth, body)?;
                checked(&mut self.w, 8, 0, words(&[id]))?;
                self.windows.insert(key, (rect, id));
            }
            self.next = Instant::now() + Duration::from_millis(600);
        }
        Ok(self
            .windows
            .iter()
            .map(|(&id, &(rect, window))| Target {
                id,
                window: Some(window),
                width: rect[2] as u32,
                height: rect[3] as u32,
            })
            .collect())
    }
}

// The bundled visual draws into a disposable X drawable or its own native
// Wayland layer. The daemon retains a black surface underneath it.
const SIDE: u32 = 10;
pub fn square_color(index: u32, frame: u32) -> u32 {
    let phase = (frame % 100 + index.wrapping_mul(37) % 100) % 100;
    let light = phase.min(100 - phase);
    let r = 45 + light * 4;
    let g = 18 + light;
    let b = 96 + light * 2;
    0xff000000 | r << 16 | g << 8 | b
}
pub(super) fn squares(id: u32) -> io::Result<()> {
    use std::io::Read;
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel();
    // Parent death closes the private pipe, even if it cannot run Drop.
    std::thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = tx.send(());
    });
    let mut frame = 0;
    let mut advance = || {
        let n = frame;
        frame = (frame + 1) % 100;
        n
    };
    if let Ok(value) = std::env::var("XSCREENSAVER_WINDOW") {
        let window = u32::from_str_radix(value.trim_start_matches("0x"), 16).map_err(other)?;
        let mut w = NativeWire::connect(&std::env::var("DISPLAY").map_err(other)?)?;
        let geo = query(&mut w, 14, 0, words(&[window]))?;
        let (width, height) = (geo.u16(16)? as u32, geo.u16(18)? as u32);
        let gc = w.resource_base | 1;
        checked(&mut w, 55, 0, words(&[gc, window, 0]))?;
        while matches!(
            rx.recv_timeout(Duration::from_millis(80)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            let n = advance();
            for i in 0..SIDE * SIDE {
                let (x, y) = (i % SIDE * width / SIDE, i / SIDE * height / SIDE);
                w.send(56, 0, words(&[gc, 4, square_color(i, n) & 0xffffff]))?;
                w.send(
                    70,
                    0,
                    words(&[
                        window,
                        gc,
                        x | (y << 16),
                        width.div_ceil(SIDE) | (height.div_ceil(SIDE) << 16),
                    ]),
                )?;
            }
            query(&mut w, 43, 0, vec![])?;
        }
    } else {
        let mut client = Client::connect_environment(RETRY)?;
        let surface = client.create_overlay(id, "hexface-popsquares")?;
        while matches!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            if client.poll()?.iter().any(|e| {
                matches!(e,Event::Closed(s) if *s==surface)
                    || matches!(e,Event::Removed(o) if *o==id)
            }) {
                break;
            }
            let Some(t) = client.configured(surface) else {
                continue;
            };
            let [w, h] = t.geometry.pixels;
            if w as u64 * h as u64 > 33554432 {
                return Err(other("theme buffer limit"));
            }
            let mut pixels = vec![0; w as usize * h as usize];
            let n = advance();
            for i in 0..SIDE * SIDE {
                let (x, y) = (i % SIDE, i / SIDE);
                for row in y * h / SIDE..(y + 1) * h / SIDE {
                    pixels[(row * w + x * w / SIDE) as usize
                        ..(row * w + (x + 1) * w / SIDE) as usize]
                        .fill(square_color(i, n));
                }
            }
            if let Err(e) = client.present(&t, &pixels) {
                if e.kind() != io::ErrorKind::WouldBlock {
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

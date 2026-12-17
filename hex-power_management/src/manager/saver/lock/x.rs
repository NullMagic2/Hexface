//! One opaque, override-redirect window covers the entire X root. The prompt
//! follows active CRTCs. Both grabs and the mapped geometry must be verified.
use super::super::super::xdisplay::{checked, query, words};
use super::*;
use crate::native_wire::{NativeWire, put16, u16_at};
use keyboard::Keyboard;

pub(super) struct XLock {
    w: NativeWire,
    layout: super::super::surface::X,
    pub(super) keyboard: Keyboard,
    previous: Vec<u32>,
    window: u32,
    gc: u32,
    size: [u16; 2],
    monitors: BTreeMap<u32, [u16; 4]>,
    active: u32,
    origin: [i32; 2],
    next: Instant,
    initial: bool,
    scale: u32,
}
fn size(w: &mut NativeWire, window: u32) -> io::Result<[u16; 2]> {
    let reply = query(w, 14, 0, words(&[window]))?;
    Ok([reply.u16(16)?, reply.u16(18)?])
}
impl XLock {
    pub fn open() -> io::Result<Self> {
        let display = std::env::var("DISPLAY").map_err(other)?;
        let mut w = NativeWire::connect(&display)?;
        if w.depth != 24 && w.depth != 32 {
            return Err(other("X lock requires 32-bit storage"));
        }
        let layout = super::super::surface::X::open(&display)?;
        let keyboard = Keyboard::from_x()?;
        let root = w.root;
        let window = w.resource_base | 1;
        let gc = w.resource_base | 2;
        let [width, height] = size(&mut w, root)?;
        let mut body = words(&[
            window,
            root,
            0,
            width as u32 | (height as u32) << 16,
            1 << 16,
            w.visual,
            2 | 512 | 2048,
            0x100e22,
            1,
            1 | 2 | 4 | 64 | 32768 | 65536 | 131072 | 2097152,
        ]);
        let depth = w.depth;
        checked(&mut w, 1, depth, std::mem::take(&mut body))?;
        checked(&mut w, 55, 0, words(&[gc, window, 0]))?;
        checked(&mut w, 8, 0, words(&[window]))?;
        w.captured_events = Some(vec![]);
        let mut lock = Self {
            w,
            layout,
            keyboard,
            previous: vec![],
            window,
            gc,
            size: [width, height],
            monitors: BTreeMap::new(),
            active: 0,
            origin: [0; 2],
            next: Instant::now(),
            initial: true,
            scale: 120,
        };
        lock.cover()?;
        lock.grab()?;
        Ok(lock)
    }
    fn grab(&mut self) -> io::Result<()> {
        let mut data = words(&[self.window]);
        put16(&mut data, 4 | 8 | 64);
        data.extend([1, 1]);
        data.extend(words(&[0, 0, 0]));
        if query(&mut self.w, 26, 0, data)?.0[1] != 0 {
            return Err(other("pointer grab denied"));
        }
        if query(&mut self.w, 31, 0, words(&[self.window, 0, 257]))?.0[1] != 0 {
            return Err(other("keyboard grab denied"));
        }
        checked(&mut self.w, 42, 1, words(&[self.window, 0]))?;
        if query(&mut self.w, 43, 0, vec![])?.u32(8)? != self.window {
            return Err(other("lock focus missing"));
        }
        Ok(())
    }
    fn dpi_scale(w: &mut NativeWire) -> io::Result<u32> {
        // XA_RESOURCE_MANAGER, any type, up to 64 KiB.
        let reply = query(w, 20, 0, words(&[w.root, 23, 0, 0, 16384]))?;
        let dpi = std::str::from_utf8(&reply.0[32..])
            .ok()
            .and_then(|s| {
                s.lines().find_map(|line| {
                    let (key, val) = line.split_once(':')?;
                    if key.trim() != "Xft.dpi" {
                        return None;
                    }
                    val.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.)
                })
            })
            .unwrap_or(96.);
        Ok((dpi * 1.25).round().clamp(60., 480.) as u32)
    }
    fn cover(&mut self) -> io::Result<bool> {
        let w = &mut self.w;
        let root = w.root;
        let dims = size(w, root)?;
        let scale = Self::dpi_scale(w)?;
        let mut changed = dims != self.size || scale != self.scale;
        self.scale = scale;
        let current = query(w, 14, 0, words(&[self.window]))?;
        changed |= current.u32(12)? != 0 || [current.u16(16)?, current.u16(18)?] != dims;
        let tree = query(w, 15, 0, words(&[root]))?;
        let count = tree.u16(16)? as usize;
        let on_top = count != 0 && tree.u32(32 + 4 * (count - 1))? == self.window;
        if changed || !on_top {
            checked(
                w,
                12,
                0,
                words(&[
                    self.window,
                    15 | 64,
                    0,
                    0,
                    dims[0] as u32,
                    dims[1] as u32,
                    0,
                ]),
            )?;
        }
        if query(w, 3, 0, words(&[self.window]))?.0[26] != 2 {
            checked(w, 8, 0, words(&[self.window]))?;
            self.grab()?;
            changed = true;
        }
        let w = &mut self.w;
        let geometry = query(w, 14, 0, words(&[self.window]))?;
        if geometry.u32(12)? != 0
            || [geometry.u16(16)?, geometry.u16(18)?] != dims
            || query(w, 3, 0, words(&[self.window]))?.0[26] != 2
        {
            return Err(other("incomplete X coverage"));
        }
        self.size = dims;
        let monitors = match self.layout.layout() {
            Ok(layout) => layout,
            // RandR timestamps can go stale during hotplug. Keep the entire
            // root covered until the next monitor snapshot succeeds.
            Err(_) => BTreeMap::from([(root, [0, 0, dims[0], dims[1]])]),
        };
        if !monitors.contains_key(&self.active) {
            self.active = *monitors.keys().next().ok_or_else(|| other("no monitor"))?;
        }
        changed |= self.monitors != monitors;
        if changed {
            self.previous.clear();
        }
        self.monitors = monitors;
        self.next = Instant::now() + Duration::from_millis(250);
        Ok(changed)
    }
    pub fn recover(&mut self) -> io::Result<()> {
        self.cover()?;
        self.grab()?;
        self.w.captured_events = Some(vec![]);
        Ok(())
    }
    pub fn poll(&mut self, events: &mut Vec<Event>) -> io::Result<bool> {
        let mut dirty = false;
        let focus = query(&mut self.w, 43, 0, vec![])?.u32(8)?;
        if focus != self.window {
            self.grab()?;
            dirty = true
        }
        if Instant::now() >= self.next {
            dirty |= self.cover()?;
        }
        if self.initial {
            self.initial = false;
            events.push(self.keyboard.modifiers(0, 0, 0, 0));
        }
        for e in self.w.captured_events.replace(vec![]).unwrap_or_default() {
            match e[0] {
                2 | 3 => {
                    let mask = u16_at(&e, 28)? as u32;
                    events.push(self.keyboard.modifiers(
                        mask & !2 & 255,
                        0,
                        mask & 2,
                        (mask >> 13) & 3,
                    ));
                    if e[0] == 2 {
                        events.push(self.keyboard.key(e[1] as u32));
                    }
                }
                5 if e[1] == 1 => events.push(Event::Release),
                4 | 6 => {
                    let x = u16_at(&e, 20)? as i16 as i32;
                    let y = u16_at(&e, 22)? as i16 as i32;
                    events.push(Event::Wake);
                    if e[0] == 6 {
                        events.push(Event::Motion(x - self.origin[0], y - self.origin[1]));
                    }
                    if e[0] == 4 && e[1] == 1 {
                        if let Some((&id, _)) = self.monitors.iter().find(|(_, r)| {
                            let (a, b) = (r[0] as i16 as i32, r[1] as i16 as i32);
                            x >= a && y >= b && x < a + r[2] as i32 && y < b + r[3] as i32
                        }) {
                            if id != self.active {
                                self.previous.clear();
                                self.active = id;
                                dirty = true;
                            } else if x >= self.origin[0] && y >= self.origin[1] {
                                events.push(Event::Click(
                                    (x - self.origin[0]) as u32,
                                    (y - self.origin[1]) as u32,
                                ))
                            }
                        }
                    }
                }
                12 => {
                    self.previous.clear();
                    dirty = true
                }
                15 | 18 | 22 => self.next = Instant::now(),
                34 => {
                    self.keyboard = Keyboard::from_x()?;
                    self.initial = true;
                    events.push(Event::Reset);
                    dirty = true
                }
                _ => (),
            }
        }
        Ok(dirty)
    }
    pub fn draw(&mut self, p: &mut Prompt) -> io::Result<()> {
        let rect = self
            .monitors
            .get(&self.active)
            .ok_or_else(|| other("lost prompt output"))?;
        let [x, y, width, height] = *rect;
        let w = &mut self.w;
        if self.previous.is_empty() {
            checked(w, 61, 0, words(&[self.window, 0, 0]))?;
        }
        let c = p.render(width.into(), height.into(), self.scale)?;
        let left = x as i16 as i32 + (width as i32 - c.w as i32) / 2;
        let top = y as i16 as i32 + (height as i32 - c.h as i32) / 2;
        self.origin = [left, top];
        let chunk = (14000 / c.w).max(1);
        for start in (0..c.h).step_by(chunk as usize) {
            let rows = chunk.min(c.h - start);
            let range = (start * c.w) as usize..((start + rows) * c.w) as usize;
            if self.previous.get(range.clone()) == Some(&c.data[range.clone()]) {
                continue;
            }
            let mut data = words(&[self.window, self.gc, c.w | (rows << 16)]);
            put16(&mut data, left as u16);
            put16(&mut data, (top + start as i32) as u16);
            data.extend([0, w.depth, 0, 0]);
            data.extend(words(&c.data[range]));
            w.send(72, 2, data)?;
        }
        query(w, 43, 0, vec![])?;
        self.previous = c.data;
        Ok(())
    }
}
#[cfg(test)]
#[test]
#[ignore = "private Xvfb only"]
fn private_x11_lock() -> io::Result<()> {
    assert_eq!(std::env::var("HEXFACE_PRIVATE_X11").as_deref(), Ok("1"));
    let mut x = XLock::open()?;
    assert!(XLock::open().is_err());
    let mut p = Prompt {
        visible: true,
        name: "Private fixture".into(),
        ..Default::default()
    };
    x.draw(&mut p)?;
    let root = x.w.root;
    checked(&mut x.w, 42, 1, words(&[root, 0]))?;
    x.poll(&mut vec![])?;
    assert_eq!(query(&mut x.w, 43, 0, vec![])?.u32(8)?, x.window);
    checked(&mut x.w, 12, 0, words(&[x.window, 12, 100, 100]))?;

    x.cover()?;
    assert_eq!(size(&mut x.w, x.window)?, size(&mut x.w, root)?);
    assert!(
        Command::new("xdotool")
            .args(["key", "Caps_Lock", "a"])
            .status()?
            .success()
    );
    let mut e = vec![];
    x.poll(&mut e)?;
    assert!(
        e.iter()
            .any(|ev| matches!(ev,Event::Modifiers(true,s,_) if !s.is_empty()))
    );
    assert!(e.iter().any(|ev| matches!(ev, Event::Text('A'))));
    // Drive the actual grab and redraw with the current XKB group.
    let mut c = Controller::new("Private fixture".into());
    c.prompt.keyboard_allowed = true;
    for (keys, shown) in [(&["F2", "Right", "Return"][..], true), (&["F2"][..], false)] {
        for key in keys {
            assert!(
                Command::new("xdotool")
                    .args(["key", key])
                    .status()?
                    .success()
            );
            let mut events = vec![];
            x.poll(&mut events)?;
            for ev in events {
                c.event(ev);
            }
            x.draw(&mut c.prompt)?;
        }
        assert_eq!(c.prompt.keyboard, shown);
        assert_eq!(c.secret.count(), 1);
    }
    Ok(())
}

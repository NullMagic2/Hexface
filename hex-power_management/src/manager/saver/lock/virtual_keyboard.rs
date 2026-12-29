//! Native Wayland virtual keyboard via `zwp_virtual_keyboard_manager_v1`.
//! Reads the seat's live XKB keymap and injects key presses/modifiers directly
//! into the compositor without stealing focus from the active window.
use super::{
    invalid, other,
    wire::{Wire, memfd, word},
};
use std::{
    io,
    os::unix::{fs::FileExt, net::UnixStream},
    path::PathBuf,
    time::{Duration, Instant},
};

pub struct WaylandVirtualKeyboard {
    wire: Wire,
    seat: u32,
    kbd: u32,
    manager: u32,
    vk: u32,
    sync: u32,
    keymap: Vec<u8>,
    group: u32,
    locked_mods: u32,
    started: Instant,
}

impl WaylandVirtualKeyboard {
    pub fn open() -> io::Result<Self> {
        let mut path = PathBuf::from(
            std::env::var_os("WAYLAND_DISPLAY").ok_or_else(|| other("missing compositor"))?,
        );
        if !path.is_absolute() {
            path = PathBuf::from(
                std::env::var_os("XDG_RUNTIME_DIR")
                    .ok_or_else(|| other("no runtime directory"))?,
            )
            .join(path);
        }
        let wire = Wire::open(UnixStream::connect(path)?)?;
        let mut s = Self {
            wire,
            seat: 0,
            kbd: 0,
            manager: 0,
            vk: 0,
            sync: 0,
            keymap: Vec::new(),
            group: 0,
            locked_mods: 0,
            started: Instant::now(),
        };
        s.wire.send(1, 1, &[2])?;
        s.barrier()?;
        if s.seat == 0 || s.manager == 0 {
            return Err(other("compositor does not expose zwp_virtual_keyboard_manager_v1"));
        }
        s.vk = s.wire.id()?;
        s.wire.send(s.manager, 0, &[s.seat, s.vk])?;
        // Wait briefly for the seat's wl_keyboard.keymap event.
        let deadline = Instant::now() + Duration::from_secs(2);
        while s.keymap.is_empty() && Instant::now() < deadline {
            s.pump()?;
            if s.keymap.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if s.keymap.is_empty() {
            return Err(other("compositor did not deliver a keyboard map"));
        }
        s.upload_keymap()?;
        Ok(s)
    }

    fn barrier(&mut self) -> io::Result<()> {
        self.sync = self.wire.id()?;
        self.wire.send(1, 0, &[self.sync])?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.sync != 0 {
            self.pump()?;
            if Instant::now() > deadline {
                return Err(other("virtual keyboard sync timeout"));
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    fn bind(&mut self, data: &[u8]) -> io::Result<()> {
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
            "wl_seat" if self.seat == 0 => 5,
            "zwp_virtual_keyboard_manager_v1" if self.manager == 0 => 1,
            _ => return Ok(()),
        };
        let id = self.wire.id()?;
        let mut args = (0..end)
            .map(|i| word(data, i))
            .collect::<io::Result<Vec<_>>>()?;
        args.extend([cap.min(version), id]);
        self.wire.send(2, 0, &args)?;
        match iface {
            "wl_seat" => self.seat = id,
            "zwp_virtual_keyboard_manager_v1" => self.manager = id,
            _ => (),
        }
        Ok(())
    }

    fn upload_keymap(&mut self) -> io::Result<()> {
        if self.vk == 0 || self.keymap.is_empty() {
            return Ok(());
        }
        let file = memfd(c"hexface-vk-keymap", &self.keymap)?;
        let size = u32::try_from(self.keymap.len()).map_err(other)?;
        self.wire.packet(self.vk, 0, &[1, size], Some(&file))?;
        self.wire
            .send(self.vk, 2, &[0, 0, self.locked_mods, self.group])
    }

    fn pump(&mut self) -> io::Result<bool> {
        let mut changed = false;
        for _ in 0..128 {
            let Some((id, op, data)) = self.wire.read()? else {
                break;
            };
            let get = |i| word(&data, i);
            if id == 1 && op == 0 {
                return Err(other("Wayland virtual keyboard protocol error"));
            } else if id == self.sync {
                self.sync = 0;
            } else if id == 2 && op == 0 {
                self.bind(&data)?;
            } else if id == self.seat && op == 0 {
                let caps = get(0)?;
                if caps & 2 != 0 && self.kbd == 0 {
                    self.kbd = self.wire.id()?;
                    self.wire.send(self.seat, 1, &[self.kbd])?;
                }
            } else if id == self.kbd {
                match op {
                    0 => {
                        let file = self
                            .wire
                            .files
                            .pop_front()
                            .ok_or_else(|| invalid("missing keymap file"))?;
                        let n = get(1)? as usize;
                        if get(0)? == 1 && n > 0 && n <= 4 * 1024 * 1024 {
                            let mut buf = vec![0u8; n];
                            // Other programs share the position of this file.
                            file.read_exact_at(&mut buf, 0)?;
                            if self.keymap != buf {
                                self.keymap = buf;
                                self.upload_keymap()?;
                                changed = true;
                            }
                        }
                    }
                    4 => {
                        let locked = get(3)?;
                        let group = get(4)?;
                        if self.locked_mods != locked || self.group != group {
                            self.locked_mods = locked;
                            self.group = group;
                            changed = true;
                        }
                    }
                    _ => (),
                }
            }
        }
        Ok(changed)
    }

    pub fn poll(&mut self) -> io::Result<bool> {
        self.pump()
    }

    pub fn keymap(&self) -> &[u8] {
        &self.keymap
    }

    pub fn group(&self) -> u8 {
        self.group as u8
    }

    pub fn caps_locked(&self) -> bool {
        self.locked_mods & 2 != 0
    }

    /// Inject a single key press and release with the requested modifier bitmask
    /// (Shift=1, Caps=2, Ctrl=4, Alt=8, Mod5/AltGr=128) and active XKB group.
    pub fn tap(&mut self, xkb_keycode: u8, depressed: u32, locked: u32, group: u32) -> io::Result<()> {
        let Some(evdev) = xkb_keycode.checked_sub(8) else {
            return Err(invalid("invalid XKB keycode"));
        };
        let time = self.started.elapsed().as_millis() as u32;
        self.wire.send(self.vk, 2, &[depressed, 0, locked, group])?;
        self.wire.send(self.vk, 1, &[time, u32::from(evdev), 1])?;
        self.wire.send(self.vk, 1, &[time.wrapping_add(1), u32::from(evdev), 0])?;
        self.wire.send(self.vk, 2, &[0, 0, locked, group])?;
        self.locked_mods = locked;
        self.group = group;
        Ok(())
    }
}

impl Drop for WaylandVirtualKeyboard {
    fn drop(&mut self) {
        if self.vk != 0 {
            let _ = self.wire.send(self.vk, 3, &[]);
        }
        if self.kbd != 0 {
            let _ = self.wire.send(self.kbd, 0, &[]);
        }
    }
}

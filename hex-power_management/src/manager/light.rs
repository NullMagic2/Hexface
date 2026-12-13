//! Linux backlights and the independent UPower keyboard light.
mod recovery;
use super::*;
use policy::DisplayPolicy;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{fs::MetadataExt, io::AsRawFd},
    path::{Path, PathBuf},
};
const KEYBOARD: &str = "org.freedesktop.UPower.KbdBacklight";
const KPATH: &str = "/org/freedesktop/UPower/KbdBacklight";
const SWITCH: &str = "module/video/parameters/brightness_switch_enabled";

fn number(path: &Path) -> io::Result<u32> {
    fs::read_to_string(path)?.trim().parse().map_err(other)
}
fn write(path: &Path, value: u32) -> io::Result<()> {
    // Never create a missing attribute.
    let mut f = OpenOptions::new().write(true).truncate(true).open(path)?;
    f.write_all(format!("{value}\n").as_bytes())
}

#[derive(Debug)]
struct Panel {
    path: PathBuf,
    dir: File,
    max: u32,
    last: u32,
    dimmed: Option<(u32, u32)>,
    direct: bool,
}
impl Panel {
    fn at(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd())).join(name)
    }
    fn current(&self) -> io::Result<u32> {
        let a = self.dir.metadata()?;
        let b = self.path.metadata()?;
        if (a.dev(), a.ino()) != (b.dev(), b.ino())
            || number(&self.at("max_brightness"))? != self.max
        {
            return Err(invalid("backlight replaced"));
        }
        let value = number(&self.at("brightness"))?;
        if value > self.max {
            return Err(invalid("invalid brightness"));
        }
        Ok(value)
    }
    fn discover(root: &Path, logind: bool) -> Option<Self> {
        let mut choices = vec![];
        for e in fs::read_dir(root.join("class/backlight"))
            .ok()?
            .take(128)
            .flatten()
        {
            let path = e.path();
            let Ok(dir) = File::open(&path) else { continue };
            let Ok(max @ 1..=2147483647) = number(&path.join("max_brightness")) else {
                continue;
            };
            let direct = OpenOptions::new()
                .write(true)
                .open(path.join("brightness"))
                .is_ok();
            if !direct && !logind {
                continue;
            }
            let priority = match fs::read_to_string(path.join("type"))
                .unwrap_or_default()
                .trim()
            {
                "firmware" => 0,
                "platform" => 1,
                "raw"
                    if fs::read_to_string(path.join("device/enabled"))
                        .is_ok_and(|s| s.trim() == "disabled") =>
                {
                    continue;
                }
                "raw" => 2,
                _ => 3,
            };
            let mut p = Self {
                path,
                dir,
                max,
                last: 0,
                dimmed: None,
                direct,
            };
            if let Ok(value) = p.current() {
                p.last = value;
                choices.push((priority, p))
            }
        }
        choices.sort_by(|(a, p), (b, q)| a.cmp(b).then(p.path.cmp(&q.path)));
        choices.into_iter().next().map(|(_, p)| p)
    }
    fn set(&mut self, bus: Option<&mut Bus>, expected: u32, value: u32) -> io::Result<()> {
        if value > self.max || self.current()? != expected {
            return Err(invalid("backlight changed"));
        }
        if expected != value {
            if self.direct {
                write(&self.at("brightness"), value)?
            } else {
                let bus = bus.ok_or_else(|| other("no system bus"))?;
                let id = require(bus, super::input::LOGIN)?;
                let name = self
                    .path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("backlight name"))?;
                if self.current()? != expected {
                    return Err(invalid("backlight changed"));
                }
                call(
                    bus,
                    &id,
                    "/org/freedesktop/login1/session/auto",
                    "org.freedesktop.login1.Session",
                    "SetBrightness",
                    vec![text("backlight"), text(name), B::U32(value)],
                )?;
                check(bus, super::input::LOGIN, &id)?;
            }
        }
        self.last = self.current()?;
        if self.last != value {
            return Err(other("backlight readback mismatch"));
        }
        Ok(())
    }
}

fn bounds(p: &DisplayPolicy, max: u32) -> (u32, u32) {
    let step = if max < 2 * p.steps { 1 } else { max / p.steps };
    (
        p.minimum
            .unwrap_or_else(|| step.max(max / 10))
            .min(max - step),
        step,
    )
}
fn next(p: &DisplayPolicy, max: u32, old: u32, up: bool) -> u32 {
    let (min, step) = bounds(p, max);
    let factor = (max as f64).powf(1.0 / p.steps as f64);
    if up {
        let n = if p.exponential {
            (old as f64 * factor).round() as u32
        } else {
            old + step
        };
        n.max(old + 1).clamp(min, max)
    } else {
        let n = if p.exponential {
            (old as f64 / factor).round() as u32
        } else {
            old.saturating_sub(step)
        };
        n.min(old.saturating_sub(1)).max(min.min(old))
    }
}

fn keyboard_level(bus: &mut Bus, id: &str, method: &str) -> io::Result<u32> {
    match call(bus, id, KPATH, KEYBOARD, method, vec![])?.as_slice() {
        [B::I32(n)] if *n >= 0 => Ok(*n as u32),
        _ => Err(invalid("keyboard level")),
    }
}
fn keyboard(bus: &mut Bus, action: &str) -> io::Result<(u32, u32)> {
    let id = require(bus, UPOWER)?;
    let max = keyboard_level(bus, &id, "GetMaxBrightness")?;
    let old = keyboard_level(bus, &id, "GetBrightness")?;
    if max == 0 || old > max {
        return Err(other("no keyboard light"));
    }
    let step = (max / 20).max(1);
    let target = match action {
        "keyboard-down" => old.saturating_sub(step),
        "keyboard-cycle" if old == max => 0,
        "keyboard-up" | "keyboard-cycle" => (old + step).min(max),
        _ => return Err(invalid("unknown keyboard action")),
    };
    if target != old {
        check(bus, UPOWER, &id)?;
        call(
            bus,
            &id,
            KPATH,
            KEYBOARD,
            "SetBrightness",
            vec![B::I32(target as i32)],
        )?;
    }
    let actual = keyboard_level(bus, &id, "GetBrightness")?;
    check(bus, UPOWER, &id)?;
    if actual != target {
        return Err(other("keyboard light readback mismatch"));
    }
    Ok((actual, max))
}

pub struct Lights {
    root: PathBuf,
    panel: Option<Panel>,
    firmware: bool,
    journal: Option<recovery::Journal>,
    preserve: bool,
    pub keyboard: bool,
    popup: Option<(String, u32)>,
}
impl Default for Lights {
    fn default() -> Self {
        Self {
            root: std::env::var_os("HEXFACE_POWER_SYSFS")
                .map(PathBuf::from)
                .unwrap_or_else(|| "/sys".into()),
            panel: None,
            firmware: false,
            journal: None,
            preserve: false,
            keyboard: false,
            popup: None,
        }
    }
}
impl Lights {
    pub fn probe(&mut self, mut bus: Option<&mut Bus>, login: bool) {
        let panel = Panel::discover(&self.root, login && self.root == Path::new("/sys"));
        let same = match (&self.panel, &panel) {
            (Some(old), Some(new)) => {
                old.path == new.path && old.direct == new.direct && old.current().is_ok()
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.wake(bus.as_deref_mut());
            self.firmware(false);
            self.panel = panel;
            self.preserve = false;
            self.firmware(false);
        }
        self.keyboard = bus.is_some_and(|bus| {
            require(bus, UPOWER)
                .and_then(|id| keyboard_level(bus, &id, "GetMaxBrightness"))
                .is_ok_and(|n| n > 0)
        })
    }
    pub fn available(&self) -> bool {
        self.panel.is_some()
    }
    pub fn state(&self) -> (i32, i32) {
        self.panel
            .as_ref()
            .and_then(|p| Some((p.current().ok()? as i32, p.max as i32)))
            .unwrap_or((-1, -1))
    }
    pub fn firmware(&mut self, own: bool) {
        let path = self.root.join(SWITCH);
        if let Some(panel) = self
            .panel
            .as_ref()
            .filter(|p| p.current().is_ok() && !self.preserve)
        {
            if path.exists() && self.journal.is_none() {
                self.journal = recovery::Journal::open().ok()
            }
            if let Some(j) = self.journal.as_mut() {
                if let Err(e) = j.update(panel, &path, own) {
                    eprintln!("Firmware brightness recovery: {e}");
                }
                self.preserve = j.changed;
            }
        }
        self.firmware =
            own && (switch(&path) == Some(true) || (path.exists() && self.journal.is_none()));
        if !own {
            self.journal = None;
        }
    }
    pub fn absolute(
        &mut self,
        bus: Option<&mut Bus>,
        policy: &DisplayPolicy,
        level: u32,
    ) -> io::Result<i32> {
        let panel = self.panel.as_mut().ok_or_else(|| other("no backlight"))?;
        if level > panel.max {
            return Err(invalid("brightness exceeds device maximum"));
        }
        panel.set(
            bus,
            panel.current()?,
            level.max(bounds(policy, panel.max).0),
        )?;
        panel.dimmed = None;
        Ok(panel.last as i32)
    }
    pub fn adjust(
        &mut self,
        bus: Option<&mut Bus>,
        session: &mut Bus,
        p: &DisplayPolicy,
        action: &str,
        physical: bool,
    ) -> io::Result<i32> {
        let kbd = action.starts_with("keyboard-");
        let (value, max) = if kbd {
            keyboard(bus.ok_or_else(|| other("no UPower"))?, action)?
        } else {
            if !matches!(action, "up" | "down") {
                return Err(invalid("unknown brightness action"));
            }
            let panel = self.panel.as_mut().ok_or_else(|| other("no backlight"))?;
            let old = panel.current()?;
            let up = action == "up";
            let moved = if up {
                old > panel.last
            } else {
                old < panel.last
            };
            let handled = physical && (self.firmware || moved);
            if !handled {
                panel.set(bus, old, next(p, panel.max, old, up))?
            } else {
                panel.last = old
            }
            panel.dimmed = None;
            (panel.last, panel.max)
        };
        if p.popup {
            let percent = ((value as u64 * 100 + max as u64 / 2) / max as u64) as i32;
            let _ = self.notify(session, kbd, percent);
        }
        Ok(value as i32)
    }
    fn notify(&mut self, bus: &mut Bus, kbd: bool, percent: i32) -> io::Result<()> {
        let owner = require(bus, NOTIFY.service)?;
        let id = self
            .popup
            .take()
            .filter(|(s, _)| s == &owner)
            .map_or(0, |(_, n)| n);
        let (icon, title) = if kbd {
            ("keyboard-brightness-symbolic", "Keyboard brightness")
        } else {
            ("display-brightness-symbolic", "Brightness")
        };
        let reply = call(
            bus,
            &owner,
            NOTIFY.path,
            NOTIFY.interface,
            "Notify",
            vec![
                text("Hexface Power Manager"),
                B::U32(id),
                text(icon),
                text(translated(title)),
                text(&format!("{percent}%")),
                list("s", vec![]),
                fields([
                    ("value", B::I32(percent)),
                    ("transient", B::Bool(true)),
                    ("urgency", B::Byte(0)),
                ]),
                B::I32(1500),
            ],
        )?;
        if let [B::U32(n)] = reply.as_slice() {
            self.popup = Some((owner, *n))
        }
        Ok(())
    }
    pub fn dim(
        &mut self,
        bus: Option<&mut Bus>,
        p: &DisplayPolicy,
        percent: u32,
    ) -> io::Result<()> {
        let Some(panel) = &mut self.panel else {
            return Ok(());
        };
        let old = panel.current()?;
        let value = ((panel.max as u64 * percent as u64 / 100) as u32).max(bounds(p, panel.max).0);
        if old > value && panel.dimmed.is_none() {
            panel.set(bus, old, value)?;
            panel.dimmed = Some((old, value));
        }
        Ok(())
    }
    pub fn wake(&mut self, bus: Option<&mut Bus>) {
        if let Some(p) = &mut self.panel {
            if let Some((old, value)) = p.dimmed.take() {
                if p.current().ok() == Some(value) {
                    if let Err(e) = p.set(bus, value, old) {
                        eprintln!("Brightness restore: {e}")
                    }
                }
            }
        }
    }
}
fn switch(path: &Path) -> Option<bool> {
    match fs::read_to_string(path).ok()?.trim() {
        "Y" | "1" => Some(true),
        "N" | "0" => Some(false),
        _ => None,
    }
}
impl Drop for Lights {
    fn drop(&mut self) {
        self.firmware(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_does_not_inherit_dim_restore() {
        let root = std::env::temp_dir().join(format!("hexface-backlight-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let panel = root.join("class/backlight/test");
        let make_panel = |value| {
            fs::create_dir_all(&panel).unwrap();
            fs::write(panel.join("brightness"), value).unwrap();
            fs::write(panel.join("max_brightness"), "100").unwrap();
        };
        let mut lights = Lights::default();
        lights.root = root.clone();
        lights.probe(None, false);
        assert!(!lights.available());
        make_panel("80");
        lights.probe(None, false);
        lights.dim(None, &Policy::default().display, 20).unwrap();
        assert_eq!(lights.state(), (20, 100));
        fs::rename(&panel, root.join("gone")).unwrap();
        make_panel("20");
        lights.wake(None);
        lights.probe(None, false);
        assert_eq!(lights.state(), (20, 100));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn linear_and_exponential_bounds() {
        let mut p = Policy::default().display;
        assert_eq!(bounds(&p, 100), (10, 10));
        assert_eq!(next(&p, 100, 15, false), 10);
        assert_eq!(next(&p, 100, 99, true), 100);
        p.minimum = Some(99);
        assert_eq!(bounds(&p, 100), (90, 10));
        p.minimum = Some(0);
        p.exponential = true;
        assert_eq!(next(&p, 100, 10, true), 16);
        assert_eq!(next(&p, 100, 10, false), 6);
        for max in [1, 2, 8, 100, i32::MAX as u32] {
            for steps in [2, 10, 100] {
                p.steps = steps;
                assert_eq!(next(&p, max, 0, true), 1);
                assert_eq!(next(&p, max, 0, false), 0);
                assert!(next(&p, max, max, false) < max);
                assert_eq!(next(&p, max, max, true), max);
            }
        }
    }
}

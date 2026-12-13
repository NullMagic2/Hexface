//! Shared settings and panel model. All bus calls run off the widget thread.
use super::*;
use hexface_core::config::{XfconfChannel as Channel, XfconfValue as V};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const STATUS: &str = "org.hexface.Power.Status";
pub const PREFIX: &str = "/xfce4-power-manager/";
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Supply {
    pub path: String,
    pub kind: String,
    pub description: String,
    pub details: Vec<String>,
    pub system: bool,
    pub charging: bool,
    pub percent: Option<u32>,
    pub seconds: Option<i64>,
}
fn strings(v: Option<&&B>) -> Vec<String> {
    if let Some(B::Array { values, .. }) = v {
        values
            .iter()
            .filter_map(|b| {
                if let B::String(s) = b {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .collect()
    } else {
        vec![]
    }
}
impl Supply {
    fn parse(data: &B) -> Option<Self> {
        let p = dict(data).ok()?;
        let B::ObjectPath(path) = p.get("Path")? else {
            return None;
        };
        let s = |key: &str| match p.get(key) {
            Some(B::String(v)) => v.clone(),
            _ => String::new(),
        };
        Some(Self {
            path: path.clone(),
            kind: s("Kind"),
            description: s("Description"),
            details: strings(p.get("Details")),
            system: matches!(p.get("Present"), Some(B::Bool(true)))
                && matches!(p.get("PowerSupply"), Some(B::Bool(true)))
                && matches!(p.get("Type"), Some(B::U32(2 | 3))),
            charging: matches!(p.get("State"), Some(B::U32(1 | 5))),
            percent: match p.get("Percentage") {
                Some(B::U32(n)) => Some(*n),
                _ => None,
            },
            seconds: match p.get("Seconds") {
                Some(B::I64(n)) => Some(*n),
                _ => None,
            },
        })
    }
    pub fn label(&self, style: u32, vertical: bool) -> String {
        let mut parts = vec![];
        if matches!(style, 1 | 3) {
            if let Some(n) = self.percent {
                parts.push(format!("{n}%"))
            }
        }
        if matches!(style, 2 | 3) {
            if let Some(t) = self.seconds {
                parts.push(format!("{}:{:02}", t / 3600, t / 60 % 60))
            }
        }
        parts.join(if vertical { "\n" } else { "  " })
    }
}
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Live {
    pub owner: String,
    pub capabilities: BTreeSet<String>,
    pub devices: Vec<Supply>,
    pub display: Option<Supply>,
    pub profiles: Vec<String>,
    pub active_profile: String,
    pub inhibitors: Vec<String>,
    pub presentation: bool,
    pub brightness: Option<(i32, i32)>,
    pub battery: bool,
}
fn one(mut values: Vec<B>) -> io::Result<B> {
    if values.len() != 1 {
        return Err(invalid("power reply"));
    }
    Ok(values.remove(0))
}
fn status(bus: &mut Bus, id: &str, method: &str, args: Vec<B>) -> io::Result<Vec<B>> {
    let ep = POWER.endpoints[0];
    call(bus, id, ep.path, STATUS, method, args)
}
impl Live {
    fn read(address: &str, settings: bool) -> io::Result<Self> {
        let mut bus = Bus::connect_address(address).map_err(other)?;
        let pm = POWER.endpoints[0];
        let inhibit = POWER.endpoints[2];
        let id = require(&mut bus, pm.service)?;
        let mut caps = BTreeSet::new();
        if settings {
            if let B::Array { values, .. } = one(call(
                &mut bus,
                &id,
                pm.path,
                pm.interface,
                "GetConfig",
                vec![],
            )?)? {
                for pair in values {
                    if let B::DictEntry(k, v) = pair {
                        if let (B::String(k), B::String(v)) = (*k, *v) {
                            if v == "TRUE" {
                                caps.insert(k);
                            }
                        }
                    }
                }
            }
        }
        let controls = one(status(&mut bus, &id, "GetControls", vec![])?)?;
        let c = dict(&controls)?;
        for key in ["IdleSupported", "PowerSupported", "KeyboardLight"] {
            if matches!(c.get(key), Some(B::Bool(true))) {
                caps.insert(key.into());
            }
        }
        let brightness = match (c.get("Brightness"), c.get("MaxBrightness")) {
            (Some(B::I32(n)), Some(B::I32(m))) if *n >= 0 && *m > 0 => Some((*n, *m)),
            _ => None,
        };
        let policy = one(status(&mut bus, &id, "GetPolicy", vec![])?)?;
        let p = dict(&policy)?;
        let B::Array { values, .. } = one(status(&mut bus, &id, "GetDevices", vec![])?)? else {
            return Err(invalid("devices"));
        };
        let devices: Vec<_> = values.iter().filter_map(Supply::parse).collect();
        let display = p
            .get("DisplayDevice")
            .and_then(|v| Supply::parse(v))
            .or_else(|| devices.iter().find(|v| v.system).cloned());
        let names = one(call(
            &mut bus,
            &id,
            inhibit.path,
            inhibit.interface,
            "GetInhibitors",
            vec![],
        )?)?;
        check(&mut bus, pm.service, &id)?;
        Ok(Self {
            owner: id,
            capabilities: caps,
            brightness,
            devices,
            display,
            profiles: strings(p.get("Profiles")),
            active_profile: match p.get("ActiveProfile") {
                Some(B::String(name)) => name.clone(),
                _ => String::new(),
            },
            inhibitors: strings(Some(&&names)),
            presentation: matches!(p.get("Presentation"), Some(B::Bool(true))),
            battery: matches!(p.get("OnBattery"), Some(B::Bool(true))),
        })
    }
    pub fn has(&self, key: &str) -> bool {
        self.capabilities.contains(key)
    }
    pub fn sleep_choices(&self) -> Vec<(u32, &'static str)> {
        [
            (1, "suspend", "Suspend"),
            (2, "hibernate", "Hibernate"),
            (5, "hybrid-sleep", "Hybrid sleep"),
        ]
        .into_iter()
        .filter(|(_, k, _)| self.has(&format!("can-{k}")) && self.has(&format!("auth-{k}")))
        .map(|(n, _, s)| (n, s))
        .collect()
    }
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Settings {
    pub owner: String,
    pub values: BTreeMap<String, V>,
    pub locked: BTreeSet<String>,
    pub saver: bool,
}
pub fn uint(v: Option<&V>, d: u32) -> u32 {
    match v {
        Some(V::I32(n)) if *n >= 0 => *n as u32,
        Some(V::U32(n)) => *n,
        _ => d,
    }
}
impl Settings {
    fn read(address: &str, saver: bool, locks: bool) -> io::Result<Self> {
        let part = if saver { SCREENSAVER } else { POWER };
        let mut channel = Channel::connect_address(address, part.channel).map_err(other)?;
        channel.refresh().map_err(other)?;
        let mut s = Self {
            owner: channel.owner().into(),
            values: channel.cached_properties().clone(),
            saver,
            ..Default::default()
        };
        if locks {
            let extra: &[&str] = if saver {
                &super::saver::visual::KEYS
            } else {
                &[]
            };
            for &key in part.keys.iter().chain(extra) {
                if channel.is_locked(key).map_err(other)? {
                    s.locked.insert(key.into());
                }
            }
        }
        if channel.owner() != s.owner {
            return Err(other("configuration replaced"));
        }
        Ok(s)
    }
    pub fn number(&self, key: &str, d: u32) -> u32 {
        uint(self.values.get(&format!("{PREFIX}{key}")), d)
    }
    pub fn flag(&self, key: &str) -> bool {
        matches!(
            self.values.get(&format!("{PREFIX}{key}")),
            Some(V::Bool(true))
        )
    }
    fn plan(&self, key: &str, value: Option<V>) -> io::Result<BTreeMap<String, Option<V>>> {
        let part = if self.saver { SCREENSAVER } else { POWER };
        if self.saver && super::saver::visual::KEYS.contains(&key) {
            if value
                .as_ref()
                .is_some_and(|v| !super::saver::visual::valid(key, v))
            {
                return Err(invalid("Check the range or enter an absolute path"));
            }
        } else if !part.keys.contains(&key) {
            return Err(invalid("unknown preference"));
        }
        let mut edits = BTreeMap::from([(key.to_string(), value.clone())]);
        if !self.saver {
            for (source, defaults) in [("ac", [9, 10, 15]), ("battery", [300, 5, 10])] {
                let keys = [
                    format!("{PREFIX}brightness-on-{source}"),
                    format!("{PREFIX}dpms-on-{source}-sleep"),
                    format!("{PREFIX}dpms-on-{source}-off"),
                ];
                let Some(changed) = keys.iter().position(|s| s == key) else {
                    continue;
                };
                let old: [u32; 3] =
                    std::array::from_fn(|i| uint(self.values.get(&keys[i]), defaults[i]));
                let mut t = old;
                t[changed] = uint(value.as_ref(), defaults[changed]);
                if t[0] < 9 {
                    return Err(invalid("dim delay"));
                }
                // Brightness is in seconds, DPMS in minutes. Nine and zero
                // respectively mean disabled. The edited field wins.
                if changed == 0 && t[0] != 9 && t[1] != 0 && t[0] / 60 >= t[1] {
                    t[1] = t[0] / 60 + 1
                }
                if t[2] != 0 && t[1] >= t[2] {
                    if changed == 2 {
                        t[1] = t[2] - 1
                    } else {
                        t[2] = t[1].checked_add(1).ok_or_else(|| invalid("delay"))?
                    }
                }
                let first = if t[1] > 0 { t[1] } else { t[2] };
                if first > 0 && t[0] != 9 && t[0] / 60 >= first {
                    if changed == 0 {
                        t[2] = t[0] / 60 + 1
                    } else {
                        t[0] = 9
                    }
                }
                for i in 0..3 {
                    if i != changed && old[i] != t[i] {
                        edits.insert(keys[i].clone(), Some(V::U32(t[i])));
                    }
                }
            }
        }
        if edits.keys().any(|k| self.locked.contains(k)) {
            return Err(other("A related setting is locked by the administrator"));
        }
        Ok(edits)
    }
    pub fn change(&self, address: &str, key: &str, value: Option<V>) -> io::Result<()> {
        let edits = self.plan(key, value)?;
        let part = if self.saver { SCREENSAVER } else { POWER };
        let mut ch = Channel::connect_address(address, part.channel).map_err(other)?;
        ch.refresh().map_err(other)?;
        if ch.owner() != self.owner || ch.cached_properties() != &self.values {
            return Err(other("Settings changed. Review the refreshed values."));
        }
        for k in edits.keys() {
            if ch.is_locked(k).map_err(other)? {
                return Err(other("Setting locked"));
            }
        }
        let mut done: Vec<(&str, &Option<V>)> = vec![];
        for (k, v) in &edits {
            let write = |ch: &mut Channel, k: &str, v: Option<&V>| {
                if let Some(v) = v {
                    ch.set(k, v.clone())
                } else {
                    ch.reset(k, false)
                }
            };
            let result = (|| {
                if ch.get(k).map_err(other)?.as_ref() != self.values.get(k)
                    || ch.owner() != self.owner
                {
                    return Err(other("Configuration changed"));
                }
                write(&mut ch, k, v.as_ref()).map_err(other)
            })();
            if let Err(e) = result {
                for (prior, set) in done.into_iter().rev() {
                    if ch.get(prior).ok().as_ref() == Some(set) && ch.owner() == self.owner {
                        let _ = write(&mut ch, prior, self.values.get(prior));
                    }
                }
                return Err(e);
            }
            done.push((k, v));
        }
        Ok(())
    }
}
#[derive(Default, Clone, PartialEq)]
pub struct Snapshot {
    pub settings: Settings,
    pub live: Live,
}
pub enum Action {
    Edit(Settings, String, Option<V>),
    // A menu action applies to the currently displayed power source.
    // The AC and battery pages may intentionally edit the other source.
    Profile(Settings, bool, String),
    Slide(u32),
    Step(bool),
    Presentation(bool),
}
pub struct Client {
    tx: mpsc::SyncSender<(String, Action)>,
    rx: mpsc::Receiver<(Snapshot, Option<String>)>,
    active: Arc<AtomicBool>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release)
    }
}
impl Client {
    pub fn start(settings: bool, saver: bool) -> io::Result<Self> {
        let (tx, jobs) = mpsc::sync_channel::<(String, Action)>(64);
        let (send, rx) = mpsc::sync_channel(2);
        let active = Arc::new(AtomicBool::new(true));
        let running = active.clone();
        std::thread::Builder::new()
            .name("power-view".into())
            .spawn(move || {
                let Ok(address) = std::env::var("DBUS_SESSION_BUS_ADDRESS") else {
                    return;
                };
                let mut result = None;
                while running.load(Ordering::Acquire) {
                    let live = if saver {
                        Live::default()
                    } else {
                        Live::read(&address, settings).unwrap_or_default()
                    };
                    let prefs = Settings::read(&address, saver, settings).unwrap_or_default();
                    if send
                        .send((
                            Snapshot {
                                settings: prefs,
                                live,
                            },
                            result.take(),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    let mut job = match jobs.recv_timeout(Duration::from_millis(if settings {
                        1500
                    } else {
                        850
                    })) {
                        Ok(j) => j,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    };
                    loop {
                        let (id, action) = job;
                        if !running.load(Ordering::Acquire) {
                            return;
                        }
                        let request = || -> io::Result<()> {
                            if let Action::Edit(ref before, ref key, ref value) = action {
                                return before.change(&address, key, value.clone());
                            }
                            if let Action::Profile(ref before, battery, ref name) = action {
                                let now = Live::read(&address, false)?;
                                if now.owner != id
                                    || now.battery != battery
                                    || !now.profiles.contains(name)
                                {
                                    return Err(other("Power source or profiles changed"));
                                }
                                let source = if battery { "battery" } else { "ac" };
                                return before.change(
                                    &address,
                                    &format!("{PREFIX}profile-on-{source}"),
                                    Some(V::String(name.clone())),
                                );
                            }
                            let mut b = Bus::connect_address(&address).map_err(other)?;
                            check(&mut b, POWER.endpoints[0].service, &id)?;
                            if !running.load(Ordering::Acquire) {
                                return Ok(());
                            }
                            let (method, arg) = match action {
                                Action::Slide(level) => ("SetBrightness", B::U32(level)),
                                Action::Step(up) => {
                                    ("StepBrightness", text(if up { "up" } else { "down" }))
                                }
                                Action::Presentation(on) => ("SetPresentation", B::Bool(on)),
                                Action::Edit(..) | Action::Profile(..) => {
                                    return Err(invalid("edit"));
                                }
                            };
                            status(&mut b, &id, method, vec![arg])?;
                            Ok(())
                        };
                        result = Some(match request() {
                            Ok(()) => "Saved".into(),
                            Err(e) => e.to_string(),
                        });
                        match jobs.try_recv() {
                            Ok(j) => job = j,
                            Err(_) => break,
                        }
                    }
                }
            })?;
        Ok(Self { tx, rx, active })
    }
    pub fn send(&self, id: &str, a: Action) -> io::Result<()> {
        self.tx
            .try_send((id.into(), a))
            .map_err(|_| other("Power service busy"))
    }
    pub fn updates(&self) -> impl Iterator<Item = (Snapshot, Option<String>)> + '_ {
        self.rx.try_iter().take(3)
    }
}

pub fn path_character(key: &str) -> Option<char> {
    #[link(name = "xkbcommon")]
    unsafe extern "C" {
        fn xkb_keysym_from_name(name: *const std::ffi::c_char, flags: u32) -> u32;
        fn xkb_keysym_to_utf32(sym: u32) -> u32;
    }
    let name = std::ffi::CString::new(key).ok()?;
    // SAFETY: the keysym name is NUL-terminated and valid through the call.
    char::from_u32(unsafe { xkb_keysym_to_utf32(xkb_keysym_from_name(name.as_ptr(), 0)) })
        .filter(|c| !c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_filter() {
        let mut live = Live::default();
        live.capabilities.insert("can-suspend".into());
        live.capabilities.insert("auth-hibernate".into());
        assert!(live.sleep_choices().is_empty());
        live.capabilities.insert("auth-suspend".into());
        assert_eq!(live.sleep_choices(), [(1, "Suspend")]);
    }

    #[test]
    fn timer_dependencies_and_locks() {
        for source in ["ac", "battery"] {
            let dim = format!("{PREFIX}brightness-on-{source}");
            let sleep = format!("{PREFIX}dpms-on-{source}-sleep");
            let off = format!("{PREFIX}dpms-on-{source}-off");
            let mut prefs = Settings::default();
            let adjusted = prefs.plan(&dim, Some(V::U32(1200))).unwrap();
            assert_eq!(adjusted[&sleep], Some(V::U32(21)));
            assert_eq!(adjusted[&off], Some(V::U32(22)));
            assert_eq!(adjusted.len(), 3);
            prefs.locked.insert(off.clone());
            assert!(prefs.plan(&dim, Some(V::U32(1200))).is_err());
            prefs.locked.clear();
            prefs.values.insert(dim.clone(), V::U32(600));
            let early = prefs.plan(&off, Some(V::U32(4))).unwrap();
            assert_eq!(early[&sleep], Some(V::U32(3)));
            assert_eq!(early[&dim], Some(V::U32(9)));
            assert_eq!(prefs.plan(&dim, None).unwrap()[&dim], None);
        }
    }

    #[test]
    fn horizontal_and_vertical_labels() {
        let supply = Supply {
            percent: Some(83),
            seconds: Some(7440),
            ..Default::default()
        };
        for (i, s) in ["", "83%", "2:04", "83%  2:04"].iter().enumerate() {
            assert_eq!(&supply.label(i as u32, false), s);
        }
        assert_eq!(supply.label(3, true), "83%\n2:04");
    }
}

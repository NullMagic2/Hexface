//! UPower inventories are replaced as a unit. Never take automatic action
//! from a partial enumeration or a mixture of different owners.
use super::*;
pub const UPOWER: &str = "org.freedesktop.UPower";
const ROOT: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
pub const PROFILES: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub path: String,
    pub kind: u32,
    pub state: u32,
    pub present: bool,
    pub supply: bool,
    pub percent: Option<u32>,
    pub seconds: Option<i64>,
    pub label: String,
    pub icon: String,
    pub details: Vec<String>,
}

fn kind_label(kind: u32) -> &'static str {
    translated(match kind {
        1 => "Line power",
        2 => "Battery",
        3 => "Uninterruptible Power Supply",
        4 => "Monitor",
        5 => "Mouse",
        6 => "Keyboard",
        7 => "PDA",
        8 => "Phone",
        9 => "Media player",
        10 => "Tablet",
        11 => "Computer",
        12 => "Gaming device",
        13 => "Pen",
        14 => "Touchpad",
        15 => "Modem",
        16 => "Network device",
        17 => "Headset",
        18 => "Speakers",
        19 => "Headphones",
        20 => "Video device",
        21 => "Audio device",
        22 => "Remote control",
        23 => "Printer",
        24 => "Scanner",
        25 => "Camera",
        26 => "Wearable",
        27 => "Toy",
        28 => "Bluetooth device",
        _ => "Unknown device",
    })
}
fn duration(seconds: Option<i64>) -> String {
    let m = seconds.unwrap_or_default().saturating_add(30) / 60;
    // Use standard time symbols across languages without assuming English plurals.
    match m {
        ..=0 => translated("Unknown time").into(),
        1..=59 => format!("{m} min"),
        n if n % 60 == 0 => format!("{} h", n / 60),
        n => format!("{} h {} min", n / 60, n % 60),
    }
}
fn icon(kind: u32, state: u32, percent: Option<u32>, present: bool) -> String {
    if !present {
        return "battery-missing-symbolic".into();
    }
    match kind {
        1 => "ac-adapter".into(),
        3 => "uninterruptible-power-supply".into(),
        5 => "input-mouse".into(),
        6 => "input-keyboard".into(),
        8 => "phone".into(),
        _ if state == 4 => "battery-level-100-charged-symbolic".into(),
        _ => {
            let Some(p) = percent else {
                return "battery-missing-symbolic".into();
            };
            let level = if p <= 1 { 0 } else { p.div_ceil(10) * 10 };
            let suffix = if matches!(state, 1 | 5) {
                "-charging"
            } else {
                ""
            };
            format!("battery-level-{level}{suffix}-symbolic")
        }
    }
}
impl Device {
    fn parse(path: String, data: &B) -> io::Result<Self> {
        let p = dict(data)?;
        let Some(B::U32(kind)) = p.get("Type").copied() else {
            return Err(invalid("missing UPower device type"));
        };
        let state = match p.get("State") {
            Some(B::U32(s)) => *s,
            _ => 0,
        };
        let present = match p.get("IsPresent") {
            Some(B::Bool(v)) => *v,
            _ => *kind == 1,
        };
        let supply = matches!(p.get("PowerSupply"), Some(B::Bool(true))) || *kind == 3;
        let percent = match p.get("Percentage") {
            Some(B::Double(x)) if present && (0.0..=100.0).contains(x) => Some(*x as u32),
            _ => None,
        };
        let seconds = match state {
            1 | 5 => p.get("TimeToFull"),
            2 | 6 => p.get("TimeToEmpty"),
            _ => None,
        }
        .and_then(|n| match n {
            B::I64(v) if *v > 0 && present => Some(*v),
            _ => None,
        });
        let label = match p.get("Model") {
            Some(B::String(s)) if !s.trim().is_empty() => s.chars().take(128).collect(),
            _ => kind_label(*kind).into(),
        };
        let icon = match p.get("IconName") {
            Some(B::String(s)) if *kind != 2 && !s.is_empty() => s.clone(),
            _ => icon(*kind, state, percent, present),
        };
        let mut details = Vec::new();
        for (key, unit) in [
            ("Vendor", ""),
            ("Model", ""),
            ("Serial", ""),
            ("NativePath", ""),
            ("Capacity", "%"),
            ("Energy", "Wh"),
            ("EnergyFull", "Wh"),
            ("EnergyFullDesign", "Wh"),
            ("EnergyRate", "W"),
            ("Voltage", "V"),
            ("ChargeCycles", "cycles"),
        ] {
            let value = match p.get(key) {
                Some(B::String(v)) if !v.is_empty() => {
                    v.chars().filter(|c| !c.is_control()).take(100).collect()
                }
                Some(B::Double(v)) if v.is_finite() && *v > 0. => format!("{v:.2} {unit}"),
                Some(B::I32(n)) if *n >= 0 => format!("{n} {unit}"),
                _ => continue,
            };
            details.push(format!("{key}  ·  {value}"));
        }
        Ok(Self {
            details,
            path,
            kind: *kind,
            state,
            present,
            supply,
            percent,
            seconds,
            label,
            icon,
        })
    }
    pub fn system(&self) -> bool {
        self.present && self.supply && matches!(self.kind, 2 | 3)
    }
    pub fn description(&self) -> String {
        if !self.present {
            return format!("{} · Not present", self.label);
        }
        let state = match self.state {
            1 => "Charging",
            2 => "Discharging",
            3 => "Empty",
            4 => "Fully charged",
            5 => "Pending charge",
            6 => "Pending discharge",
            _ => "Unknown",
        };
        let template = match self.state {
            1 => "Your %s is charging",
            2 => "Your %s is discharging",
            3 => "Your %s is empty",
            4 => "Your %s is fully charged",
            _ => "",
        };
        let localized = translated(template);
        let mut parts = if localized != template && localized.contains("%s") {
            vec![localized.replacen("%s", &self.label, 1)]
        } else {
            vec![self.label.clone(), translated(state).into()]
        };
        if let Some(p) = self.percent {
            parts.push(format!("{p}%"))
        }
        if matches!(self.state, 1 | 2 | 5 | 6) {
            parts.push(duration(self.seconds))
        }
        parts.join(" · ")
    }
    pub fn export(&self) -> B {
        let mut values = vec![
            ("Path", B::ObjectPath(self.path.clone())),
            ("Type", B::U32(self.kind)),
            (
                "Details",
                list("s", self.details.iter().map(|v| text(v)).collect()),
            ),
            ("Kind", text(kind_label(self.kind))),
            ("State", B::U32(self.state)),
            ("Present", B::Bool(self.present)),
            ("PowerSupply", B::Bool(self.supply)),
            ("Icon", text(&self.icon)),
            ("Description", text(&self.description())),
        ];
        if let Some(v) = self.percent {
            values.push(("Percentage", B::U32(v)))
        }
        if let Some(v) = self.seconds {
            values.push(("Seconds", B::I64(v)))
        }
        fields(values)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Inventory {
    pub owner: Option<String>,
    pub battery: bool,
    pub lid: bool,
    pub closed: Option<bool>,
    pub display: Option<Device>,
    pub devices: BTreeMap<String, Device>,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Level {
    Normal,
    Low,
    Critical,
}
pub fn level(percent: Option<u32>, threshold: u32) -> Level {
    match percent {
        Some(p) if p <= threshold => Level::Critical,
        Some(p) if p <= threshold + 10 => Level::Low,
        _ => Level::Normal,
    }
}
impl Inventory {
    pub fn level(&self, threshold: u32) -> Level {
        if !self.battery {
            return Level::Normal;
        }
        // As in Xfce, keep running while any system battery has a better
        // charge. A missing estimate cannot justify automatic shutdown.
        let mut best = None;
        for d in self.devices.values().filter(|d| d.system()) {
            if !matches!(d.state, 2 | 3 | 6) || d.percent.is_none() {
                return Level::Normal;
            }
            best = best.max(d.percent);
        }
        level(best, threshold)
    }
    pub fn read(bus: &mut Bus) -> io::Result<Self> {
        let Some(id) = owner(bus, UPOWER)? else {
            return Ok(Self::default());
        };
        let reply = call(bus, &id, ROOT, UPOWER, "EnumerateDevices", vec![])?;
        let [
            B::Array {
                element_signature,
                values,
            },
        ] = reply.as_slice()
        else {
            return Err(invalid("device path list"));
        };
        if element_signature != "o" || values.len() > 256 {
            return Err(invalid("invalid device inventory"));
        }
        let start = Instant::now();
        let mut devices = BTreeMap::new();
        let mut online = false;
        for path in values {
            let B::ObjectPath(path) = path else {
                return Err(invalid("device path"));
            };
            if !path.starts_with("/org/freedesktop/UPower/devices/") {
                return Err(invalid("device outside UPower namespace"));
            }
            if devices.contains_key(path) {
                continue;
            }
            if start.elapsed() > Duration::from_secs(2) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let data = get_all(bus, &id, path, DEVICE)?;
            let d = Device::parse(path.clone(), &data)?;
            if d.kind == 1 && matches!(dict(&data)?.get("Online"), Some(B::Bool(true))) {
                online = true
            }
            devices.insert(path.clone(), d);
        }
        // UPower's aggregate is for presentation only. Never count it as
        // another physical supply when deciding on critical power actions.
        let display = call(bus, &id, ROOT, UPOWER, "GetDisplayDevice", vec![])
            .ok()
            .and_then(|r| {
                let [B::ObjectPath(path)] = r.as_slice() else {
                    return None;
                };
                if !path.starts_with("/org/freedesktop/UPower/devices/") {
                    return None;
                }
                Device::parse(path.clone(), &get_all(bus, &id, path, DEVICE).ok()?)
                    .ok()
                    .filter(|d| d.present && matches!(d.kind, 2 | 3))
            });
        let status = get_all(bus, &id, ROOT, UPOWER)?;
        let properties = dict(&status)?;
        let Some(B::Bool(battery)) = properties.get("OnBattery") else {
            return Err(invalid("missing OnBattery"));
        };
        let lid = matches!(properties.get("LidIsPresent"), Some(B::Bool(true)));
        check(bus, UPOWER, &id)?;
        Ok(Self {
            owner: Some(id),
            battery: *battery && !online,
            lid,
            closed: match properties.get("LidIsClosed") {
                Some(B::Bool(v)) if lid => Some(*v),
                _ => None,
            },
            display,
            devices,
        })
    }
}

#[derive(Default)]
pub struct ProfileSelection {
    pub choices: Vec<String>,
    // A rejected write is not replayed on every PropertiesChanged or battery update.
    attempt: Option<(String, String, bool)>,
    pub active: Option<String>,
}
impl ProfileSelection {
    pub fn refresh(
        &mut self,
        bus: &mut Bus,
        policy: &Policy,
        inventory: &Inventory,
    ) -> io::Result<()> {
        self.choices.clear();
        self.active = None;
        if inventory.owner.is_none() {
            self.attempt = None;
            return Ok(());
        }
        for (service, path) in PROFILES {
            let Some(id) = owner(bus, service)? else {
                continue;
            };
            let properties = get_all(bus, &id, path, service)?;
            let map = dict(&properties)?;
            let target = if inventory.battery {
                &policy.battery
            } else {
                &policy.ac
            };
            let Some(B::Array {
                element_signature,
                values,
            }) = map.get("Profiles")
            else {
                return Err(invalid("profile list"));
            };
            if element_signature != "a{sv}" {
                return Err(invalid("profile signature"));
            }
            let mut available = false;
            for profile in values {
                if let Some(B::String(name)) = dict(profile)?.get("Profile") {
                    if name.len() <= 128 && !name.is_empty() {
                        self.choices.push(name.clone());
                    }
                }
                if matches!(dict(profile)?.get("Profile"),Some(B::String(name)) if name==target) {
                    available = true
                }
            }
            check(bus, service, &id)?;
            let Some(B::String(current)) = map.get("ActiveProfile") else {
                return Err(invalid("current profile"));
            };
            self.active = Some(current.clone());
            // Respect temporary profile holds and providers that expose
            // performance but currently inhibit selecting it.
            let held = matches!(map.get("ActiveProfileHolds"), Some(B::Array { values, .. }) if !values.is_empty());
            let inhibited = target == "performance"
                && matches!(map.get("PerformanceInhibited"), Some(B::String(reason)) if !reason.is_empty());
            if !available || held || inhibited {
                self.attempt = None;
                return Ok(());
            }
            let key = (id.clone(), target.clone(), inventory.battery);
            if self.attempt.as_ref() == Some(&key) {
                return Ok(());
            }
            self.attempt = Some(key);
            if current != target {
                let reply = call(
                    bus,
                    &id,
                    path,
                    PROPERTIES,
                    "Set",
                    vec![
                        text(service),
                        text("ActiveProfile"),
                        B::Variant(Box::new(text(target))),
                    ],
                )?;
                if !reply.is_empty() {
                    return Err(invalid("profile change reply"));
                }
                check(bus, service, &id)?;
                let confirmed = get_all(bus, &id, path, service)?;
                check(bus, service, &id)?;
                let properties = dict(&confirmed)?;
                let Some(B::String(selected)) = properties.get("ActiveProfile") else {
                    return Err(invalid("missing active profile after change"));
                };
                self.active = Some(selected.clone());
            }
            return Ok(());
        }
        self.attempt = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device(p: f64, state: u32) -> Device {
        Device::parse(
            "/battery".into(),
            &fields([
                ("Type", B::U32(2)),
                ("IsPresent", B::Bool(true)),
                ("PowerSupply", B::Bool(true)),
                ("Percentage", B::Double(p)),
                ("State", B::U32(state)),
                ("TimeToFull", B::I64(3700)),
                ("TimeToEmpty", B::I64(0)),
            ]),
        )
        .unwrap()
    }
    #[test]
    fn estimates() {
        let charge = device(46.8, 1);
        assert_eq!(charge.icon, "battery-level-50-charging-symbolic");
        assert!(charge.description().contains("1 h 2 min"));
        assert_eq!(device(65., 2).seconds, None);
        assert_eq!(device(100., 4).icon, "battery-level-100-charged-symbolic");
        assert_eq!(device(f64::NAN, 0).percent, None);
        assert_eq!(duration(Some(29)), translated("Unknown time"));
        assert_eq!(duration(Some(30)), "1 min");
    }
    #[test]
    fn combined_supplies() {
        let mut i = Inventory {
            battery: true,
            ..Default::default()
        };
        for (v, l) in [
            (21., Level::Normal),
            (20., Level::Low),
            (10., Level::Critical),
        ] {
            i.devices.insert("a".into(), device(v, 2));
            assert_eq!(i.level(10), l);
        }
        i.devices.insert("b".into(), device(90., 2));
        assert_eq!(i.level(10), Level::Normal);
        i.devices.insert("b".into(), device(9., 2));
        assert_eq!(i.level(10), Level::Critical);
        i.battery = false;
        assert_eq!(i.level(10), Level::Normal);
    }
}

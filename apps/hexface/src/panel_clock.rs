//! Module: hexface.panel_clock
//! Purpose: Model clock modes, timezone abbreviations and discontinuity-aware presentation.
//! Created: 2026-12-07
//! Architecture: Installed SDK civil-time and managed surfaces supply primitives; bounded TZif
//! metadata and pure geometric faces remain application policy. Every tick observes wall time.

use crate::geometry::{PixelDimensions, PixelRect};
use crate::surface::{CpuSurface, RgbaPixel};
use std::io::{self, Read};
use std::time::Duration;

const MAX_ZONE_BYTES: usize = 1024 * 1024;
const TZ_HEADER: usize = 44;
const TYPE_BYTES: usize = 6;
const MAX_FACE_EDGE: u32 = 512;
const SECONDS_PER_MINUTE: i64 = 60;
const SECONDS_PER_HOUR: i64 = 3600;
const SECONDS_PER_DAY: i64 = 86400;
const HOURS_PER_HALF_DAY: i64 = 12;
const CLOCK_JUMP_SECONDS: i64 = 2;
const RESUME_GAP: Duration = Duration::from_secs(5);
const SEGMENTS: [u8; 10] = [
    0b1111110, 0b0110000, 0b1101101, 0b1111001, 0b0110011, 0b1011011, 0b1011111, 0b1110000,
    0b1111111, 0b1111011,
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClockMode {
    Analog,
    Binary,
    #[default]
    Digital,
    Fuzzy,
    Lcd,
}
impl ClockMode {
    pub const ALL: [Self; 5] = [
        Self::Analog,
        Self::Binary,
        Self::Digital,
        Self::Fuzzy,
        Self::Lcd,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Analog => "analog",
            Self::Binary => "binary",
            Self::Digital => "digital",
            Self::Fuzzy => "fuzzy",
            Self::Lcd => "lcd",
        }
    }
    pub fn parse(s: &str) -> io::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.key() == s)
            .ok_or_else(|| invalid("clock mode"))
    }
    pub fn graphical(self) -> bool {
        matches!(self, Self::Analog | Self::Binary | Self::Lcd)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockTime {
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}
impl ClockTime {
    pub fn at(seconds: i64, offset: i32, military: bool) -> Self {
        let s =
            (seconds.rem_euclid(SECONDS_PER_DAY) + i64::from(offset)).rem_euclid(SECONDS_PER_DAY);
        let mut hour = s / SECONDS_PER_HOUR;
        if !military {
            hour = hour.rem_euclid(HOURS_PER_HALF_DAY);
            if hour == 0 {
                hour = HOURS_PER_HALF_DAY;
            }
        }
        Self {
            hour: hour as u32,
            minute: (s / SECONDS_PER_MINUTE % SECONDS_PER_MINUTE) as u32,
            second: (s % SECONDS_PER_MINUTE) as u32,
        }
    }
    pub fn fuzzy(self, precision: u32) -> String {
        const HOURS: [&str; 12] = [
            "twelve", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
            "ten", "eleven",
        ];
        const PHRASES: [&str; 12] = [
            "o’clock",
            "five past",
            "ten past",
            "quarter past",
            "twenty past",
            "twenty-five past",
            "half past",
            "twenty-five to",
            "twenty to",
            "quarter to",
            "ten to",
            "five to",
        ];
        if precision == 2 {
            return [
                "Night",
                "Early morning",
                "Morning",
                "Almost noon",
                "Noon",
                "Afternoon",
                "Evening",
                "Late evening",
            ][(self.hour % 24 / 3) as usize]
                .into();
        }
        let step = if precision == 0 { 5 } else { 15 };
        let rounded = if precision == 1 {
            if self.minute > 6 {
                ((self.minute - 7) / 15 + 1) * 15
            } else {
                0
            }
        } else {
            ((self.minute + step / 2) / step) * step
        };
        let hour = (self.hour + u32::from(rounded >= 35)) % 12;
        let phrase = PHRASES[(rounded % 60 / 5) as usize];
        let hour = HOURS[hour as usize];
        if rounded % 60 == 0 {
            format!("{hour} {phrase}")
        } else {
            format!("{phrase} {hour}")
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockChange {
    Tick,
    WallJump,
    Resume,
}
#[derive(Default)]
pub struct ClockObserver {
    previous: Option<(i64, Duration)>,
}
impl ClockObserver {
    pub fn resumed(&mut self, wall: i64, elapsed: Duration) -> ClockChange {
        self.previous = Some((wall, elapsed));
        ClockChange::Resume
    }
    pub fn observe(&mut self, wall: i64, elapsed: Duration) -> ClockChange {
        let change = self
            .previous
            .map(|(old, at)| {
                let gap = elapsed.saturating_sub(at);
                let delta = wall.saturating_sub(old);
                if gap > RESUME_GAP {
                    ClockChange::Resume
                } else if (delta.saturating_sub(gap.as_secs() as i64)).unsigned_abs()
                    > CLOCK_JUMP_SECONDS as u64
                {
                    ClockChange::WallJump
                } else {
                    ClockChange::Tick
                }
            })
            .unwrap_or(ClockChange::Tick);
        self.previous = Some((wall, elapsed));
        change
    }
}

// TZif metadata supplements the SDK offset rules; table indices and byte counts are checked.
pub fn abbreviation(identifier: &str, seconds: i64, offset: i32) -> io::Result<String> {
    if identifier == "UTC" {
        return Ok("UTC".into());
    }
    let path = if identifier == "local" {
        std::env::var("TZ")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with('/') {
                    std::path::PathBuf::from(s)
                } else {
                    std::path::Path::new("/usr/share/zoneinfo").join(s.trim_start_matches(':'))
                }
            })
            .unwrap_or_else(|| "/etc/localtime".into())
    } else {
        std::path::Path::new("/usr/share/zoneinfo").join(identifier)
    };
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            if identifier == "local" {
                if let Ok(spec) = std::env::var("TZ") {
                    if let Some(name) = posix_abbreviation(spec.trim_start_matches(':'), offset) {
                        return Ok(name);
                    }
                }
            }
            return Err(error);
        }
    };
    if file.metadata()?.len() > MAX_ZONE_BYTES as u64 {
        return Err(invalid("zone byte limit"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_ZONE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    tzif_abbreviation(&bytes, seconds, offset)
}
pub fn posix_abbreviation(spec: &str, offset: i32) -> Option<String> {
    if spec.len() > 128 {
        return None;
    }
    fn name(rest: &mut &str) -> Option<String> {
        if let Some(s) = rest.strip_prefix('<') {
            let end = s.find('>')?;
            let name = s[..end].to_owned();
            *rest = &s[end + 1..];
            Some(name)
        } else {
            let end = rest
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            if end < 3 {
                return None;
            }
            let name = rest[..end].to_owned();
            *rest = &rest[end..];
            Some(name)
        }
    }
    let mut rest = spec;
    let standard = name(&mut rest)?;
    let sign = if let Some(s) = rest.strip_prefix('-') {
        rest = s;
        -1
    } else {
        rest = rest.strip_prefix('+').unwrap_or(rest);
        1
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != ':')
        .unwrap_or(rest.len());
    let values = rest[..end]
        .split(':')
        .map(str::parse::<i32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if values.is_empty()
        || values.len() > 3
        || values[0] > 24
        || values.iter().skip(1).any(|n| *n >= 60)
    {
        return None;
    }
    let standard_offset = -sign
        * (values[0] * 3600
            + values.get(1).copied().unwrap_or(0) * 60
            + values.get(2).copied().unwrap_or(0));
    rest = &rest[end..];
    if offset == standard_offset {
        Some(standard)
    } else {
        name(&mut rest)
    }
}

pub fn tzif_abbreviation(bytes: &[u8], seconds: i64, offset: i32) -> io::Result<String> {
    fn count(b: &[u8], at: usize) -> io::Result<usize> {
        Ok(u32::from_be_bytes(
            b.get(at..at + 4)
                .ok_or_else(|| invalid("TZif count"))?
                .try_into()
                .unwrap(),
        ) as usize)
    }
    fn block(b: &[u8], at: usize, width: usize) -> io::Result<(usize, usize, usize, usize, usize)> {
        if b.get(at..at + 4) != Some(b"TZif") {
            return Err(invalid("TZif header"));
        }
        let gmt = count(b, at + 20)?;
        let standard = count(b, at + 24)?;
        let leaps = count(b, at + 28)?;
        let transitions = count(b, at + 32)?;
        let types = count(b, at + 36)?;
        let chars = count(b, at + 40)?;
        let start = at + TZ_HEADER;
        let end = start
            .checked_add(
                transitions
                    .checked_mul(width + 1)
                    .ok_or_else(|| invalid("TZif bound"))?,
            )
            .and_then(|n| n.checked_add(types * TYPE_BYTES))
            .and_then(|n| n.checked_add(chars))
            .and_then(|n| n.checked_add(leaps * (width + 4)))
            .and_then(|n| n.checked_add(gmt + standard))
            .filter(|n| *n <= b.len())
            .ok_or_else(|| invalid("TZif block"))?;
        Ok((start, transitions, types, chars, end))
    }
    let mut width = 4;
    let mut info = block(bytes, 0, width)?;
    if bytes
        .get(4)
        .is_some_and(|b| matches!(b, b'2' | b'3' | b'4'))
    {
        width = 8;
        info = block(bytes, info.4, width)?;
    }
    let (start, transitions, types, chars, _) = info;
    if types == 0 {
        return Err(invalid("TZif no types"));
    }
    let indices = start + transitions * width;
    let type_start = indices + transitions;
    let names = type_start + types * TYPE_BYTES;
    let mut selected = 0;
    for index in 0..transitions {
        let t = &bytes[start + index * width..start + (index + 1) * width];
        let t = if width == 8 {
            i64::from_be_bytes(t.try_into().unwrap())
        } else {
            i64::from(i32::from_be_bytes(t.try_into().unwrap()))
        };
        if t <= seconds {
            selected = usize::from(bytes[indices + index]);
        } else {
            break;
        }
    }
    if selected >= types {
        return Err(invalid("TZif type index"));
    }
    let get_offset = |index: usize| {
        i32::from_be_bytes(
            bytes[type_start + index * TYPE_BYTES..type_start + index * TYPE_BYTES + 4]
                .try_into()
                .unwrap(),
        )
    };
    if get_offset(selected) != offset {
        selected = (0..transitions)
            .rev()
            .map(|i| usize::from(bytes[indices + i]))
            .find(|i| *i < types && get_offset(*i) == offset)
            .or_else(|| (0..types).rev().find(|i| get_offset(*i) == offset))
            .ok_or_else(|| invalid("TZif offset metadata"))?;
    }
    let index = usize::from(bytes[type_start + selected * TYPE_BYTES + 5]);
    if index >= chars {
        return Err(invalid("TZif abbreviation index"));
    }
    let value = &bytes[names + index..names + chars];
    let end = value
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| invalid("TZif abbreviation end"))?;
    let value =
        std::str::from_utf8(&value[..end]).map_err(|_| invalid("TZif abbreviation encoding"))?;
    if value.len() > 64 || value.chars().any(char::is_control) {
        return Err(invalid("TZif abbreviation"));
    }
    Ok(value.into())
}

pub fn face(
    mode: ClockMode,
    mut time: ClockTime,
    edge: u32,
    seconds: bool,
) -> io::Result<CpuSurface> {
    if !seconds {
        time.second = 0;
    }
    let edge = edge.clamp(8, MAX_FACE_EDGE);
    let width = if mode == ClockMode::Lcd {
        edge * (if seconds { 4 } else { 3 })
    } else {
        edge
    };
    let mut surface = CpuSurface::new(
        PixelDimensions::new(width, edge).map_err(io::Error::other)?,
        RgbaPixel::new(0, 0, 0, 0),
    )
    .map_err(io::Error::other)?;
    let ink = RgbaPixel::new(32, 40, 48, 255);
    let dim = RgbaPixel::new(100, 120, 130, 55);
    let rect = |s: &mut CpuSurface, x: i64, y: i64, w: u32, h: u32, color| {
        if let Ok(r) = PixelRect::new(x, y, w, h) {
            s.fill_rect(r, color);
        }
    };
    match mode {
        ClockMode::Analog => {
            let center = f64::from(edge) / 2.0;
            let radius = center - 2.0;
            let line = |s: &mut CpuSurface, a: f64, length: f64, width: u32| {
                let angle = a * std::f64::consts::TAU - std::f64::consts::FRAC_PI_2;
                for n in 0..=(length * 2.0) as u32 {
                    let r = f64::from(n) / 2.0;
                    rect(
                        s,
                        (center + r * angle.cos()) as i64,
                        (center + r * angle.sin()) as i64,
                        width,
                        width,
                        ink,
                    );
                }
            };
            for n in 0..12 {
                let a = f64::from(n) * std::f64::consts::TAU / 12.0;
                rect(
                    &mut surface,
                    (center + radius * a.cos()) as i64,
                    (center + radius * a.sin()) as i64,
                    2,
                    2,
                    ink,
                );
            }
            line(
                &mut surface,
                (f64::from(time.hour % 12) + f64::from(time.minute) / 60.0) / 12.0,
                radius * 0.55,
                2,
            );
            line(
                &mut surface,
                (f64::from(time.minute) + f64::from(time.second) / 60.0) / 60.0,
                radius * 0.8,
                2,
            );
            if seconds {
                line(&mut surface, f64::from(time.second) / 60.0, radius * 0.9, 1);
            }
        }
        ClockMode::Binary => {
            let columns = if seconds { 3 } else { 2 };
            let cell = (edge / 7).max(1);
            for (column, value) in [time.hour, time.minute, time.second]
                .into_iter()
                .take(columns)
                .enumerate()
            {
                for bit in 0..6 {
                    let color = if value & (1 << bit) != 0 { ink } else { dim };
                    rect(
                        &mut surface,
                        (column as u32 * (edge / columns as u32) + 1) as i64,
                        ((5 - bit) * cell + 1) as i64,
                        cell,
                        cell,
                        color,
                    );
                }
            }
        }
        ClockMode::Lcd => {
            let text = if seconds {
                format!("{:02}{:02}{:02}", time.hour, time.minute, time.second)
            } else {
                format!("{:02}{:02}", time.hour, time.minute)
            };
            let digit_w = width / (text.len() as u32 + 1);
            let thick = (edge / 10).max(1);
            let h = edge / 2 - thick;
            let w = digit_w.saturating_sub(thick * 2).max(1);
            for (index, digit) in text.bytes().enumerate() {
                let x = index as u32 * digit_w + thick;
                let mask = SEGMENTS[(digit - b'0') as usize];
                let geometry = [
                    (x, 0, w, thick),
                    (x + w, thick, thick, h),
                    (x + w, edge / 2, thick, h),
                    (x, edge - thick, w, thick),
                    (x.saturating_sub(thick), edge / 2, thick, h),
                    (x.saturating_sub(thick), thick, thick, h),
                    (x, edge / 2 - thick / 2, w, thick),
                ];
                for (bit, (x, y, w, h)) in geometry.into_iter().enumerate() {
                    rect(
                        &mut surface,
                        i64::from(x),
                        i64::from(y),
                        w,
                        h,
                        if mask & (1 << (6 - bit)) != 0 {
                            ink
                        } else {
                            dim
                        },
                    );
                }
            }
        }
        _ => return Err(invalid("text clock mode has no geometric face")),
    }
    Ok(surface)
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub struct SleepMonitor {
    available: std::sync::Arc<std::sync::atomic::AtomicBool>,
    generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl SleepMonitor {
    pub fn connect(address: Option<String>) -> io::Result<Self> {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64},
        };
        let generation = Arc::new(AtomicU64::new(0));
        let observed = generation.clone();
        let available = Arc::new(AtomicBool::new(false));
        let ready = available.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("hexface-clock-resume".into())
            .spawn(move || resume_monitor_loop(address, observed, ready, stopping))?;
        Ok(Self {
            available,
            generation,
            stop,
            thread: Some(thread),
        })
    }
    pub fn available(&self) -> bool {
        self.available.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Relaxed)
    }
}
impl Drop for SleepMonitor {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

const LOGIN_SERVICE: &str = "org.freedesktop.login1";
const LOGIN_INTERFACE: &str = "org.freedesktop.login1.Manager";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const RESUME_POLL: Duration = Duration::from_millis(50);

fn resume_monitor_loop(
    address: Option<String>,
    generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    available: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    while !stop.load(Ordering::Relaxed) {
        let _ = resume_connection(address.as_deref(), &generation, &available, &stop);
        available.store(false, Ordering::Relaxed);
        if !stop.load(Ordering::Relaxed) {
            std::thread::park_timeout(Duration::from_secs(1));
        }
    }
}
fn resume_connection(
    address: Option<&str>,
    generation: &std::sync::atomic::AtomicU64,
    available: &std::sync::atomic::AtomicBool,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<(), crate::desktop_bus::DesktopBusError> {
    use crate::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
    use std::sync::atomic::Ordering;
    let mut bus = match address {
        Some(a) => DesktopBusConnection::connect_address(a)?,
        None => DesktopBusConnection::connect_system()?,
    };
    bus.add_match("type='signal',interface='org.freedesktop.login1.Manager',member='PrepareForSleep',path='/org/freedesktop/login1'")?;
    bus.add_match("type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.login1'")?;
    let mut owner = bus.get_name_owner(LOGIN_SERVICE).ok();
    available.store(owner.is_some(), Ordering::Relaxed);
    while !stop.load(Ordering::Relaxed) {
        let mut messages = bus.take_pending();
        if let Some(message) = bus.receive(RESUME_POLL)? {
            messages.push(message);
        }
        for message in messages {
            if message.kind != BusMessageKind::Signal {
                continue;
            }
            if message.sender.as_deref() == Some("org.freedesktop.DBus")
                && message.interface.as_deref() == Some("org.freedesktop.DBus")
                && message.member.as_deref() == Some("NameOwnerChanged")
            {
                if let [BusValue::String(name), _, BusValue::String(new)] = message.body.as_slice()
                {
                    if name == LOGIN_SERVICE {
                        owner = (!new.is_empty()).then(|| new.clone());
                        available.store(owner.is_some(), Ordering::Relaxed);
                    }
                }
            }
            if owner.is_some()
                && owner.as_deref() == message.sender.as_deref()
                && message.interface.as_deref() == Some(LOGIN_INTERFACE)
                && message.path.as_deref() == Some(LOGIN_PATH)
                && message.member.as_deref() == Some("PrepareForSleep")
                && message.body == [BusValue::Bool(false)]
            {
                generation.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

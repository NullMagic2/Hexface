//! Module: hexface.hex_desktop.thumbnails
//! Purpose: Negotiate bounded Thumbnailer1 queues and qualify ready cache images.
//! Created: 2026-12-09
//! Architecture: Called only by the joined file worker. Unique owners, unreused handles,
//! current file revisions and exact signal shapes fence optional results. Missing services
//! and malformed cache data leave ordinary icons; no cached file is directly deleted here.
use super::icon_metadata::{self as metadata, Item, Stamp};
use crate::{
    desktop_bus::{BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection},
    image::ImagePixels,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
pub const SERVICE: &str = "org.freedesktop.thumbnails.Thumbnailer1";
pub const PATH: &str = "/org/freedesktop/thumbnails/Thumbnailer1";
const CACHE: &str = "org.freedesktop.thumbnails.Cache1";
const WAIT: Duration = Duration::from_millis(400);
const BATCH: usize = 32;
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
fn array(values: impl IntoIterator<Item = String>) -> B {
    B::Array {
        element_signature: "s".into(),
        values: values.into_iter().map(B::String).collect(),
    }
}
fn strings(value: &B) -> io::Result<Vec<String>> {
    match value {
        B::Array {
            element_signature,
            values,
        } if element_signature == "s" && values.len() <= 4096 => values
            .iter()
            .map(|v| match v {
                B::String(s) if s.len() <= 16384 && !s.contains('\0') => Ok(s.clone()),
                _ => Err(bad("Thumbnail string array element")),
            })
            .collect(),
        _ => Err(bad("Thumbnail string array signature")),
    }
}
fn returned(m: BusMessage) -> io::Result<Vec<B>> {
    if m.kind != K::MethodReturn {
        return Err(bad(format!(
            "Thumbnail service rejected: {:?}",
            m.error_name
        )));
    }
    Ok(m.body)
}
fn call(
    bus: &mut DesktopBusConnection,
    dest: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: Vec<B>,
) -> io::Result<Vec<B>> {
    returned(
        bus.call_timeout(dest, path, interface, member, body, WAIT)
            .map_err(bad)?,
    )
}
fn owner(bus: &mut DesktopBusConnection, name: &str) -> io::Result<String> {
    let body = call(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
        vec![B::String(name.into())],
    )?;
    match body.as_slice() {
        [B::String(s)] if s.starts_with(':') => Ok(s.clone()),
        _ => Err(bad("Thumbnail owner reply")),
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub uri: String,
    pub path: PathBuf,
    pub mime: String,
    pub stamp: Stamp,
    pub target: Option<Stamp>,
}
impl Input {
    pub fn from_item(i: &Item) -> Option<Self> {
        if i.directory {
            return None;
        }
        Some(Self {
            uri: i.uri.clone(),
            path: i.path.clone()?,
            mime: i.mime.clone(),
            stamp: i.stamp.clone()?,
            target: i.target_stamp.clone(),
        })
    }
    fn current(&self) -> bool {
        Stamp::at(&self.path) == Some(self.stamp.clone())
            && std::fs::metadata(&self.path).ok().map(|m| Stamp::of(&m)) == self.target
    }
}
struct Cached {
    path: PathBuf,
    stamp: Stamp,
    target: Option<Stamp>,
    pixels: Arc<ImagePixels>,
}
pub struct Client {
    address: Option<String>,
    poisoned_owner: Option<String>,
    home: PathBuf,
    cache: PathBuf,
    bus: Option<DesktopBusConnection>,
    owner: Option<String>,
    supported: BTreeSet<(String, String)>,
    flavor: String,
    raster_edge: u32,
    scheduler: String,
    desired: BTreeMap<String, Input>,
    jobs: BTreeMap<u32, BTreeSet<String>>,
    seen: BTreeSet<u32>,
    submitted: BTreeSet<String>,
    images: BTreeMap<String, Cached>,
    due: Option<Instant>,
    retry: Instant,
    pub error: Option<String>,
    pub ignored: u64,
    pub queues: u64,
    pub dequeues: u64,
    pub deletions: u64,
}
impl Client {
    pub fn new(home: PathBuf, cache: PathBuf) -> Self {
        Self {
            address: None,
            poisoned_owner: None,
            home,
            cache,
            bus: None,
            owner: None,
            supported: BTreeSet::new(),
            flavor: "normal".into(),
            raster_edge: super::assets::DEFAULT_ICON_EDGE,
            scheduler: "default".into(),
            desired: BTreeMap::new(),
            jobs: BTreeMap::new(),
            seen: BTreeSet::new(),
            submitted: BTreeSet::new(),
            images: BTreeMap::new(),
            due: None,
            retry: Instant::now(),
            error: None,
            ignored: 0,
            queues: 0,
            dequeues: 0,
            deletions: 0,
        }
    }
    pub fn with_address(home: PathBuf, cache: PathBuf, address: String) -> Self {
        let mut client = Self::new(home, cache);
        client.address = Some(address);
        client
    }
    pub fn raster_edge(&mut self, edge: u32) -> io::Result<()> {
        if edge == 0 || edge > super::assets::MAX_ICON_RASTER_EDGE {
            return Err(bad("Thumbnail raster outside budget"));
        }
        if edge != self.raster_edge {
            self.reset();
            self.raster_edge = edge;
            self.retry = Instant::now();
        }
        Ok(())
    }
    fn reset(&mut self) {
        self.dequeue();
        self.bus = None;
        self.owner = None;
        self.jobs.clear();
        self.seen.clear();
        self.submitted.clear();
        self.images.clear();
        self.supported.clear();
        self.retry = Instant::now() + Duration::from_secs(2);
        self.due = Some(Instant::now() + Duration::from_millis(300));
    }
    fn connect(&mut self) -> io::Result<()> {
        let mut bus = match &self.address {
            Some(address) => DesktopBusConnection::connect_address(address),
            None => DesktopBusConnection::connect_session(),
        }
        .map_err(bad)?;
        if owner(&mut bus, SERVICE).is_err() {
            let _ = call(
                &mut bus,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "StartServiceByName",
                vec![B::String(SERVICE.into()), B::U32(0)],
            );
        }
        let target = owner(&mut bus, SERVICE)?;
        if self.poisoned_owner.as_ref() == Some(&target) {
            return Err(bad(
                "Thumbnail owner reused retired handles; waiting for replacement",
            ));
        }
        bus.add_match(&format!(
            "type='signal',sender='{target}',path='{PATH}',interface='{SERVICE}'"
        ))
        .map_err(bad)?;
        let result = call(&mut bus, &target, PATH, SERVICE, "GetSupported", vec![])?;
        let [schemes, mimes] = result.as_slice() else {
            return Err(bad("Thumbnail GetSupported reply"));
        };
        let schemes = strings(schemes)?;
        let mimes = strings(mimes)?;
        if schemes.len() != mimes.len() {
            return Err(bad("Thumbnail support arrays differ"));
        }
        self.supported = schemes.into_iter().zip(mimes).collect();
        let result = call(&mut bus, &target, PATH, SERVICE, "GetFlavors", vec![])?;
        let [flavors] = result.as_slice() else {
            return Err(bad("Thumbnail GetFlavors reply"));
        };
        let flavors = strings(flavors)?;
        let sizes = [
            ("normal", 128),
            ("large", 256),
            ("x-large", 512),
            ("xx-large", 1024),
        ];
        self.flavor = sizes
            .iter()
            .find(|(name, edge)| {
                *edge >= self.raster_edge.max(256) && flavors.iter().any(|f| f == name)
            })
            .or_else(|| {
                sizes
                    .iter()
                    .rev()
                    .find(|(name, _)| flavors.iter().any(|f| f == name))
            })
            .ok_or_else(|| bad("No supported standard thumbnail flavor"))?
            .0
            .into();
        let result = call(&mut bus, &target, PATH, SERVICE, "GetSchedulers", vec![])?;
        let [schedulers] = result.as_slice() else {
            return Err(bad("Thumbnail GetSchedulers reply"));
        };
        let schedulers = strings(schedulers)?;
        self.scheduler = if schedulers.iter().any(|s| s == "default") {
            String::from("default")
        } else {
            schedulers
                .first()
                .cloned()
                .filter(|s| !s.is_empty() && s.len() < 256)
                .ok_or_else(|| bad("Thumbnail scheduler unavailable"))?
        };
        if owner(&mut bus, SERVICE)? != target {
            return Err(bad("Thumbnail owner changed during negotiation"));
        }
        self.owner = Some(target);
        self.bus = Some(bus);
        self.error = None;
        Ok(())
    }
    fn dequeue(&mut self) {
        if let (Some(bus), Some(target)) = (self.bus.as_mut(), self.owner.as_ref()) {
            for h in self.jobs.keys() {
                let _ = call(bus, target, PATH, SERVICE, "Dequeue", vec![B::U32(*h)]);
                self.dequeues += 1;
            }
        }
        self.jobs.clear();
    }
    fn delete(&mut self, uris: &[String]) {
        let Some(bus) = self.bus.as_mut() else {
            return;
        };
        let Ok(target) = owner(bus, CACHE) else {
            return;
        };
        for batch in uris.chunks(BATCH) {
            if call(
                bus,
                &target,
                "/org/freedesktop/thumbnails/Cache1",
                CACHE,
                "Delete",
                vec![array(batch.iter().cloned())],
            )
            .is_ok()
            {
                self.deletions += batch.len() as u64;
            }
        }
    }
    pub fn update(&mut self, inputs: Vec<Input>, check: impl Fn() -> bool) -> io::Result<()> {
        if inputs.len() > 512
            || inputs
                .iter()
                .any(|i| !i.path.is_absolute() || i.uri.len() > 16384)
        {
            return Err(bad("Thumbnail inventory bound"));
        }
        let desired = inputs
            .into_iter()
            .map(|i| (i.uri.clone(), i))
            .collect::<BTreeMap<_, _>>();
        if desired != self.desired {
            let removed = self
                .desired
                .keys()
                .filter(|u| !desired.contains_key(*u))
                .cloned()
                .collect::<Vec<_>>();
            self.dequeue();
            if check() {
                self.delete(&removed);
            }
            self.images
                .retain(|uri, _| desired.get(uri) == self.desired.get(uri));
            self.desired = desired;
            self.submitted = self.images.keys().cloned().collect();
            self.due = Some(Instant::now() + Duration::from_millis(300));
        }
        if !check() {
            self.dequeue();
            return Ok(());
        }
        if self.bus.is_none() {
            if Instant::now() < self.retry {
                return Ok(());
            }
            if let Err(e) = self.connect() {
                self.error = Some(e.to_string());
                self.reset();
                return Ok(());
            }
        }
        let result = self.tick(&check);
        if let Err(e) = result {
            self.error = Some(e.to_string());
            self.reset();
        }
        Ok(())
    }
    fn tick(&mut self, check: &impl Fn() -> bool) -> io::Result<()> {
        let bus = self.bus.as_mut().unwrap();
        if owner(bus, SERVICE)?.as_str() != self.owner.as_deref().unwrap() {
            return Err(bad("Thumbnail service owner replaced"));
        }
        let mut messages = bus.take_pending();
        for _ in 0..64 {
            let Some(m) = bus.receive(Duration::ZERO).map_err(bad)? else {
                break;
            };
            messages.push(m);
        }
        for message in messages {
            self.signal(message, check)?;
        }
        self.images.retain(|uri, c| {
            self.desired.get(uri).is_some_and(Input::current)
                && Stamp::at(&c.path) == Some(c.stamp.clone())
                && std::fs::metadata(&c.path).ok().map(|m| Stamp::of(&m)) == c.target
        });
        if self.due.is_some_and(|t| Instant::now() >= t) && check() {
            self.due = None;
            let waiting = self
                .desired
                .values()
                .filter(|i| {
                    !self.submitted.contains(&i.uri)
                        && self.supported.contains(&("file".into(), i.mime.clone()))
                        && i.current()
                })
                .cloned()
                .collect::<Vec<_>>();
            for batch in waiting.chunks(BATCH) {
                if !check() {
                    self.dequeue();
                    break;
                }
                let bus = self.bus.as_mut().unwrap();
                let target = self.owner.as_ref().unwrap();
                if owner(bus, SERVICE)? != *target {
                    return Err(bad("Thumbnail owner changed before Queue"));
                }
                let result = call(
                    bus,
                    target,
                    PATH,
                    SERVICE,
                    "Queue",
                    vec![
                        array(batch.iter().map(|i| i.uri.clone())),
                        array(batch.iter().map(|i| i.mime.clone())),
                        B::String(self.flavor.clone()),
                        B::String(self.scheduler.clone()),
                        B::U32(0),
                    ],
                )?;
                let [B::U32(handle)] = result.as_slice() else {
                    return Err(bad("Thumbnail Queue handle reply"));
                };
                if *handle == 0 || self.seen.len() >= 4096 || !self.seen.insert(*handle) {
                    self.poisoned_owner = self.owner.clone();
                    return Err(bad("Thumbnail handle reused or exhausted"));
                }
                self.queues += 1;
                self.jobs
                    .insert(*handle, batch.iter().map(|i| i.uri.clone()).collect());
                self.submitted.extend(batch.iter().map(|i| i.uri.clone()));
                if !check() {
                    self.dequeue();
                    break;
                }
            }
        }
        Ok(())
    }
    fn signal(&mut self, message: BusMessage, check: &impl Fn() -> bool) -> io::Result<()> {
        if message.kind != K::Signal
            || message.sender.as_deref() != self.owner.as_deref()
            || message.path.as_deref() != Some(PATH)
            || message.interface.as_deref() != Some(SERVICE)
            || !check()
        {
            self.ignored += 1;
            return Ok(());
        }
        let Some(B::U32(handle)) = message.body.first() else {
            self.ignored += 1;
            return Ok(());
        };
        let Some(job) = self.jobs.get(handle).cloned() else {
            self.ignored += 1;
            return Ok(());
        };
        match (message.member.as_deref(), message.body.as_slice()) {
            (Some("Ready"), [B::U32(_), uris]) => {
                let Ok(uris) = strings(uris) else {
                    self.ignored += 1;
                    return Ok(());
                };
                for uri in uris {
                    if !job.contains(&uri) {
                        self.ignored += 1;
                        continue;
                    }
                    let Some(input) = self.desired.get(&uri).filter(|i| i.current()) else {
                        continue;
                    };
                    match cached(&self.home, &self.cache, &self.flavor, input) {
                        Ok((path, stamp, target, pixels)) => {
                            if check() && input.current() {
                                let cost = pixels.surface().pixels().len() * 4;
                                let used = self
                                    .images
                                    .iter()
                                    .filter(|(u, _)| **u != uri)
                                    .map(|(_, i)| i.pixels.surface().pixels().len() * 4)
                                    .sum::<usize>();
                                if used + cost <= 128 * 1024 * 1024 {
                                    self.images.insert(
                                        uri,
                                        Cached {
                                            path,
                                            stamp,
                                            target,
                                            pixels,
                                        },
                                    );
                                } else {
                                    self.error = Some("Thumbnail raster cache byte bound".into());
                                }
                            }
                        }
                        Err(e) => {
                            self.images.remove(&uri);
                            self.error = Some(e.to_string());
                        }
                    }
                }
            }
            (Some("Finished"), [B::U32(_)]) => {
                self.jobs.remove(handle);
            }
            (Some("Error"), [B::U32(_), uris, B::I32(_), B::String(text)]) => {
                if let Ok(uris) = strings(uris) {
                    for uri in uris {
                        if job.contains(&uri) {
                            self.images.remove(&uri);
                        }
                    }
                    self.error = Some(metadata::text(text));
                } else {
                    self.ignored += 1;
                }
            }
            (Some("Started"), [B::U32(_)]) => (),
            _ => self.ignored += 1,
        }
        Ok(())
    }
    pub fn apply(&self, item: &mut Item) {
        if let Some(c) = self
            .images
            .get(&item.uri)
            .filter(|_| self.desired.get(&item.uri).is_some_and(Input::current))
        {
            // Source SVG previews use the original vector file, not a stale raster cache.
            let pixels = if item.mime == "image/svg+xml"
                || (item.mime.starts_with("image/")
                    && c.pixels
                        .dimensions()
                        .width()
                        .max(c.pixels.dimensions().height())
                        < self.raster_edge)
            {
                item.path
                    .as_ref()
                    .and_then(|p| metadata::custom_icon_at_edge(p, self.raster_edge).ok())
            } else {
                Some(c.pixels.clone())
            };
            if let Some(pixels) = pixels {
                item.custom = Some(pixels);
                item.dependencies
                    .push((c.path.clone(), Some(c.stamp.clone()), c.target.clone()));
            }
        }
    }
    pub fn observation(&self) -> super::capabilities::Observation {
        super::capabilities::Observation {available:if self.error.is_some(){Some(false)}else if self.owner.is_some() && !self.supported.is_empty(){Some(true)}else{None},owner:self.owner.clone(),reason:self.error.clone().unwrap_or_else(||if self.owner.is_some(){"Observed supported types, flavor and scheduler; current owner and per-file receipts still qualify every request".into()}else{"Thumbnail service has not been qualified".into()})}
    }
    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({"owner":self.owner,"flavor":self.flavor,"raster_edge":self.raster_edge,"scheduler":self.scheduler,"pending_handles":self.jobs.len(),"ready":self.images.len(),"queues":self.queues,"dequeues":self.dequeues,"cache_deletions":self.deletions,"ignored_signals":self.ignored,"error":self.error})
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.dequeue();
    }
}
pub fn cache_paths(home: &Path, cache: &Path, flavor: &str, uri: &str) -> io::Result<[PathBuf; 2]> {
    if !["normal", "large", "x-large", "xx-large"].contains(&flavor)
        || !home.is_absolute()
        || !cache.is_absolute()
    {
        return Err(bad("Thumbnail cache roots/flavor"));
    }
    let name = format!("{}.png", md5(uri.as_bytes()));
    Ok([
        cache.join("thumbnails").join(flavor).join(&name),
        home.join(".thumbnails").join(flavor).join(name),
    ])
}
fn cached(
    home: &Path,
    cache: &Path,
    flavor: &str,
    input: &Input,
) -> io::Result<(PathBuf, Stamp, Option<Stamp>, Arc<ImagePixels>)> {
    let paths = cache_paths(home, cache, flavor, &input.uri)?;
    let path = if paths[0].exists() {
        &paths[0]
    } else {
        &paths[1]
    };
    let stamp = Stamp::at(path).ok_or_else(|| bad("Thumbnail cache file missing"))?;
    let target = std::fs::metadata(path).ok().map(|m| Stamp::of(&m));
    let bytes = metadata::read(path, metadata::MAX_ICON_BYTES)?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(bad("Thumbnail cache must be PNG"));
    }
    let mut at = 8usize;
    while at + 12 <= bytes.len() {
        let n = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let end = at
            .checked_add(n + 12)
            .filter(|e| *e <= bytes.len())
            .ok_or_else(|| bad("Thumbnail PNG chunk bound"))?;
        if &bytes[at + 4..at + 8] == b"tEXt" {
            if let Some(split) = bytes[at + 8..at + 8 + n].iter().position(|b| *b == 0) {
                let key = &bytes[at + 8..at + 8 + split];
                let value = &bytes[at + 9 + split..at + 8 + n];
                if key == b"Thumb::URI" && value != input.uri.as_bytes() {
                    return Err(bad("Thumbnail URI metadata changed"));
                }
                if key == b"Thumb::MTime"
                    && std::str::from_utf8(value)
                        .ok()
                        .and_then(|s| s.parse::<i64>().ok())
                        != Some(input.target.as_ref().unwrap_or(&input.stamp).4)
                {
                    return Err(bad("Thumbnail mtime metadata changed"));
                }
            }
        }
        at = end;
    }
    let pixels = metadata::custom_icon(path)?;
    if Stamp::at(path) != Some(stamp.clone())
        || std::fs::metadata(path).ok().map(|m| Stamp::of(&m)) != target
        || !input.current()
    {
        return Err(bad("Thumbnail source/cache revision retired"));
    }
    Ok((path.clone(), stamp, target, pixels))
}
/// RFC 1321 MD5 identifies thumbnail filenames; it is not used as an integrity primitive.
pub fn md5(input: &[u8]) -> String {
    let mut bytes = input.to_vec();
    let bits = (bytes.len() as u64).wrapping_mul(8);
    bytes.push(128);
    while bytes.len() % 64 != 56 {
        bytes.push(0);
    }
    bytes.extend(bits.to_le_bytes());
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let shifts = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    for block in bytes.chunks_exact(64) {
        let mut words = [0u32; 16];
        for (i, w) in words.iter_mut().enumerate() {
            *w = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0).floor() as u32;
            let n = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(k)
                    .wrapping_add(words[g])
                    .rotate_left(shifts[i / 16][i % 4]),
            );
            a = d;
            d = c;
            c = b;
            b = n;
        }
        for (i, v) in [a, b, c, d].into_iter().enumerate() {
            h[i] = h[i].wrapping_add(v);
        }
    }
    h.into_iter()
        .flat_map(u32::to_le_bytes)
        .map(|b| format!("{b:02x}"))
        .collect()
}

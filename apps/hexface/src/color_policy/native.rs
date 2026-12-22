//! Module: hexface.color_policy.native
//! Purpose: Own atomic color-policy publication and generation-fenced native subscriptions.
//! Created: 2026-12-08
//! Architecture: A small exclusive SDK-authenticated wire lease atomically guards the selection
//! and root pointer. SDK-owned immutable windows carry bounded metadata and chunked ICC assets.
use super::*;
use crate::native_wire::{NativeWire, put16, put32};
use crate::x11::*;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
pub const POINTER: &[u8] = b"_HEXFACE_COLOR_POLICY";
pub const OBSERVER: &[u8] = b"_HEXFACE_COLOR_OBSERVER";
const CONFIG: &[u8] = b"_HEXFACE_COLOR_CONFIGURATION";
const METADATA: &[u8] = b"_HEXFACE_COLOR_SNAPSHOT";
const SERIAL: &[u8] = b"_HEXFACE_COLOR_SERIAL";
const SELECTION_PREFIX: &str = "_HEXFACE_COLOR_POLICY_S";
const CHUNK: usize = MAX_X11_PROPERTY_BYTES;
const MAX_METADATA: usize = 64 * 1024;
const MAX_CONFIG: usize = 4096;
const POLL: Duration = Duration::from_millis(250);
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const INTERN_ATOM: u8 = 16;
const CREATE_WINDOW: u8 = 1;
const DESTROY_WINDOW: u8 = 4;
const CHANGE_PROPERTY: u8 = 18;
const DELETE_PROPERTY: u8 = 19;
const GET_PROPERTY: u8 = 20;
const SET_SELECTION: u8 = 22;
const GET_SELECTION: u8 = 23;
const GET_FOCUS: u8 = 43;
const WINDOW_INPUT_OUTPUT: u16 = 1;
const FORMAT_WORD: u8 = 32;
const FORMAT_BYTE: u8 = 8;
const WORD_BYTES: usize = 4;
const POINTER_WORDS: usize = 5;
fn sdk<T, E: std::error::Error + Send + Sync + 'static>(r: Result<T, E>) -> io::Result<T> {
    r.map_err(io::Error::other)
}
fn atom(x: &mut X11Connection, name: &[u8]) -> io::Result<X11Atom> {
    sdk(x.intern_atom(&sdk(X11AtomName::new(name.to_vec()))?, false))?
        .ok_or_else(|| invalid("Missing color atom"))
}
fn connect(display: &str) -> io::Result<X11Connection> {
    sdk(X11Connection::connect(
        sdk(X11Display::parse(display))?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        IO_TIMEOUT,
    ))
}
fn bytes(
    x: &mut X11Connection,
    window: X11PeerWindow,
    property: X11Atom,
    kind: X11Atom,
    limit: usize,
    deadline: Instant,
) -> io::Result<Option<Vec<u8>>> {
    let mut result = Vec::new();
    let mut offset = 0;
    loop {
        if Instant::now() >= deadline {
            return Err(invalid("Color snapshot read deadline"));
        }
        let p = sdk(x.get_property(
            window,
            property,
            Some(kind),
            offset,
            (CHUNK / WORD_BYTES) as u32,
            false,
        ))?;
        let Some(data) = p.data else {
            if result.is_empty() {
                return Ok(None);
            }
            return Err(invalid("Color property disappeared"));
        };
        if p.property_type != Some(kind)
            || data.format() != FORMAT_BYTE
            || result.len() + data.encoded().len() + p.bytes_after as usize > limit
        {
            return Err(invalid("Color property type or byte limit"));
        }
        if data.encoded().is_empty() && p.bytes_after != 0 {
            return Err(invalid("Empty color property continuation"));
        }
        result.extend(data.encoded());
        if p.bytes_after == 0 {
            return Ok(Some(result));
        }
        if data.encoded().len() % WORD_BYTES != 0 {
            return Err(invalid("Unaligned color property continuation"));
        }
        offset += u32::try_from(data.encoded().len() / WORD_BYTES).map_err(io::Error::other)?;
    }
}
fn words(
    x: &mut X11Connection,
    window: X11PeerWindow,
    property: X11Atom,
    cardinal: X11Atom,
    max: usize,
) -> io::Result<Vec<u32>> {
    let p = sdk(x.get_property(window, property, Some(cardinal), 0, max as u32, false))?;
    let Some(data) = p.data else {
        return Ok(vec![]);
    };
    if p.property_type != Some(cardinal)
        || data.format() != FORMAT_WORD
        || p.bytes_after != 0
        || data.units() as usize > max
    {
        return Err(invalid("Invalid color pointer property"));
    }
    Ok(data
        .encoded()
        .chunks_exact(WORD_BYTES)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}
fn write_bytes(
    x: &mut X11Connection,
    window: X11Window,
    property: X11Atom,
    kind: X11Atom,
    data: &[u8],
) -> io::Result<()> {
    if data.is_empty() {
        sdk(x.change_property(
            window,
            property,
            kind,
            &sdk(X11PropertyData::from_bytes(vec![]))?,
        ))?;
        return Ok(());
    }
    for (i, chunk) in data.chunks(CHUNK).enumerate() {
        sdk(x.desktop_operation(X11DesktopOperation::Native(
            X11NativeDesktopOperation::PropertyChange {
                window,
                property,
                property_type: kind,
                mode: if i == 0 {
                    X11PropertyMode::Replace
                } else {
                    X11PropertyMode::Append
                },
                data: sdk(X11PropertyData::from_bytes(chunk.to_vec()))?,
            },
        )))?;
    }
    Ok(())
}
fn window(x: &mut X11Connection) -> io::Result<X11Window> {
    Ok(sdk(x.create_window(
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        },
        X11EventMask::DEFAULT,
    ))?
    .0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PolicyToken {
    pub owner: u32,
    pub snapshot: u32,
    pub revision: u64,
}
impl PolicyToken {
    pub fn words(self) -> Vec<u32> {
        vec![
            VERSION,
            self.owner,
            self.snapshot,
            self.revision as u32,
            (self.revision >> 32) as u32,
        ]
    }
    fn parse(w: &[u32]) -> io::Result<Self> {
        if w.len() != POINTER_WORDS || w[0] != VERSION || w[1] == 0 || w[2] == 0 {
            return Err(invalid("Invalid color policy token"));
        }
        let revision = u64::from(w[3]) | u64::from(w[4]) << 32;
        if revision == 0 {
            return Err(invalid("Zero color revision"));
        }
        Ok(Self {
            owner: w[1],
            snapshot: w[2],
            revision,
        })
    }
}
struct Lease {
    wire: NativeWire,
    owner: u32,
    selection: u32,
    pointer: u32,
    serial: u32,
    cardinal: u32,
    lost: bool,
    gamma: super::calibration::GammaManager,
    external: super::external::ExternalPublisher,
}
impl Lease {
    fn intern(wire: &mut NativeWire, name: &[u8]) -> io::Result<u32> {
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name);
        wire.request(INTERN_ATOM, 0, b)?.u32(8)
    }
    fn owner(&mut self) -> io::Result<u32> {
        self.wire
            .request(GET_SELECTION, 0, self.selection.to_le_bytes().to_vec())?
            .u32(8)
    }
    fn property(
        &mut self,
        window: u32,
        property: u32,
        kind: u32,
        format: u8,
        data: &[u8],
    ) -> io::Result<()> {
        let mut b = Vec::new();
        for w in [window, property, kind] {
            put32(&mut b, w);
        }
        b.extend([format, 0, 0, 0]);
        put32(&mut b, (data.len() / (usize::from(format) / 8)) as u32);
        b.extend(data);
        self.wire.send(CHANGE_PROPERTY, 0, b)?;
        Ok(())
    }
    fn root_words(&mut self, property: u32, max: usize) -> io::Result<Vec<u32>> {
        let mut b = Vec::new();
        for w in [self.wire.root, property, self.cardinal, 0, max as u32] {
            put32(&mut b, w);
        }
        let r = self.wire.request(GET_PROPERTY, 0, b)?;
        if r.u32(8)? == 0 {
            return Ok(vec![]);
        }
        let count = r.u32(16)? as usize;
        if r.0[1] != FORMAT_WORD || r.u32(8)? != self.cardinal || r.u32(12)? != 0 || count > max {
            return Err(invalid("Invalid native color serial"));
        }
        (0..count).map(|i| r.u32(32 + i * WORD_BYTES)).collect()
    }
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        self.wire.batch_deadline = Some(Instant::now() + IO_TIMEOUT);
        self.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = f(self);
        let release = self
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.wire.request(GET_FOCUS, 0, vec![]).map(drop));
        self.wire.batch_deadline = None;
        let value = result?;
        release?;
        Ok(value)
    }
    fn claim(display: &str, config: &Path) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        let selection_name = format!("{SELECTION_PREFIX}{}", wire.screen);
        let selection = Self::intern(&mut wire, selection_name.as_bytes())?;
        let pointer = Self::intern(&mut wire, POINTER)?;
        let serial = Self::intern(&mut wire, SERIAL)?;
        let cardinal = Self::intern(&mut wire, b"CARDINAL")?;
        let string = Self::intern(&mut wire, b"UTF8_STRING")?;
        let configuration = Self::intern(&mut wire, CONFIG)?;
        let bit = wire.resource_mask & wire.resource_mask.wrapping_neg();
        if bit == 0 {
            return Err(invalid("No color owner resource ID"));
        }
        let owner = wire.resource_base | bit;
        let mut lease = Self {
            wire,
            owner,
            selection,
            pointer,
            serial,
            cardinal,
            lost: false,
            gamma: super::calibration::GammaManager::default(),
            external: super::external::ExternalPublisher::default(),
        };
        let path = config
            .to_str()
            .filter(|s| s.len() <= MAX_CONFIG)
            .ok_or_else(|| invalid("Color configuration path limit"))?
            .as_bytes()
            .to_vec();
        lease.guarded(|s| {
            if s.owner()? != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Another native color policy owns this screen",
                ));
            }
            let mut b = Vec::new();
            put32(&mut b, s.owner);
            put32(&mut b, s.wire.root);
            for value in [0, 0, 1, 1, 0, WINDOW_INPUT_OUTPUT] {
                put16(&mut b, value);
            }
            put32(&mut b, 0);
            put32(&mut b, 0);
            s.wire.send(CREATE_WINDOW, 0, b)?;
            s.property(s.owner, configuration, string, FORMAT_BYTE, &path)?;
            let mut b = Vec::new();
            for w in [s.owner, s.selection, 0] {
                put32(&mut b, w);
            }
            s.wire.send(SET_SELECTION, 0, b)?;
            if s.owner()? != s.owner {
                return Err(invalid("Native color ownership changed during acquisition"));
            }
            Ok(())
        })?;
        Ok(lease)
    }
    fn calibrate(
        &mut self,
        plan: &ColorPlan,
        topology: &crate::display_modes::Snapshot,
    ) -> io::Result<Value> {
        self.guarded(|s| {
            if s.lost || s.owner()? != s.owner {
                return Err(invalid("Native color selection lost"));
            }
            let mut gamma = std::mem::take(&mut s.gamma);
            let result = gamma.reconcile(&mut s.wire, s.owner, plan, topology);
            s.gamma = gamma;
            result
        })
    }
    fn publish_external(&mut self, plan: &ColorPlan, monitors: &[PixelRect]) -> io::Result<Value> {
        self.guarded(|s| {
            if s.lost || s.owner()? != s.owner {
                return Err(invalid("Native color selection lost"));
            }
            s.external.reconcile(&mut s.wire, s.owner, plan, monitors)
        })
    }
    fn commit(&mut self, snapshot: u32) -> io::Result<PolicyToken> {
        self.guarded(|s| {
            if s.lost || s.owner()? != s.owner {
                s.lost = true;
                return Err(invalid("Native color selection lost"));
            }
            let old = s.root_words(s.serial, 2)?;
            let previous = if old.is_empty() {
                0
            } else if old.len() == 2 {
                u64::from(old[0]) | u64::from(old[1]) << 32
            } else {
                return Err(invalid("Invalid color revision serial"));
            };
            let revision = previous
                .checked_add(1)
                .ok_or_else(|| invalid("Color revision exhausted"))?;
            let token = PolicyToken {
                owner: s.owner,
                snapshot,
                revision,
            };
            let serial = [revision as u32, (revision >> 32) as u32]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            s.property(s.wire.root, s.serial, s.cardinal, FORMAT_WORD, &serial)?;
            let payload = token
                .words()
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            s.property(s.wire.root, s.pointer, s.cardinal, FORMAT_WORD, &payload)?;
            Ok(token)
        })
    }
    fn check(&mut self) -> io::Result<()> {
        if self.lost || self.owner()? != self.owner {
            self.lost = true;
            Err(invalid("Native color selection lost"))
        } else {
            Ok(())
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.guarded(|s| {
            s.external.release(&mut s.wire, s.owner)?;
            if s.owner()? == s.owner {
                s.gamma.release(&mut s.wire, s.owner)?;
                if s.root_words(s.pointer, POINTER_WORDS)?.get(1) == Some(&s.owner) {
                    let mut b = Vec::new();
                    put32(&mut b, s.wire.root);
                    put32(&mut b, s.pointer);
                    s.wire.send(DELETE_PROPERTY, 0, b)?;
                }
                let mut b = Vec::new();
                for w in [0, s.selection, 0] {
                    put32(&mut b, w);
                }
                s.wire.send(SET_SELECTION, 0, b)?;
            }
            s.wire
                .send(DESTROY_WINDOW, 0, s.owner.to_le_bytes().to_vec())?;
            Ok(())
        });
    }
}

pub struct ColorPublisher {
    lease: Lease,
    x: X11Connection,
    store: ColorStore,
    randr: crate::display_modes::Randr,
    observation_window: X11Window,
    output_watch: crate::display_modes::OutputWatch,
    catalog_watch: Option<crate::file_watch::FileWatch>,
    previous: Option<ColorPlan>,
    snapshots: Vec<X11Window>,
    last_catalog: Catalog,
    pub token: Option<PolicyToken>,
}
impl ColorPublisher {
    pub fn connect(display: &str, config: &Path) -> io::Result<Self> {
        let config = crate::display_scaling::policy_path(config).map_err(io::Error::other)?;
        let store = ColorStore::for_config(&config);
        let lease = Lease::claim(display, &config)?;
        let mut x = connect(display)?;
        let observation_window = window(&mut x)?;
        Ok(Self {
            lease,
            x,
            observation_window,
            store,
            randr: crate::display_modes::Randr::connect(display)?,
            output_watch: crate::display_modes::OutputWatch::new(display),
            catalog_watch: None,
            previous: None,
            snapshots: vec![],
            last_catalog: Catalog::default(),
            token: None,
        })
    }
    pub fn outputs(&mut self) -> io::Result<Vec<LiveOutput>> {
        discover(&mut self.x, &mut self.randr)
    }
    // A lease check is cheap. Rebuilding the plan and reading every output's
    // gamma table is only necessary on display, catalog or profile changes.
    fn poll(&mut self) -> io::Result<bool> {
        let outputs = self.output_watch.due();
        if !outputs
            && self.previous.is_some()
            && self
                .catalog_watch
                .as_ref()
                .is_some_and(|watch| !watch.changed())
        {
            self.lease.check()?;
            return Ok(false);
        }
        if outputs {
            self.output_watch.retry();
        }
        self.catalog_watch = crate::file_watch::FileWatch::new().and_then(|mut watch| {
            watch.add(&self.store.catalog, false)?;
            watch.add(&self.store.assets, true)?;
            Some(watch)
        });
        self.reconcile().inspect_err(|_| self.catalog_watch = None)
    }

    pub fn reconcile(&mut self) -> io::Result<bool> {
        self.lease.check()?;
        let (catalog, diagnostic) = match self.store.load() {
            Ok(c) => {
                self.last_catalog = c.clone();
                (c, None)
            }
            Err(e) => (
                self.last_catalog.clone(),
                Some(format!("Invalid catalog retained: {e}")),
            ),
        };
        let outputs = if !self.output_watch.due() && let Some(previous) = &self.previous {
            previous.outputs.iter().map(|p| p.output.clone()).collect()
        } else {
            self.outputs().inspect_err(|_| self.output_watch.retry())?
        };
        let mut plan = ColorPlan::resolve(&catalog, &self.store, outputs)?;
        plan.diagnostic = diagnostic;
        self.publish(plan)
    }
    pub fn publish(&mut self, mut plan: ColorPlan) -> io::Result<bool> {
        plan.validate()?;
        self.lease.check()?;
        let topology = self.randr.snapshot()?;
        plan.calibration_status = self.lease.calibrate(&plan, &topology)?;
        let monitors = if plan.external_metadata {
            match self.x.desktop_operation(X11DesktopOperation::Native(
                X11NativeDesktopOperation::XineramaScreens {
                    window: self.observation_window,
                },
            )) {
                Ok(X11DesktopResult::Native(X11NativeDesktopResult::XineramaScreens(screens))) => {
                    screens
                }
                _ => {
                    if plan.outputs.len() == 1 {
                        vec![plan.outputs[0].output.bounds]
                    } else {
                        vec![]
                    }
                }
            }
        } else {
            vec![]
        };
        plan.external_status = self.lease.publish_external(&plan, &monitors)?;
        if self.previous.as_ref().is_some_and(|p| p.same(&plan)) {
            return Ok(false);
        }
        let metadata = serde_json::to_vec(&plan.metadata()).map_err(io::Error::other)?;
        if metadata.len() > MAX_METADATA {
            return Err(invalid("Color snapshot metadata limit"));
        }
        let snapshot = window(&mut self.x)?;
        let staged = (|| {
            let string = atom(&mut self.x, b"UTF8_STRING")?;
            let property = atom(&mut self.x, METADATA)?;
            write_bytes(&mut self.x, snapshot, property, string, &metadata)?;
            let cardinal = atom(&mut self.x, b"CARDINAL")?;
            for (index, asset) in plan.profiles.values().enumerate() {
                let property = atom(
                    &mut self.x,
                    format!("_HEXFACE_COLOR_PROFILE_{index}").as_bytes(),
                )?;
                write_bytes(&mut self.x, snapshot, property, cardinal, &asset.bytes)?;
            }
            sdk(self.x.synchronize())?;
            self.lease.commit(snapshot.id())
        })();
        let token = match staged {
            Ok(t) => t,
            Err(e) => {
                let _ = self.x.destroy_window(snapshot);
                return Err(e);
            }
        };
        self.snapshots.push(snapshot);
        while self.snapshots.len() > 2 {
            let old = self.snapshots.remove(0);
            let _ = self.x.destroy_window(old);
        }
        self.token = Some(token);
        self.previous = Some(plan);
        Ok(true)
    }
}
pub fn discover(
    x: &mut X11Connection,
    randr: &mut crate::display_modes::Randr,
) -> io::Result<Vec<LiveOutput>> {
    let native = sdk(x.discover_outputs(&crate::x11::outputs::X11OutputOptions::default()))?;
    let topology = randr.snapshot()?;
    if !native.stable_topology || native.config_timestamp != topology.config_time {
        return Err(invalid("Color output topology changed during observation"));
    }
    native
        .outputs
        .iter()
        .map(|o| {
            let edid = topology
                .outputs
                .iter()
                .find(|item| item.id == o.id.native_id() && item.name == o.name)
                .and_then(|o| o.edid.as_deref());
            Ok(LiveOutput {
                id: o.id.native_id(),
                name: o.name.clone(),
                identity: DeviceIdentity::capture(&o.name, edid)?,
                bounds: o.bounds,
                scale: o.scale,
            })
        })
        .collect()
}
#[derive(Clone, Debug)]
pub struct ColorSnapshot {
    pub token: PolicyToken,
    pub configuration: String,
    pub plan: ColorPlan,
}
impl ColorSnapshot {
    pub fn summary(&self) -> Value {
        json!({"token":self.token.words(),"configuration":self.configuration,"policy":self.plan.metadata()})
    }
    pub fn profile_for(&self, output: u32) -> io::Result<Option<&Arc<IccProfile>>> {
        let p = self
            .plan
            .outputs
            .iter()
            .find(|p| p.output.id == output)
            .ok_or_else(|| invalid("Output is no longer in the color snapshot"))?;
        if p.state.starts_with("unavailable") || p.state.starts_with("ambiguous") {
            return Err(invalid(p.state.clone()));
        }
        Ok(p.profile
            .and_then(|id| self.plan.profiles.get(&id))
            .map(|p| &p.profile))
    }
}
pub struct ColorClient {
    x: X11Connection,
    selection: X11Atom,
    pointer: X11Atom,
    cardinal: X11Atom,
    observer: X11Window,
    role: String,
    display: String,
    screen: u16,
    pub current: Option<Arc<ColorSnapshot>>,
    /// The acknowledgement already on the observer window.
    acknowledged: Vec<u8>,
}
impl ColorClient {
    pub fn connect(display: &str, role: &str) -> io::Result<Self> {
        if !name(role) {
            return Err(invalid("Invalid color observer role"));
        }
        let mut x = connect(display)?;
        let screen = X11Display::parse(display).map_err(io::Error::other)?.screen;
        let selection = atom(&mut x, format!("{SELECTION_PREFIX}{screen}").as_bytes())?;
        let pointer = atom(&mut x, POINTER)?;
        let cardinal = atom(&mut x, b"CARDINAL")?;
        let observer = window(&mut x)?;
        Ok(Self {
            x,
            selection,
            pointer,
            cardinal,
            observer,
            role: role.into(),
            display: display.into(),
            screen,
            current: None,
            acknowledged: Vec::new(),
        })
    }
    pub fn refresh(&mut self) -> io::Result<bool> {
        let mut result = self.read();
        if result.is_err() {
            self.current = None;
            // One reply that took too long closes the connection for good, and without the
            // policy the compositor presents no more frames.
            if self.x.is_closed() {
                *self = Self::connect(&self.display, &self.role)?;
                result = self.read();
            }
        }
        result
    }
    fn read(&mut self) -> io::Result<bool> {
        let owner = sdk(self.x.get_selection_owner(self.selection))?.window;
        let Some(owner) = owner else {
            let changed = self.current.take().is_some();
            return Ok(changed);
        };
        let root = sdk(self.x.peer_window(self.x.screen().root))?;
        let pointer_words = words(
            &mut self.x,
            root,
            self.pointer,
            self.cardinal,
            POINTER_WORDS,
        )?;
        if pointer_words.is_empty() {
            self.current = None;
            return Ok(true);
        }
        let token = PolicyToken::parse(&pointer_words)?;
        if token.owner != owner.id() {
            return Err(invalid("Color policy owner/pointer mismatch"));
        }
        if self.current.as_ref().is_some_and(|s| s.token == token) {
            return Ok(false);
        }
        let deadline = Instant::now() + READ_TIMEOUT;
        let string = atom(&mut self.x, b"UTF8_STRING")?;
        let configuration = atom(&mut self.x, CONFIG)?;
        let config = bytes(
            &mut self.x,
            owner,
            configuration,
            string,
            MAX_CONFIG,
            deadline,
        )?
        .ok_or_else(|| invalid("Missing color owner configuration"))?;
        let configuration = String::from_utf8(config).map_err(io::Error::other)?;
        let window = sdk(self.x.peer_window(token.snapshot))?;
        let property = atom(&mut self.x, METADATA)?;
        let metadata = bytes(
            &mut self.x,
            window,
            property,
            string,
            MAX_METADATA,
            deadline,
        )?
        .ok_or_else(|| invalid("Missing color snapshot"))?;
        let value: Value = serde_json::from_slice(&metadata).map_err(io::Error::other)?;
        keys(
            &value,
            &[
                "version",
                "catalog_revision",
                "intent",
                "diagnostic",
                "transform_stage",
                "renderer",
                "calibration",
                "external_metadata",
                "external_publication",
                "profiles",
                "outputs",
            ],
        )?;
        if uint(&value["version"])? != VERSION || value["intent"] != "relative-colorimetric" {
            return Err(invalid("Unsupported native color policy"));
        }
        let records = value["profiles"]
            .as_array()
            .filter(|a| a.len() <= MAX_ACTIVE_OUTPUTS)
            .ok_or_else(|| invalid("Color profile snapshot limit"))?;
        let mut profiles = BTreeMap::new();
        let mut total = 0;
        for (index, p) in records.iter().enumerate() {
            keys(p, &["id", "bytes", "capabilities"])?;
            let id = uint(&p["id"])?;
            let length = uint(&p["bytes"])? as usize;
            if id == 0 || profiles.contains_key(&id) || length > MAX_ICC_PROFILE_BYTES {
                return Err(invalid("Invalid color profile payload"));
            }
            total += length;
            if total > MAX_POLICY_BYTES {
                return Err(invalid("Color snapshot profile budget"));
            }
            let property = atom(
                &mut self.x,
                format!("_HEXFACE_COLOR_PROFILE_{index}").as_bytes(),
            )?;
            let raw = bytes(
                &mut self.x,
                window,
                property,
                self.cardinal,
                length,
                deadline,
            )?
            .filter(|b| b.len() == length)
            .ok_or_else(|| invalid("Incomplete color profile payload"))?;
            let asset = if let Some(old) = self
                .current
                .as_ref()
                .and_then(|s| s.plan.profiles.get(&id))
                .filter(|p| p.bytes.as_ref() == raw)
            {
                old.clone()
            } else {
                ValidatedProfile::parse(raw, RenderingIntent::RelativeColorimetric)?
            };
            if asset.capabilities() != p["capabilities"] {
                return Err(invalid("Color profile capability mismatch"));
            }
            profiles.insert(id, asset);
        }
        let records = value["outputs"]
            .as_array()
            .filter(|a| a.len() <= MAX_ACTIVE_OUTPUTS)
            .ok_or_else(|| invalid("Color output snapshot limit"))?;
        let mut outputs = Vec::new();
        let mut seen = BTreeSet::new();
        for p in records {
            keys(
                p,
                &[
                    "id",
                    "name",
                    "identity",
                    "device",
                    "bounds",
                    "scale",
                    "state",
                    "profile",
                    "calibration",
                ],
            )?;
            let id = uint(&p["id"])?;
            if !seen.insert(id) {
                return Err(invalid("Duplicate native color output"));
            }
            let name = text(&p["name"])?;
            let identity = DeviceIdentity::parse(&p["identity"])?;
            if identity.connector != name {
                return Err(invalid("Color output identity/name mismatch"));
            }
            let b = p["bounds"]
                .as_array()
                .filter(|b| b.len() == 4)
                .ok_or_else(|| invalid("Color output bounds"))?;
            let bounds = PixelRect::new(
                b[0].as_i64().ok_or_else(|| invalid("Color output X"))?,
                b[1].as_i64().ok_or_else(|| invalid("Color output Y"))?,
                uint(&b[2])?,
                uint(&b[3])?,
            )
            .map_err(io::Error::other)?;
            let s = p["scale"]
                .as_array()
                .filter(|s| s.len() == 2)
                .ok_or_else(|| invalid("Color output scale"))?;
            let scale = ScaleFactor::new(uint(&s[0])?, uint(&s[1])?).map_err(io::Error::other)?;
            let profile = if p["profile"].is_null() {
                None
            } else {
                Some(uint(&p["profile"])?)
            };
            let state = text(&p["state"])?;
            if state.len() > 1024
                || bounds.is_empty()
                || profile.is_some_and(|id| !profiles.contains_key(&id))
                || (state == "active") != profile.is_some()
            {
                return Err(invalid("Invalid native color output state"));
            }
            outputs.push(OutputPolicy {
                output: LiveOutput {
                    id,
                    name,
                    identity,
                    bounds,
                    scale,
                },
                device: if p["device"].is_null() {
                    None
                } else {
                    Some(uint(&p["device"])?)
                },
                state,
                profile,
                calibration: CalibrationMode::parse(&text(&p["calibration"])?)?,
            });
        }
        let plan = ColorPlan {
            catalog_revision: value["catalog_revision"]
                .as_u64()
                .ok_or_else(|| invalid("Invalid native catalog revision"))?,
            outputs,
            profiles,
            renderer: FinalBackend::parse(&text(&value["renderer"])?)?,
            calibration_status: value["calibration"].clone(),
            external_metadata: boolean(&value["external_metadata"])?,
            external_status: value["external_publication"].clone(),
            diagnostic: if value["diagnostic"].is_null() {
                None
            } else {
                Some(text(&value["diagnostic"])?)
            },
        };
        plan.validate()?;
        sdk(self.x.synchronize())?;
        if sdk(self.x.get_selection_owner(self.selection))?.window != Some(owner)
            || PolicyToken::parse(&words(
                &mut self.x,
                root,
                self.pointer,
                self.cardinal,
                POINTER_WORDS,
            )?)? != token
        {
            return Err(invalid("Color snapshot superseded during read"));
        }
        self.current = Some(Arc::new(ColorSnapshot {
            token,
            configuration,
            plan,
        }));
        Ok(true)
    }
    pub fn acknowledge(&mut self, error: Option<&str>) -> io::Result<()> {
        let property = atom(&mut self.x, OBSERVER)?;
        let kind = atom(&mut self.x, b"UTF8_STRING")?;
        let data=serde_json::to_vec(&json!({"version":VERSION,"role":self.role,"pid":std::process::id(),"token":self.current.as_ref().map(|s|s.token.words()),"catalog_revision":self.current.as_ref().map(|s|s.plan.catalog_revision),"error":error})).map_err(io::Error::other)?;
        if self.acknowledged == data {
            return Ok(());
        }
        write_bytes(&mut self.x, self.observer, property, kind, &data)?;
        sdk(self.x.synchronize())?;
        self.acknowledged = data;
        Ok(())
    }
    pub fn presentation(&mut self) -> io::Result<Value> {
        let selection = atom(
            &mut self.x,
            format!("_NET_WM_CM_S{}", self.screen).as_bytes(),
        )?;
        let owner = sdk(self.x.get_selection_owner(selection))?.window;
        let required = self.current.as_ref().is_some_and(|s| s.needs_final_pass());
        let Some(owner) = owner else {
            return Ok(
                json!({"state":"unavailable","required":required,"reason":"No compositor owns a final stage"}),
            );
        };
        let root = sdk(self.x.peer_window(self.x.screen().root))?;
        let property = atom(&mut self.x, b"_HEXFACE_COLOR_PRESENTATION")?;
        let kind = atom(&mut self.x, b"UTF8_STRING")?;
        let Some(raw) = bytes(
            &mut self.x,
            root,
            property,
            kind,
            MAX_METADATA,
            Instant::now() + READ_TIMEOUT,
        )?
        else {
            return Ok(
                json!({"state":"unqualified-compositor","owner":owner.id(),"required":required}),
            );
        };
        let mut receipt: Value = serde_json::from_slice(&raw).map_err(io::Error::other)?;
        if receipt["version"] != VERSION || receipt["owner"] != owner.id() {
            return Ok(json!({"state":"stale-compositor-receipt","required":required}));
        }
        if receipt["state"] == "complete"
            && receipt["token"] != json!(self.current.as_ref().map(|s| s.token.words()))
        {
            receipt["state"] = "superseded".into();
        }
        receipt["required"] = required.into();
        Ok(receipt)
    }
    pub fn participants(&mut self) -> io::Result<Value> {
        const MAX_OBSERVERS: usize = 128;
        const MAX_ACK_BYTES: usize = 4096;
        let root = sdk(self.x.peer_window(self.x.screen().root))?;
        let children = sdk(self.x.query_window_tree(root))?.children;
        let property = atom(&mut self.x, OBSERVER)?;
        let kind = atom(&mut self.x, b"UTF8_STRING")?;
        let deadline = Instant::now() + READ_TIMEOUT;
        let wanted = json!(self.current.as_ref().map(|s| s.token.words()));
        let mut observers = Vec::new();
        let mut inspected = 0;
        for child in children.iter().take(MAX_OBSERVERS) {
            if Instant::now() >= deadline {
                break;
            }
            inspected += 1;
            let Ok(Some(raw)) = bytes(&mut self.x, *child, property, kind, MAX_ACK_BYTES, deadline)
            else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            let Some(role) = value["role"].as_str().filter(|s| name(s)) else {
                continue;
            };
            if value["version"] != VERSION {
                continue;
            }
            observers.push(json!({"role":role,"pid":value["pid"],"window":child.id(),"current_policy":!wanted.is_null() && value["token"] == wanted && value["error"].is_null(),"error":value["error"],"source_color_awareness":"not inferred from a policy acknowledgement"}));
        }
        Ok(
            json!({"observers":observers,"truncated":inspected < children.len(),"external_applications":"unknown; metadata publication and policy acknowledgements do not prove source-color handling"}),
        )
    }
    pub fn configuration(&mut self) -> io::Result<Option<String>> {
        let Some(owner) = sdk(self.x.get_selection_owner(self.selection))?.window else {
            return Ok(None);
        };
        let property = atom(&mut self.x, CONFIG)?;
        let kind = atom(&mut self.x, b"UTF8_STRING")?;
        bytes(
            &mut self.x,
            owner,
            property,
            kind,
            MAX_CONFIG,
            Instant::now() + READ_TIMEOUT,
        )?
        .map(|b| String::from_utf8(b).map_err(io::Error::other))
        .transpose()
    }
}
#[derive(Clone, Debug, Default)]
pub struct FeedState {
    pub snapshot: Option<Arc<ColorSnapshot>>,
    pub error: Option<String>,
}
impl FeedState {
    pub fn token(&self) -> Option<PolicyToken> {
        self.snapshot.as_ref().map(|s| s.token)
    }
    pub fn summary(&self) -> Value {
        json!({"snapshot":self.snapshot.as_ref().map(|s|s.summary()),"error":self.error})
    }
}
pub struct ColorFeed {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<FeedState>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl ColorFeed {
    pub fn start(display: &str, role: &str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let state = Arc::new(Mutex::new(FeedState::default()));
        let output = state.clone();
        let display = display.to_owned();
        let role = role.to_owned();
        let thread = std::thread::spawn(move || {
            let mut client = None;
            let mut ack = None;
            while !done.load(Ordering::Acquire) {
                if client.is_none() {
                    match ColorClient::connect(&display, &role) {
                        Ok(c) => client = Some(c),
                        Err(e) => {
                            output.lock().unwrap().error = Some(e.to_string());
                            std::thread::sleep(POLL);
                            continue;
                        }
                    }
                }
                let c = client.as_mut().unwrap();
                let error = c.refresh().err().map(|e| e.to_string());
                let value = FeedState {
                    snapshot: c.current.clone(),
                    error: error.clone(),
                };
                let key = (value.token(), error.clone());
                if ack.as_ref() != Some(&key) {
                    if c.acknowledge(error.as_deref()).is_ok() {
                        ack = Some(key);
                    }
                }
                *output.lock().unwrap() = value;
                if c.x.is_closed() {
                    client = None;
                    ack = None;
                }
                std::thread::sleep(POLL);
            }
        });
        Self {
            stop,
            state,
            thread: Some(thread),
        }
    }
    pub fn snapshot(&self) -> FeedState {
        self.state.lock().unwrap().clone()
    }
}
impl Drop for ColorFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
pub struct ColorService {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl ColorService {
    /// Session ownership is cooperative: an existing publisher is followed until it disappears.
    pub fn start(display: &str, config: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let display = display.to_owned();
        let config = config.to_owned();
        let thread = std::thread::spawn(move || {
            let mut publisher = None;
            let mut last_error = None;
            while !done.load(Ordering::Acquire) {
                if publisher.is_none() {
                    match ColorPublisher::connect(&display, &config) {
                        Ok(p) => publisher = Some(p),
                        Err(e) => {
                            if e.kind() != io::ErrorKind::AlreadyExists
                                && last_error.as_ref() != Some(&e.to_string())
                            {
                                eprintln!("Hexface color policy: {e}");
                                last_error = Some(e.to_string());
                            }
                            std::thread::sleep(POLL);
                            continue;
                        }
                    }
                }
                if let Some(p) = &mut publisher {
                    if let Err(e) = p.poll() {
                        let message = e.to_string();
                        if last_error.as_ref() != Some(&message) {
                            eprintln!("Hexface color policy retained state: {e}");
                            last_error = Some(message);
                        }
                        if p.lease.check().is_err() {
                            publisher = None;
                        }
                    } else {
                        last_error = None;
                    }
                }
                std::thread::sleep(POLL);
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for ColorService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
pub fn run(display: &str, config: &Path, duration: Option<Duration>) -> io::Result<()> {
    let mut publisher = ColorPublisher::connect(display, config)?;
    let start = Instant::now();
    while duration.is_none_or(|d| start.elapsed() < d) {
        publisher.poll()?;
        std::thread::sleep(POLL);
    }
    Ok(())
}

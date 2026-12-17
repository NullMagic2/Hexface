//! Module: hexface.display_modes.wire
//! Purpose: Query and apply bounded RandR 1.3 configurations on one exclusive X11 connection.
//! Created: 2026-12-07
//! Architecture: Installed SDK setup authenticates a cloned Unix socket. No SDK request is
//! issued after handoff; this owner frames extension replies and checks every mutation.
//! Wire reference: X.Org randrproto 1.6; installed randrproto.h provides request layouts.

use super::*;
use crate::native_wire::{HEADER, NativeWire, Reply, WORD, put16, put32, u32_at};
use std::time::{Duration, Instant};

const OPERATION_TIMEOUT: Duration = Duration::from_secs(5);
const SNAPSHOT_ATTEMPTS: usize = 3;

const REPLY_STATUS: usize = 1;
const REPLY_VALUE: usize = 8;

const EXTENSION_PRESENT: usize = 8;
const EXTENSION_OPCODE: usize = 9;
const RESOURCE_TIME: usize = 8;
const RESOURCE_CONFIG: usize = 12;
const RESOURCE_CRTCS: usize = 16;
const RESOURCE_OUTPUTS: usize = 18;
const RESOURCE_MODES: usize = 20;
const RESOURCE_NAMES: usize = 22;
const MODE_WIDTH: usize = 4;
const MODE_HEIGHT: usize = 6;
const MODE_CLOCK: usize = 8;
const MODE_HORIZONTAL_TOTAL: usize = 16;
const MODE_VERTICAL_TOTAL: usize = 24;
const MODE_NAME_LENGTH: usize = 26;
const MODE_FLAGS: usize = 28;
const CRTC_X: usize = 12;
const CRTC_Y: usize = 14;
const CRTC_MODE: usize = 20;
const CRTC_ROTATION: usize = 24;
const CRTC_ROTATIONS: usize = 26;
const CRTC_OUTPUT_COUNT: usize = 28;
const CRTC_TRANSFORM_CURRENT: usize = 48;
const TRANSFORM_WORDS: usize = 9;
const PANNING_WIDTH: usize = 16;
const PANNING_HEIGHT: usize = 18;
const OUTPUT_CRTC: usize = 12;
const OUTPUT_CONNECTION: usize = 24;
const OUTPUT_CRTCS: usize = 26;
const OUTPUT_MODES: usize = 28;
const OUTPUT_CLONES: usize = 32;
const OUTPUT_NAME_LENGTH: usize = 34;
const GEOMETRY_WIDTH: usize = 16;
const GEOMETRY_HEIGHT: usize = 18;
const RANGE_MIN_WIDTH: usize = 8;
const RANGE_MIN_HEIGHT: usize = 10;
const RANGE_MAX_WIDTH: usize = 12;
const RANGE_MAX_HEIGHT: usize = 14;
const SCREEN_SIZE_COUNT: usize = 20;
const SCREEN_SIZE_INDEX: usize = 22;
const SCREEN_SIZE_BYTES: usize = 8;
const SCREEN_MM_WIDTH: usize = 4;
const SCREEN_MM_HEIGHT: usize = 6;
const VERSION_MAJOR: usize = 8;
const VERSION_MINOR: usize = 12;
const RANDR_MAJOR: u32 = 1;
const RANDR_MINOR: u32 = 3;
const RANDR_NAME: &[u8] = b"RANDR";
const WINDOW_INPUT_OUTPUT: u16 = 1;

const QUERY_EXTENSION: u8 = 98;
const GET_GEOMETRY: u8 = 14;
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const GET_FOCUS: u8 = 43;
const QUERY_VERSION: u8 = 0;
const SCREEN_INFO: u8 = 5;
const SIZE_RANGE: u8 = 6;
const SET_SIZE: u8 = 7;
const OUTPUT_INFO: u8 = 9;
const GET_OUTPUT_PROPERTY: u8 = 15;
const OUTPUT_PROPERTY_TYPE: usize = 8;
const OUTPUT_PROPERTY_AFTER: usize = 12;
const OUTPUT_PROPERTY_ITEMS: usize = 16;
const EDID_WORD_LIMIT: u32 = 256;
const CRTC_INFO: u8 = 20;
const SET_CRTC: u8 = 21;
const RESOURCES: u8 = 25;
const CRTC_TRANSFORM: u8 = 27;
const GET_PANNING: u8 = 28;
const SET_PRIMARY: u8 = 30;
const GET_PRIMARY: u8 = 31;
const INTERN_ATOM: u8 = 16;
const GET_SELECTION: u8 = 23;
const SET_SELECTION: u8 = 22;
const CREATE_WINDOW: u8 = 1;
const DESTROY_WINDOW: u8 = 4;
const FIXED_ONE: i32 = 65536;
const IDENTITY: [i32; 9] = [FIXED_ONE, 0, 0, 0, FIXED_ONE, 0, 0, 0, FIXED_ONE];
const CURRENT_TIME: u32 = 0;
const CONNECTED: u8 = 0;
const UNKNOWN_CONNECTION: u8 = 2;
const MODE_INTERLACE: u32 = 16;
const MODE_DOUBLE_SCAN: u32 = 32;
const MILLIHZ: u64 = 1000;
const OUTPUT_REPLY_FIXED: usize = 36;
const MODE_BYTES: usize = 32;
const SELECTION_PREFIX: &str = "_HEXFACE_DISPLAY_TRANSACTION_S";
fn words(bytes: &[u8], at: usize, count: usize) -> io::Result<Vec<u32>> {
    (0..count).map(|i| u32_at(bytes, at + i * WORD)).collect()
}

pub struct Randr {
    wire: NativeWire,
    opcode: u8,
    lease: Option<u32>,
}

impl Randr {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut this = Self {
            wire: NativeWire::connect(display)?,
            opcode: 0,
            lease: None,
        };
        let mut body = Vec::new();
        put16(&mut body, RANDR_NAME.len() as u16);
        put16(&mut body, 0);
        body.extend(RANDR_NAME);
        let reply = this.wire.request(QUERY_EXTENSION, 0, body)?;
        if reply.0[EXTENSION_PRESENT] == 0 {
            return Err(invalid("RandR is unavailable"));
        }
        this.opcode = reply.0[EXTENSION_OPCODE];
        let mut version = Vec::new();
        put32(&mut version, RANDR_MAJOR);
        put32(&mut version, RANDR_MINOR);
        let reply = this.rr(QUERY_VERSION, version)?;
        if reply.u32(VERSION_MAJOR)? < RANDR_MAJOR
            || reply.u32(VERSION_MAJOR)? == RANDR_MAJOR && reply.u32(VERSION_MINOR)? < RANDR_MINOR
        {
            return Err(invalid("RandR 1.3 is required"));
        }
        Ok(this)
    }

    fn rr(&mut self, minor: u8, body: Vec<u8>) -> io::Result<Reply> {
        self.wire.request(self.opcode, minor, body)
    }

    fn root_body(&self) -> Vec<u8> {
        self.wire.root.to_le_bytes().to_vec()
    }

    fn barrier(&mut self) -> io::Result<()> {
        self.wire.request(GET_FOCUS, 0, vec![]).map(drop)
    }

    fn resources(&mut self) -> io::Result<Reply> {
        self.rr(RESOURCES, self.root_body())
    }

    pub fn snapshot(&mut self) -> io::Result<Snapshot> {
        self.read_snapshot(true)
    }

    // Color calibration needs the current CRTC mapping, never the legacy
    // physical dimensions returned by the hardware-probing GetScreenInfo.
    pub(crate) fn color_topology(&mut self) -> io::Result<Snapshot> {
        self.read_snapshot(false)
    }

    fn read_snapshot(&mut self, dimensions: bool) -> io::Result<Snapshot> {
        let previous = self.wire.batch_deadline;
        if previous.is_none() {
            self.wire.batch_deadline = Some(Instant::now() + OPERATION_TIMEOUT);
        }
        let result = self.observe(dimensions);
        self.wire.batch_deadline = previous;
        result
    }

    fn observe(&mut self, dimensions: bool) -> io::Result<Snapshot> {
        for _ in 0..SNAPSHOT_ATTEMPTS {
            let first = self.resources()?;
            let config = first.u32(RESOURCE_CONFIG)?;
            let ncrtcs = usize::from(first.u16(RESOURCE_CRTCS)?);
            let noutputs = usize::from(first.u16(RESOURCE_OUTPUTS)?);
            let nmodes = usize::from(first.u16(RESOURCE_MODES)?);
            let nnames = usize::from(first.u16(RESOURCE_NAMES)?);
            if ncrtcs > MAX_OUTPUTS || noutputs > MAX_OUTPUTS || nmodes > MAX_MODES {
                return Err(invalid("RandR resource capacity"));
            }
            let ids = words(&first.0, HEADER, ncrtcs + noutputs)?;
            if ids.iter().any(|id| *id == 0)
                || ids.iter().copied().collect::<BTreeSet<_>>().len() != ids.len()
            {
                return Err(invalid("Duplicate RandR resources"));
            }
            let mode_at = HEADER + (ncrtcs + noutputs) * WORD;
            let names_at = mode_at + nmodes * MODE_BYTES;
            if first.0.len() < names_at + nnames {
                return Err(invalid("RandR mode names extent"));
            }
            let mut name_at = names_at;
            let mut modes = BTreeMap::new();
            for i in 0..nmodes {
                let at = mode_at + i * MODE_BYTES;
                let id = first.u32(at)?;
                let width = first.u16(at + MODE_WIDTH)?;
                let height = first.u16(at + MODE_HEIGHT)?;
                let clock = u64::from(first.u32(at + MODE_CLOCK)?);
                let horizontal = u64::from(first.u16(at + MODE_HORIZONTAL_TOTAL)?);
                let vertical = u64::from(first.u16(at + MODE_VERTICAL_TOTAL)?);
                let name_length = usize::from(first.u16(at + MODE_NAME_LENGTH)?);
                let flags = first.u32(at + MODE_FLAGS)?;
                let name = std::str::from_utf8(
                    first
                        .0
                        .get(name_at..name_at + name_length)
                        .filter(|_| name_at + name_length <= names_at + nnames)
                        .ok_or_else(|| invalid("RandR mode name"))?,
                )
                .map_err(io::Error::other)?
                .to_owned();
                name_at += name_length;
                let total =
                    horizontal * vertical * if flags & MODE_DOUBLE_SCAN != 0 { 2 } else { 1 };
                let rate = if total == 0 {
                    0
                } else {
                    clock * MILLIHZ * if flags & MODE_INTERLACE != 0 { 2 } else { 1 } / total
                };
                if id == 0
                    || width == 0
                    || height == 0
                    || modes
                        .insert(
                            id,
                            Mode {
                                id,
                                name,
                                width,
                                height,
                                refresh_millihz: u32::try_from(rate)
                                    .map_err(|_| invalid("Refresh overflow"))?,
                            },
                        )
                        .is_some()
                {
                    return Err(invalid("Invalid RandR mode"));
                }
            }
            let mut crtcs = Vec::new();
            for id in &ids[..ncrtcs] {
                let mut body = id.to_le_bytes().to_vec();
                put32(&mut body, config);
                let r = self.rr(CRTC_INFO, body)?;
                if r.0[REPLY_STATUS] != 0 {
                    return Err(invalid("CRTC changed during discovery"));
                }
                let count = usize::from(r.u16(CRTC_OUTPUT_COUNT)?);
                if count > MAX_OUTPUTS {
                    return Err(invalid("CRTC output count"));
                }
                let transform = self.rr(CRTC_TRANSFORM, id.to_le_bytes().to_vec())?;
                let current = words(&transform.0, CRTC_TRANSFORM_CURRENT, TRANSFORM_WORDS)?;
                let identity = current.iter().map(|n| *n as i32).eq(IDENTITY);
                let panning = self.rr(GET_PANNING, id.to_le_bytes().to_vec())?;
                let panning = panning.u16(PANNING_WIDTH)? != 0 || panning.u16(PANNING_HEIGHT)? != 0;
                crtcs.push(Crtc {
                    id: *id,
                    x: r.u16(CRTC_X)? as i16,
                    y: r.u16(CRTC_Y)? as i16,
                    mode: r.u32(CRTC_MODE)?,
                    rotation: r.u16(CRTC_ROTATION)?,
                    rotations: r.u16(CRTC_ROTATIONS)?,
                    outputs: words(&r.0, HEADER, count)?,
                    transform_identity: identity,
                    panning,
                });
            }
            let mut outputs = Vec::new();
            for id in &ids[ncrtcs..] {
                let mut body = id.to_le_bytes().to_vec();
                put32(&mut body, config);
                let r = self.rr(OUTPUT_INFO, body)?;
                if r.0[REPLY_STATUS] != 0 {
                    return Err(invalid("Output changed during discovery"));
                }
                let nc = usize::from(r.u16(OUTPUT_CRTCS)?);
                let nm = usize::from(r.u16(OUTPUT_MODES)?);
                let ncl = usize::from(r.u16(OUTPUT_CLONES)?);
                let name_length = usize::from(r.u16(OUTPUT_NAME_LENGTH)?);
                if nc > MAX_OUTPUTS || ncl > MAX_OUTPUTS || nm > MAX_MODES {
                    return Err(invalid("RandR output capacity"));
                }
                let at = OUTPUT_REPLY_FIXED + (nc + nm + ncl) * WORD;
                let name = std::str::from_utf8(
                    r.0.get(at..at + name_length)
                        .ok_or_else(|| invalid("RandR output name"))?,
                )
                .map_err(io::Error::other)?
                .to_owned();
                if name.is_empty() || name.contains('\0') {
                    return Err(invalid("Invalid output name"));
                }
                let available = words(&r.0, OUTPUT_REPLY_FIXED + nc * WORD, nm)?;
                outputs.push(Output {
                    id: *id,
                    name,
                    connected: r.0[OUTPUT_CONNECTION] == CONNECTED
                        || r.0[OUTPUT_CONNECTION] == UNKNOWN_CONNECTION && !available.is_empty(),
                    crtc: r.u32(OUTPUT_CRTC)?,
                    crtcs: words(&r.0, OUTPUT_REPLY_FIXED, nc)?,
                    modes: available,
                    clones: words(&r.0, OUTPUT_REPLY_FIXED + (nc + nm) * WORD, ncl)?,
                    edid: self.output_edid(*id)?,
                });
            }
            let primary = self.rr(GET_PRIMARY, self.root_body())?.u32(REPLY_VALUE)?;
            let root_body = self.root_body();
            let geometry = self.wire.request(GET_GEOMETRY, 0, root_body)?;
            let range = self.rr(SIZE_RANGE, self.root_body())?;
            let (width_mm, height_mm) = if dimensions {
                let info = self.rr(SCREEN_INFO, self.root_body())?;
                let size_id = usize::from(info.u16(SCREEN_SIZE_INDEX)?);
                let size_at = HEADER + size_id * SCREEN_SIZE_BYTES;
                if size_id < usize::from(info.u16(SCREEN_SIZE_COUNT)?) {
                    (
                        u32::from(info.u16(size_at + SCREEN_MM_WIDTH)?),
                        u32::from(info.u16(size_at + SCREEN_MM_HEIGHT)?),
                    )
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            };
            let last = self.resources()?;
            if last.u32(RESOURCE_CONFIG)? != config
                || last.u32(RESOURCE_TIME)? != first.u32(RESOURCE_TIME)?
            {
                continue;
            }
            return Ok(Snapshot {
                root: self.wire.root,
                config_time: config,
                width: geometry.u16(GEOMETRY_WIDTH)?,
                height: geometry.u16(GEOMETRY_HEIGHT)?,
                width_mm,
                height_mm,
                minimum: [range.u16(RANGE_MIN_WIDTH)?, range.u16(RANGE_MIN_HEIGHT)?],
                maximum: [range.u16(RANGE_MAX_WIDTH)?, range.u16(RANGE_MAX_HEIGHT)?],
                primary,
                modes,
                crtcs,
                outputs,
            });
        }
        Err(invalid("Output topology kept changing during discovery"))
    }

    fn output_edid(&mut self, output: u32) -> io::Result<Option<Vec<u8>>> {
        let name = b"EDID";
        let mut body = Vec::new();
        put16(&mut body, name.len() as u16);
        put16(&mut body, 0);
        body.extend(name);
        let atom = self.wire.request(INTERN_ATOM, 1, body)?.u32(REPLY_VALUE)?;
        if atom == 0 {
            return Ok(None);
        }
        let mut body = Vec::new();
        for value in [output, atom, 0, 0, EDID_WORD_LIMIT] {
            put32(&mut body, value);
        }
        body.extend([0; WORD]);
        let reply = self.rr(GET_OUTPUT_PROPERTY, body)?;
        if reply.0[REPLY_STATUS] != 8
            || reply.u32(OUTPUT_PROPERTY_TYPE)? == 0
            || reply.u32(OUTPUT_PROPERTY_AFTER)? != 0
        {
            return Ok(None);
        }
        let count = reply.u32(OUTPUT_PROPERTY_ITEMS)? as usize;
        let Some(data) = reply.0.get(HEADER..HEADER + count) else {
            return Err(invalid("EDID property extent"));
        };
        Ok(crate::display_profiles::validated_edid(data))
    }

    pub fn acquire(&mut self) -> io::Result<()> {
        if self.lease.is_some() {
            return Ok(());
        }
        let name = format!("{SELECTION_PREFIX}{}", self.wire.screen);
        let mut body = Vec::new();
        put16(
            &mut body,
            u16::try_from(name.len()).map_err(|_| invalid("Selection name"))?,
        );
        put16(&mut body, 0);
        body.extend(name.as_bytes());
        let atom = self.wire.request(INTERN_ATOM, 0, body)?.u32(REPLY_VALUE)?;
        self.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = (|| {
            if self
                .wire
                .request(GET_SELECTION, 0, atom.to_le_bytes().to_vec())?
                .u32(REPLY_VALUE)?
                != 0
            {
                return Err(invalid("Another display transaction owns this screen"));
            }
            let window = self.wire.resource_base | (1 & self.wire.resource_mask);
            let mut body = Vec::new();
            put32(&mut body, window);
            put32(&mut body, self.wire.root);
            put16(&mut body, 0);
            put16(&mut body, 0);
            put16(&mut body, 1);
            put16(&mut body, 1);
            put16(&mut body, 0);
            put16(&mut body, WINDOW_INPUT_OUTPUT);
            put32(&mut body, 0);
            put32(&mut body, 0);
            self.wire.send(CREATE_WINDOW, 0, body)?;
            let mut body = Vec::new();
            put32(&mut body, window);
            put32(&mut body, atom);
            put32(&mut body, CURRENT_TIME);
            self.wire.send(SET_SELECTION, 0, body)?;
            self.barrier()?;
            self.lease = Some(window);
            Ok(())
        })();
        let ungrab = self
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.barrier());
        result.and(ungrab)
    }

    fn set_crtc(&mut self, config: &CrtcPlan) -> io::Result<()> {
        let time = self.resources()?.u32(RESOURCE_CONFIG)?;
        let mut body = Vec::new();
        put32(&mut body, config.crtc);
        put32(&mut body, CURRENT_TIME);
        put32(&mut body, time);
        put16(&mut body, config.x as u16);
        put16(&mut body, config.y as u16);
        put32(&mut body, config.mode);
        put16(&mut body, config.rotation);
        put16(&mut body, 0);
        for output in &config.outputs {
            put32(&mut body, *output);
        }
        let r = self.rr(SET_CRTC, body)?;
        if r.0[REPLY_STATUS] != 0 {
            return Err(invalid(&format!(
                "CRTC configuration rejected (status {})",
                r.0[REPLY_STATUS]
            )));
        }
        Ok(())
    }

    pub fn apply(
        &mut self,
        expected: &Snapshot,
        plan: &Plan,
        mm: Option<[u32; 2]>,
    ) -> io::Result<Snapshot> {
        if self.lease.is_none() {
            return Err(invalid("Display mutation requires the transaction lease"));
        }
        let previous = self.wire.batch_deadline;
        self.wire.batch_deadline = Some(Instant::now() + OPERATION_TIMEOUT);
        self.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = (|| {
            let fresh = self.snapshot()?;
            if fresh.fingerprint() != expected.fingerprint() {
                return Err(invalid("Display configuration changed before apply"));
            }
            for crtc in fresh.crtcs.iter().filter(|c| c.mode != 0) {
                self.set_crtc(&CrtcPlan {
                    crtc: crtc.id,
                    x: 0,
                    y: 0,
                    mode: 0,
                    rotation: ROTATE_NORMAL,
                    outputs: Vec::new(),
                })?;
            }
            let size = mm.unwrap_or([
                ((u64::from(fresh.width_mm.max(1)) * u64::from(plan.width))
                    / u64::from(fresh.width.max(1)))
                .max(1) as u32,
                ((u64::from(fresh.height_mm.max(1)) * u64::from(plan.height))
                    / u64::from(fresh.height.max(1)))
                .max(1) as u32,
            ]);
            let mut body = self.root_body();
            put16(&mut body, plan.width);
            put16(&mut body, plan.height);
            put32(&mut body, size[0]);
            put32(&mut body, size[1]);
            self.wire.send(self.opcode, SET_SIZE, body)?;
            self.barrier()?;
            for crtc in &plan.crtcs {
                self.set_crtc(crtc)?;
            }
            let mut body = self.root_body();
            put32(&mut body, plan.primary);
            self.wire.send(self.opcode, SET_PRIMARY, body)?;
            self.barrier()?;
            let after = self.snapshot()?;
            if !after.matches(plan) {
                return Err(invalid(
                    "Applied topology did not match the requested layout",
                ));
            }
            Ok(after)
        })();
        self.wire.batch_deadline = previous;
        let ungrab = self
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.barrier());
        match (result, ungrab) {
            (Ok(s), Ok(())) => Ok(s),
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    }
}

impl Drop for Randr {
    fn drop(&mut self) {
        if let Some(window) = self.lease {
            let _ = self
                .wire
                .send(DESTROY_WINDOW, 0, window.to_le_bytes().to_vec());
            let _ = self.barrier();
        }
    }
}

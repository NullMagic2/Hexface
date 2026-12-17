//! Module: hexface.wm_session
//! Purpose: Persist bounded WM window states and match returning session identities.
//! Created: 2026-12-08
//! Architecture: JSON stores data only, never launch commands. Native WM integration supplies
//! identity/geometry snapshots; unique matches are consumed once and map onto current outputs.
use crate::desktop_snap::DesktopSnapLayout;
pub const MAX_WORKSPACES: u32 = 64;
use hextk::x11::*;
use crate::{PixelRect, ScaleFactor};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
pub const SESSION_REQUEST: &[u8] = b"_HEXFACE_WM_SESSION";
pub const SESSION_RECEIPT: &[u8] = b"_HEXFACE_WM_SESSION_RECEIPT";
pub const VERSION: u32 = 1;
pub const SAVE: u32 = 1;
pub const QUERY: u32 = 0;
pub const MAX_WINDOWS: usize = 1024;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TEXT: usize = 4096;
const MAX_ARGS: usize = 64;
const SM_ID_SCORE: u32 = 100;
const ROLE_SCORE: u32 = 20;
const TITLE_SCORE: u32 = 2;
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionIdentity {
    pub client_id: Option<String>,
    pub role: String,
    pub instance: String,
    pub class: String,
    pub title: String,
    pub command: Vec<String>,
}

impl SessionIdentity {
    pub fn valid(&self) -> bool {
        let text = |s: &str| s.len() <= MAX_TEXT && !s.contains('\0');
        (self.client_id.is_some() || !self.command.is_empty())
            && !self.class.is_empty()
            && [&self.role, &self.instance, &self.class, &self.title]
                .into_iter()
                .all(|s| text(s))
            && self
                .client_id
                .as_ref()
                .is_none_or(|s| !s.is_empty() && text(s))
            && self.command.len() <= MAX_ARGS
            && self.command.iter().all(|s| text(s))
    }
    fn score(&self, other: &Self) -> Option<u32> {
        if !self.valid()
            || !other.valid()
            || self.class != other.class
            || self.instance != other.instance
        {
            return None;
        }
        match (&self.client_id, &other.client_id) {
            (Some(a), Some(b)) if a == b => (),
            (None, None) if !self.command.is_empty() && self.command == other.command => (),
            _ => return None,
        }
        if self.role != other.role {
            return None;
        }
        if self.role.is_empty() && self.title != other.title {
            return None;
        }
        Some(
            u32::from(self.client_id.is_some()) * SM_ID_SCORE
                + u32::from(!self.role.is_empty()) * ROLE_SCORE
                + u32::from(self.title == other.title) * TITLE_SCORE
                + u32::from(self.client_id.is_none() && self.command == other.command),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionWindow {
    pub identity: SessionIdentity,
    pub normal: PixelRect,
    pub output: String,
    pub output_bounds: PixelRect,
    pub scale: ScaleFactor,
    pub workspace: u32,
    pub horizontal: bool,
    pub vertical: bool,
    pub fullscreen: bool,
    pub minimized: bool,
    pub shaded: bool,
    pub above: bool,
    pub below: bool,
    pub snap: Option<DesktopSnapLayout>,
}

#[derive(Clone, Debug, Default)]
pub struct SessionBook {
    pub windows: Vec<SessionWindow>,
    pub current: u32,
    used: BTreeSet<usize>,
}

impl SessionBook {
    pub fn new(windows: Vec<SessionWindow>) -> io::Result<Self> {
        let book = Self {
            windows,
            current: 0,
            used: BTreeSet::new(),
        };
        book.validate()?;
        Ok(book)
    }
    fn validate(&self) -> io::Result<()> {
        if self.windows.len() > MAX_WINDOWS || self.current >= MAX_WORKSPACES {
            return Err(io::Error::other("Session window bound"));
        }
        for w in &self.windows {
            if !w.identity.valid()
                || w.output.len() > MAX_TEXT
                || w.output.contains('\0')
                || w.workspace != u32::MAX && w.workspace >= MAX_WORKSPACES
                || w.above && w.below
            {
                return Err(io::Error::other("Invalid session identity/state"));
            }
            for r in [w.normal, w.output_bounds] {
                if r.is_empty()
                    || r.width() > u32::from(u16::MAX)
                    || r.height() > u32::from(u16::MAX)
                    || i16::try_from(r.x()).is_err()
                    || i16::try_from(r.y()).is_err()
                {
                    return Err(io::Error::other("Session geometry outside native limits"));
                }
            }
        }
        Ok(())
    }
    /// An indistinguishable duplicate is refused, rather than assigning another window's state.
    pub fn claim(&mut self, identity: &SessionIdentity) -> Option<SessionWindow> {
        let candidates = self
            .windows
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.used.contains(i))
            .filter_map(|(i, w)| identity.score(&w.identity).map(|score| (score, i)))
            .collect::<Vec<_>>();
        let best = candidates.iter().map(|(score, _)| *score).max()?;
        let matches = candidates
            .iter()
            .filter(|(score, _)| *score == best)
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return None;
        }
        let index = matches[0].1;
        self.used.insert(index);
        Some(self.windows[index].clone())
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("Session file bound"));
        }
        Self::from_value(serde_json::from_slice(&bytes).map_err(io::Error::other)?)
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(&self.value()).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("Session file bound"));
        }
        if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
            return Err(io::Error::other(
                "Session destination must be a regular file",
            ));
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let stage = parent.join(format!(
            ".hexface-session-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&stage)?;
            file.write_all(&bytes)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&stage, path)?;
            fs::File::open(parent)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(stage);
        }
        result
    }
    pub fn value(&self) -> Value {
        json!({"version":VERSION,"current":self.current,"windows":self.windows.iter().map(|w|json!({"identity":{"client_id":w.identity.client_id,"role":w.identity.role,"instance":w.identity.instance,"class":w.identity.class,"title":w.identity.title,"command":w.identity.command},"normal":[w.normal.x(),w.normal.y(),w.normal.width() as i64,w.normal.height() as i64],"output":w.output,"output_bounds":[w.output_bounds.x(),w.output_bounds.y(),w.output_bounds.width() as i64,w.output_bounds.height() as i64],"scale":[w.scale.numerator(),w.scale.denominator()],"workspace":w.workspace,"horizontal":w.horizontal,"vertical":w.vertical,"fullscreen":w.fullscreen,"minimized":w.minimized,"shaded":w.shaded,"above":w.above,"below":w.below,"snap":w.snap.map(|s|s as u32)})).collect::<Vec<_>>()})
    }
    pub fn from_value(value: Value) -> io::Result<Self> {
        let err = || io::Error::other("Invalid session schema");
        let keys = |v: &Value, expected: &[&str]| {
            v.as_object().is_some_and(|o| {
                o.len() == expected.len() && expected.iter().all(|k| o.contains_key(*k))
            })
        };
        if !keys(&value, &["version", "current", "windows"])
            || value["version"].as_u64() != Some(u64::from(VERSION))
        {
            return Err(err());
        }
        let list = value["windows"]
            .as_array()
            .filter(|v| v.len() <= MAX_WINDOWS)
            .ok_or_else(err)?;
        let mut windows = Vec::new();
        let string = |v: &Value| v.as_str().map(str::to_owned).ok_or_else(err);
        let number = |v: &Value| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(err)
        };
        let flag = |v: &Value| v.as_bool().ok_or_else(err);
        let rectangle = |v: &Value| -> io::Result<PixelRect> {
            let a = v.as_array().filter(|a| a.len() == 4).ok_or_else(err)?;
            PixelRect::new(
                a[0].as_i64().ok_or_else(err)?,
                a[1].as_i64().ok_or_else(err)?,
                number(&a[2])?,
                number(&a[3])?,
            )
            .map_err(io::Error::other)
        };
        for w in list {
            if !keys(
                w,
                &[
                    "identity",
                    "normal",
                    "output",
                    "output_bounds",
                    "scale",
                    "workspace",
                    "horizontal",
                    "vertical",
                    "fullscreen",
                    "minimized",
                    "shaded",
                    "above",
                    "below",
                    "snap",
                ],
            ) || !keys(
                &w["identity"],
                &["client_id", "role", "instance", "class", "title", "command"],
            ) {
                return Err(err());
            }
            let id = &w["identity"];
            let command = id["command"]
                .as_array()
                .filter(|v| v.len() <= MAX_ARGS)
                .ok_or_else(err)?
                .iter()
                .map(&string)
                .collect::<io::Result<Vec<_>>>()?;
            let scale = w["scale"]
                .as_array()
                .filter(|a| a.len() == 2)
                .ok_or_else(err)?;
            windows.push(SessionWindow {
                identity: SessionIdentity {
                    client_id: if id["client_id"].is_null() {
                        None
                    } else {
                        Some(string(&id["client_id"])?)
                    },
                    role: string(&id["role"])?,
                    instance: string(&id["instance"])?,
                    class: string(&id["class"])?,
                    title: string(&id["title"])?,
                    command,
                },
                normal: rectangle(&w["normal"])?,
                output: string(&w["output"])?,
                output_bounds: rectangle(&w["output_bounds"])?,
                scale: ScaleFactor::new(number(&scale[0])?, number(&scale[1])?)
                    .map_err(io::Error::other)?,
                workspace: number(&w["workspace"])?,
                horizontal: flag(&w["horizontal"])?,
                vertical: flag(&w["vertical"])?,
                fullscreen: flag(&w["fullscreen"])?,
                minimized: flag(&w["minimized"])?,
                shaded: flag(&w["shaded"])?,
                above: flag(&w["above"])?,
                below: flag(&w["below"])?,
                snap: if w["snap"].is_null() {
                    None
                } else {
                    Some(
                        DesktopSnapLayout::from_word(number(&w["snap"])?)
                            .map_err(io::Error::other)?,
                    )
                },
            });
        }
        let mut book = Self::new(windows)?;
        book.current = number(&value["current"])?;
        book.validate()?;
        Ok(book)
    }
}

pub fn path_for(config: &Path, display: &str) -> io::Result<PathBuf> {
    let d = X11Display::parse(display).map_err(io::Error::other)?;
    Ok(config.with_extension(format!("wm-session-{}-{}.json", d.display, d.screen)))
}

pub fn restore_geometry(
    w: &SessionWindow,
    outputs: &[(String, PixelRect, ScaleFactor)],
) -> Option<(usize, PixelRect)> {
    let index = outputs.iter().position(|o| o.0 == w.output).or_else(|| {
        outputs
            .iter()
            .enumerate()
            .min_by_key(|(_, o)| {
                let dx = i128::from(o.1.x()) - i128::from(w.output_bounds.x());
                let dy = i128::from(o.1.y()) - i128::from(w.output_bounds.y());
                dx * dx + dy * dy
            })
            .map(|(i, _)| i)
    })?;
    let (_, bounds, scale) = &outputs[index];
    let project = |v: i64| -> Option<i64> {
        i64::try_from(
            i128::from(v) * i128::from(scale.numerator()) * i128::from(w.scale.denominator())
                / (i128::from(scale.denominator()) * i128::from(w.scale.numerator())),
        )
        .ok()
    };
    let rect = PixelRect::new(
        bounds
            .x()
            .checked_add(project(w.normal.x() - w.output_bounds.x())?)?,
        bounds
            .y()
            .checked_add(project(w.normal.y() - w.output_bounds.y())?)?,
        u32::try_from(project(i64::from(w.normal.width()))?.max(1)).ok()?,
        u32::try_from(project(i64::from(w.normal.height()))?.max(1)).ok()?,
    )
    .ok()?;
    Some((index, crate::window_placement::keep_visible(rect, *bounds)))
}

/// Ask only the currently advertised Hexface WM to save, and require its qualified receipt.
pub fn request_save(display: &str) -> io::Result<bool> {
    let mut x = X11Connection::connect(
        X11Display::parse(display).map_err(io::Error::other)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        IO_TIMEOUT,
    )
    .map_err(io::Error::other)?;
    let root = x.peer_window(x.screen().root).map_err(io::Error::other)?;
    let atom = |x: &mut X11Connection, n: &[u8]| -> io::Result<X11Atom> {
        x.intern_atom(
            &X11AtomName::new(n.to_vec()).map_err(io::Error::other)?,
            false,
        )
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("Missing WM session atom"))
    };
    let request = atom(&mut x, SESSION_REQUEST)?;
    let supported = atom(&mut x, b"_NET_SUPPORTED")?;
    let atoms = atom(&mut x, b"ATOM")?;
    let p = x
        .get_property(root, supported, Some(atoms), 0, 1024, false)
        .map_err(io::Error::other)?;
    if !p.data.is_some_and(|d| {
        d.format() == 32
            && d.encoded()
                .chunks_exact(4)
                .any(|v| u32::from_le_bytes(v.try_into().unwrap()) == request.id())
    }) {
        return Ok(false);
    }
    let receipt = atom(&mut x, SESSION_RECEIPT)?;
    let cardinal = atom(&mut x, b"CARDINAL")?;
    let nonce = (NEXT.fetch_add(1, Ordering::Relaxed) as u32)
        .wrapping_add(std::process::id())
        .max(1);
    let (requestor, _, _) = x
        .create_output_window(
            root,
            X11WindowGeometry {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            X11EventMask::PROPERTY_CHANGED,
            true,
        )
        .map_err(io::Error::other)?;
    let reply_window = x.peer_window(requestor.id()).map_err(io::Error::other)?;
    x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: root,
        message_type: request,
        payload: [VERSION, SAVE, nonce, requestor.id(), 0],
        event_mask: X11EventMask::SUBSTRUCTURE,
    })
    .map_err(io::Error::other)?;
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        let p = x
            .get_property(reply_window, receipt, Some(cardinal), 0, 5, false)
            .map_err(io::Error::other)?;
        if let Some(d) = p.data.filter(|d| d.format() == 32 && d.units() == 5) {
            let v = d
                .encoded()
                .chunks_exact(4)
                .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                .collect::<Vec<_>>();
            if v[..2] == [VERSION, nonce] {
                return if v[2] == 0 {
                    Ok(true)
                } else {
                    Err(io::Error::other("WM session checkpoint failed"))
                };
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WM session receipt deadline",
            ));
        }
        std::thread::sleep(POLL);
    }
}

pub const SESSION_BRIDGE: &[u8] = b"_HEXFACE_WM_SESSION_BRIDGE";
pub const SESSION_DATA: &[u8] = b"_HEXFACE_WM_SESSION_DATA";
pub const SNAPSHOT: u32 = 2;
pub const RESTORE: u32 = 3;
pub const MAX_BRIDGE_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug)]
pub struct WmTransfer {
    pub generation: u64,
    pub nonce: u32,
    pub book: Option<SessionBook>,
}
impl WmTransfer {
    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        let bytes=serde_json::to_vec(&json!({"version":VERSION,"generation":self.generation,"nonce":self.nonce,"layout":self.book.as_ref().map(SessionBook::value)})).map_err(io::Error::other)?;
        if bytes.len() > MAX_BRIDGE_BYTES {
            return Err(io::Error::other("WM bridge byte budget"));
        }
        Ok(bytes)
    }
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_BRIDGE_BYTES {
            return Err(io::Error::other("WM bridge byte budget"));
        }
        let v: Value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        if !v.as_object().is_some_and(|o| {
            o.len() == 4
                && ["version", "generation", "nonce", "layout"]
                    .iter()
                    .all(|k| o.contains_key(*k))
        }) || v["version"] != VERSION
        {
            return Err(io::Error::other("WM bridge schema"));
        }
        let generation = v["generation"]
            .as_u64()
            .filter(|g| *g > 0)
            .ok_or_else(|| io::Error::other("WM bridge generation"))?;
        let nonce = v["nonce"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| io::Error::other("WM bridge nonce"))?;
        let book = if v["layout"].is_null() {
            None
        } else {
            Some(SessionBook::from_value(v["layout"].clone())?)
        };
        Ok(Self {
            generation,
            nonce,
            book,
        })
    }
}

/// Transfer layout data through a private requestor window, pinned to the current native WM.
/// Missing capability returns None; missing/foreign/stale acknowledgements never return layout.
pub fn transfer_layout(
    display: &str,
    generation: u64,
    operation: u32,
    book: Option<SessionBook>,
) -> io::Result<Option<WmTransfer>> {
    if generation == 0 || ![SNAPSHOT, RESTORE].contains(&operation) {
        return Err(io::Error::other("WM transfer intent"));
    }
    let mut x = X11Connection::connect(
        X11Display::parse(display).map_err(io::Error::other)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        IO_TIMEOUT,
    )
    .map_err(io::Error::other)?;
    let root = x.peer_window(x.screen().root).map_err(io::Error::other)?;
    let atom = |x: &mut X11Connection, name: &[u8]| -> io::Result<X11Atom> {
        x.intern_atom(
            &X11AtomName::new(name.to_vec()).map_err(io::Error::other)?,
            false,
        )
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("WM bridge atom"))
    };
    let window = atom(&mut x, b"WINDOW")?;
    let cardinal = atom(&mut x, b"CARDINAL")?;
    let utf8 = atom(&mut x, b"UTF8_STRING")?;
    let atoms = atom(&mut x, b"ATOM")?;
    let check = atom(&mut x, b"_NET_SUPPORTING_WM_CHECK")?;
    let supported = atom(&mut x, b"_NET_SUPPORTED")?;
    let capability = atom(&mut x, SESSION_BRIDGE)?;
    let request = atom(&mut x, SESSION_REQUEST)?;
    let receipt = atom(&mut x, SESSION_RECEIPT)?;
    let name = atom(&mut x, b"_NET_WM_NAME")?;
    fn words(
        x: &mut X11Connection,
        peer: X11PeerWindow,
        property: X11Atom,
        kind: X11Atom,
        max: u32,
    ) -> io::Result<Vec<u32>> {
        let p = x
            .get_property(peer, property, Some(kind), 0, max, false)
            .map_err(io::Error::other)?;
        Ok(p.data
            .filter(|d| d.format() == 32 && p.property_type == Some(kind) && p.bytes_after == 0)
            .map(|d| {
                d.encoded()
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                    .collect()
            })
            .unwrap_or_default())
    }
    let owner = words(&mut x, root, check, window, 1)?;
    let Some(id) = owner.first().copied().filter(|_| owner.len() == 1) else {
        return Ok(None);
    };
    let peer = x.peer_window(id).map_err(io::Error::other)?;
    // A check window left by a window manager that died means none is running.
    if words(&mut x, peer, check, window, 1).ok().as_ref() != Some(&owner)
        || !words(&mut x, root, supported, atoms, 1024)?.contains(&capability.id())
    {
        return Ok(None);
    }
    let p = x
        .get_property(peer, name, Some(utf8), 0, 64, false)
        .map_err(io::Error::other)?;
    if !p.data.is_some_and(|d| {
        d.format() == 8
            && p.property_type == Some(utf8)
            && p.bytes_after == 0
            && (d.encoded() == b"HexTk Window Manager"
                || d.encoded()
                    == format!(
                        "{} Window Manager",
                        "Hexface"
                    )
                    .as_bytes())
    }) {
        return Ok(None);
    }
    let mut random = [0; 4];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let nonce = u32::from_le_bytes(random).max(1);
    let input = WmTransfer {
        generation,
        nonce,
        book,
    };

    let (requestor, _, _) = x
        .create_output_window(
            root,
            X11WindowGeometry {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            X11EventMask::PROPERTY_CHANGED,
            true,
        )
        .map_err(io::Error::other)?;
    let response = x.peer_window(requestor.id()).map_err(io::Error::other)?;
    write_transfer(&mut x, response, &input)?;
    x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: root,
        message_type: request,
        payload: [VERSION, operation, nonce, requestor.id(), 0],
        event_mask: X11EventMask::SUBSTRUCTURE,
    })
    .map_err(io::Error::other)?;
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        if words(&mut x, root, check, window, 1)? != owner
            || words(&mut x, peer, check, window, 1)? != owner
        {
            return Err(io::Error::other("WM authority changed during handoff"));
        }
        let ack = words(&mut x, response, receipt, cardinal, 5)?;
        if ack.len() == 5 && ack[..2] == [VERSION, nonce] && ack[4] == id {
            if ack[2] != 0 {
                return Err(io::Error::other("WM refused layout handoff"));
            }
            let transfer = read_transfer(&mut x, response)?;
            if transfer.generation != generation
                || transfer.nonce != nonce
                || transfer.book.as_ref().map_or(0, |b| b.windows.len()) != ack[3] as usize
            {
                return Err(io::Error::other("Stale WM layout receipt"));
            }
            return Ok(Some(transfer));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WM layout handoff deadline",
            ));
        }
        std::thread::sleep(POLL);
    }
}

fn bridge_atom(x: &mut X11Connection, name: &[u8]) -> io::Result<X11Atom> {
    x.intern_atom(
        &X11AtomName::new(name.to_vec()).map_err(io::Error::other)?,
        false,
    )
    .map_err(io::Error::other)?
    .ok_or_else(|| io::Error::other("WM data atom"))
}

/// The installed SDK limits each X property to 16 KiB. Fixed bounded chunks carry one envelope;
/// its length descriptor is published last, then the generation-qualified request/receipt.
pub fn write_transfer(
    x: &mut X11Connection,
    window: X11PeerWindow,
    transfer: &WmTransfer,
) -> io::Result<()> {
    let bytes = transfer.bytes()?;
    let size = x.maximum_property_bytes();
    if size == 0 {
        return Err(io::Error::other("WM property capacity"));
    }
    let utf8 = bridge_atom(x, b"UTF8_STRING")?;
    for (index, chunk) in bytes.chunks(size).enumerate() {
        let atom = bridge_atom(x, format!("_HEXFACE_WM_SESSION_DATA_{index}").as_bytes())?;
        x.change_peer_property(
            window,
            atom,
            utf8,
            &X11PropertyData::from_bytes(chunk.to_vec()).map_err(io::Error::other)?,
        )
        .map_err(io::Error::other)?;
    }
    let property = bridge_atom(x, SESSION_DATA)?;
    let cardinal = bridge_atom(x, b"CARDINAL")?;
    let count = bytes.len().div_ceil(size);
    x.change_peer_property(
        window,
        property,
        cardinal,
        &X11PropertyData::from_words(vec![VERSION, bytes.len() as u32, size as u32, count as u32])
            .map_err(io::Error::other)?,
    )
    .map_err(io::Error::other)?;
    Ok(())
}

pub fn read_transfer(x: &mut X11Connection, window: X11PeerWindow) -> io::Result<WmTransfer> {
    let property = bridge_atom(x, SESSION_DATA)?;
    let cardinal = bridge_atom(x, b"CARDINAL")?;
    let utf8 = bridge_atom(x, b"UTF8_STRING")?;
    let p = x
        .get_property(window, property, Some(cardinal), 0, 4, false)
        .map_err(io::Error::other)?;
    let data = p
        .data
        .filter(|d| {
            d.format() == 32
                && d.units() == 4
                && p.property_type == Some(cardinal)
                && p.bytes_after == 0
        })
        .ok_or_else(|| io::Error::other("WM chunk descriptor"))?;
    let words = data
        .encoded()
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
        .collect::<Vec<_>>();
    let (length, size, count) = (words[1], words[2], words[3]);
    if words[0] != VERSION as usize
        || length == 0
        || length > MAX_BRIDGE_BYTES
        || size == 0
        || size > MAX_X11_PROPERTY_BYTES
        || count != length.div_ceil(size)
        || count > MAX_BRIDGE_BYTES.div_ceil(x.maximum_property_bytes().max(1))
    {
        return Err(io::Error::other("WM chunk bounds"));
    }
    let mut bytes = Vec::with_capacity(length);
    for index in 0..count {
        let property = bridge_atom(x, format!("_HEXFACE_WM_SESSION_DATA_{index}").as_bytes())?;
        let expected = size.min(length - bytes.len());
        let p = x
            .get_property(
                window,
                property,
                Some(utf8),
                0,
                expected.div_ceil(4) as u32,
                false,
            )
            .map_err(io::Error::other)?;
        let data = p
            .data
            .filter(|d| {
                d.format() == 8
                    && p.property_type == Some(utf8)
                    && p.bytes_after == 0
                    && d.encoded().len() == expected
            })
            .ok_or_else(|| io::Error::other("WM chunk changed or missing"))?;
        bytes.extend_from_slice(data.encoded());
    }
    WmTransfer::parse(&bytes)
}

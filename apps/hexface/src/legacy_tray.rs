//! Module: hexface.legacy_tray
//! Purpose: Own the X11 system-tray selection, validate dock requests and track icon metadata.
//! Created: 2026-12-07
//! Architecture: The installed SDK connection owns one invisible manager. Native Socket widgets
//! embed validated foreign windows; explicit rescue reparents surviving clients before retirement.

use crate::x11::*;
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

pub const MAX_ICONS: usize = 64;
pub const MAX_BALLOON_BYTES: usize = 4096;
const MAX_METADATA_WORDS: u32 = 256;
const MAX_ICON_GEOMETRY: u16 = 4096;
const POLL_EVENTS: usize = 128;
const CONNECTION_TIMEOUT: Duration = Duration::from_millis(500);
const BALLOON_TIMEOUT: Duration = Duration::from_secs(10);
const DOCK: u32 = 0;
const BEGIN_MESSAGE: u32 = 1;
const CANCEL_MESSAGE: u32 = 2;
const XEMBED_VERSION: u32 = 1;
const WORD_BYTES: usize = 4;
const WORD_FORMAT: u8 = 32;
const BYTE_FORMAT: u8 = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyIcon {
    pub window: u32,
    pub name: String,
    pub class: String,
    pub balloon: Option<String>,
}
struct Balloon {
    id: u32,
    length: usize,
    bytes: Vec<u8>,
    deadline: Instant,
}
pub struct LegacyTray {
    connection: X11Connection,
    window: X11Window,
    selection: X11Atom,
    opcode: X11Atom,
    data: X11Atom,
    owned: bool,
    pub icons: BTreeMap<u32, LegacyIcon>,
    balloons: BTreeMap<u32, Balloon>,
    geometry: Option<(bool, u32)>,
    pub error: Option<String>,
}
impl LegacyTray {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut connection = X11Connection::connect(
            X11Display::parse(display).map_err(io::Error::other)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            CONNECTION_TIMEOUT,
        )
        .map_err(io::Error::other)?;
        let screen = X11Display::parse(display).map_err(io::Error::other)?.screen;
        let selection = atom(&mut connection, &format!("_NET_SYSTEM_TRAY_S{screen}"))?;
        let opcode = atom(&mut connection, "_NET_SYSTEM_TRAY_OPCODE")?;
        let data = atom(&mut connection, "_NET_SYSTEM_TRAY_MESSAGE_DATA")?;
        let (window, _) = connection
            .create_window(
                X11WindowGeometry {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                X11EventMask::from_bits(
                    X11EventMask::STRUCTURE.bits() | X11EventMask::PROPERTY_CHANGED.bits(),
                )
                .map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
        let mut this = Self {
            connection,
            window,
            selection,
            opcode,
            data,
            owned: false,
            icons: BTreeMap::new(),
            balloons: BTreeMap::new(),
            geometry: None,
            error: None,
        };
        this.acquire()?;
        Ok(this)
    }
    pub fn owned(&self) -> bool {
        self.owned
    }
    pub fn owner_window(&self) -> u32 {
        self.window.id()
    }
    fn acquire(&mut self) -> io::Result<()> {
        let current = self
            .connection
            .get_selection_owner(self.selection)
            .map_err(io::Error::other)?
            .window;
        if current.is_some_and(|w| w.id() != self.window.id()) {
            self.error = Some("Another X11 tray manager owns this screen".into());
            return Ok(());
        }
        self.connection
            .set_selection_owner(self.selection, Some(self.window), 0)
            .map_err(io::Error::other)?;
        self.owned = self
            .connection
            .get_selection_owner(self.selection)
            .map_err(io::Error::other)?
            .window
            .is_some_and(|w| w.id() == self.window.id());
        if !self.owned {
            return Err(invalid("tray selection acquisition failed"));
        }
        self.error = None;
        let visual = self.connection.screen().visual.id;
        self.publish("_NET_SYSTEM_TRAY_VISUAL", "VISUALID", vec![visual])?;
        self.publish(
            "_NET_SYSTEM_TRAY_COLORS",
            "CARDINAL",
            vec![
                0,
                0,
                0,
                u16::MAX as u32,
                u16::MAX as u32,
                u16::MAX as u32,
                0,
                0,
                0,
                0,
                0,
                0,
            ],
        )?;
        let root = self
            .connection
            .peer_window(self.connection.screen().root)
            .map_err(io::Error::other)?;
        let manager = atom(&mut self.connection, "MANAGER")?;
        self.connection
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination: root,
                window: root,
                message_type: manager,
                payload: [0, self.selection.id(), self.window.id(), 0, 0],
                event_mask: X11EventMask::STRUCTURE,
            })
            .map_err(io::Error::other)?;
        Ok(())
    }
    fn publish(&mut self, name: &str, type_name: &str, values: Vec<u32>) -> io::Result<()> {
        let property = atom(&mut self.connection, name)?;
        let property_type = atom(&mut self.connection, type_name)?;
        self.connection
            .change_property(
                self.window,
                property,
                property_type,
                &X11PropertyData::from_words(values).map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
        Ok(())
    }
    pub fn configure(&mut self, vertical: bool, physical_icon_size: u32) -> io::Result<()> {
        if self.geometry != Some((vertical, physical_icon_size)) {
            self.publish(
                "_NET_SYSTEM_TRAY_ORIENTATION",
                "CARDINAL",
                vec![u32::from(vertical)],
            )?;
            self.publish(
                "_NET_SYSTEM_TRAY_ICON_SIZE",
                "CARDINAL",
                vec![physical_icon_size],
            )?;
            self.geometry = Some((vertical, physical_icon_size));
        }
        Ok(())
    }
    fn metadata(&mut self, window: u32, name: &str) -> io::Result<(u8, Vec<u8>)> {
        let peer = self
            .connection
            .peer_window(window)
            .map_err(io::Error::other)?;
        let property = atom(&mut self.connection, name)?;
        let value = self
            .connection
            .get_property(peer, property, None, 0, MAX_METADATA_WORDS, false)
            .map_err(io::Error::other)?;
        if value.bytes_after != 0 {
            return Err(invalid("tray metadata bound"));
        }
        Ok(value
            .data
            .map(|v| (v.format(), v.encoded().to_vec()))
            .unwrap_or_default())
    }
    fn dock(&mut self, window: u32) -> io::Result<()> {
        if !self.owned || self.icons.contains_key(&window) {
            return Ok(());
        }
        if window == self.window.id()
            || window == self.connection.screen().root
            || self.icons.len() >= MAX_ICONS
        {
            return Err(invalid("invalid tray dock window/capacity"));
        }
        let peer = self
            .connection
            .peer_window(window)
            .map_err(io::Error::other)?;
        let geometry = self
            .connection
            .query_window_geometry(peer)
            .map_err(io::Error::other)?;
        let tree = self
            .connection
            .query_window_tree(peer)
            .map_err(io::Error::other)?;
        if geometry.root.id() != self.connection.screen().root
            || tree.parent.map(|p| p.id()) != Some(self.connection.screen().root)
            || geometry.geometry.width > MAX_ICON_GEOMETRY
            || geometry.geometry.height > MAX_ICON_GEOMETRY
            || self
                .connection
                .query_window_attributes(peer)
                .map_err(io::Error::other)?
                .input_only
        {
            return Err(invalid("dock requires a root child InputOutput window"));
        }
        let (format, info) = self.metadata(window, "_XEMBED_INFO")?;
        if format != WORD_FORMAT
            || info.len() != WORD_BYTES * 2
            || u32::from_le_bytes(info[..WORD_BYTES].try_into().unwrap()) > XEMBED_VERSION
        {
            return Err(invalid("invalid tray XEmbed metadata"));
        }
        let name = self
            .metadata(window, "_NET_WM_NAME")
            .ok()
            .filter(|(f, _)| *f == BYTE_FORMAT)
            .map(|(_, b)| {
                String::from_utf8_lossy(&b)
                    .trim_end_matches('\0')
                    .to_owned()
            })
            .unwrap_or_default();
        let class = self
            .metadata(window, "WM_CLASS")
            .ok()
            .filter(|(f, _)| *f == BYTE_FORMAT)
            .map(|(_, b)| String::from_utf8_lossy(&b).replace('\0', " "))
            .unwrap_or_default();
        self.connection
            .set_peer_event_mask(
                peer,
                X11EventMask::from_bits(
                    X11EventMask::STRUCTURE.bits() | X11EventMask::PROPERTY_CHANGED.bits(),
                )
                .map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
        self.icons.insert(
            window,
            LegacyIcon {
                window,
                name,
                class,
                balloon: None,
            },
        );
        Ok(())
    }
    pub fn rescue_from(&mut self, window: u32, host: u32) {
        if self
            .connection
            .peer_window(window)
            .ok()
            .and_then(|w| self.connection.query_window_tree(w).ok())
            .and_then(|t| t.parent)
            .is_some_and(|p| p.id() == host)
        {
            self.rescue(window);
        }
    }
    pub fn rescue(&mut self, window: u32) {
        if let (Ok(peer), Ok(root)) = (
            self.connection.peer_window(window),
            self.connection.peer_window(self.connection.screen().root),
        ) {
            let _ = self
                .connection
                .desktop_operation(X11DesktopOperation::Native(
                    X11NativeDesktopOperation::PeerCore {
                        window: peer,
                        operation: X11PeerCoreOperation::Unmap,
                    },
                ));
            let _ = self
                .connection
                .desktop_operation(X11DesktopOperation::Native(
                    X11NativeDesktopOperation::PeerCore {
                        window: peer,
                        operation: X11PeerCoreOperation::Reparent {
                            parent: root,
                            x: 0,
                            y: 0,
                        },
                    },
                ));
            let _ = self.connection.synchronize();
        }
    }
    pub fn poll(&mut self) -> io::Result<()> {
        let owner = self
            .connection
            .get_selection_owner(self.selection)
            .map_err(io::Error::other)?
            .window;
        if self.owned && owner.is_none_or(|w| w.id() != self.window.id()) {
            self.owned = false;
            for id in self.icons.keys().copied().collect::<Vec<_>>() {
                self.rescue(id);
            }
            self.icons.clear();
            self.balloons.clear();
            self.error = Some("X11 tray selection ownership lost".into());
        }
        if !self.owned {
            if owner.is_none() {
                self.acquire()?;
            }
            return Ok(());
        }
        for _ in 0..POLL_EVENTS {
            let Some(message) = self
                .connection
                .poll_message(Duration::ZERO)
                .map_err(io::Error::other)?
            else {
                break;
            };
            let X11ServerMessage::Event(event) = message else {
                continue;
            };
            match event.kind {
                X11EventKind::ClientMessage {
                    window,
                    message_type,
                    format,
                    data,
                } if message_type == self.opcode.id() && format == WORD_FORMAT => {
                    let words = data
                        .chunks_exact(WORD_BYTES)
                        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    match words[1] {
                        DOCK if window == self.window.id() => {
                            if let Err(error) = self.dock(words[2]) {
                                self.error = Some(error.to_string());
                            }
                        }
                        BEGIN_MESSAGE if self.icons.contains_key(&window) => {
                            let length = words[3] as usize;
                            if length <= MAX_BALLOON_BYTES {
                                self.balloons.insert(
                                    window,
                                    Balloon {
                                        id: words[4],
                                        length,
                                        bytes: Vec::new(),
                                        deadline: Instant::now()
                                            + Duration::from_millis(u64::from(words[2]))
                                                .min(BALLOON_TIMEOUT),
                                    },
                                );
                            }
                        }
                        CANCEL_MESSAGE => {
                            if self.balloons.get(&window).is_some_and(|b| b.id == words[2]) {
                                self.balloons.remove(&window);
                                if let Some(icon) = self.icons.get_mut(&window) {
                                    icon.balloon = None;
                                }
                            }
                        }
                        _ => (),
                    }
                }
                X11EventKind::ClientMessage {
                    window,
                    message_type,
                    format,
                    data,
                } if message_type == self.data.id() && format == BYTE_FORMAT => {
                    if let Some(balloon) = self.balloons.get_mut(&window) {
                        let remaining = balloon.length.saturating_sub(balloon.bytes.len());
                        balloon
                            .bytes
                            .extend_from_slice(&data[..remaining.min(data.len())]);
                        if balloon.bytes.len() == balloon.length {
                            if let Some(icon) = self.icons.get_mut(&window) {
                                icon.balloon =
                                    Some(String::from_utf8_lossy(&balloon.bytes).replace('\0', ""));
                            }
                        }
                    }
                }
                X11EventKind::PropertyChanged { window, .. }
                    if self.icons.contains_key(&window) =>
                {
                    let name = self.metadata(window, "_NET_WM_NAME").ok().map(|(_, b)| {
                        String::from_utf8_lossy(&b)
                            .trim_end_matches('\0')
                            .to_owned()
                    });
                    if let (Some(icon), Some(name)) = (self.icons.get_mut(&window), name) {
                        icon.name = name;
                    }
                }
                _ => (),
            }
        }
        let dead = self
            .icons
            .keys()
            .copied()
            .filter(|id| {
                self.connection
                    .peer_window(*id)
                    .ok()
                    .is_none_or(|p| self.connection.query_window_geometry(p).is_err())
            })
            .collect::<Vec<_>>();
        for id in dead {
            self.icons.remove(&id);
            self.balloons.remove(&id);
        }
        let expired = self
            .balloons
            .iter()
            .filter(|(_, b)| b.deadline <= Instant::now())
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in expired {
            self.balloons.remove(&id);
            if let Some(icon) = self.icons.get_mut(&id) {
                icon.balloon = None;
            }
        }
        Ok(())
    }
}
impl Drop for LegacyTray {
    fn drop(&mut self) {
        for id in self.icons.keys().copied().collect::<Vec<_>>() {
            self.rescue(id);
        }
        if self
            .connection
            .get_selection_owner(self.selection)
            .ok()
            .and_then(|o| o.window)
            .is_some_and(|w| w.id() == self.window.id())
        {
            let _ = self.connection.set_selection_owner(self.selection, None, 0);
        }
        let _ = self.connection.destroy_window(self.window);
    }
}
fn atom(connection: &mut X11Connection, name: &str) -> io::Result<X11Atom> {
    connection
        .intern_atom(
            &X11AtomName::new(name.as_bytes().to_vec()).map_err(io::Error::other)?,
            false,
        )
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("missing tray atom"))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

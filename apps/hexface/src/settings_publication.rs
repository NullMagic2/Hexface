//! Module: hexface.settings_publication
//! Purpose: Publish owned XSETTINGS selections and preserve unrelated X resources.
//! Created: 2026-12-07
//! Architecture: Installed SDK X11 tokens own per-screen manager windows. Typed Xfconf values
//! feed bounded serialization; ownership is checked before each update and never reacquired.

use crate::x11::xsettings::{X11Setting, X11SettingValue, parse_settings};
use crate::x11::*;
use crate::xfconf::XfconfValue;
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};
const LIMIT: usize = MAX_X11_PROPERTY_BYTES;
const MAX_ENTRIES: usize = 4096;
const NAME_LIMIT: usize = 1024;
const WORD: usize = 4;
const PACKET_HEADER: usize = 12;
const MM_PER_INCH: f64 = 25.4;
const INTEGER: u8 = 0;
const STRING: u8 = 1;
const COLOR: u8 = 2;
const DPI_UNIT: i32 = 1024;
const DEFAULT_DPI: i32 = 96;
const DPI_LOW: i32 = 50;
const DPI_HIGH: i32 = 500;
// A stalled graphics driver can hold the server for seconds. Losing this connection would
// end the service, so wait it out.
const TIMEOUT: Duration = Duration::from_secs(60);
const EVENT_LIMIT: usize = 256;
const RESOURCE_MAP: &[(&str, &str)] = &[
    ("Xft/Antialias", "Xft.antialias"),
    ("Xft/Hinting", "Xft.hinting"),
    ("Xft/HintStyle", "Xft.hintstyle"),
    ("Xft/RGBA", "Xft.rgba"),
    ("Xft/Lcdfilter", "Xft.lcdfilter"),
    ("Xft/DPI", "Xft.dpi"),
    ("Gtk/CursorThemeName", "Xcursor.theme"),
    ("Gtk/CursorThemeSize", "Xcursor.size"),
];

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn from_xfconf(
    values: &BTreeMap<String, XfconfValue>,
    screen_dpi: i32,
) -> io::Result<BTreeMap<String, X11SettingValue>> {
    if values
        .get("/Gdk/WindowScalingFactor")
        .is_some_and(|v| !matches!(v, XfconfValue::I32(n) if *n > 0))
    {
        return Err(invalid(
            "Compatibility window scale requires a positive integer",
        ));
    }
    let mut result = BTreeMap::new();
    for (name, value) in values {
        let Some(name) = name.strip_prefix('/') else {
            continue;
        };
        if !["Net/", "Xft/", "Gtk/", "Gdk/"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        let value = match value {
            XfconfValue::Bool(b) => X11SettingValue::Integer(i32::from(*b)),
            XfconfValue::I32(n) => X11SettingValue::Integer(*n),
            XfconfValue::String(s) => X11SettingValue::String(s.as_bytes().into()),
            _ => continue,
        };
        result.insert(name.into(), value);
    }
    let dpi = match result.get("Xft/DPI") {
        Some(X11SettingValue::Integer(n)) if *n > 0 => *n,
        _ => screen_dpi.clamp(DPI_LOW, DPI_HIGH),
    };
    result.insert(
        "Xft/DPI".into(),
        X11SettingValue::Integer(
            dpi.checked_mul(DPI_UNIT)
                .ok_or_else(|| invalid("DPI overflow"))?,
        ),
    );
    // XSETTINGS defines one integer compatibility scale; fractional per-output metadata stays
    // owned by the existing exact-scale controller and is never approximated here.
    if result
        .get("Gdk/WindowScalingFactor")
        .is_some_and(|v| !matches!(v,X11SettingValue::Integer(n) if *n>0))
    {
        return Err(invalid("Invalid compatibility window scale"));
    }
    Ok(result)
}

/// Xfconf stores a logical cursor size; GTK and Xcursor read device pixels on X11.
/// Scale it by the window factor, as GNOME and Xfce do, so the cursor keeps its size.
pub fn physical_cursor(settings: &mut BTreeMap<String, X11SettingValue>) {
    let window = match settings.get("Gdk/WindowScalingFactor") {
        Some(X11SettingValue::Integer(n)) if *n > 1 => *n,
        _ => return,
    };
    let logical = match settings.get("Gtk/CursorThemeSize") {
        Some(X11SettingValue::Integer(n)) if *n > 0 => *n,
        _ => hexface_display::pointer::DEFAULT_CURSOR_SIZE as i32,
    };
    settings.insert(
        "Gtk/CursorThemeSize".into(),
        X11SettingValue::Integer(logical.saturating_mul(window).min(512)),
    );
}

// GTK consumes logical font DPI alongside its integer window scale. Xft clients
// consume physical DPI instead. Always derive both from the original settings.
pub fn application_settings(
    values: &BTreeMap<String, XfconfValue>,
    scale: crate::ScaleFactor,
) -> io::Result<BTreeMap<String, X11SettingValue>> {
    let mut settings = from_xfconf(values, DEFAULT_DPI)?;
    let X11SettingValue::Integer(base) = settings["Xft/DPI"] else {
        return Err(invalid("Invalid font DPI"));
    };
    let ratio = f64::from(scale.numerator()) / f64::from(scale.denominator());
    let window = (ratio.floor() as i32).clamp(1, 4);
    let physical = (f64::from(base) * ratio).round();
    if physical > f64::from(i32::MAX) {
        return Err(invalid("Scaled DPI overflow"));
    }
    for (name, value) in [
        ("Gdk/WindowScalingFactor", window),
        (
            "Gdk/UnscaledDPI",
            (physical / f64::from(window)).round() as i32,
        ),
        ("Xft/DPI", physical as i32),
    ] {
        settings.insert(name.into(), X11SettingValue::Integer(value));
    }
    Ok(settings)
}

#[derive(Default)]
pub struct SettingsPacket {
    pub serial: u32,
    pub entries: BTreeMap<String, X11Setting>,
    initialized: bool,
}

impl SettingsPacket {
    /// Serial and per-entry change serials advance only after changed content. The caller
    /// commits this candidate only after the server accepts publication.
    pub fn candidate(
        &self,
        values: &BTreeMap<String, X11SettingValue>,
    ) -> io::Result<Option<(Vec<u8>, Self)>> {
        if self.initialized
            && self.entries.len() == values.len()
            && values
                .iter()
                .all(|(n, v)| self.entries.get(n).is_some_and(|e| e.value == *v))
        {
            return Ok(None);
        }
        if values.len() > MAX_ENTRIES {
            return Err(invalid("XSETTINGS entry capacity"));
        }
        let serial = self.serial.wrapping_add(1);
        let mut packet = Self {
            serial,
            entries: BTreeMap::new(),
            initialized: true,
        };
        let mut bytes = vec![0; WORD];
        bytes.extend(serial.to_le_bytes());
        bytes.extend((values.len() as u32).to_le_bytes());
        for (name, value) in values {
            if name.is_empty() || name.len() > NAME_LIMIT || name.len() > u16::MAX as usize {
                return Err(invalid("XSETTINGS name capacity"));
            }
            let changed = self
                .entries
                .get(name)
                .filter(|e| e.value == *value)
                .map_or(serial, |e| e.last_change_serial);
            bytes.push(match value {
                X11SettingValue::Integer(_) => INTEGER,
                X11SettingValue::String(_) => STRING,
                X11SettingValue::Color(_) => COLOR,
            });
            bytes.push(0);
            bytes.extend((name.len() as u16).to_le_bytes());
            bytes.extend(name.as_bytes());
            pad(&mut bytes);
            bytes.extend(changed.to_le_bytes());
            match value {
                X11SettingValue::Integer(n) => bytes.extend(n.to_le_bytes()),
                X11SettingValue::String(s) => {
                    if s.len() > LIMIT {
                        return Err(invalid("XSETTINGS string capacity"));
                    }
                    bytes.extend((s.len() as u32).to_le_bytes());
                    bytes.extend(s.as_ref());
                    pad(&mut bytes);
                }
                X11SettingValue::Color(color) => {
                    for n in color {
                        bytes.extend(n.to_le_bytes());
                    }
                }
            }
            if bytes.len() > LIMIT {
                return Err(invalid("XSETTINGS packet capacity"));
            }
            packet.entries.insert(
                name.clone(),
                X11Setting {
                    name: name.clone(),
                    last_change_serial: changed,
                    value: value.clone(),
                },
            );
        }
        parse_settings(&bytes).map_err(io::Error::other)?;
        Ok(Some((bytes, packet)))
    }
}

fn pad(bytes: &mut Vec<u8>) {
    while bytes.len() % WORD != 0 {
        bytes.push(0);
    }
}

pub fn merge_resources(
    old: &str,
    values: &BTreeMap<String, X11SettingValue>,
) -> io::Result<String> {
    if old.len() > LIMIT {
        return Err(invalid("X resource capacity"));
    }
    let mut managed = BTreeMap::new();
    for (setting, key) in RESOURCE_MAP {
        if let Some(value) = values.get(*setting) {
            let text = match value {
                X11SettingValue::Integer(n) if *setting == "Xft/DPI" => {
                    format!("{}", f64::from(*n) / f64::from(DPI_UNIT))
                }
                X11SettingValue::Integer(n) => n.to_string(),
                X11SettingValue::String(s) => {
                    std::str::from_utf8(s).map_err(io::Error::other)?.to_owned()
                }
                _ => continue,
            };
            if text.chars().any(char::is_control) {
                return Err(invalid("Control character in X resource value"));
            }
            managed.insert(*key, text);
        }
    }
    managed.insert("Xcursor.theme_core", "1".into());
    let own = |key: &str| {
        RESOURCE_MAP.iter().any(|(_, n)| *n == key) || key == "Xcursor.theme_core"
    };
    let mut result = String::new();
    for line in old.split_inclusive('\n') {
        let key = line.split_once(':').map(|(k, _)| k.trim());
        if !key.is_some_and(own) {
            result.push_str(line);
        }
    }
    if !result.is_empty() && !result.ends_with('\n') {
        result.push('\n');
    }
    for (key, value) in managed {
        result.push_str(&format!("{key}:\t{value}\n"));
    }
    if result.len() > LIMIT {
        return Err(invalid("X resource capacity"));
    }
    Ok(result)
}

pub struct SettingsPublisher {
    x: X11Connection,
    window: X11Window,
    selection: X11Atom,
    property: X11Atom,
    resources: X11Atom,
    string: X11Atom,
    packet: SettingsPacket,
    lost: bool,
    display: String,
    /// Exact desktop scale of the last publication, when every output agrees on one.
    pub scale: Option<f64>,
}

impl SettingsPublisher {
    pub fn connect(display: &str) -> io::Result<Self> {
        let d = X11Display::parse(display).map_err(io::Error::other)?;
        let screen = d.screen;
        let cookie = crate::toolkit_init::xauthority_cookie(display);
        let mut x =
            X11Connection::connect(d, cookie.as_ref(), TIMEOUT).map_err(io::Error::other)?;
        let selection = atom(&mut x, &format!("_XSETTINGS_S{screen}"))?;
        if x.get_selection_owner(selection)
            .map_err(io::Error::other)?
            .window
            .is_some()
        {
            return Err(invalid("Another XSETTINGS publisher owns this screen"));
        }
        let property = atom(&mut x, "_XSETTINGS_SETTINGS")?;
        let resources = atom(&mut x, "RESOURCE_MANAGER")?;
        let string = atom(&mut x, "STRING")?;
        let (window, _) = x
            .create_window(
                X11WindowGeometry {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                X11EventMask::PROPERTY_CHANGED,
            )
            .map_err(io::Error::other)?;
        x.change_property(
            window,
            property,
            property,
            &X11PropertyData::from_bytes(vec![0; PACKET_HEADER]).map_err(io::Error::other)?,
        )
        .map_err(io::Error::other)?;
        sync(&mut x)?;
        let deadline = Instant::now() + TIMEOUT;
        let mut timestamp = None;
        for _ in 0..EVENT_LIMIT {
            if Instant::now() >= deadline {
                break;
            }
            if let Some(X11ServerMessage::Event(event)) = x
                .poll_message(deadline.saturating_duration_since(Instant::now()))
                .map_err(io::Error::other)?
            {
                if !event.synthetic {
                    if let X11EventKind::PropertyChanged {
                        window: id,
                        atom: changed,
                        time_ms,
                        ..
                    } = event.kind
                    {
                        if id == window.id() && changed == property.id() {
                            timestamp = Some(time_ms);
                            break;
                        }
                    }
                }
            }
        }
        let timestamp =
            timestamp.ok_or_else(|| invalid("XSETTINGS server timestamp unavailable"))?;
        if x.get_selection_owner(selection)
            .map_err(io::Error::other)?
            .window
            .is_some()
        {
            return Err(invalid("XSETTINGS publisher appeared during acquisition"));
        }
        x.set_selection_owner(selection, Some(window), timestamp)
            .map_err(io::Error::other)?;
        let mut result = Self {
            x,
            window,
            selection,
            property,
            resources,
            string,
            packet: SettingsPacket::default(),
            lost: false,
            display: display.into(),
            scale: None,
        };
        result.check()?;
        let root = result
            .x
            .peer_window(result.x.screen().root)
            .map_err(io::Error::other)?;
        let manager = atom(&mut result.x, "MANAGER")?;
        result
            .x
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination: root,
                window: root,
                message_type: manager,
                payload: [timestamp, selection.id(), window.id(), 0, 0],
                event_mask: X11EventMask::STRUCTURE,
            })
            .map_err(io::Error::other)?;
        sync(&mut result.x)?;
        Ok(result)
    }

    pub fn screen_count(&self) -> usize {
        self.x.setup().screens.len()
    }

    // Never use our own XSETTINGS fallback as the next scale input. A single
    // global value cannot represent mixed per-output overrides.
    pub fn publish_desktop(&mut self, values: &BTreeMap<String, XfconfValue>) -> io::Result<bool> {
        use crate::x11::outputs::{X11OutputOptions, X11OutputScaleSource};
        let outputs = self.x.discover_outputs(&X11OutputOptions {
            read_desktop_settings: false,
            single_output_root_icc: false,
            ..Default::default()
        });
        let scale = outputs
            .ok()
            .filter(|s| s.stable_topology)
            .and_then(|snapshot| {
                let first = snapshot.outputs.first()?.scale;
                snapshot
                    .outputs
                    .iter()
                    .all(|o| {
                        o.scale_source == X11OutputScaleSource::NativeProperty && o.scale == first
                    })
                    .then_some(first)
            });
        self.scale = scale.map(|s| f64::from(s.numerator()) / f64::from(s.denominator()));
        let mut settings = match scale {
            Some(scale) => application_settings(values, scale)?,
            None => from_xfconf(values, self.screen_dpi())?,
        };
        physical_cursor(&mut settings);
        self.publish(&settings)
    }

    pub fn screen_dpi(&self) -> i32 {
        let Some(s) = crate::display_modes::Randr::connect(&self.display)
            .and_then(|mut r| r.snapshot())
            .ok()
        else {
            return DEFAULT_DPI;
        };
        if s.width_mm == 0 || s.height_mm == 0 {
            return DEFAULT_DPI;
        }
        let x = (f64::from(s.width) * MM_PER_INCH / f64::from(s.width_mm)) as i32;
        let y = (f64::from(s.height) * MM_PER_INCH / f64::from(s.height_mm)) as i32;
        if x > DPI_LOW && y > DPI_LOW && x < DPI_HIGH && y < DPI_HIGH {
            x.min(y)
        } else {
            DEFAULT_DPI
        }
    }

    pub fn check(&mut self) -> io::Result<()> {
        // The owner query orders earlier SelectionClear events before this observation.
        let owner = self
            .x
            .get_selection_owner(self.selection)
            .map_err(io::Error::other)?
            .window;
        for _ in 0..EVENT_LIMIT {
            match self
                .x
                .poll_message(Duration::ZERO)
                .map_err(io::Error::other)?
            {
                Some(X11ServerMessage::Event(event)) if !event.synthetic => {
                    if matches!(event.kind, X11EventKind::SelectionCleared {owner_window,selection,..}
                        if owner_window == self.window.id() && selection == self.selection.id())
                    {
                        self.lost = true;
                    }
                }
                None => break,
                _ => (),
            }
        }
        if self.lost || owner.is_none_or(|w| w.id() != self.window.id()) {
            self.lost = true;
            return Err(invalid(
                "XSETTINGS selection lost; native publisher stopped",
            ));
        }
        Ok(())
    }

    pub fn publish(&mut self, values: &BTreeMap<String, X11SettingValue>) -> io::Result<bool> {
        self.check()?;
        let candidate = self.packet.candidate(values)?;
        let root = self
            .x
            .peer_window(self.x.screen().root)
            .map_err(io::Error::other)?;
        let current = self
            .x
            .get_property(
                root,
                self.resources,
                Some(self.string),
                0,
                (LIMIT / WORD) as u32,
                false,
            )
            .map_err(io::Error::other)?;
        if current.bytes_after != 0 {
            return Err(invalid("X resource capacity"));
        }
        let old = current.data.as_ref().map(|d| d.encoded()).unwrap_or(&[]);
        let old = std::str::from_utf8(old).map_err(io::Error::other)?;
        let next = merge_resources(old, values)?;
        let resource_changed = old != next;
        self.check()?;
        if let Some((bytes, _)) = &candidate {
            self.x
                .change_property(
                    self.window,
                    self.property,
                    self.property,
                    &X11PropertyData::from_bytes(bytes.clone()).map_err(io::Error::other)?,
                )
                .map_err(io::Error::other)?;
        }
        if resource_changed {
            self.x
                .change_peer_property(
                    root,
                    self.resources,
                    self.string,
                    &X11PropertyData::from_bytes(next.into_bytes()).map_err(io::Error::other)?,
                )
                .map_err(io::Error::other)?;
        }
        sync(&mut self.x)?;
        self.check()?;
        let changed = candidate.is_some() || resource_changed;
        if let Some((_, packet)) = candidate {
            self.packet = packet;
        }
        Ok(changed)
    }
}

fn atom(x: &mut X11Connection, name: &str) -> io::Result<X11Atom> {
    x.intern_atom(
        &X11AtomName::new(name.as_bytes().to_vec()).map_err(io::Error::other)?,
        false,
    )
    .map_err(io::Error::other)?
    .ok_or_else(|| invalid("Settings atom"))
}

fn sync(x: &mut X11Connection) -> io::Result<()> {
    let report = x.synchronize().map_err(io::Error::other)?;
    if !report.errors.is_empty() {
        return Err(invalid("XSETTINGS request rejected"));
    }
    Ok(())
}

//! Module: hexface.settings_editor
//! Purpose: Edit typed Xfconf properties with fresh locks, conflict checks and explicit resets.
//! Created: 2026-12-06
//! Architecture: This application model reuses the shared pinned-owner Xfconf client. Snapshots
//! are observations; Xfconf has no compare-and-swap transaction, so write races are reported
//! after publication and recursive resets compare their entire selected subtree first.

use crate::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection, DesktopBusError};
use crate::xfconf::{
    MAX_XFCONF_PROPERTIES, XFCONF_PATH, XFCONF_SERVICE, XfconfChannel, XfconfError, XfconfValue,
};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::time::Duration;

use hexface_core::dbus::{PATH as BUS_PATH, SERVICE as BUS};
const NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";
const MAX_CHANNEL_BYTES: usize = 255;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_EDITOR_ARRAY_ELEMENTS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueKind {
    String,
    Bool,
    Byte,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    Double,
    Array,
}

impl ValueKind {
    pub const ALL: [Self; 11] = [
        Self::String,
        Self::Bool,
        Self::Byte,
        Self::I16,
        Self::U16,
        Self::I32,
        Self::U32,
        Self::I64,
        Self::U64,
        Self::Double,
        Self::Array,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Bool => "bool",
            Self::Byte => "byte",
            Self::I16 => "int16",
            Self::U16 => "uint16",
            Self::I32 => "int32",
            Self::U32 => "uint32",
            Self::I64 => "int64",
            Self::U64 => "uint64",
            Self::Double => "double",
            Self::Array => "array",
        }
    }

    pub fn of(value: &XfconfValue) -> Self {
        match value {
            XfconfValue::String(_) => Self::String,
            XfconfValue::Bool(_) => Self::Bool,
            XfconfValue::Byte(_) => Self::Byte,
            XfconfValue::I16(_) => Self::I16,
            XfconfValue::U16(_) => Self::U16,
            XfconfValue::I32(_) => Self::I32,
            XfconfValue::U32(_) => Self::U32,
            XfconfValue::I64(_) => Self::I64,
            XfconfValue::U64(_) => Self::U64,
            XfconfValue::Double(_) => Self::Double,
            XfconfValue::Array(_) => Self::Array,
        }
    }

    pub fn parse(self, text: &str) -> Result<XfconfValue, EditorError> {
        let invalid = || EditorError::Invalid(format!("Enter a valid {} value.", self.name()));
        let value = match self {
            Self::String => XfconfValue::String(text.into()),
            Self::Bool => XfconfValue::Bool(match text.trim() {
                "true" => true,
                "false" => false,
                _ => return Err(invalid()),
            }),
            Self::Byte => XfconfValue::Byte(text.trim().parse().map_err(|_| invalid())?),
            Self::I16 => XfconfValue::I16(text.trim().parse().map_err(|_| invalid())?),
            Self::U16 => XfconfValue::U16(text.trim().parse().map_err(|_| invalid())?),
            Self::I32 => XfconfValue::I32(text.trim().parse().map_err(|_| invalid())?),
            Self::U32 => XfconfValue::U32(text.trim().parse().map_err(|_| invalid())?),
            Self::I64 => XfconfValue::I64(text.trim().parse().map_err(|_| invalid())?),
            Self::U64 => XfconfValue::U64(text.trim().parse().map_err(|_| invalid())?),
            Self::Double => XfconfValue::Double(text.trim().parse().map_err(|_| invalid())?),
            Self::Array => {
                return Err(EditorError::Invalid(
                    "Edit array elements using their own typed rows.".into(),
                ));
            }
        };
        value.validate()?;
        Ok(value)
    }
}

pub fn value_text(value: &XfconfValue) -> String {
    match value {
        XfconfValue::String(value) => value.clone(),
        XfconfValue::Bool(value) => value.to_string(),
        XfconfValue::Byte(value) => value.to_string(),
        XfconfValue::I16(value) => value.to_string(),
        XfconfValue::U16(value) => value.to_string(),
        XfconfValue::I32(value) => value.to_string(),
        XfconfValue::U32(value) => value.to_string(),
        XfconfValue::I64(value) => value.to_string(),
        XfconfValue::U64(value) => value.to_string(),
        XfconfValue::Double(value) => value.to_string(),
        XfconfValue::Array(values) => format!("{} typed elements", values.len()),
    }
}

#[derive(Debug)]
pub enum EditorError {
    Configuration(XfconfError),
    Bus(DesktopBusError),
    Invalid(String),
    Conflict(String),
    PublicationChanged(String),
    ResetUncertain {
        path: String,
        cause: Box<XfconfError>,
        observed: Option<ChannelSnapshot>,
    },
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(error) => write!(f, "{error}"),
            Self::Bus(error) => write!(f, "{error}"),
            Self::Invalid(message) => f.write_str(message),
            Self::Conflict(path) => write!(
                f,
                "{path} changed in another client. Reload before applying."
            ),
            Self::ResetUncertain { path, cause, .. } => write!(
                f,
                "Reset {path} failed: {cause}. Server values may have changed; reload before retrying."
            ),
            Self::PublicationChanged(path) => write!(
                f,
                "{path} changed while applying. The write may have applied; reload its current value."
            ),
        }
    }
}

impl Error for EditorError {}

impl From<XfconfError> for EditorError {
    fn from(error: XfconfError) -> Self {
        Self::Configuration(error)
    }
}

impl From<DesktopBusError> for EditorError {
    fn from(error: DesktopBusError) -> Self {
        Self::Bus(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelSnapshot {
    pub channel: String,
    pub owner: String,
    pub properties: BTreeMap<String, XfconfValue>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropertyObservation {
    pub channel: String,
    pub owner: String,
    pub path: String,
    pub value: Option<XfconfValue>,
    pub locked: bool,
}

pub struct ConfigurationEditor {
    channel: XfconfChannel,
    name: String,
}

impl ConfigurationEditor {
    pub fn connect_session(channel: &str) -> Result<Self, EditorError> {
        Ok(Self {
            channel: XfconfChannel::connect_session(channel)?,
            name: channel.into(),
        })
    }

    pub fn connect(bus: DesktopBusConnection, channel: &str) -> Result<Self, EditorError> {
        Ok(Self {
            channel: XfconfChannel::connect(bus, channel)?,
            name: channel.into(),
        })
    }

    pub fn snapshot(&mut self) -> Result<ChannelSnapshot, EditorError> {
        self.channel.refresh()?;
        Ok(ChannelSnapshot {
            channel: self.name.clone(),
            owner: self.channel.owner().into(),
            properties: self.channel.cached_properties().clone(),
        })
    }

    pub fn observe(&mut self, path: &str) -> Result<PropertyObservation, EditorError> {
        let value = self.channel.get(path)?;
        let owner = self.channel.owner().to_owned();
        let locked = self.channel.is_locked(path)?;
        if owner != self.channel.owner() {
            return Err(EditorError::Conflict(path.into()));
        }
        Ok(PropertyObservation {
            channel: self.name.clone(),
            owner,
            path: path.into(),
            value,
            locked,
        })
    }

    pub fn publish(
        &mut self,
        expected: &PropertyObservation,
        value: XfconfValue,
    ) -> Result<PropertyObservation, EditorError> {
        value.validate()?;
        if matches!(&value, XfconfValue::I16(_) | XfconfValue::U16(_))
            || matches!(&value, XfconfValue::Array(values) if values.iter().any(|item| matches!(item, XfconfValue::I16(_) | XfconfValue::U16(_))))
        {
            return Err(EditorError::Invalid(
                "Xfconf persistence requires int32/uint32 instead of 16-bit integers.".into(),
            ));
        }
        if matches!(&value, XfconfValue::Array(values) if values.iter().any(|item| matches!(item, XfconfValue::Array(_))))
        {
            return Err(EditorError::Invalid(
                "Xfconf cannot persist nested arrays; use a flat array of scalar values.".into(),
            ));
        }
        if expected.channel != self.name || expected.owner != self.channel.owner() {
            return Err(EditorError::Conflict(expected.path.clone()));
        }
        let current = self.observe(&expected.path)?;
        if current.owner != expected.owner || current.value != expected.value {
            return Err(EditorError::Conflict(expected.path.clone()));
        }
        if current.locked {
            return Err(XfconfError::Locked(expected.path.clone()).into());
        }
        self.channel.set(&expected.path, value.clone())?;
        let observed = self.observe(&expected.path)?;
        if observed.owner != expected.owner || observed.value != Some(value) {
            return Err(EditorError::PublicationChanged(expected.path.clone()));
        }
        Ok(observed)
    }

    pub fn reset(
        &mut self,
        path: &str,
        recursive: bool,
        expected: &ChannelSnapshot,
    ) -> Result<ChannelSnapshot, EditorError> {
        if path == "/" && !recursive {
            return Err(EditorError::Invalid(
                "Channel-wide reset requires descendants to be selected.".into(),
            ));
        }
        if expected.channel != self.name || expected.owner != self.channel.owner() {
            return Err(EditorError::Conflict(path.into()));
        }
        let current = self.snapshot()?;
        let selected = |properties: &BTreeMap<String, XfconfValue>| {
            properties
                .iter()
                .filter(|(key, _)| selected_property(key, path, recursive))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        if current.owner != expected.owner
            || selected(&current.properties) != selected(&expected.properties)
        {
            return Err(EditorError::Conflict(path.into()));
        }
        if path != "/" && self.channel.is_locked(path)? {
            return Err(XfconfError::Locked(path.into()).into());
        }
        for key in selected(&current.properties).keys() {
            if self.channel.is_locked(key)? {
                return Err(XfconfError::Locked(key.clone()).into());
            }
        }
        if self.channel.owner() != expected.owner {
            return Err(EditorError::Conflict(path.into()));
        }
        if let Err(cause) = self.channel.reset(path, recursive) {
            let observed = self.snapshot().ok();
            return Err(EditorError::ResetUncertain {
                path: path.into(),
                cause: Box::new(cause),
                observed,
            });
        }
        self.snapshot()
    }

    pub fn poll(&mut self, timeout: Duration) -> Result<bool, EditorError> {
        Ok(self.channel.poll(timeout)?.is_some())
    }
}

fn selected_property(key: &str, path: &str, recursive: bool) -> bool {
    key == path
        || recursive
            && (path == "/"
                || key
                    .strip_prefix(path)
                    .is_some_and(|suffix| suffix.starts_with('/')))
}

pub fn list_channels(mut bus: DesktopBusConnection) -> Result<Vec<String>, EditorError> {
    let owner = match bus.get_name_owner(XFCONF_SERVICE) {
        Ok(owner) => owner,
        Err(ref err)
            if err
                .dbus_remote_error()
                .is_some_and(|reply| reply.error_name.as_deref() == Some(NO_OWNER)) =>
        {
            let reply = bus.call_timeout(
                BUS,
                BUS_PATH,
                BUS,
                "StartServiceByName",
                vec![BusValue::String(XFCONF_SERVICE.into()), BusValue::U32(0)],
                CLIENT_TIMEOUT,
            )?;
            if reply.kind != BusMessageKind::MethodReturn {
                return Err(EditorError::Invalid(
                    "Configuration service could not be activated.".into(),
                ));
            }
            bus.get_name_owner(XFCONF_SERVICE)?
        }
        Err(error) => return Err(error.into()),
    };
    let reply = bus.call_timeout(
        &owner,
        XFCONF_PATH,
        XFCONF_SERVICE,
        "ListChannels",
        vec![],
        CLIENT_TIMEOUT,
    )?;
    let [
        BusValue::Array {
            element_signature,
            values,
        },
    ] = reply.body.as_slice()
    else {
        return Err(EditorError::Invalid(
            "Invalid configuration channel list.".into(),
        ));
    };
    if reply.kind != BusMessageKind::MethodReturn
        || element_signature != "s"
        || values.len() > MAX_XFCONF_PROPERTIES
    {
        return Err(EditorError::Invalid(
            "Invalid configuration channel list.".into(),
        ));
    }
    let mut channels = Vec::new();
    for value in values {
        let BusValue::String(name) = value else {
            return Err(EditorError::Invalid(
                "Invalid configuration channel name.".into(),
            ));
        };
        if name.is_empty()
            || name.len() > MAX_CHANNEL_BYTES
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        {
            return Err(EditorError::Invalid(
                "Invalid configuration channel name.".into(),
            ));
        }
        channels.push(name.clone());
    }
    if bus.get_name_owner(XFCONF_SERVICE)? != owner {
        return Err(XfconfError::OwnerChanged.into());
    }
    channels.sort();
    channels.dedup();
    Ok(channels)
}

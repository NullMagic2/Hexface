//! Module: hexface.device_policy
//! Purpose: Discover native input device capabilities and expose current policy ownership.
//! Created: 2026-12-06
//! Architecture: Only installed-SDK XI2 query APIs are used. Inventory IDs are ephemeral and
//! never saved as device identities. This inventory API is read-only; explicit native mutation
//! belongs to pointer_policy, while default unselected session policy remains retained.

use hextk::x11::input::{X11InputClass, X11InputDeviceUse};
use hextk::x11::*;
use std::error::Error;
use std::time::Duration;

pub type DeviceResult<T> = Result<T, Box<dyn Error>>;
// A stalled graphics driver can hold the server for seconds. Losing this connection would
// end the service, so wait it out.
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const PROPERTY_BYTE_BITS: u8 = 8;
const PROPERTY_WORD_BITS: u8 = 32;
const PRODUCT_FIELDS: u32 = 2;
const WORD_BYTES: usize = size_of::<u32>();
const MAX_DEVICES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceRole {
    MasterPointer,
    MasterKeyboard,
    Pointer,
    Keyboard,
    Floating,
}

impl DeviceRole {
    pub fn name(self) -> &'static str {
        match self {
            Self::MasterPointer => "Master pointer",
            Self::MasterKeyboard => "Master keyboard",
            Self::Pointer => "Pointer",
            Self::Keyboard => "Keyboard",
            Self::Floating => "Floating device",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceCapabilities {
    pub keys: usize,
    pub buttons: usize,
    pub relative_axes: usize,
    pub absolute_axes: usize,
    pub scrolling: bool,
    pub touch: bool,
    pub tapping: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputDevice {
    pub id: u16,
    pub name: String,
    pub role: DeviceRole,
    pub enabled: bool,
    pub attachment: Option<u16>,
    pub product: Option<[u32; 2]>,
    pub capabilities: DeviceCapabilities,
    pub ambiguous_identity: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceSnapshot {
    pub generation: u64,
    pub devices: Vec<InputDevice>,
    pub policy_owner: &'static str,
    pub native_mutation_available: bool,
}

pub struct DeviceInventory {
    connection: X11Connection,
    generation: u64,
}

impl DeviceInventory {
    pub fn connect(display: &str) -> DeviceResult<Self> {
        Ok(Self {
            connection: X11Connection::connect(
                X11Display::parse(display)?,
                hextk::toolkit_init::xauthority_cookie(display).as_ref(),
                IO_TIMEOUT,
            )?,
            generation: 0,
        })
    }

    pub fn from_connection(connection: X11Connection) -> Self {
        Self {
            connection,
            generation: 0,
        }
    }

    pub fn refresh(&mut self) -> DeviceResult<DeviceSnapshot> {
        let original = self.connection.query_input_devices()?;
        if original.devices.len() > MAX_DEVICES {
            return Err("input inventory exceeds the supported device limit".into());
        }
        let mut devices = Vec::new();
        for description in &original.devices {
            let details = self.connection.query_input_details(description.id)?;
            let current = details
                .device()
                .ok_or("input device disappeared during discovery")?;
            if !description.same_description_as(current) {
                return Err("input topology changed during discovery; refresh again".into());
            }
            let role = match description.use_ {
                X11InputDeviceUse::MasterPointer => DeviceRole::MasterPointer,
                X11InputDeviceUse::MasterKeyboard => DeviceRole::MasterKeyboard,
                X11InputDeviceUse::SlavePointer => DeviceRole::Pointer,
                X11InputDeviceUse::SlaveKeyboard => DeviceRole::Keyboard,
                X11InputDeviceUse::Floating => DeviceRole::Floating,
            };
            let mut capabilities = DeviceCapabilities {
                keys: 0,
                buttons: 0,
                relative_axes: 0,
                absolute_axes: 0,
                scrolling: false,
                touch: false,
                tapping: None,
            };
            for class in &description.classes {
                match class {
                    X11InputClass::Keys { keycodes, .. } => capabilities.keys = keycodes.len(),
                    X11InputClass::Buttons { labels, .. } => capabilities.buttons = labels.len(),
                    X11InputClass::Valuator { absolute: true, .. } => {
                        capabilities.absolute_axes += 1
                    }
                    X11InputClass::Valuator {
                        absolute: false, ..
                    } => capabilities.relative_axes += 1,
                    X11InputClass::Scroll { .. } => capabilities.scrolling = true,
                    X11InputClass::Touch { .. } => capabilities.touch = true,
                    _ => (),
                }
            }
            capabilities.tapping = details
                .tapping
                .integer_data(PROPERTY_BYTE_BITS, 1)
                .and_then(|bytes| match bytes {
                    [0] => Some(false),
                    [1] => Some(true),
                    _ => None,
                });
            let product = details
                .product
                .integer_data(PROPERTY_WORD_BITS, PRODUCT_FIELDS)
                .and_then(|bytes| {
                    let first = bytes.get(..WORD_BYTES)?;
                    let second = bytes.get(WORD_BYTES..WORD_BYTES * PRODUCT_FIELDS as usize)?;
                    Some([
                        u32::from_le_bytes(first.try_into().ok()?),
                        u32::from_le_bytes(second.try_into().ok()?),
                    ])
                });
            devices.push(InputDevice {
                id: description.id.value(),
                name: String::from_utf8_lossy(&description.name).into_owned(),
                role,
                enabled: description.enabled,
                attachment: description.attachment.map(|id| id.value()),
                product,
                capabilities,
                ambiguous_identity: false,
            });
        }
        let final_inventory = self.connection.query_input_devices()?;
        if final_inventory.devices.len() != original.devices.len()
            || original.devices.iter().any(|device| {
                !final_inventory
                    .devices
                    .iter()
                    .any(|other| device.same_description_as(other))
            })
        {
            return Err("input topology changed during discovery; refresh again".into());
        }
        for index in 0..devices.len() {
            let ambiguous = devices.iter().enumerate().any(|(other, device)| {
                index != other
                    && device.role == devices[index].role
                    && device.name == devices[index].name
                    && device.product == devices[index].product
            });
            devices[index].ambiguous_identity = ambiguous;
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or("input inventory generation exhausted")?;
        Ok(DeviceSnapshot {
            generation: self.generation,
            devices,
            policy_owner: "Retained xfsettingsd",
            native_mutation_available: false,
        })
    }
}

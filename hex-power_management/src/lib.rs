//! Shared configuration and opt-in power management for Hexface.
//! Loading the library never starts services or changes policy.
pub mod manager;
pub(crate) use hextk::{toolkit_init, x11};
#[allow(dead_code)]
#[path = "../../apps/hexface/src/native_wire.rs"]
mod native_wire;
use hexface_core::config::{XfconfChannel, XfconfError, XfconfValue};
use std::collections::BTreeMap;

mod catalog;
pub use catalog::{POWER, SCREENSAVER};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub service: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
    pub channel: &'static str,
    pub version: &'static str,
    pub keys: &'static [&'static str],
    pub endpoints: &'static [Endpoint],
    pub sleep_lock_key: &'static str,
}

pub const COMPONENTS: [Component; 2] = [POWER, SCREENSAVER];

/// Observations only. Even matching preferences cannot establish a locked screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepLockPreferences {
    pub power: bool,
    pub screensaver: bool,
}

#[derive(Debug)]
pub struct Profile {
    owner: String,
    power: BTreeMap<String, XfconfValue>,
    screensaver: BTreeMap<String, XfconfValue>,
}

impl Profile {
    /// Read both channels from the same provider on an explicit bus.
    /// These sequential snapshots are not an atomic transaction.
    pub fn read(address: &str) -> Result<Self, XfconfError> {
        let mut power = XfconfChannel::connect_address(address, POWER.channel)?;
        let mut saver = XfconfChannel::connect_address(address, SCREENSAVER.channel)?;
        power.refresh()?;
        saver.refresh()?;
        if power.owner() != saver.owner() {
            return Err(XfconfError::OwnerChanged);
        }
        Ok(Self {
            owner: power.owner().to_owned(),
            power: power.cached_properties().clone(),
            screensaver: saver.cached_properties().clone(),
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Preserve unknown keys and never flatten paths across channels.
    pub fn channel(&self, name: &str) -> Option<&BTreeMap<String, XfconfValue>> {
        match name {
            n if n == POWER.channel => Some(&self.power),
            n if n == SCREENSAVER.channel => Some(&self.screensaver),
            _ => None,
        }
    }

    pub fn sleep_lock(&self) -> Result<SleepLockPreferences, XfconfError> {
        fn preference(
            values: &BTreeMap<String, XfconfValue>,
            key: &str,
        ) -> Result<bool, XfconfError> {
            match values.get(key) {
                // Both reference headers default to locking on sleep.
                None => Ok(true),
                Some(XfconfValue::Bool(value)) => Ok(*value),
                Some(_) => Err(XfconfError::TypeMismatch(key.to_owned())),
            }
        }
        Ok(SleepLockPreferences {
            power: preference(&self.power, POWER.sleep_lock_key)?,
            screensaver: preference(&self.screensaver, SCREENSAVER.sleep_lock_key)?,
        })
    }
}

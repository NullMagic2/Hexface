//! Module: hexface.session_manager.settings_editor
//! Purpose: Present pinned saved-session and typed general-preference observations.
//! Created: 2026-12-09
//! Architecture: The native manager revalidates policy and store receipts at mutation time.
//! This client never traverses caches, launches stored commands or claims async saves complete.
use super::client_editor::SessionEditorConnection;
use super::*;
use crate::desktop_bus::{BusValue as B, DesktopBusConnection};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedObservation {
    pub catalog: SessionCatalog,
    pub current: String,
    pub selection_locked: bool,
    pub save_allowed: bool,
    receipt: u64,
    policy_revision: u64,
}

impl SavedObservation {
    fn parse(value: Value) -> io::Result<Self> {
        Ok(Self {
            catalog: SessionCatalog::from_bytes(
                &serde_json::to_vec(&value["catalog"]).map_err(other)?,
            )?,
            current: value["policy"]["session_name"]
                .as_str()
                .ok_or_else(|| invalid("Session name missing"))?
                .into(),
            selection_locked: value["policy"]["locked"]
                .as_array()
                .is_none_or(|a| a.iter().any(|s| s == "/general/SessionName")),
            save_allowed: value["policy"]["kiosk_save_session"] == true
                && value["policy"]["available"] == true,
            receipt: value["receipt"]
                .as_u64()
                .ok_or_else(|| invalid("Saved receipt missing"))?,
            policy_revision: value["policy"]["revision"]
                .as_u64()
                .ok_or_else(|| invalid("Policy revision missing"))?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneralPreference {
    pub path: String,
    pub label: String,
    pub scope: String,
    pub value: bool,
    pub locked: bool,
    pub supported: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneralObservation {
    pub rows: Vec<GeneralPreference>,
    pub features: Value,
    pub capabilities: SessionCapabilities,
    revision: u64,
}

impl GeneralObservation {
    fn parse(value: Value) -> io::Result<Self> {
        let rows = value["rows"]
            .as_array()
            .filter(|a| a.len() <= 16)
            .ok_or_else(|| invalid("Session preferences bounds"))?
            .iter()
            .map(|row| {
                let text = |key: &str| {
                    row[key]
                        .as_str()
                        .filter(|s| s.len() <= 2048)
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("Preference text missing"))
                };
                let boolean = |key: &str| {
                    row[key]
                        .as_bool()
                        .ok_or_else(|| invalid("Preference flag missing"))
                };
                Ok(GeneralPreference {
                    path: text("path")?,
                    label: text("label")?,
                    scope: text("scope")?,
                    value: boolean("value")?,
                    locked: boolean("locked")?,
                    supported: boolean("supported")?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            rows,
            features: value["features"].clone(),
            capabilities: SessionCapabilities::from_value(&value["capabilities"])?,
            revision: value["policy"]["revision"]
                .as_u64()
                .ok_or_else(|| invalid("Preference revision missing"))?,
        })
    }
}

pub struct SessionSettingsEditor {
    connection: SessionEditorConnection,
}

impl SessionSettingsEditor {
    pub fn new(bus: DesktopBusConnection) -> io::Result<Self> {
        Ok(Self {
            connection: SessionEditorConnection::new(bus)?,
        })
    }
    pub fn saved(&mut self) -> io::Result<SavedObservation> {
        SavedObservation::parse(self.connection.call("GetSavedSessions", vec![])?)
    }
    pub fn remove(
        &mut self,
        observed: &SavedObservation,
        names: &[String],
        confirmed: bool,
    ) -> io::Result<SavedObservation> {
        if !confirmed
            || names.is_empty()
            || names.len() > MAX_SAVED_SESSIONS
            || names
                .iter()
                .any(|n| !observed.catalog.sessions.iter().any(|s| &s.name == n))
        {
            return Err(invalid("Confirm an admitted saved-session selection first"));
        }
        SavedObservation::parse(self.connection.call(
            "RemoveSavedSessions",
            vec![
                B::U64(observed.receipt),
                B::String(serde_json::to_string(names).map_err(other)?),
            ],
        )?)
    }
    pub fn choose(
        &mut self,
        observed: &SavedObservation,
        name: &str,
    ) -> io::Result<SavedObservation> {
        if observed.selection_locked || !observed.catalog.sessions.iter().any(|s| s.name == name) {
            return Err(invalid("Select an unlocked saved session first"));
        }
        SavedObservation::parse(self.connection.call(
            "ChooseSavedSession",
            vec![
                B::U64(observed.receipt),
                B::String(name.into()),
                B::U64(observed.policy_revision),
            ],
        )?)
    }
    pub fn save_current(&mut self, name: &str) -> io::Result<u64> {
        self.connection
            .call("SaveCurrentSession", vec![B::String(name.into())])?["generation"]
            .as_u64()
            .ok_or_else(|| invalid("Save generation missing"))
    }
    pub fn status(&mut self) -> io::Result<Value> {
        self.connection.call("GetStatus", vec![])
    }
    pub fn general(&mut self) -> io::Result<GeneralObservation> {
        GeneralObservation::parse(self.connection.call("GetSessionPreferences", vec![])?)
    }
    pub fn apply(
        &mut self,
        observed: &GeneralObservation,
        path: &str,
        value: Option<bool>,
    ) -> io::Result<GeneralObservation> {
        let row = observed
            .rows
            .iter()
            .find(|r| r.path == path)
            .ok_or_else(|| invalid("Unknown session preference"))?;
        if !row.supported || row.locked {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Preference is locked or unavailable",
            ));
        }
        self.connection.call(
            "SetSessionPreference",
            vec![
                B::String(path.into()),
                B::Bool(value.unwrap_or(false)),
                B::Bool(value.is_none()),
                B::U64(observed.revision),
            ],
        )?;
        self.general()
            .map_err(|e| invalid(format!("Preference may have applied; reload: {e}")))
    }
}

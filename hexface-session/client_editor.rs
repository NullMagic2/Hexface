//! Module: hexface.session_manager.client_editor
//! Purpose: Observe and explicitly edit one current session client through a pinned manager.
//! Created: 2026-12-09
//! Architecture: The manager owns generation/property comparison and owned-child authority;
//! this bounded SDK D-Bus client returns observations, never process-termination authority.
use super::*;
use crate::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};

pub const MAX_CLIENT_EDITOR_BYTES: usize = store::MAX_STORE_BYTES + MAX_REQUEST_BYTES;
const EDITOR_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunningObservation {
    pub path: String,
    pub id: String,
    pub name: String,
    pub priority: u8,
    pub restart_style: u8,
    pub properties: Value,
    pub terminating: bool,
    pub force_supported: bool,
    receipt: String,
}

impl RunningObservation {
    pub fn from_value(value: &Value) -> io::Result<Self> {
        let text = |name: &str| {
            value[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("Invalid client observation text"))
        };
        let byte = |name: &str| {
            value[name]
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(|| invalid("Invalid client observation byte"))
        };
        let result = Self {
            path: text("path")?,
            id: text("id")?,
            name: text("name")?,
            priority: byte("priority")?,
            restart_style: byte("restart_style")?,
            properties: value["properties"].clone(),
            terminating: value["terminating"]
                .as_bool()
                .ok_or_else(|| invalid("Missing termination observation"))?,
            force_supported: value["force_supported"]
                .as_bool()
                .ok_or_else(|| invalid("Missing owned-child capability"))?,
            receipt: text("receipt")?,
        };
        if !result.path.starts_with(CLIENT_PREFIX)
            || result.restart_style > RestartStyle::Never as u8
            || result.receipt.len() > MAX_REQUEST_BYTES / 2
            || !result.properties.is_object()
        {
            return Err(invalid("Client observation bounds"));
        }
        Ok(result)
    }
}

pub(super) struct SessionEditorConnection {
    bus: DesktopBusConnection,
    owner: String,
}

impl SessionEditorConnection {
    pub fn new(mut bus: DesktopBusConnection) -> io::Result<Self> {
        let owner = bus.get_name_owner(SERVICE).map_err(other)?;
        if !owner.starts_with(':') {
            return Err(invalid("Manager has no unique owner"));
        }
        Ok(Self { bus, owner })
    }

    pub(super) fn call(&mut self, member: &str, args: Vec<B>) -> io::Result<Value> {
        if self.bus.get_name_owner(SERVICE).map_err(other)? != self.owner {
            return Err(invalid("Manager changed; reopen the editor"));
        }
        let reply = self
            .bus
            .call_timeout(
                &self.owner,
                PATH,
                NATIVE_INTERFACE,
                member,
                args,
                EDITOR_TIMEOUT,
            )
            .map_err(other)?;
        if reply.kind != BusMessageKind::MethodReturn
            || reply.sender.as_deref() != Some(&self.owner)
        {
            return Err(invalid(format!(
                "Session editor rejected: {}",
                reply.error_name.unwrap_or_else(|| "invalid reply".into())
            )));
        }
        let [B::String(text)] = reply.body.as_slice() else {
            return Err(invalid("Session editor reply signature"));
        };
        if text.len() > MAX_CLIENT_EDITOR_BYTES {
            return Err(invalid("Session editor response bound"));
        }
        if self.bus.get_name_owner(SERVICE).map_err(other)? != self.owner {
            return Err(invalid("Manager changed during editor operation"));
        }
        serde_json::from_str(text).map_err(other)
    }
}

pub struct RunningClientEditor {
    connection: SessionEditorConnection,
}

impl RunningClientEditor {
    pub fn new(bus: DesktopBusConnection) -> io::Result<Self> {
        Ok(Self {
            connection: SessionEditorConnection::new(bus)?,
        })
    }

    pub fn refresh(&mut self) -> io::Result<Vec<RunningObservation>> {
        let value = self.connection.call("GetRunningClients", vec![])?;
        let clients = value["clients"]
            .as_array()
            .filter(|c| c.len() <= MAX_CLIENTS)
            .ok_or_else(|| invalid("Client inventory bounds"))?;
        if value["owner"] != self.connection.owner {
            return Err(invalid("Client inventory owner changed"));
        }
        clients.iter().map(RunningObservation::from_value).collect()
    }

    pub fn edit(
        &mut self,
        observed: &RunningObservation,
        priority: u8,
        restart_style: u8,
    ) -> io::Result<RunningObservation> {
        if restart_style > RestartStyle::Never as u8 {
            return Err(invalid("Invalid restart style"));
        }
        RunningObservation::from_value(&self.connection.call(
            "SetClientPreferences",
            vec![
                B::String(observed.receipt.clone()),
                B::Byte(priority),
                B::Byte(restart_style),
            ],
        )?)
    }

    pub fn terminate(
        &mut self,
        observed: &RunningObservation,
        force: bool,
        confirmed: bool,
    ) -> io::Result<Value> {
        if !confirmed {
            return Err(invalid("Explicit client termination confirmation required"));
        }
        if force && !observed.force_supported {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Force requires an owned child handle",
            ));
        }
        self.connection.call(
            "TerminateClient",
            vec![B::String(observed.receipt.clone()), B::Bool(force)],
        )
    }
}

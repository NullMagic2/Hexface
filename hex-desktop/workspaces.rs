//! Module: hexface.hex_desktop.workspaces
//! Purpose: Resolve qualified screen/connector/workspace backdrop identities from live groups.
//! Created: 2026-12-09
//! Architecture: X11 has one EWMH group per selected screen. Missing WM metadata retains
//! the SDK's single-workspace fallback; an empty admitted group has no backdrop identity.
use super::Result;
use crate::x11::*;
use std::collections::BTreeSet;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub workspaces: Vec<u32>,
    pub active: Option<u32>,
    pub fallback: bool,
}
impl Default for Group {
    fn default() -> Self {
        Self {
            workspaces: vec![0],
            active: Some(0),
            fallback: true,
        }
    }
}
impl Group {
    pub fn selected(&self, single: bool, number: u32) -> Option<u32> {
        if single && self.workspaces.contains(&number) {
            return Some(number);
        }
        self.active
            .filter(|n| self.workspaces.contains(n))
            .or_else(|| self.workspaces.iter().copied().min())
    }
    pub fn validate(&self) -> Result<()> {
        if self.workspaces.len() > 64
            || self.workspaces.iter().any(|n| *n >= 32768)
            || self.workspaces.iter().collect::<BTreeSet<_>>().len() != self.workspaces.len()
        {
            return Err("Invalid or excessive desktop workspace group".into());
        }
        Ok(())
    }
}
pub fn backdrop_key(screen: u32, connector: &str, workspace: u32) -> Result<String> {
    if screen > 65535
        || connector.len() > 249
        || connector.contains('/')
        || connector.chars().any(char::is_control)
        || workspace >= 32768
    {
        return Err("Invalid desktop backdrop identity".into());
    }
    Ok(format!(
        "/backdrop/screen{screen}/monitor{connector}/workspace{workspace}"
    ))
}
pub struct Observer {
    count: X11Atom,
    active: X11Atom,
    cardinal: X11Atom,
}
impl Observer {
    pub fn new(connection: &mut X11Connection) -> Result<Self> {
        let mut atom = |name: &str| -> Result<X11Atom> {
            Ok(connection
                .intern_atom(&X11AtomName::new(name.as_bytes().to_vec())?, false)?
                .ok_or("Workspace atom missing")?)
        };
        Ok(Self {
            count: atom("_NET_NUMBER_OF_DESKTOPS")?,
            active: atom("_NET_CURRENT_DESKTOP")?,
            cardinal: atom("CARDINAL")?,
        })
    }
    fn word(&self, connection: &mut X11Connection, property: X11Atom) -> Result<Option<u32>> {
        let root = connection.peer_window(connection.screen().root)?;
        let reply = connection.get_property(root, property, None, 0, 1, false)?;
        if reply.property_type.is_none() && reply.data.is_none() {
            return Ok(None);
        }
        if reply.property_type == Some(self.cardinal)
            && reply.format == 32
            && reply.bytes_after == 0
        {
            if let Some(data) = reply.data {
                if data.units() == 1 && data.encoded().len() == 4 {
                    return Ok(Some(u32::from_le_bytes(data.encoded().try_into()?)));
                }
            }
        }
        Err("Malformed workspace root property".into())
    }
    pub fn observe(&self, connection: &mut X11Connection) -> Result<Group> {
        let before = self.word(connection, self.count)?;
        let active = self.word(connection, self.active)?;
        if self.word(connection, self.count)? != before {
            return Err("Workspace topology changed during observation".into());
        }
        let count = before.unwrap_or(1);
        if count > 64 {
            return Err("Workspace count exceeds desktop budget".into());
        }
        let group = Group {
            workspaces: (0..count).collect(),
            active: active.or(if count > 0 { Some(0) } else { None }),
            fallback: before.is_none(),
        };
        group.validate()?;
        Ok(group)
    }
}

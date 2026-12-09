//! Module: hexface.desktop_wm
//! Purpose: Integrate branding and native workspace policy around the installed SDK WM.
//! Created: 2026-12-06
//! Architecture: Application-owned WM policy extends reservations over installed SDK primitives.
//! A separate public X11 connection supplies branding; a lifetime-bound worker owns workspace policy.

mod manager;
use hextk::x11::*;
pub use manager::*;
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const PROPERTY_WORD_BITS: u8 = 32;

pub struct DesktopWindowManager {
    manager: manager::DesktopWindowManager,
    display: String,
    supporting_window: u32,
    workspace_seed: Option<crate::workspaces::WorkspaceSeed>,
}

impl std::ops::Deref for DesktopWindowManager {
    type Target = manager::DesktopWindowManager;
    fn deref(&self) -> &Self::Target {
        &self.manager
    }
}

impl std::ops::DerefMut for DesktopWindowManager {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.manager
    }
}

impl DesktopWindowManager {
    pub fn connect(name: &str) -> DesktopWmResult<Self> {
        let mut connection = X11Connection::connect(
            X11Display::parse(name)?,
            hextk::toolkit_init::xauthority_cookie(name).as_ref(),
            IO_TIMEOUT,
        )?;
        let root = connection.peer_window(connection.screen().root)?;
        if connection.query_window_attributes(root)?.all_event_masks
            & X11EventMask::SUBSTRUCTURE_REDIRECT.bits()
            != 0
        {
            return Err("this X11 display already has a window manager".into());
        }
        let workspace_seed = if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            match crate::workspaces::capture_workspace_seed() {
                Ok(seed) => seed,
                Err(error) => {
                    eprintln!("Hexface workspace startup snapshot: {error}");
                    None
                }
            }
        } else {
            None
        };
        let count = match workspace_seed.as_ref() {
            Some(seed) => seed.initial_count(&mut connection, root)?,
            None => manager::DEFAULT_WORKSPACES,
        };
        let manager = manager::DesktopWindowManager::connect_seeded(name, count)?;
        let mut atom = |name: &[u8]| -> DesktopWmResult<X11Atom> {
            Ok(connection
                .intern_atom(&X11AtomName::new(name.to_vec())?, false)?
                .ok_or("missing branding atom")?)
        };
        let check = atom(b"_NET_SUPPORTING_WM_CHECK")?;
        let window_type = atom(b"WINDOW")?;
        let title = atom(b"_NET_WM_NAME")?;
        let utf8 = atom(b"UTF8_STRING")?;
        let root = connection.peer_window(connection.screen().root)?;
        let property = connection.get_property(root, check, Some(window_type), 0, 1, false)?;
        let data = property.data.ok_or("missing supporting window")?;
        if data.format() != PROPERTY_WORD_BITS || data.units() != 1 || property.bytes_after != 0 {
            return Err("invalid supporting window identity".into());
        }
        let id = u32::from_le_bytes(data.encoded().try_into()?);
        let window = connection.peer_window(id)?;
        connection.change_peer_property(
            window,
            title,
            utf8,
            &X11PropertyData::from_bytes(
                format!(
                    "{} Window Manager",
                    crate::desktop_installation::DESKTOP_SESSION_NAME
                )
                .into_bytes(),
            )?,
        )?;
        connection.synchronize()?;
        Ok(Self {
            manager,
            display: name.into(),
            supporting_window: id,
            workspace_seed,
        })
    }

    pub fn run(&mut self, duration: Option<Duration>) -> DesktopWmResult<()> {
        let _workspaces = if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            Some(crate::workspaces::WorkspaceService::start_seeded(
                &self.display,
                self.supporting_window,
                self.workspace_seed.take(),
            )?)
        } else {
            None
        };
        let _compositor =
            crate::compositor::CompositorService::start(&self.display, self.supporting_window);
        self.manager.run(duration)
    }
}

//! Module: hexface.apps.roles
//! Purpose: Keep panel lifetime independent from desktop and notification ownership.
//! Created: 2026-12-06
//! Architecture: The coordinator holds its own bus lease and owns a panel child. Panel restart
//! execs the same process image, retaining the coordinator's child handle; plain quit stays quit.

use super::*;
use hex_toolkit::desktop_bus::DesktopBusConnection;
use std::process::{Child, Command};

const DESKTOP_HOST: &str = "org.hextk.DesktopComponents";
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;

pub(super) struct DesktopOwner(DesktopBusConnection);

impl DesktopOwner {
    pub(super) fn acquire() -> Result<Self> {
        let mut bus = DesktopBusConnection::connect_session()?;
        if bus.request_name(DESKTOP_HOST, DO_NOT_QUEUE)? != PRIMARY_OWNER {
            return Err("another desktop component host is already running".into());
        }
        Ok(Self(bus))
    }

    pub(super) fn check(&mut self) -> Result<()> {
        self.0.take_pending();
        if self.0.get_name_owner(DESKTOP_HOST)? != self.0.unique_name() {
            return Err("desktop component ownership was lost".into());
        }
        Ok(())
    }
}

pub(super) struct PanelProcess {
    child: Child,
    pub(super) status: Option<PathBuf>,
}

impl PanelProcess {
    pub(super) fn spawn(app: &App, duration: Option<u64>) -> Result<Self> {
        let mut command = restart_command(app, duration)?;
        command.env_remove("DESKTOP_AUTOSTART_ID");
        let status = app
            .status_file
            .as_ref()
            .map(|path| path.with_extension("panel-status.json"));
        if let Some(path) = &status {
            command.arg("--status-file").arg(path);
        }
        Ok(Self {
            child: command.spawn()?,
            status,
        })
    }

    pub(super) fn running(&mut self) -> Result<bool> {
        Ok(self.child.try_wait()?.is_none())
    }
    pub(super) fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for PanelProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn restart_command(app: &App, duration: Option<u64>) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--panel")
        .arg("--config")
        .arg(&app.config)
        .arg("--display")
        .arg(app.display.get_name())
        .arg("--desktop-dir")
        .arg(&app.desktop_dir);
    if app.session_scale.borrow().is_some() {
        command.env("HEXFACE_SHELL_SCALE_OWNER", "1");
    }
    if let Some(seconds) = duration {
        command.arg("--duration").arg(seconds.to_string());
    }
    Ok(command)
}

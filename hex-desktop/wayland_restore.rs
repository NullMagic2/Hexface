//! Dedicated Sway sessions restore only known native commands. Thunar owns
//! window serialization and validation. Its manual save file stays separate.
use super::*;
use crate::session_manager::{KioskSource, PolicyOperation, SessionPolicy};
use std::collections::BTreeMap;

pub(super) struct Clients {
    channel: &'static str,
    state: PathBuf,
    runtime: PathBuf,
    last: Option<(bool, std::collections::BTreeSet<u32>)>,
    poll: Instant,
    children: Vec<OwnedChild>,
    pub started: bool,
    pub restored: usize,
}
const LIVE: &str = "HEXFACE_WAYLAND_WINDOWS";
impl Clients {
    pub fn new(installation: &Installation, runtime: &Runtime) -> Self {
        Self {
            channel: if installation.base().is_packaged() {
                crate::session_manager::LOGIN_CHANNEL
            } else {
                "xfce4-session"
            },
            state: installation
                .base()
                .config_root()
                .join("hexface/wayland-login"),
            runtime: runtime.0.clone(),
            last: None,
            poll: Instant::now(),
            children: vec![],
            started: false,
            restored: 0,
        }
    }
    /// Where this login keeps its session settings.
    pub fn channel(&self) -> &'static str {
        self.channel
    }
    fn allowed(&self) -> Result<bool> {
        let mut policy = SessionPolicy::connect(
            &std::env::var("DBUS_SESSION_BUS_ADDRESS")?,
            self.channel,
            KioskSource::system()?,
        )?;
        Ok(policy
            .authorize(PolicyOperation::Logout, true, None)?
            .save_session)
    }
    pub fn configure(&self, cmd: &mut Command) {
        cmd.env(LIVE, &self.runtime);
    }
    pub fn start(&mut self, installation: &Installation, display: &Display) -> Result<()> {
        self.started = true;
        let path = self.state.join("clients.json");
        if !path.exists() || !self.allowed()? {
            return Ok(());
        }
        let mut data = Vec::new();
        fs::File::open(path)?.take(128).read_to_end(&mut data)?;
        let (finder, files): (bool, bool) = serde_json::from_slice(&data)?;
        for (enabled, name, arg) in [
            (finder, "hex-appfinder", "--applications"),
            (files, "hexface-thunar", "--restore"),
        ] {
            if !enabled {
                continue;
            }
            // Managed installs keep Thunar inside the session image.
            let mut command = Command::new(installation.base().executable());
            command.arg0(name);
            self.configure(&mut command);
            installation.environment(&mut command);
            command
                .arg(arg)
                .env("WAYLAND_DISPLAY", &display.socket)
                .env("XDG_SESSION_TYPE", "wayland")
                .env("XDG_CURRENT_DESKTOP", crate::session_manager::LOGIN_DESKTOPS)
                .env_remove("DISPLAY")
                .env_remove("XAUTHORITY")
                .env_remove("WAYLAND_SOCKET")
                .env_remove("SESSION_MANAGER");
            if name == "hexface-thunar" {
                if hexface_thunar::integration::restore(&self.state).is_err() {
                    continue;
                }
                command
                    .arg("--standalone")
                    .env("HEXFACE_WAYLAND_RESTORE", &self.state);
            }
            match command.spawn() {
                Ok(child) => {
                    self.children.push(OwnedChild(child));
                    self.restored += 1;
                }
                Err(error) => eprintln!("Could not restore {name}: {error}"),
            }
        }
        Ok(())
    }
    pub fn observe(&mut self, ipc: &Path, stop: bool) {
        self.children
            .retain_mut(|child| child.0.try_wait().ok().flatten().is_none());
        if stop || Instant::now() >= self.poll {
            self.poll = Instant::now() + Duration::from_secs(1);
            if let Ok(live) = switcher::clients(ipc) {
                self.last = Some(live)
            }
        }
    }
    pub fn save(&self) -> Result<()> {
        let Some((finder, pids)) = &self.last else {
            return Ok(());
        };
        if !self.allowed()? {
            return Ok(());
        }
        let mut windows = BTreeMap::new();
        for pid in pids {
            let file = self.runtime.join(format!("thunar-{pid}/session.json"));
            if !file.is_file() {
                continue;
            }
            let f = fs::File::open(file)?;
            if f.metadata()?.len() > 1024 * 1024 {
                continue;
            }
            let v: Value = serde_json::from_reader(f.take(1024 * 1024))?;
            if let Some(rows) = v["windows"].as_array() {
                for row in rows {
                    if windows.len() >= 32 {
                        return Err("Too many native windows".into());
                    }
                    windows.insert(windows.len() as u64, row.clone());
                }
            }
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.state)?;
        if !windows.is_empty() {
            hexface_thunar::integration::save(&self.state, &windows)?;
        }
        let data = serde_json::to_vec(&(finder, !windows.is_empty()))?;
        crate::display_scaling::replace_file(&self.state.join("clients.json"), false, |f| {
            f.write_all(&data)?;
            Ok(())
        })?;
        Ok(())
    }
}
impl Drop for Clients {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.runtime) {
            for item in entries.flatten() {
                if item
                    .file_name()
                    .to_str()
                    .and_then(|s| s.strip_prefix("thunar-"))
                    .is_some_and(|s| s.parse::<u32>().is_ok())
                    && item.file_type().is_ok_and(|t| t.is_dir())
                {
                    let _ = fs::remove_file(item.path().join("session.json"));
                    let _ = fs::remove_dir(item.path());
                }
            }
        }
    }
}

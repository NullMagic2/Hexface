//! Module: hexface.session_manager.installation
//! Purpose: Publish explicit native/retained session selection with owned-file rollback.
//! Created: 2026-12-09
//! Architecture: One session lease wraps desktop/controller transactions and exact managed
//! entry/image observations. User settings and saved sessions are outside removal ownership.
use crate::desktop_installation::{
    DESKTOP_COMPONENT_COMMANDS, DesktopComponentInstallation, InstallationTransaction,
};
use crate::display_scaling::{
    OutputScaleConfigError as Error, OutputScaleInstallation, PolicyFileLock, replace_private_file,
    startup_argument,
};
use serde_json::{Value, json};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
const RECORD_LIMIT: u64 = 64 * 1024;
const NO_FOLLOW: i32 = 0o400000;
const OWNER: &str = "X-Hexface-Session=true\nX-HexTk-NativeDesktop=true";
const COMMANDS: &[&str] = &[
    "hexface-session-manager",
    "hexface-session-settings",
    "hexface-session-logout",
    "xfce4-session-settings",
    "hexface-notifications",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionBackend {
    Native,
    Retained,
}
impl SessionBackend {
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "native" => Ok(Self::Native),
            "retained" => Ok(Self::Retained),
            _ => Err(Error::Invalid("session backend must be native or retained")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Retained => "retained",
        }
    }
}

pub struct ManagedSessionLease {
    _guard: PolicyFileLock,
}

#[derive(Clone, Debug)]
pub struct ManagedSessionInstallation {
    desktop: DesktopComponentInstallation,
}
impl ManagedSessionInstallation {
    pub fn new(desktop: DesktopComponentInstallation) -> Self {
        Self { desktop }
    }
    pub fn from_prefix(prefix: &Path) -> Result<Option<Self>, Error> {
        ancestors(&prefix.join("share/hextk/native-desktop-install.json"))?;
        DesktopComponentInstallation::from_receipt(prefix).map(|v| v.map(Self::new))
    }
    pub fn desktop(&self) -> &DesktopComponentInstallation {
        &self.desktop
    }
    pub fn desktop_deployment(&self) -> crate::hex_desktop::installation::Installation {
        crate::hex_desktop::installation::Installation::new(self.desktop.clone())
    }
    fn bin(&self) -> &Path {
        self.desktop.executable().parent().unwrap()
    }
    fn receipt(&self) -> PathBuf {
        self.bin()
            .parent()
            .unwrap()
            .join("share/hextk/session-install.json")
    }
    fn wayland_entry(&self) -> PathBuf {
        self.desktop
            .data_root()
            .join("wayland-sessions/hexface.desktop")
    }

    fn selected_entry(&self) -> PathBuf {
        self.desktop
            .data_root()
            .join("xsessions/hextk-xfce.desktop")
    }
    fn lock(&self) -> Result<ManagedSessionLease, Error> {
        ancestors(&self.receipt())?;
        let lock = PolicyFileLock::try_acquire(&self.receipt().with_extension("running.lock"))?
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "managed session is running or installation is changing",
                )
            })?;
        Ok(ManagedSessionLease { _guard: lock })
    }
    pub fn acquire_session(&self) -> Result<ManagedSessionLease, Error> {
        let lock = self.lock()?;
        self.preflight_locked()?;
        if DesktopComponentInstallation::from_receipt(self.bin().parent().unwrap())?.is_none() {
            return Err(Error::Invalid("no managed desktop installation"));
        }
        Ok(lock)
    }
    pub fn selected_backend(&self) -> Result<SessionBackend, Error> {
        read(&self.receipt())?
            .map(|bytes| -> Result<_, Error> {
                let v: Value = serde_json::from_slice(&bytes)?;
                SessionBackend::parse(
                    v["backend"]
                        .as_str()
                        .ok_or(Error::Invalid("missing selected backend"))?,
                )
            })
            .transpose()
            .map(|v| {
                v.unwrap_or(if self.desktop.is_packaged() {
                    SessionBackend::Native
                } else {
                    SessionBackend::Retained
                })
            })
    }
    /// Session-only activation takes precedence on a *new native session
    /// bus*. Never install an override in the global/user service directory.
    pub fn notification_data_dirs(&self) -> Result<std::ffi::OsString, Error> {
        let mut dirs = vec![self.desktop.data_root().join("hextk/notifications")];
        let current = std::env::var_os("XDG_DATA_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        dirs.extend(std::env::split_paths(&current));
        std::env::join_paths(dirs).map_err(|_| Error::Invalid("Invalid session data directory"))
    }

    fn notification_records(&self) -> Result<Vec<(PathBuf, String)>, Error> {
        let base = self.desktop.data_root();
        let path = self.bin().join("hexface-notifications");
        let path = path
            .to_str()
            .ok_or(Error::Invalid("Notification command encoding"))?;
        let exe = startup_argument(path)?;
        let host = startup_argument(
            self.desktop
                .executable()
                .to_str()
                .ok_or(Error::Invalid("Settings command encoding"))?,
        )?;
        // D-Bus uses shell quoting, unlike desktop files with field codes.
        let activation = format!("'{}' --activate", path.replace('\'', "'\"'\"'"));
        let mut records = vec![
            (
                self.desktop
                    .config_root()
                    .join("autostart/hexface-notifications.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Hexface Notifications\nOnlyShowIn=Hexface;\nExec={exe} --activate\nStartupNotify=false\n{OWNER}\n"
                ),
            ),
            (
                base.join("applications/hexface-notifications-settings.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Notifications\nExec={host} --notification-settings\nOnlyShowIn=Hexface;\nIcon=preferences-system-notifications\nCategories=Settings;DesktopSettings;\nTerminal=false\n{OWNER}\n"
                ),
            ),
        ];
        for name in ["org.freedesktop.Notifications", "org.xfce.Notifyd"] {
            records.push((
                base.join(format!(
                    "hextk/notifications/dbus-1/services/{name}.service"
                )),
                format!("[D-BUS Service]\nName={name}\nExec={activation}\n{OWNER}\n"),
            ));
        }
        Ok(records)
    }
    fn records(&self, backend: SessionBackend) -> Result<Vec<(PathBuf, String)>, Error> {
        let exe = startup_argument(
            self.desktop
                .executable()
                .to_str()
                .ok_or(Error::Invalid("non UTF-8 executable"))?,
        )?;
        let prefs = startup_argument(
            self.desktop
                .preferences_path()
                .to_str()
                .ok_or(Error::Invalid("non UTF-8 preferences"))?,
        )?;
        let mut records = Vec::new();
        if !self.desktop.is_packaged() {
            for (path, label, mode) in [
                (self.selected_entry(), "Hexface", backend),
                (
                    self.desktop
                        .data_root()
                        .join("xsessions/hexface-native.desktop"),
                    "Hexface Native",
                    SessionBackend::Native,
                ),
                (
                    self.desktop
                        .data_root()
                        .join("xsessions/hexface-retained.desktop"),
                    "Hexface (retained manager)",
                    SessionBackend::Retained,
                ),
            ] {
                records.push((path,format!("[Desktop Entry]\nType=Application\nName={label}\nExec={exe} --start-session --session-backend {} --config {prefs}\nDesktopNames=Hexface;XFCE;HexTk;\n{OWNER}\n",mode.name())));
            }
            #[cfg(feature = "native-wayland")]
            records.push((self.wayland_entry(), format!("[Desktop Entry]\nType=Application\nName=Hexface (Wayland)\nExec={exe} --start-wayland-session --config {prefs}\nTryExec=/usr/bin/sway\nDesktopNames=Hexface;\n{OWNER}\n")));
        }
        for (file, name, mode) in [
            (
                "hexface-session-settings.desktop",
                "Session and Startup",
                "--general",
            ),
            (
                "hexface-saved-sessions.desktop",
                "Saved Sessions",
                "--saved",
            ),
        ] {
            records.push((self.desktop.data_root().join("applications").join(file),format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exe} --session-preferences {mode}\nCategories=Settings;DesktopSettings;\nTerminal=false\n{OWNER}\n")));
        }
        records.extend(self.notification_records()?);
        Ok(records)
    }
    fn commands(&self) -> Vec<PathBuf> {
        COMMANDS.iter().map(|name| self.bin().join(name)).collect()
    }
    fn paths(&self) -> Result<Vec<PathBuf>, Error> {
        let mut p = self
            .records(SessionBackend::Retained)?
            .into_iter()
            .map(|(p, _)| p)
            .collect::<Vec<_>>();
        p.extend(self.commands());
        p.push(self.receipt());
        p.extend(
            self.desktop_deployment()
                .paths()
                .map_err(crate::hex_desktop::installation::install_error)?,
        );
        Ok(p)
    }
    fn record(&self, backend: SessionBackend, previous: Value) -> Result<Value, Error> {
        let records = self
            .records(backend)?
            .into_iter()
            .map(|(p, t)| (p.to_string_lossy().into_owned(), t))
            .collect::<std::collections::BTreeMap<_, _>>();
        Ok(
            json!({"version":3,"backend":backend.name(),"preferences":self.desktop.preferences_path(),"config_root":self.desktop.config_root(),"data_root":self.desktop.data_root(),"image":identity(self.desktop.executable())?,"records":records,"commands":self.commands(),"previous_entry":previous}),
        )
    }
    fn preflight_locked(&self) -> Result<(), Error> {
        for path in self
            .desktop
            .owned_paths()?
            .into_iter()
            .chain(self.paths()?)
            .chain([self.desktop.preferences_path().to_owned()])
        {
            ancestors(&path)?;
        }
        self.desktop.preflight()?;
        self.desktop_deployment()
            .preflight()
            .map_err(crate::hex_desktop::installation::install_error)?;
        let existing = read(&self.receipt())?;
        if let Some(bytes) = existing {
            let actual: Value = serde_json::from_slice(&bytes)?;
            let backend = SessionBackend::parse(
                actual["backend"]
                    .as_str()
                    .ok_or(Error::Invalid("invalid backend receipt"))?,
            )?;
            let mut expected = self.record(backend, actual["previous_entry"].clone())?;
            if matches!(actual["version"].as_u64(), Some(1 | 2)) {
                expected["version"] = actual["version"].clone();
                let alias = self.bin().join("hexface-notifications");
                if std::fs::symlink_metadata(&alias).is_ok() {
                    return Err(Error::Invalid("Unowned notification command"));
                }
                expected["commands"]
                    .as_array_mut()
                    .ok_or(Error::Invalid("Invalid session command list"))?
                    .retain(|p| p.as_str().map(Path::new) != Some(alias.as_path()));
                for (path, _) in self.notification_records()? {
                    if std::fs::symlink_metadata(&path).is_ok() {
                        return Err(Error::Invalid("Unowned notification entry"));
                    }
                    expected["records"]
                        .as_object_mut()
                        .ok_or(Error::Invalid("Missing session entries"))?
                        .remove(
                            path.to_str()
                                .ok_or(Error::Invalid("Notification entry encoding"))?,
                        );
                }
            }
            // A version-one receipt owns no Wayland entry, even if a foreign file matches.
            if actual["version"] == 1 {
                let entry = self.wayland_entry();
                if read(&entry)?.is_some() {
                    return Err(Error::Invalid("Unowned Wayland session entry"));
                }
                expected["version"] = json!(1);
                expected["records"]
                    .as_object_mut()
                    .ok_or(Error::Invalid("Missing session entries"))?
                    .remove(
                        entry
                            .to_str()
                            .ok_or(Error::Invalid("Wayland entry encoding"))?,
                    );
            }
            if !(actual["previous_entry"].is_string() || actual["previous_entry"].is_null())
                || actual != expected
            {
                return Err(Error::Invalid(
                    "foreign or changed managed session receipt/image",
                ));
            }
            for (path, text) in self.records(backend)? {
                if read(&path)?.is_some_and(|bytes| bytes != text.as_bytes()) {
                    return Err(Error::Invalid(
                        "managed session entry changed; preserving it",
                    ));
                }
            }
            for path in self.commands() {
                if path.exists() && identity(&path)? != actual["image"] {
                    return Err(Error::Invalid("foreign managed session command"));
                }
                if std::fs::symlink_metadata(&path)
                    .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
                {
                    return Err(Error::Invalid("redirected managed command"));
                }
            }
        } else {
            for path in self.paths()? {
                if path == self.selected_entry() {
                    continue;
                }
                if std::fs::symlink_metadata(path).is_ok() {
                    return Err(Error::Invalid("foreign session installation target"));
                }
            }
            let core = DesktopComponentInstallation::from_receipt(self.bin().parent().unwrap())?;
            if core.is_none()
                && self
                    .desktop
                    .owned_paths()?
                    .iter()
                    .any(|p| std::fs::symlink_metadata(p).is_ok())
            {
                return Err(Error::Invalid("desktop targets have no admitted receipt"));
            }
        }
        if self.desktop.executable().exists() {
            let image = identity(self.desktop.executable())?;
            for (name, _) in DESKTOP_COMPONENT_COMMANDS {
                let path = self.bin().join(name);
                if path.exists() && identity(&path)? != image {
                    return Err(Error::Invalid(
                        "desktop helper does not identify the admitted image",
                    ));
                }
            }
        }
        Ok(())
    }
    pub fn preflight(&self) -> Result<(), Error> {
        let _lease = self.lock()?;
        let _desktop = self
            .desktop_deployment()
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()
    }
    pub fn install(
        &self,
        source: &Path,
        controller: Option<(&OutputScaleInstallation, &Path)>,
    ) -> Result<(), Error> {
        let _lease = self.lock()?;
        let _desktop = self
            .desktop_deployment()
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()?;
        let backend = self.selected_backend()?;
        let previous = if self.desktop.is_packaged() {
            Value::Null
        } else if let Some(bytes) = read(&self.receipt())? {
            serde_json::from_slice::<Value>(&bytes)?["previous_entry"].clone()
        } else {
            read(&self.selected_entry())?
                .map(|v| String::from_utf8(v).map(Value::String))
                .transpose()
                .map_err(|_| Error::Invalid("session entry is not UTF-8"))?
                .unwrap_or(Value::Null)
        };
        let mut paths = self.desktop.owned_paths()?;
        paths.extend(self.paths()?);
        if let Some((c, _)) = controller {
            paths.extend([
                c.executable_path().to_owned(),
                c.application_entry_path().to_owned(),
                c.receipt_path().to_owned(),
                c.startup().entry_path().to_owned(),
            ]);
        }
        paths.sort();
        paths.dedup();
        let mut transaction = InstallationTransaction::begin(paths)?;
        let result = (|| {
            if let Some((c, p)) = controller {
                self.desktop.install_with_controller(source, c, p)?;
            } else {
                self.desktop.install(source)?;
            }
            let previous = if previous.is_null() && !self.desktop.is_packaged() {
                Value::String(
                    String::from_utf8(
                        read(&self.selected_entry())?
                            .ok_or(Error::Invalid("missing original session entry"))?,
                    )
                    .map_err(|_| Error::Invalid("invalid original session entry"))?,
                )
            } else {
                previous
            };
            self.desktop_deployment()
                .install_files(source)
                .map_err(crate::hex_desktop::installation::install_error)?;
            for (path, text) in self.records(backend)? {
                replace_private_file(&path, text.as_bytes())?;
            }
            let mut aliases = self.commands();
            if let Some((scale, companion)) = controller {
                if identity(companion)? == identity(source)? {
                    aliases.push(scale.executable_path().to_owned());
                }
            }
            for path in aliases {
                let temp =
                    path.with_extension(format!("hexface-session-install-{}", std::process::id()));
                std::fs::hard_link(self.desktop.executable(), &temp)?;
                if let Err(e) = std::fs::rename(&temp, &path) {
                    let _ = std::fs::remove_file(temp);
                    return Err(e.into());
                }
                if std::fs::symlink_metadata(&temp).is_ok() {
                    if identity(&temp)? != identity(self.desktop.executable())? {
                        return Err(Error::Invalid("session staging link changed"));
                    }
                    std::fs::remove_file(&temp)?;
                }
            }
            replace_private_file(
                &self.receipt(),
                &serde_json::to_vec_pretty(&self.record(backend, previous)?)?,
            )
        })();
        transaction.finish(result)
    }
    pub fn select_desktop_backend(
        &self,
        backend: crate::hex_desktop::installation::DesktopBackend,
        retained: Option<&Path>,
        settings: Option<&Path>,
    ) -> Result<(), Error> {
        let _lease = self.lock()?;
        let deployment = self.desktop_deployment();
        let _active = deployment
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()?;
        if read(&self.receipt())?.is_none() {
            return Err(Error::Invalid("Install the managed session first"));
        }
        let mut tx = InstallationTransaction::begin(vec![deployment.receipt()])?;
        tx.finish(
            deployment
                .select_locked(backend, retained, settings)
                .map_err(crate::hex_desktop::installation::install_error),
        )
    }
    pub fn select_desktop_platform(
        &self,
        platform: crate::hex_desktop::wayland_platform::DesktopPlatform,
    ) -> Result<(), Error> {
        let _lease = self.lock()?;
        let deployment = self.desktop_deployment();
        let _active = deployment
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()?;
        if read(&self.receipt())?.is_none() {
            return Err(Error::Invalid("Install the managed session first"));
        }
        let mut tx = InstallationTransaction::begin(vec![deployment.receipt()])?;
        tx.finish(
            deployment
                .select_platform_locked(platform)
                .map_err(crate::hex_desktop::installation::install_error),
        )
    }

    pub fn select_backend(&self, backend: SessionBackend) -> Result<(), Error> {
        if self.desktop.is_packaged() {
            return Err(Error::Invalid(
                "packaged logins use the native session manager",
            ));
        }
        let _lease = self.lock()?;
        let _desktop = self
            .desktop_deployment()
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()?;
        let bytes = read(&self.receipt())?.ok_or(Error::Invalid(
            "install the managed native session entries first",
        ))?;
        let mut record: Value = serde_json::from_slice(&bytes)?;
        let entry = self.selected_entry();
        let text = self
            .records(backend)?
            .into_iter()
            .find(|(p, _)| p == &entry)
            .unwrap()
            .1;
        record["backend"] = json!(backend.name());
        record["records"][entry.to_string_lossy().as_ref()] = json!(text);
        let mut transaction = InstallationTransaction::begin(vec![entry.clone(), self.receipt()])?;
        let result = (|| {
            replace_private_file(&entry, text.as_bytes())?;
            replace_private_file(&self.receipt(), &serde_json::to_vec_pretty(&record)?)
        })();
        transaction.finish(result)
    }
    pub fn uninstall(&self) -> Result<(), Error> {
        let _lease = self.lock()?;
        let _desktop = self
            .desktop_deployment()
            .mutation()
            .map_err(crate::hex_desktop::installation::install_error)?;
        self.preflight_locked()?;
        let mut paths = self.desktop.owned_paths()?;
        paths.extend(self.paths()?);
        paths.sort();
        paths.dedup();
        let mut transaction = InstallationTransaction::begin(paths)?;
        let result = (|| {
            let xml = self.desktop.session_configuration();
            let current = if self.desktop.is_packaged() {
                None
            } else {
                read(&xml)?
            };
            let original = self
                .desktop
                .records()?
                .into_iter()
                .find(|(p, _)| p == &xml)
                .map(|(_, s)| s);
            let preserve =
                current.filter(|bytes| original.as_ref().is_some_and(|v| bytes != v.as_bytes()));
            if let Some(bytes) = read(&self.receipt())? {
                let v: Value = serde_json::from_slice(&bytes)?;
                for path in self.paths()? {
                    if path == self.selected_entry()
                        || self
                            .desktop_deployment()
                            .paths()
                            .map_err(crate::hex_desktop::installation::install_error)?
                            .contains(&path)
                    {
                        continue;
                    }
                    remove(&path)?;
                }
                if !self.desktop.is_packaged() {
                    if let Some(previous) = v["previous_entry"].as_str() {
                        replace_private_file(&self.selected_entry(), previous.as_bytes())?;
                    } else {
                        remove(&self.selected_entry())?;
                    }
                }
            }
            self.desktop_deployment()
                .uninstall_files()
                .map_err(crate::hex_desktop::installation::install_error)?;
            self.desktop.uninstall()?;
            if let Some(bytes) = preserve {
                replace_private_file(&xml, &bytes)?;
            }
            Ok(())
        })();
        transaction.finish(result)
    }
}
fn remove(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
fn ancestors(path: &Path) -> Result<(), Error> {
    let mut next = path.parent();
    while let Some(p) = next {
        match std::fs::symlink_metadata(p) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err(Error::Invalid("redirected installation ancestor"));
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        next = p.parent();
    }
    Ok(())
}
fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    ancestors(path)?;
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.len() > RECORD_LIMIT {
        return Err(Error::Invalid("invalid managed session record"));
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(RECORD_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RECORD_LIMIT {
        return Err(Error::Invalid("managed session record budget"));
    }
    Ok(Some(bytes))
}
fn identity(path: &Path) -> Result<Value, Error> {
    ancestors(path)?;
    let m = std::fs::symlink_metadata(path)?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err(Error::Invalid("managed image is not a regular file"));
    }
    Ok(json!([
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.mode(),
        m.uid()
    ]))
}

/// Native login selection creates a complete initial profile only when none exists.
/// User profiles are validated and preserved, and publication never replaces a racing file.
pub fn initialize_managed_profile(path: &Path) -> std::io::Result<super::SessionConfig> {
    initialize_profile(path, super::DEFAULT_CHANNEL)
}

pub fn initialize_profile(path: &Path, channel: &str) -> std::io::Result<super::SessionConfig> {
    use std::io::Write;
    if !path.is_absolute()
        || path.components().any(|p| {
            matches!(
                p,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(std::io::Error::other(
            "managed profile path must be absolute and normalized",
        ));
    }
    ancestors(path).map_err(std::io::Error::other)?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => return super::SessionConfig::load(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut profile = super::SessionConfig::default();
    profile.settings_channel = channel.into();
    profile.startup.enabled = true;
    profile.features.xsmp = true;
    profile.features.legacy_save = true;
    profile.features.autostart = true;
    profile.features.restore = true;
    profile.features.system_actions = true;
    profile.validate()?;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing profile parent"))?;
    // A first login can precede the first display settings edit.
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    ancestors(path).map_err(std::io::Error::other)?;
    let temporary = path.with_extension(format!("session-stage-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(NO_FOLLOW)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(
            &serde_json::to_vec_pretty(&profile.value()).map_err(std::io::Error::other)?,
        )?;
        file.sync_all()?;
        match std::fs::hard_link(&temporary, path) {
            Ok(()) => std::fs::File::open(parent)?.sync_all()?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        super::SessionConfig::load(path)
    })();
    let cleanup = std::fs::remove_file(&temporary);
    match result {
        Ok(value) => {
            cleanup?;
            Ok(value)
        }
        Err(e) => Err(e),
    }
}

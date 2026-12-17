//! Module: hexface.hex_desktop.installation
//! Purpose: Own installed desktop companions and explicit next-login desktop selection.
//! Created: 2026-12-10
//! Architecture: The existing managed-session lock/rollback transaction wraps these targets.
//! Exact receipts and independent activity leases refuse foreign edits and live replacement;
//! desktop files, Xfconf, layout originals and preferences are never removal-owned targets.
use super::{Result, wayland_platform::DesktopPlatform};
use crate::{
    desktop_installation::DesktopComponentInstallation,
    display_scaling::{
        OutputScaleConfigError as Error, PolicyFileLock, replace_file, replace_private_file,
        startup_argument,
    },
};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
const MAX_PATH_BYTES: usize = 4096;
const MAX_RECORD: u64 = 64 * 1024;
const MAX_IMAGE: u64 = 256 * 1024 * 1024;
const NO_FOLLOW: i32 = 0x20000;
const OWNER: &str = "X-Hexface-Desktop=true";
pub const PROGRAMS: [&str; 2] = ["hex-desktop", "hex-desktop-settings"];
const ACTIVITY: [&str; 3] = ["desktop", "settings", "components"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopBackend {
    Native,
    Retained,
}

impl DesktopBackend {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "native" => Ok(Self::Native),
            "retained" => Ok(Self::Retained),
            _ => Err("Desktop backend must be native or retained".into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Retained => "retained",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Installation {
    base: DesktopComponentInstallation,
}

pub struct ActivityLease {
    _locks: Vec<PolicyFileLock>,
}

impl Installation {
    pub fn new(base: DesktopComponentInstallation) -> Self {
        Self { base }
    }

    pub fn base(&self) -> &DesktopComponentInstallation {
        &self.base
    }

    pub fn bin(&self) -> &Path {
        self.base
            .executable()
            .parent()
            .expect("validated bin directory")
    }

    pub fn receipt(&self) -> PathBuf {
        self.bin()
            .parent()
            .unwrap()
            .join("share/hextk/hex-desktop-install.json")
    }

    pub fn from_prefix(prefix: &Path) -> Result<Option<Self>> {
        if read(&prefix.join("share/hextk/hex-desktop-install.json"))?.is_none() {
            return Ok(None);
        }
        let base = DesktopComponentInstallation::from_receipt(prefix)?
            .ok_or("Desktop deployment has no base receipt")?;
        let install = Self::new(base);
        install.preflight()?;
        Ok(Some(install))
    }

    pub fn from_current() -> Result<Option<Self>> {
        let exe = std::env::current_exe()?;
        let Some(bin) = exe
            .parent()
            .filter(|b| b.file_name().is_some_and(|n| n == "bin"))
        else {
            return Ok(None);
        };
        Self::from_prefix(bin.parent().ok_or("Missing managed prefix")?)
    }

    fn records(&self) -> Result<Vec<(PathBuf, String)>> {
        let exe = startup_argument(
            self.base
                .executable()
                .to_str()
                .ok_or("Executable encoding")?,
        )?;
        let config = startup_argument(
            self.base
                .preferences_path()
                .to_str()
                .ok_or("Preferences encoding")?,
        )?;
        Ok(vec![(
            self.base
                .data_root()
                .join("applications/hex-desktop-settings.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Desktop\nComment=Wallpaper, icons, menus and keyboard shortcuts\nExec={exe} --desktop-preferences --config {config}\nIcon=preferences-desktop-wallpaper\nTerminal=false\nCategories=Settings;DesktopSettings;\n{OWNER}\n"
            ),
        )])
    }

    pub(crate) fn paths(&self) -> Result<Vec<PathBuf>> {
        let mut paths = PROGRAMS
            .iter()
            .map(|p| self.bin().join(p))
            .collect::<Vec<_>>();
        paths.push(self.bin().join("xfdesktop"));
        paths.extend(self.records()?.into_iter().map(|(p, _)| p));
        paths.push(self.receipt());
        Ok(paths)
    }

    fn record(
        &self,
        backend: DesktopBackend,
        retained: Value,
        settings: Value,
        platform: DesktopPlatform,
    ) -> Result<Value> {
        let images = PROGRAMS
            .iter()
            .chain(["xfdesktop"].iter())
            .map(|name| Ok((name.to_string(), identity(&self.bin().join(name))?)))
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        Ok(
            json!({"version":2,"platform":platform.name(),"backend":backend.name(),"preferences":self.base.preferences_path(),"config_root":self.base.config_root(),"data_root":self.base.data_root(),"images":images,"records":self.records()?.into_iter().map(|(p,s)|(p.to_string_lossy().into_owned(),s)).collect::<std::collections::BTreeMap<_,_>>(),"retained":retained,"retained_settings":settings}),
        )
    }

    pub fn preflight(&self) -> Result<()> {
        for path in self.paths()? {
            ancestors(&path)?;
        }
        if let Some(raw) = read(&self.receipt())? {
            let v: Value = serde_json::from_slice(&raw)?;
            let backend =
                DesktopBackend::parse(v["backend"].as_str().ok_or("Missing desktop selection")?)?;
            for key in ["retained", "retained_settings"] {
                validate_external(&v[key], self.bin())?;
            }
            if backend == DesktopBackend::Retained && v["retained"].is_null() {
                return Err("Retained desktop selection is incomplete".into());
            }
            let platform = platform(&v)?;
            if backend == DesktopBackend::Retained && platform == DesktopPlatform::Wayland {
                return Err("Retained native Wayland execution is not qualified; select the native Rust backend".into());
            }
            let mut expected = self.record(
                backend,
                v["retained"].clone(),
                v["retained_settings"].clone(),
                platform,
            )?;
            if v["version"] == 1 {
                expected["version"] = json!(1);
                expected
                    .as_object_mut()
                    .ok_or("Invalid deployment record")?
                    .remove("platform");
            } else if v["version"] != 2 {
                return Err("Unsupported desktop deployment receipt version".into());
            }
            if v != expected {
                return Err("Desktop deployment changed or was interrupted; preserving files for explicit recovery".into());
            }
            for (p, text) in self.records()? {
                if read(&p)?.as_deref() != Some(text.as_bytes()) {
                    return Err("Desktop launcher changed; preserving it".into());
                }
            }
        } else if self
            .paths()?
            .iter()
            .filter(|p| **p != self.receipt())
            .any(|p| fs::symlink_metadata(p).is_ok())
        {
            return Err(
                "Desktop targets have no ownership receipt; refusing replacement or removal".into(),
            );
        }
        Ok(())
    }

    pub fn activity(&self, role: &str) -> Result<ActivityLease> {
        if !ACTIVITY.contains(&role) {
            return Err("Unknown desktop activity lease".into());
        }
        ancestors(&self.receipt())?;
        let path = self
            .receipt()
            .with_extension(format!("{role}.running.lock"));
        let lock = PolicyFileLock::try_acquire(&path)?
            .ok_or("Managed desktop is running or deployment is changing")?;
        Ok(ActivityLease { _locks: vec![lock] })
    }

    pub(crate) fn mutation(&self) -> Result<ActivityLease> {
        let mut locks = Vec::new();
        for role in ACTIVITY {
            locks.extend(self.activity(role)?._locks);
        }
        Ok(ActivityLease { _locks: locks })
    }

    pub fn selected_platform(&self) -> Result<DesktopPlatform> {
        platform(&self.selection()?)
    }

    pub fn selected(&self) -> Result<DesktopBackend> {
        let v = self.selection()?;
        DesktopBackend::parse(v["backend"].as_str().ok_or("Missing desktop backend")?)
    }

    fn selection(&self) -> Result<Value> {
        serde_json::from_slice(
            &read(&self.receipt())?.ok_or("Desktop companions are not installed")?,
        )
        .map_err(Into::into)
    }

    pub(crate) fn install_files(&self, source: &Path) -> Result<()> {
        self.preflight()?;
        let old = read(&self.receipt())?
            .map(|b| serde_json::from_slice::<Value>(&b))
            .transpose()?;
        let backend = old
            .as_ref()
            .map(|v| DesktopBackend::parse(v["backend"].as_str().unwrap_or("")))
            .transpose()?
            .unwrap_or(DesktopBackend::Native);
        let directory = source.parent().ok_or("Missing source binary directory")?;
        let mut aliases = vec![self.bin().join("xfdesktop")];
        let host = identity(source)?;
        for name in PROGRAMS {
            let from = directory.join(name);
            let before = identity(&from)?;
            let target = self.bin().join(name);
            // Preserve shared command images before recording the destination inodes.
            if before == host {
                aliases.push(target);
            } else if from != target {
                replace_file(&target, true, |out| {
                    let count = std::io::copy(
                        &mut OpenOptions::new()
                            .read(true)
                            .custom_flags(NO_FOLLOW)
                            .open(&from)?
                            .take(MAX_IMAGE + 1),
                        out,
                    )?;
                    if count == 0 || count > MAX_IMAGE {
                        return Err(Error::Invalid("Desktop companion copy outside bound"));
                    }
                    Ok(())
                })?;
            }
            if identity(&from)? != before {
                return Err("Desktop source changed during installation".into());
            }
        }
        for alias in aliases {
            let tmp = alias.with_extension(format!("hex-desktop-install-{}", std::process::id()));
            fs::hard_link(self.base.executable(), &tmp)?;
            if let Err(e) = fs::rename(&tmp, &alias) {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
            // POSIX rename of two names for the same inode leaves the staging link in place.
            if fs::symlink_metadata(&tmp).is_ok() {
                if identity(&tmp)? != identity(self.base.executable())? {
                    return Err("Desktop staging link changed; preserving it".into());
                }
                fs::remove_file(&tmp)?;
            }
        }
        for (path, text) in self.records()? {
            replace_private_file(&path, text.as_bytes())?;
        }
        let selected_platform = old.as_ref().map(platform).transpose()?.unwrap_or_default();
        let record = self.record(
            backend,
            old.as_ref().map_or(Value::Null, |v| v["retained"].clone()),
            old.as_ref()
                .map_or(Value::Null, |v| v["retained_settings"].clone()),
            selected_platform,
        )?;
        replace_private_file(&self.receipt(), &serde_json::to_vec_pretty(&record)?)?;
        Ok(())
    }

    pub(crate) fn uninstall_files(&self) -> Result<()> {
        self.preflight()?;
        if read(&self.receipt())?.is_none() {
            return Ok(());
        }
        for path in self.paths()? {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub(crate) fn select_locked(
        &self,
        backend: DesktopBackend,
        retained: Option<&Path>,
        settings: Option<&Path>,
    ) -> Result<()> {
        self.preflight()?;
        let old = self.selection()?;
        let retained = retained
            .map(|p| capture(p, self.bin()))
            .transpose()?
            .unwrap_or(old["retained"].clone());
        let settings = settings
            .map(|p| capture(p, self.bin()))
            .transpose()?
            .unwrap_or(old["retained_settings"].clone());
        if backend == DesktopBackend::Retained {
            verify_external(&retained)?;
        }

        let selected_platform = platform(&old)?;
        if backend == DesktopBackend::Retained && selected_platform == DesktopPlatform::Wayland {
            return Err("Retained Wayland is unavailable; explicitly select x11 or auto before selecting retained".into());
        }
        let bytes = serde_json::to_vec_pretty(&self.record(
            backend,
            retained,
            settings,
            selected_platform,
        )?)?;
        replace_private_file(&self.receipt(), &bytes)?;
        Ok(())
    }

    pub(crate) fn select_platform_locked(&self, selected: DesktopPlatform) -> Result<()> {
        self.preflight()?;
        let old = self.selection()?;
        let backend =
            DesktopBackend::parse(old["backend"].as_str().ok_or("Missing desktop backend")?)?;
        if selected == DesktopPlatform::Wayland && backend != DesktopBackend::Native {
            return Err(
                "Select the native Rust desktop backend before choosing native Wayland".into(),
            );
        }
        let record = self.record(
            backend,
            old["retained"].clone(),
            old["retained_settings"].clone(),
            selected,
        )?;
        replace_private_file(&self.receipt(), &serde_json::to_vec_pretty(&record)?)?;
        Ok(())
    }

    pub fn desktop_command(&self) -> Result<std::process::Command> {
        self.preflight()?;
        let v = self.selection()?;
        let program = match self.selected()? {
            DesktopBackend::Native => self.bin().join(PROGRAMS[0]),
            DesktopBackend::Retained => verify_external(&v["retained"])?,
        };
        let mut cmd = std::process::Command::new(program);
        self.environment(&mut cmd);
        Ok(cmd)
    }

    pub fn settings_command(&self) -> Result<std::process::Command> {
        self.preflight()?;
        let v = self.selection()?;
        let program = match self.selected()? {
            DesktopBackend::Native => self.bin().join(PROGRAMS[1]),
            DesktopBackend::Retained => verify_external(&v["retained_settings"])?,
        };
        let mut cmd = std::process::Command::new(program);
        self.environment(&mut cmd);
        Ok(cmd)
    }

    pub fn environment(&self, cmd: &mut std::process::Command) {
        if !self.base.is_packaged() {
            cmd.env("XDG_CONFIG_HOME", self.base.config_root())
                .env("XDG_DATA_HOME", self.base.data_root());
        }
    }
}

fn platform(record: &Value) -> Result<DesktopPlatform> {
    match record.get("platform") {
        None if record["version"] == 1 => Ok(DesktopPlatform::Auto),
        Some(value) => {
            DesktopPlatform::parse(value.as_str().ok_or("Invalid managed desktop platform")?)
        }
        _ => Err("Missing managed desktop platform".into()),
    }
}

fn validate_external(v: &Value, bin: &Path) -> Result<()> {
    if v.is_null() {
        return Ok(());
    }
    let p = Path::new(v["path"].as_str().ok_or("Retained command path missing")?);
    ancestors(p)?;
    if !p.is_absolute()
        || p.starts_with(bin)
        || v.as_object().is_none_or(|o| o.len() != 2)
        || !v["identity"].is_array()
    {
        return Err("Invalid or recursive retained command receipt".into());
    }
    Ok(())
}

fn capture(path: &Path, bin: &Path) -> Result<Value> {
    let observed = identity(path)?;
    let v = json!({"path":path.to_str().ok_or("Retained path encoding is unavailable")?,"identity":observed});
    validate_external(&v, bin)?;
    Ok(v)
}

fn verify_external(v: &Value) -> Result<PathBuf> {
    let path = PathBuf::from(
        v["path"]
            .as_str()
            .ok_or("Optional retained command is unavailable; select an explicit executable")?,
    );
    if identity(&path)? != v["identity"] {
        return Err(
            "Retained command changed or is unavailable; select it again explicitly".into(),
        );
    }
    Ok(path)
}

fn identity(path: &Path) -> Result<Value> {
    ancestors(path)?;
    let m = fs::symlink_metadata(path)?;
    if !m.is_file()
        || m.file_type().is_symlink()
        || m.len() == 0
        || m.len() > MAX_IMAGE
        || m.mode() & 0o111 == 0
    {
        return Err("Invalid desktop executable type, size or permissions".into());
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

fn ancestors(path: &Path) -> Result<()> {
    if path
        .to_str()
        .is_none_or(|s| s.len() > MAX_PATH_BYTES || s.chars().any(char::is_control))
    {
        return Err(
            "Deployment paths require bounded UTF-8 text without control characters".into(),
        );
    }
    if !path.is_absolute()
        || path.components().any(|p| {
            matches!(
                p,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err("Deployment paths must be absolute and normalized".into());
    }
    let mut at = Some(path);
    while let Some(p) = at {
        match fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err("Redirected deployment ancestor refused".into());
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        at = p.parent();
    }
    Ok(())
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    ancestors(path)?;
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let before = file.metadata()?;
    if !before.is_file() || before.len() > MAX_RECORD {
        return Err("Invalid deployment receipt or launcher".into());
    }
    let mut raw = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_RECORD + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_RECORD
        || super::icon_metadata::Stamp::of(&before)
            != super::icon_metadata::Stamp::of(&file.metadata()?)
    {
        return Err("Deployment record changed while reading".into());
    }
    Ok(Some(raw))
}
pub(crate) fn install_error(error: Box<dyn std::error::Error>) -> Error {
    std::io::Error::other(error.to_string()).into()
}

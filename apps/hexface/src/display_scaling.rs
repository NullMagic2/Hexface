//! Module: hexface::display_scaling
//! Purpose: Reuse installed scale APIs while owning desktop file publication and install guards.
//! Created: 2026-12-06
//! Architecture: Public scale types come from the installed SDK. Only application-owned
//! persistence helpers and cooperative installer locking live here; toolkit code is not patched.

pub use hextk::display_scaling::*;
use std::io::Write;
use std::path::{Path, PathBuf};

mod locking;
pub(crate) use locking::PolicyFileLock;
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const INSTALLED_EXECUTABLE_MODE: u32 = 0o755;
const TEMP_FILE_ATTEMPTS: u32 = 16;

#[derive(Clone, Debug)]
pub struct OutputScaleInstallation(hextk::display_scaling::OutputScaleInstallation);

impl std::ops::Deref for OutputScaleInstallation {
    type Target = hextk::display_scaling::OutputScaleInstallation;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl OutputScaleInstallation {
    pub fn new(
        prefix: &Path,
        applications: &Path,
        startup: PathBuf,
        preferences: PathBuf,
        display: Option<String>,
    ) -> Result<Self, OutputScaleConfigError> {
        hextk::display_scaling::OutputScaleInstallation::new(
            prefix,
            applications,
            startup,
            preferences,
            display,
        )
        .map(Self)
    }
    pub fn for_user(
        prefix: Option<&Path>,
        applications: Option<&Path>,
        startup: PathBuf,
        preferences: PathBuf,
        display: Option<String>,
    ) -> Result<Self, OutputScaleConfigError> {
        hextk::display_scaling::OutputScaleInstallation::for_user(
            prefix,
            applications,
            startup,
            preferences,
            display,
        )
        .map(Self)
    }
    pub(crate) fn installation_lock(&self) -> Result<PolicyFileLock, OutputScaleConfigError> {
        // The public SDK takes its own install.lock inside install/uninstall.
        // This outer lock spans the application transaction, including rollback.
        PolicyFileLock::acquire(
            &self
                .0
                .receipt_path()
                .with_extension("hexface-transaction.lock"),
        )
        .map_err(Into::into)
    }
    pub fn install(
        &self,
        source: &Path,
        enabled: Option<bool>,
    ) -> Result<(), OutputScaleConfigError> {
        let lock = self.installation_lock()?;
        self.install_locked(source, enabled, &lock)
    }
    pub(crate) fn install_locked(
        &self,
        source: &Path,
        enabled: Option<bool>,
        _lock: &PolicyFileLock,
    ) -> Result<(), OutputScaleConfigError> {
        self.0.install(source, enabled)
    }
    pub fn uninstall(&self) -> Result<(), OutputScaleConfigError> {
        let _lock = self.installation_lock()?;
        self.0.uninstall()
    }
}

pub fn replace_private_file(path: &Path, bytes: &[u8]) -> Result<(), OutputScaleConfigError> {
    if bytes.len() > MAX_SCALE_CONFIG_BYTES {
        return Err(OutputScaleConfigError::Invalid("file is too large"));
    }
    replace_file(path, false, |file| {
        file.write_all(bytes)?;
        Ok(())
    })
}

pub(crate) fn replace_file(
    path: &Path,
    executable: bool,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), OutputScaleConfigError>,
) -> Result<(), OutputScaleConfigError> {
    if path.file_name().is_none() {
        return Err(OutputScaleConfigError::Invalid("missing file name"));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut directories = std::fs::DirBuilder::new();
    directories.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directories.mode(PRIVATE_DIRECTORY_MODE);
    }
    directories.create(parent)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| OutputScaleConfigError::Invalid("system time before epoch"))?
        .as_nanos();
    for attempt in 0..TEMP_FILE_ATTEMPTS {
        let temporary = parent.join(format!(
            ".hextk-scales-{}-{stamp}-{attempt}.tmp",
            std::process::id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if executable {
                INSTALLED_EXECUTABLE_MODE
            } else {
                PRIVATE_FILE_MODE
            });
        }
        let mut file = match options.open(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        let result = (|| -> Result<(), OutputScaleConfigError> {
            write(&mut file)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)?;
            std::fs::File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        return result;
    }
    Err(OutputScaleConfigError::Invalid(
        "could not reserve a temporary file",
    ))
}

pub(crate) fn startup_argument(argument: &str) -> Result<String, OutputScaleConfigError> {
    if argument.is_empty() || argument.chars().any(char::is_control) {
        return Err(OutputScaleConfigError::Invalid("invalid startup argument"));
    }
    let mut quoted = String::from("\"");
    for ch in argument.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(ch);
        if ch == '%' {
            quoted.push('%');
        }
    }
    quoted.push('"');
    Ok(quoted.replace('\\', "\\\\"))
}

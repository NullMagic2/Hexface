//! Module: hexface.hex_desktop.shortcut_settings
//! Purpose: Edit individual source accelerator identities without losing unrelated bindings.
//! Created: 2026-12-10
//! Architecture: Shared input registry and installed SDK parsing provide defaults/identity.
//! Bounded owned-file preimages, a cooperative writer lease and atomic rename fence publication.
use super::{
    Result,
    icon_metadata::Stamp,
    input::{Binding, Registry},
};
use crate::accelerator::{AcceleratorKey, AcceleratorPolicy};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
const MAX_BYTES: usize = 256 * 1024;
const NO_FOLLOW: i32 = 0x20000;
static NEXT: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    pub path: PathBuf,
    pub bytes: Option<Vec<u8>>,
    pub stamp: Option<Stamp>,
    pub writable: bool,
}
fn uid() -> u32 {
    fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX)
}
pub fn active(scope: u8, mode: u8) -> bool {
    scope == 0 || scope == mode || (scope == 3 && mode != 0)
}
fn overlap(a: u8, b: u8) -> bool {
    (0..=2).any(|m| active(a, m) && active(b, m))
}
impl Document {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err("Shortcut path must be absolute".into());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(NO_FOLLOW)
            .open(path);
        let (bytes, stamp, writable) = match file {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None, true),
            Err(e) => return Err(e.into()),
            Ok(mut file) => {
                let m = file.metadata()?;
                if !m.is_file() || m.uid() != uid() || m.len() > MAX_BYTES as u64 {
                    return Err("Shortcut file ownership/type/size unavailable".into());
                }
                let stamp = Stamp::of(&m);
                let mut bytes = vec![];
                std::io::Read::by_ref(&mut file)
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() > MAX_BYTES || Stamp::at(path) != Some(stamp.clone()) {
                    return Err("Shortcut file changed during observation".into());
                }
                Registry::new(Some(&bytes))?;
                (Some(bytes), Some(stamp), m.mode() & 0o222 != 0)
            }
        };
        Ok(Self {
            path: path.into(),
            bytes,
            stamp,
            writable,
        })
    }
    pub fn bindings(&self) -> Result<Vec<Binding>> {
        Ok(Registry::new(self.bytes.as_deref())?.bindings())
    }
    pub fn prepare(&self, path: &str, text: Option<&str>, mode: u8) -> Result<Vec<u8>> {
        if !self.writable {
            return Err("Shortcut file is read-only".into());
        }
        let bindings = self.bindings()?;
        let selected = bindings
            .iter()
            .find(|b| b.path == path)
            .ok_or("Unsupported desktop shortcut identity")?;
        if !active(selected.scope, mode) {
            return Err("Shortcut section unavailable in the current icon mode".into());
        }
        let policy = AcceleratorPolicy::default();
        let key = match text {
            Some(text) => policy
                .parse(text)
                .map_err(|e| format!("Invalid shortcut: {e:?}"))?,
            None => {
                Registry::new(None)?
                    .bindings()
                    .into_iter()
                    .find(|b| b.path == path)
                    .ok_or("Shortcut default missing")?
                    .key
            }
        };
        if key.keyval != 0 {
            for b in &bindings {
                if b.path != path
                    && b.key == key
                    && b.action != selected.action
                    && overlap(b.scope, selected.scope)
                {
                    return Err(format!(
                        "Shortcut conflicts with {}. No binding was changed.",
                        b.path
                    )
                    .into());
                }
            }
        }
        let mut bytes = self.bytes.clone().unwrap_or_default();
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(
            format!(
                "(gtk_accel_path {} {})\n",
                serde_json::to_string(path)?,
                serde_json::to_string(&policy.name(key))?
            )
            .as_bytes(),
        );
        if bytes.len() > MAX_BYTES {
            return Err("Shortcut file capacity reached".into());
        }
        let before = Registry::new(self.bytes.as_deref())?.all_entries();
        let after = Registry::new(Some(&bytes))?.all_entries();
        for (other, key) in before {
            if other != path
                && after.iter().find(|(p, _)| p == &other).map(|(_, k)| *k) != Some(key)
            {
                return Err(format!(
                    "Shortcut conflicts with {other}; unrelated bindings were preserved"
                )
                .into());
            }
        }
        let observed = Registry::new(Some(&bytes))?
            .bindings()
            .into_iter()
            .find(|b| b.path == path)
            .ok_or("Shortcut publication identity missing")?;
        if observed.key != key {
            return Err("Shortcut scanner could not preserve requested identity".into());
        }
        Ok(bytes)
    }
    pub fn publish(&self, bytes: &[u8]) -> Result<Self> {
        if !self.writable || bytes.len() > MAX_BYTES {
            return Err("Shortcut file unavailable for publication".into());
        }
        Registry::new(Some(bytes))?;
        let parent = self
            .path
            .parent()
            .ok_or("Shortcut file parent unavailable")?;
        fs::create_dir_all(parent)?;
        let meta = fs::symlink_metadata(parent)?;
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || meta.uid() != uid()
            || meta.mode() & 0o222 == 0
        {
            return Err("Shortcut directory ownership/type/permissions unavailable".into());
        }
        let lock = parent.join(".accels.scm.hex-desktop-settings.lock");
        let lease = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock)?;
        struct Lease(PathBuf);
        impl Drop for Lease {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let _lease = Lease(lock);
        let _file = lease;
        let current = Self::load(&self.path)?;
        if current.bytes != self.bytes || current.stamp != self.stamp {
            return Err("Shortcut file changed on disk; reload before applying".into());
        }
        let temporary = parent.join(format!(
            ".hex-desktop-accels-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            let current = Self::load(&self.path)?;
            if current.bytes != self.bytes || current.stamp != self.stamp {
                return Err("Shortcut file changed before commit".into());
            }
            fs::rename(&temporary, &self.path)?;
            Ok(())
        })();
        let _ = fs::remove_file(&temporary);
        result?;
        let observed = Self::load(&self.path)?;
        if observed.bytes.as_deref() != Some(bytes) {
            return Err("Shortcut readback changed after commit; reload without retrying".into());
        }
        Ok(observed)
    }
}
pub fn key_text(key: AcceleratorKey) -> String {
    AcceleratorPolicy::default().name(key)
}

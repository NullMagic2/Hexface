//! A live lease protects the journal from a second session of the same user.
//! Both attributes are pinned to this boot and these specific sysfs objects.
use super::*;
use std::os::unix::fs::OpenOptionsExt;

pub(super) struct Journal {
    _lease: File,
    path: PathBuf,
    owned: bool,
    pub(super) changed: bool,
}
impl Journal {
    pub fn open() -> io::Result<Self> {
        let dir = PathBuf::from(
            std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| other("no runtime directory"))?,
        );
        let m = dir.symlink_metadata()?;
        unsafe extern "C" {
            fn geteuid() -> u32;
            fn flock(fd: i32, op: i32) -> i32;
        }
        if !dir.is_absolute()
            || !m.is_dir()
            || m.mode() & 0o077 != 0
            || m.uid() != unsafe { geteuid() }
        {
            return Err(other("unsafe runtime directory"));
        }
        let lease = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(0x20000)
            .open(dir.join("hexface-backlight.lock"))?;
        // LOCK_EX | LOCK_NB. Closing the file also releases the lease after a crash.
        if unsafe { flock(lease.as_raw_fd(), 6) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            _lease: lease,
            path: dir.join("hexface-backlight.restore"),
            owned: false,
            changed: false,
        })
    }
    fn identity(panel: &Panel, path: &Path) -> io::Result<String> {
        panel.current()?;
        let p = panel.dir.metadata()?;
        let s = path.metadata()?;
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        Ok(format!(
            "v1 {} {}:{}:{} {}:{} original=1 override=0 {:?}\n",
            boot.trim(),
            p.dev(),
            p.ino(),
            panel.max,
            s.dev(),
            s.ino(),
            panel.path.file_name()
        ))
    }
    fn save(&self, record: &str) -> io::Result<()> {
        let temp = self.path.with_extension("new");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(0x20000)
            .open(&temp)?;
        file.write_all(record.as_bytes())?;
        file.sync_all()?;
        fs::rename(temp, &self.path)?;
        File::open(self.path.parent().unwrap())?.sync_all()
    }
    pub fn update(&mut self, panel: &Panel, path: &Path, wanted: bool) -> io::Result<()> {
        let identity = Self::identity(panel, path)?;
        let current = switch(path).ok_or_else(|| other("invalid brightness switch"))?;
        if self.path.try_exists()? {
            let record = fs::read(&self.path)?;
            if record != identity.as_bytes()
                && record.starts_with(b"v1 ")
                && !record.ends_with(format!(" {:?}\n", panel.path.file_name()).as_bytes())
            {
                // A lower-priority backlight may be visible during hotplug.
                // Leave the record for its own device when it comes back.
                return Ok(());
            }
            if record != identity.as_bytes() || current {
                // Lost ownership or independent modification. Never overwrite it.
                self.changed = true;
            } else if self.owned && wanted {
                return Ok(());
            } else {
                write(path, 1)?;
                if switch(path) != Some(true) {
                    return Err(other("switch restoration unconfirmed"));
                }
            }
            fs::remove_file(&self.path)?;
            self.owned = false;
        } else if self.owned {
            self.owned = false;
            self.changed = true;
        }
        if !wanted {
            return Ok(());
        }
        if !self.changed && !self.owned && switch(path) == Some(true) {
            self.save(&identity)?;
            if Self::identity(panel, path)? != identity || switch(path) != Some(true) {
                fs::remove_file(&self.path)?;
                self.changed = true;
                return Ok(());
            }
            write(path, 0)?;
            if switch(path) != Some(false) {
                return Err(other("brightness override unconfirmed"));
            }
            self.owned = true;
        }
        Ok(())
    }
}

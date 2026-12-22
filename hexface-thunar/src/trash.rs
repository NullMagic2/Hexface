//! Freedesktop Trash on the selected filesystem. No permanent fallback.
use super::*;
use std::os::unix::ffi::OsStringExt;

#[derive(Clone, Debug)]
pub struct Bin {
    root: PathBuf,
    volume: Option<PathBuf>,
}
#[derive(Clone, Debug)]
pub struct Trashed {
    pub item: Target,
    pub original: PathBuf,
    pub deleted: String,
    info: Target,
}
fn uid() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}
fn private(dir: &Path, create: bool) -> io::Result<()> {
    if create {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            r => r?,
        }
    }
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != uid()? || m.mode() & 0o077 != 0 {
        return Err(error(format!(
            "Trash must be a private directory owned by you: {}",
            dir.display()
        )));
    }
    Ok(())
}
impl Bin {
    pub fn current(dir: &Path) -> io::Result<Self> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or_else(|| error("No home data folder"))?;
        Self::at(dir, &data)
    }
    pub fn at(dir: &Path, data: &Path) -> io::Result<Self> {
        if !data.is_absolute() {
            return Err(error("Invalid home data folder"));
        }
        let dir = dir.canonicalize()?;
        let dev = dir.metadata()?.dev();
        let mut existing = data;
        while !existing.try_exists()? {
            existing = parent(existing)?;
        }
        if existing.metadata()?.dev() == dev {
            return Ok(Self {
                root: data.join("Trash"),
                volume: None,
            });
        }
        let mut top = dir.as_path();
        while let Some(p) = top.parent() {
            if p.metadata()?.dev() != dev {
                break;
            }
            top = p;
        }
        let shared = top.join(".Trash");
        let id = uid()?;
        let root = if shared
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0)
        {
            shared.join(id.to_string())
        } else {
            top.join(format!(".Trash-{id}"))
        };
        Ok(Self {
            root,
            volume: Some(top.into()),
        })
    }
    pub fn path(&self) -> &Path {
        &self.root
    }
    fn validate(&self, create: bool) -> io::Result<()> {
        if let Some(volume) = &self.volume {
            let dir = parent(&self.root)?;
            if dir != volume {
                let m = dir.symlink_metadata()?;
                if !m.is_dir() || m.mode() & 0o1000 == 0 {
                    return Err(error("Unsafe shared Trash"));
                }
            }
        } else if create {
            fs::create_dir_all(parent(&self.root)?)?
        }
        private(&self.root, create)?;
        for d in ["info", "files"] {
            private(&self.root.join(d), create)?;
        }
        Ok(())
    }
    pub(super) fn put(&self, src: &Target) -> io::Result<PathBuf> {
        src.check()?;
        if src.path.starts_with(&self.root) || self.root.starts_with(&src.path) {
            return Err(error("Cannot trash the bin or its contents"));
        }
        self.validate(true)?;
        let base = self.root.canonicalize()?;
        if src.path.starts_with(&base)
            || base.starts_with(&src.path)
            || src.stamp.dev != base.metadata()?.dev()
        {
            return Err(error("No suitable Trash on this volume"));
        }
        let mut encoded = uri(&src.path)?
            .strip_prefix("file://")
            .ok_or_else(|| error("Invalid local path"))?
            .to_owned();
        if let Some(top) = &self.volume {
            let rel = src
                .path
                .strip_prefix(top)
                .map_err(|_| error("Wrong Trash volume"))?;
            encoded = uri(&Path::new("/").join(rel))?
                .trim_start_matches("file:///")
                .into();
        }
        // The Trash specification uses local wall time, without a UTC suffix.
        let now = std::process::Command::new("/usr/bin/date")
            .arg("+%Y-%m-%dT%H:%M:%S")
            .output()?;
        if !now.status.success() {
            return Err(error("Unable to determine deletion time"));
        }
        let date = String::from_utf8(now.stdout).map_err(|_| error("Invalid local time"))?;
        let name = src
            .path
            .file_name()
            .ok_or_else(|| error("Missing file name"))?;
        for i in 0..10000 {
            let mut leaf = OsString::from_vec(name.as_bytes()[..name.len().min(225)].to_vec());
            if i > 0 {
                leaf.push(format!(".{i}"));
            }
            let dst = base.join("files").join(&leaf);
            leaf.push(".trashinfo");
            let info = base.join("info").join(leaf);
            let mut file = match File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&info)
            {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                r => r?,
            };
            let result = (|| {
                writeln!(
                    file,
                    "[Trash Info]\nPath={encoded}\nDeletionDate={}",
                    date.trim()
                )?;
                file.sync_all()?;
                src.check()?;
                rename(&src.path, &dst, false)
            })();
            match result {
                Ok(()) => return Ok(dst),
                Err(e) => {
                    fs::remove_file(&info)?;
                    if e.kind() != io::ErrorKind::AlreadyExists {
                        return Err(e);
                    }
                }
            }
        }
        Err(error("Too many Trash name collisions"))
    }
    /// Moves an item of this bin back to where it was.
    pub(super) fn take(&self, item: &Target) -> io::Result<PathBuf> {
        item.check()?;
        let mut leaf = item
            .path
            .file_name()
            .ok_or_else(|| error("Missing Trash entry"))?
            .to_owned();
        leaf.push(".trashinfo");
        let row = self.read(self.root.join("info").join(leaf))?;
        rename(&item.path, &row.original, false)?;
        row.finish()?;
        Ok(row.original)
    }
    fn read(&self, info: PathBuf) -> io::Result<Trashed> {
        let name = info
            .file_stem()
            .ok_or_else(|| error("Missing Trash entry"))?;
        let item = Target::new(&child(&self.root.join("files"), name)?)?;
        let info = Target::new(&info)?;
        if !info.path.symlink_metadata()?.is_file() || info.stamp.size > 65536 {
            return Err(error("Invalid Trash metadata"));
        }
        let mut data = String::new();
        file(&info.path, &info.stamp)?
            .take(65537)
            .read_to_string(&mut data)?;
        let mut lines = data.lines();
        if lines.next() != Some("[Trash Info]") {
            return Err(error("Invalid Trash header"));
        }
        let mut path = None;
        let mut date = None;
        for l in lines {
            if let Some(p) = l.strip_prefix("Path=") {
                path = Some(p)
            }
            if let Some(d) = l.strip_prefix("DeletionDate=") {
                date = Some(d)
            }
        }
        let p = path
            .filter(|v| !v.is_empty())
            .ok_or_else(|| error("Missing original path"))?;
        if p.split('/')
            .any(|part| part.replace("%2e", ".").replace("%2E", ".") == "..")
        {
            return Err(error("Unsafe Trash path"));
        }
        let absolute = p.starts_with('/');
        if !absolute && self.volume.is_none() {
            return Err(error("Expected absolute original path"));
        }
        let decoded = local_path(
            Path::new("/"),
            format!("file:///{}", p.trim_start_matches('/')).as_ref(),
        )?;
        let original = if absolute {
            decoded
        } else {
            self.volume
                .as_ref()
                .unwrap()
                .join(decoded.strip_prefix("/").map_err(|_| error("Bad path"))?)
        };
        if original.file_name().is_none()
            || original
                .components()
                .any(|v| matches!(v, std::path::Component::ParentDir))
            || self
                .volume
                .as_ref()
                .is_some_and(|v| !original.starts_with(v))
            || original.starts_with(&self.root)
        {
            return Err(error("Unsafe Trash destination"));
        }
        Ok(Trashed {
            item,
            info,
            original,
            deleted: display(OsStr::new(
                date.ok_or_else(|| error("Missing deletion time"))?,
            )),
        })
    }
    pub fn list(&self, stop: &AtomicBool) -> io::Result<(Vec<Trashed>, Vec<String>)> {
        if !self.root.try_exists()? {
            return Ok(Default::default());
        }
        self.validate(false)?;
        let mut rows = vec![];
        let mut errors = vec![];
        for entry in fs::read_dir(self.root.join("info"))? {
            check_running(stop)?;
            let p = entry?.path();
            if p.extension() != Some(OsStr::new("trashinfo")) {
                continue;
            }
            match self.read(p.clone()) {
                Ok(t) => rows.push(t),
                Err(e) => errors.push(format!("{} — {e}", p.display())),
            }
        }
        rows.sort_by(|a, b| b.deleted.cmp(&a.deleted).then(a.original.cmp(&b.original)));
        Ok((rows, errors))
    }
}
impl Trashed {
    pub(super) fn check(&self) -> io::Result<()> {
        self.info.check()?;
        self.item.check()
    }
    pub(super) fn finish(&self) -> io::Result<()> {
        self.info.check()?;
        fs::remove_file(&self.info.path)
    }
}

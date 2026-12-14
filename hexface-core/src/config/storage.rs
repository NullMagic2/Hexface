//! Per-channel XDG storage. System files are read-only. The writable layer
//! never contains copies of values that were only present in system files.
use super::{
    Error, Identity, Key, Scope, Store, Value, persistence,
    store::{self, CHANNEL_BUDGET, MAX_CHANNELS, TOTAL_BUDGET},
    xml::{self, Entry, Layer},
};
use crate::xfconf::MAX_XFCONF_PROPERTIES;
use indexmap::IndexMap;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const STEM: &str = "xfce4/xfconf/xfce-perchannel-xml";

fn read_file(path: &Path) -> Result<Option<String>, Error> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::ReadFailure),
        Ok(m) => m,
    };
    if !meta.is_file() || meta.len() > xml::MAX_FILE as u64 {
        return Err(Error::ReadFailure);
    }
    let mut data = String::new();
    File::open(path)
        .and_then(|file| {
            file.take(xml::MAX_FILE as u64 + 1)
                .read_to_string(&mut data)
        })
        .map_err(|_| Error::ReadFailure)?;
    if data.len() > xml::MAX_FILE {
        return Err(Error::ReadFailure);
    }
    Ok(Some(data))
}

const WRITE_DELAY: Duration = Duration::from_secs(5);

enum Pending {
    Replace(String),
    Remove,
}
impl Pending {
    fn size(&self) -> usize {
        match self {
            Self::Replace(s) => s.len(),
            Self::Remove => 0,
        }
    }
}

struct Channel {
    pending: Option<Pending>,
    has_system_file: bool,
    system: Layer,
    user: Layer,
    original: Option<String>,
    file: PathBuf,
}

impl Channel {
    fn locked(&self, path: &str) -> bool {
        self.system.locked
            || self
                .system
                .properties
                .get(path)
                .is_some_and(|e| e.lock == Some(true))
    }

    fn get(&self, path: &str) -> Option<&Value> {
        if !self.locked(path) {
            if let Some(v) = self
                .user
                .properties
                .get(path)
                .and_then(|e| e.value.as_ref())
            {
                return Some(v);
            }
        }
        self.system.properties.get(path)?.value.as_ref()
    }

    fn merged<'a>(&'a self, user: &'a Layer) -> IndexMap<&'a str, &'a Value> {
        let mut values: IndexMap<_, _> = self
            .system
            .properties
            .iter()
            .filter_map(|(p, e)| Some((p.as_str(), e.value.as_ref()?)))
            .collect();
        for (path, entry) in &user.properties {
            if let Some(value) = &entry.value {
                if !self.locked(path) {
                    values.insert(path, value);
                }
            }
        }
        values
    }

    fn checked_cost(&self, user: &Layer) -> Result<usize, Error> {
        let entries = self.merged(user);
        if entries.len() > MAX_XFCONF_PROPERTIES
            || entries
                .iter()
                .map(|(p, v)| store::cost(p, v))
                .sum::<usize>()
                > CHANNEL_BUDGET
        {
            return Err(Error::ReadFailure);
        }
        Ok(self.system.cost()? + user.cost()?)
    }

    fn file_size(&self) -> usize {
        self.original.as_ref().map_or(0, String::len)
    }

    fn resident_bytes(&self) -> usize {
        self.file_size() + self.pending.as_ref().map_or(0, Pending::size)
    }

    fn unchanged(&self) -> io::Result<()> {
        match read_file(&self.file) {
            Ok(bytes) if bytes == self.original => Ok(()),
            _ => Err(io::Error::other(
                "channel changed externally or is unreadable",
            )),
        }
    }

    fn commit(&mut self) -> io::Result<()> {
        match &self.pending {
            None => return Ok(()),
            Some(Pending::Replace(bytes)) => {
                persistence::replace(&self.file, bytes, || self.unchanged())?;
            }
            Some(Pending::Remove) => {
                self.unchanged()?;
                if self.original.is_some() {
                    fs::remove_file(&self.file)?;
                }
            }
        }
        self.original = match self.pending.take() {
            Some(Pending::Replace(bytes)) => Some(bytes),
            _ => None,
        };
        Ok(())
    }

    fn contains(&self, base: Key<'_>) -> bool {
        base.path == "/"
            || self
                .system
                .properties
                .keys()
                .chain(self.user.properties.keys())
                .any(|p| base.includes(p))
    }
}

pub struct XmlStore {
    home: PathBuf,
    roots: Vec<PathBuf>,
    identity: Identity,
    cache: BTreeMap<String, Channel>,
    used: usize,
    deadline: Option<Instant>,
}

impl XmlStore {
    pub fn from_env() -> io::Result<Self> {
        let home = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".config"))
            })
            .ok_or_else(|| io::Error::other("no absolute configuration home"))?;
        let dirs = env::var_os("XDG_CONFIG_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into());
        let roots = env::split_paths(&dirs)
            .filter(|p| p.is_absolute())
            .collect();
        Self::open(home, roots, Identity::current()?)
    }

    pub fn open(home: PathBuf, roots: Vec<PathBuf>, identity: Identity) -> io::Result<Self> {
        if !home.is_absolute() || roots.iter().any(|p| !p.is_absolute()) {
            return Err(io::Error::other("configuration roots must be absolute"));
        }
        let home = home.join(STEM);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&home)?;
        let home = home.canonicalize()?;
        let mut system = Vec::new();
        for root in roots {
            let dir = root.join(STEM);
            let dir = match dir.canonicalize() {
                Ok(dir) => dir,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if dir != home && !system.contains(&dir) {
                system.push(dir);
            }
        }
        Ok(Self {
            home,
            roots: system,
            identity,
            cache: BTreeMap::new(),
            used: 0,
            deadline: None,
        })
    }

    /// Check a proposed profile without rewriting, resetting or caching channels.
    pub fn preflight(&self) -> io::Result<()> {
        let mut names = BTreeSet::new();
        for dir in std::iter::once(&self.home).chain(&self.roots) {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.extension().is_none_or(|s| s != "xml") {
                    continue;
                }
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or(io::ErrorKind::InvalidData)?;
                Key::new(name, "/", Scope::Tree)
                    .map_err(|_| io::Error::other(format!("invalid channel {}", path.display())))?;
                names.insert(name.to_owned());
                if names.len() > MAX_CHANNELS {
                    return Err(io::Error::other("too many profile channels"));
                }
            }
        }
        for name in names {
            self.load(&name)
                .and_then(|c| c.checked_cost(&c.user))
                .map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("cannot load {name}.xml: {e:?}"),
                    )
                })?;
        }
        Ok(())
    }

    fn load(&self, name: &str) -> Result<Channel, Error> {
        let filename = format!("{name}.xml");
        let mut system = Layer::default();
        let mut has_system_file = false;
        for root in self.roots.iter().rev() {
            if let Some(data) = read_file(&root.join(&filename))? {
                has_system_file = true;
                system.merge(xml::parse(&data, name, Some(&self.identity))?)?;
            }
        }
        let file = self.home.join(filename);
        let original = if system.locked {
            None
        } else {
            read_file(&file)?
        };
        let user = match &original {
            Some(data) => xml::parse(data, name, None)?,
            None => Layer::default(),
        };
        Ok(Channel {
            has_system_file,
            pending: None,
            system,
            user,
            original,
            file,
        })
    }

    fn reserve(&mut self, name: &str, additional: usize) -> Result<(), Error> {
        let inserting = !self.cache.contains_key(name);
        if (inserting && self.cache.len() >= MAX_CHANNELS) || self.used + additional > TOTAL_BUDGET
        {
            // A failed or deferred save must never be lost to eviction.
            self.cache
                .retain(|key, c| key == name || c.pending.is_some());
            self.used = 0;
            for c in self.cache.values() {
                self.used += c.checked_cost(&c.user)? + c.resident_bytes();
            }
        }
        if (inserting && self.cache.len() >= MAX_CHANNELS) || self.used + additional > TOTAL_BUDGET
        {
            return Err(Error::WriteFailure);
        }
        Ok(())
    }

    fn channel(&mut self, name: &str) -> Result<&Channel, Error> {
        if !self.cache.contains_key(name) {
            let channel = self.load(name)?;
            let size = channel.checked_cost(&channel.user)? + channel.resident_bytes();
            self.reserve(name, size)?;
            self.used += size;
            self.cache.insert(name.into(), channel);
        }
        self.cache.get(name).ok_or(Error::ReadFailure)
    }

    fn update(&mut self, name: &str, user: Layer, remove: bool) -> Result<(), Error> {
        let channel = self.cache.get(name).ok_or(Error::InternalError)?;
        let old = channel.user.cost()? + channel.pending.as_ref().map_or(0, Pending::size);
        channel
            .checked_cost(&user)
            .map_err(|_| Error::WriteFailure)?;
        if channel.pending.is_none() {
            channel.unchanged().map_err(|_| Error::WriteFailure)?;
        }
        // Validate a round-trippable snapshot before acknowledging the edit.
        // Only the latest snapshot reaches disk, even during a burst of writes.
        let pending = if remove && user.properties.is_empty() {
            Pending::Remove
        } else {
            let data = xml::encode(name, &user)?;
            xml::parse(&data, name, None).map_err(|_| Error::WriteFailure)?;
            Pending::Replace(data)
        };
        let new = user.cost()? + pending.size();
        self.reserve(name, new.saturating_sub(old))?;
        let channel = self.cache.get_mut(name).ok_or(Error::InternalError)?;
        channel.user = user;
        channel.pending = Some(pending);
        self.used = self.used - old + new;
        self.deadline
            .get_or_insert_with(|| Instant::now() + WRITE_DELAY);
        Ok(())
    }
}

impl Store for XmlStore {
    fn next_save(&self) -> Option<Instant> {
        self.deadline
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut failures = Vec::new();
        for (name, channel) in &mut self.cache {
            if channel.pending.is_none() {
                continue;
            }
            let old = channel.resident_bytes();
            match channel.commit() {
                Ok(()) => self.used = self.used - old + channel.resident_bytes(),
                Err(e) => failures.push(format!("{name}: {e}")),
            }
        }
        self.deadline = (!failures.is_empty()).then(|| Instant::now() + WRITE_DELAY);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(failures.join(", ")))
        }
    }

    fn channels(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for (name, c) in &self.cache {
            if c.has_system_file || !c.user.properties.is_empty() {
                names.insert(name.clone());
            }
        }
        for dir in std::iter::once(&self.home).chain(&self.roots) {
            let Ok(files) = fs::read_dir(dir) else {
                continue;
            };
            for file in files.flatten() {
                if names.len() >= MAX_CHANNELS {
                    break;
                }
                let path = file.path();
                if path.extension().is_none_or(|s| s != "xml") || !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if dir == &self.home
                    && self
                        .cache
                        .get(name)
                        .is_some_and(|c| matches!(c.pending, Some(Pending::Remove)))
                {
                    continue;
                }
                if Key::new(name, "/", Scope::Tree).is_ok() {
                    names.insert(name.to_owned());
                }
            }
        }
        names.into_iter().collect()
    }

    fn get(&mut self, key: Key<'_>) -> Result<Option<&Value>, Error> {
        Ok(self.channel(key.channel)?.get(key.path))
    }

    fn tree(&mut self, key: Key<'_>) -> Result<Vec<(&str, &Value)>, Error> {
        let channel = self.channel(key.channel)?;
        let entries: Vec<_> = channel
            .merged(&channel.user)
            .into_iter()
            .filter(|(p, _)| key.includes(p))
            .collect();
        if entries.is_empty() && !channel.contains(key) {
            return Err(Error::PropertyNotFound);
        }
        Ok(entries)
    }

    fn locked(&mut self, key: Key<'_>) -> Result<bool, Error> {
        Ok(self.channel(key.channel)?.locked(key.path))
    }

    fn set(&mut self, key: Key<'_>, value: Value) -> Result<bool, Error> {
        if key.path == "/" {
            return Err(Error::InvalidProperty);
        }
        let channel = self.channel(key.channel)?;
        if channel.locked(key.path) {
            return Err(Error::PermissionDenied);
        }
        if channel.get(key.path) == Some(&value) {
            return Ok(false);
        }
        let mut user = channel.user.clone();
        user.properties.insert(key.path.into(), Entry::new(value));
        self.update(key.channel, user, false)?;
        Ok(true)
    }

    fn reset(&mut self, key: Key<'_>, recursive: bool) -> Result<Vec<String>, Error> {
        if key.path == "/" && !recursive {
            return Err(Error::InvalidProperty);
        }
        let channel = self.channel(key.channel)?;
        if channel.locked(key.path) {
            return Err(Error::PermissionDenied);
        }
        let mut user = channel.user.clone();
        let mut affected = Vec::new();
        let mut ancestors = BTreeSet::new();
        user.properties.retain(|path, entry| {
            if (key.path == path || (recursive && key.includes(path))) && !channel.locked(path) {
                if entry.value.is_some() {
                    affected.push(path.clone());
                }
                for (i, _) in path.match_indices('/').skip(1) {
                    ancestors.insert(path[..i].to_owned());
                }
                return false;
            }
            true
        });
        let root = key.path == "/";
        let changed = user.properties.len() != channel.user.properties.len();
        if !recursive && affected.is_empty() {
            return Err(Error::PropertyNotFound);
        }
        if !changed && !(root && user.properties.is_empty() && channel.original.is_some()) {
            if recursive && channel.contains(key) {
                return Ok(Vec::new());
            }
            return Err(Error::PropertyNotFound);
        }
        // Only prune empty ancestors of removed nodes. Unrelated empty branches
        // and parents with their own value or surviving children remain intact.
        // Mark parents with at least one surviving value or unrelated branch.
        for (path, e) in &user.properties {
            if e.value.is_some() || !ancestors.contains(path) || channel.locked(path) {
                for (i, _) in path.match_indices('/').skip(1) {
                    ancestors.remove(&path[..i]);
                }
            }
        }
        for path in ancestors {
            if !channel.locked(&path)
                && user
                    .properties
                    .get(&path)
                    .is_some_and(|e| e.value.is_none())
            {
                user.properties.shift_remove(&path);
            }
        }
        self.update(key.channel, user, root)?;
        Ok(affected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xfconf::XfconfValue as X;

    #[test]
    fn coalesced_saves_survive_eviction_and_retry() -> io::Result<()> {
        let root = env::temp_dir().join(format!("hexface-save-{}", std::process::id()));
        fs::create_dir(&root)?;
        let mut db = XmlStore::open(root.clone(), vec![], Identity::new("user", &[]))?;
        let path = db.home.join("settings.xml");
        let key = Key::new("settings", "/size", Scope::Property).unwrap();
        let value = |n| Value::new(X::I32(n)).unwrap();
        let start = Instant::now();
        db.set(key, value(1)).unwrap();
        let deadline = db.next_save().unwrap();
        assert!(deadline >= start + Duration::from_secs(5));
        assert!(deadline <= Instant::now() + Duration::from_secs(5));
        db.set(key, value(2)).unwrap();
        assert_eq!(db.next_save(), Some(deadline));
        assert!(!path.exists());
        db.flush()?;
        let old = fs::read(&path)?;
        db.set(key, value(3)).unwrap();
        let moved = root.join("unavailable");
        fs::rename(&db.home, &moved)?;
        assert!(db.flush().is_err());
        assert!(db.next_save().is_some());
        assert_eq!(fs::read(moved.join("settings.xml"))?, old);
        fs::rename(moved, &db.home)?;
        for i in 0..=MAX_CHANNELS {
            let name = format!("probe-{i}");
            let k = Key::new(&name, "/size", Scope::Property).unwrap();
            assert!(db.get(k).unwrap().is_none());
        }
        assert_eq!(db.get(key).unwrap(), Some(&value(3)));
        db.flush()?;
        assert_eq!(db.next_save(), None);
        assert_ne!(fs::read(path)?, old);
        fs::remove_dir_all(root)
    }
}

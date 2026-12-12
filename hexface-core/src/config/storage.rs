//! Per-channel XDG storage. System files are read-only. The writable layer
//! never contains copies of values that were only present in system files.
use super::{
    Error, Identity, Key, Scope, Store, Value,
    store::{self, CHANNEL_BUDGET, MAX_CHANNELS, TOTAL_BUDGET},
    xml::{self, Entry, Layer},
};
use hextk::xfconf::MAX_XFCONF_PROPERTIES;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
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

struct Channel {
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

    fn merged<'a>(&'a self, user: &'a Layer) -> BTreeMap<&'a str, &'a Value> {
        let mut values: BTreeMap<_, _> = self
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

    fn commit(&mut self, name: &str, user: Layer) -> Result<(), Error> {
        use Error::WriteFailure as Failed;
        let bytes = xml::encode(name, &user)?;
        // Reject any representation we could not subsequently load.
        xml::parse(&bytes, name, None).map_err(|_| Failed)?;
        if read_file(&self.file)? != self.original {
            return Err(Failed);
        }
        let tmp = self
            .file
            .with_extension(format!("xml.{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|_| Failed)?;
        let result = file
            .write_all(bytes.as_bytes())
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&tmp, &self.file));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(Failed);
        }
        self.original = Some(bytes);
        self.user = user;
        Ok(())
    }
}

pub struct XmlStore {
    home: PathBuf,
    roots: Vec<PathBuf>,
    identity: Identity,
    cache: BTreeMap<String, Channel>,
    used: usize,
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
        })
    }

    fn load(&self, name: &str) -> Result<Channel, Error> {
        let filename = format!("{name}.xml");
        let mut system = Layer::default();
        for root in self.roots.iter().rev() {
            if let Some(data) = read_file(&root.join(&filename))? {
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
            system,
            user,
            original,
            file,
        })
    }

    fn channel(&mut self, name: &str) -> Result<&Channel, Error> {
        if !self.cache.contains_key(name) {
            let channel = self.load(name)?;
            let size = channel.checked_cost(&channel.user)? + channel.file_size();
            // Writes are synchronous, so evicting clean channels cannot lose work.
            if self.cache.len() >= MAX_CHANNELS || self.used + size > TOTAL_BUDGET {
                self.cache.clear();
                self.used = 0;
            }
            self.used += size;
            self.cache.insert(name.into(), channel);
        }
        self.cache.get(name).ok_or(Error::ReadFailure)
    }

    fn update(&mut self, name: &str, user: Layer) -> Result<(), Error> {
        let channel = self.cache.get_mut(name).ok_or(Error::InternalError)?;
        let old = channel.user.cost()? + channel.file_size();
        channel
            .checked_cost(&user)
            .map_err(|_| Error::WriteFailure)?;
        let new = user.cost()?;
        channel.commit(name, user)?;
        self.used = self.used - old + new + channel.file_size();
        // Several already-cached channels can grow without another cache miss.
        if self.used > TOTAL_BUDGET {
            self.cache.clear();
            self.used = 0;
        }
        Ok(())
    }
}

impl Store for XmlStore {
    fn channels(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for dir in std::iter::once(&self.home).chain(&self.roots) {
            let Ok(files) = fs::read_dir(dir) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_some_and(|s| s == "xml") && path.is_file() {
                    if let Some(name) = path.file_stem().and_then(|v| v.to_str()) {
                        if Key::new(name, "/", Scope::Tree).is_ok() {
                            names.insert(name.into());
                        }
                    }
                }
                if names.len() >= MAX_CHANNELS {
                    break;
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
        if entries.is_empty() && key.path != "/" {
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
        self.update(key.channel, user)?;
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
        let mut removed = Vec::new();
        user.properties.retain(|path, e| {
            if (key.path == path || (recursive && key.includes(path))) && !channel.locked(path) {
                if e.value.is_some() {
                    removed.push(path.clone());
                }
                false
            } else {
                true
            }
        });
        if removed.is_empty() {
            return Err(Error::PropertyNotFound);
        }
        self.update(key.channel, user)?;
        Ok(removed)
    }
}

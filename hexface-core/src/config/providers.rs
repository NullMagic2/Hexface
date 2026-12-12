//! Ordered providers. Only the primary receives new values. Every provider
//! participates in policy checks, including when its value is shadowed.
use super::{
    Error, Key, MemoryStore, Scope, Store, Value, XmlStore,
    store::{CHANNEL_BUDGET, MAX_CHANNELS, cost},
};
use hextk::xfconf::MAX_XFCONF_PROPERTIES;
use std::{collections::BTreeSet, io, time::Instant};

pub struct Providers(Vec<Box<dyn Store>>);

impl Providers {
    pub fn new(first: Box<dyn Store>, others: Vec<Box<dyn Store>>) -> Self {
        let mut all = vec![first];
        all.extend(others);
        Self(all)
    }

    pub fn from_args(args: &[String]) -> Result<Self, Box<dyn std::error::Error>> {
        const XML: &str = "xfce-perchannel-xml";
        if args == ["--memory"] {
            return Ok(Self::new(Box::<MemoryStore>::default(), Vec::new()));
        }
        let mut ids = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let id = match arg.as_str() {
                "--memory" => return Err("--memory cannot be combined with other backends".into()),
                "-b" | "--backends" => args.next().ok_or("missing backend ID")?.as_str(),
                _ => arg
                    .strip_prefix("--backends=")
                    .ok_or("unknown option (see --help)")?,
            };
            if !matches!(id, XML | "memory") {
                return Err(format!("unknown backend {id}").into());
            }
            if ids.contains(&id) {
                return Err(format!("duplicate backend {id}").into());
            }
            ids.push(id);
        }
        if ids.is_empty() {
            ids.push(XML);
        }
        let mut stores: Vec<Box<dyn Store>> = Vec::new();
        for id in ids {
            if id == XML {
                stores.push(Box::new(XmlStore::from_env()?));
            } else {
                stores.push(Box::<MemoryStore>::default());
            }
        }
        Ok(Self(stores))
    }
}

impl Store for Providers {
    fn next_save(&self) -> Option<Instant> {
        self.0.iter().filter_map(|store| store.next_save()).min()
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut failed = Vec::new();
        for store in &mut self.0 {
            if let Err(e) = store.flush() {
                failed.push(e.to_string());
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(failed.join(", ")))
        }
    }

    fn channels(&self) -> Vec<String> {
        self.0
            .iter()
            .flat_map(|s| s.channels())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .take(MAX_CHANNELS)
            .collect()
    }
    fn get(&mut self, key: Key<'_>) -> Result<Option<&Value>, Error> {
        for store in &mut self.0 {
            if let Some(v) = store.get(key)? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }
    fn tree(&mut self, key: Key<'_>) -> Result<Vec<(&str, &Value)>, Error> {
        let mut found = false;
        let mut merged = indexmap::IndexMap::new();
        let mut size = 0;
        for store in &mut self.0 {
            match store.tree(key) {
                Ok(entries) => {
                    found = true;
                    for (p, v) in entries {
                        if let indexmap::map::Entry::Vacant(e) = merged.entry(p) {
                            size += cost(p, v);
                            e.insert(v);
                            if size > CHANNEL_BUDGET || merged.len() > MAX_XFCONF_PROPERTIES {
                                return Err(Error::ReadFailure);
                            }
                        }
                    }
                }
                Err(Error::PropertyNotFound) => {}
                Err(e) => return Err(e),
            }
        }
        if !found && key.path != "/" {
            return Err(Error::PropertyNotFound);
        }
        Ok(merged.into_iter().collect())
    }
    fn locked(&mut self, key: Key<'_>) -> Result<bool, Error> {
        for store in &mut self.0 {
            if store.locked(key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn set(&mut self, key: Key<'_>, value: Value) -> Result<bool, Error> {
        if self.locked(key)? {
            return Err(Error::PermissionDenied);
        }
        if self.get(key)? == Some(&value) {
            return Ok(false);
        }
        self.0[0].set(key, value)
    }
    fn reset(&mut self, key: Key<'_>, recursive: bool) -> Result<Vec<String>, Error> {
        if self.locked(key)? {
            return Err(Error::PermissionDenied);
        }
        if self.0.len() == 1 {
            return self.0[0].reset(key, recursive);
        }
        let mut paths = BTreeSet::new();
        let mut found = false;
        // Preflight the entire branch before touching any provider. When one
        // protects a descendant, reset only the writable leaves in every store.
        let mut targets = Vec::new();
        let mut protected = false;
        if recursive {
            let all: Vec<_> = self
                .tree(key)?
                .into_iter()
                .map(|(p, _)| p.to_owned())
                .collect();
            for path in all {
                if self.locked(Key::new(key.channel, &path, Scope::Property)?)? {
                    protected = true;
                } else {
                    targets.push(path);
                }
            }
        }
        if !protected {
            targets = vec![key.path.to_owned()];
        }
        for path in targets {
            let target = Key::new(
                key.channel,
                &path,
                if recursive {
                    Scope::RecursiveReset
                } else {
                    Scope::Property
                },
            )?;
            for store in &mut self.0 {
                match store.reset(target, recursive && !protected) {
                    Ok(changed) => {
                        found = true;
                        paths.extend(changed);
                    }
                    Err(Error::PropertyNotFound) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if !found && !protected {
            return Err(Error::PropertyNotFound);
        }
        Ok(paths.into_iter().collect())
    }
}

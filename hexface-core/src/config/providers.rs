//! Ordered providers. Only the primary receives new values. Every provider
//! participates in policy checks, including when its value is shadowed.
use super::{
    Error, Key, MemoryStore, Scope, Store, Value, XmlStore,
    store::{CHANNEL_BUDGET, MAX_CHANNELS, cost},
};
use hextk::xfconf::MAX_XFCONF_PROPERTIES;
use std::collections::{BTreeMap, BTreeSet};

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
        let mut merged = BTreeMap::new();
        let mut size = 0;
        for store in &mut self.0 {
            match store.tree(key) {
                Ok(entries) => {
                    for (p, v) in entries {
                        if let std::collections::btree_map::Entry::Vacant(e) = merged.entry(p) {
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
        if merged.is_empty() && key.path != "/" {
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
        self.0[0].set(key, value)
    }
    fn reset(&mut self, key: Key<'_>, recursive: bool) -> Result<Vec<String>, Error> {
        if self.locked(key)? {
            return Err(Error::PermissionDenied);
        }
        if recursive && self.0.len() > 1 {
            // A lower provider can protect a key present only in an earlier store.
            let paths: Vec<_> = self
                .tree(key)?
                .into_iter()
                .map(|(p, _)| p.to_owned())
                .collect();
            for path in paths {
                if self.locked(Key::new(key.channel, &path, Scope::Property)?)? {
                    return Err(Error::PermissionDenied);
                }
            }
        }
        let mut paths = BTreeSet::new();
        for store in &mut self.0 {
            match store.reset(key, recursive) {
                Ok(changed) => paths.extend(changed),
                Err(Error::PropertyNotFound) => {}
                Err(e) => return Err(e),
            }
        }
        if paths.is_empty() {
            return Err(Error::PropertyNotFound);
        }
        Ok(paths.into_iter().collect())
    }
}

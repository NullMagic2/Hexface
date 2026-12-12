//! Configuration storage and the Xfconf session service.
mod live;
pub use live::{Binding, Channel, EditResult, Subscription};
mod client;
pub mod gsettings;
pub mod query;
mod typed;
mod wire;
pub use client::XfconfChannel;
pub use hextk::xfconf::{
    MAX_XFCONF_PROPERTIES, MAX_XFCONF_VALUE_BYTES, MAX_XFCONF_VALUE_NODES, XFCONF_PATH,
    XFCONF_SERVICE, XfconfChange, XfconfError, XfconfResolvedValue, XfconfValue,
};
pub use typed::{FieldType, Layout, Layouts, Record, Setting};
pub(crate) mod persistence;
mod policy;
mod providers;
mod reader;
mod service;
mod storage;
mod store;
mod xml;

pub use policy::Identity;
pub use providers::Providers;
pub use storage::XmlStore;

pub use service::{serve, serve_until};
pub use store::{MemoryStore, Store};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidChannel,
    InvalidProperty,
    InvalidValue,
    PropertyNotFound,
    WriteFailure,
    ReadFailure,
    PermissionDenied,
    InternalError,
}

#[derive(Clone, Copy)]
pub enum Scope {
    Property,
    Tree,
    RecursiveReset,
}

#[derive(Clone, Copy)]
pub struct Key<'a> {
    channel: &'a str,
    path: &'a str,
}

impl<'a> Key<'a> {
    pub fn new(channel: &'a str, path: &'a str, scope: Scope) -> Result<Self, Error> {
        fn allowed(c: u8) -> bool {
            c.is_ascii_alphanumeric() || b"_-{}|,[].:".contains(&c)
        }
        if channel.is_empty() || channel.len() > 255 || !channel.bytes().all(allowed) {
            return Err(Error::InvalidChannel);
        }
        let root = match scope {
            Scope::Tree => path.is_empty() || path == "/",
            Scope::RecursiveReset => path == "/",
            Scope::Property => false,
        };
        if root {
            return Ok(Self { channel, path: "/" });
        }
        if path.len() > 1024
            || !path.starts_with('/')
            || path.ends_with('/')
            || path.contains("//")
            || !path.bytes().all(|c| allowed(c) || b"/<>".contains(&c))
        {
            return Err(Error::InvalidProperty);
        }
        Ok(Self { channel, path })
    }

    pub fn channel(self) -> &'a str {
        self.channel
    }
    pub fn path(self) -> &'a str {
        self.path
    }

    pub fn includes(self, other: &str) -> bool {
        self.path == "/"
            || self.path == other
            || other
                .strip_prefix(self.path)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }
}

/// Keep the distinct Xfconf string-vector representation alongside HexTk's typed values.
#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    inner: XfconfValue,
    string_vector: bool,
}

impl Value {
    pub fn new(inner: XfconfValue) -> Result<Self, Error> {
        inner.validate().map_err(|_| Error::InvalidValue)?;
        // Xfconf supports only basic elements in a heterogeneous array.
        if let XfconfValue::Array(items) = &inner {
            if items.iter().any(|v| matches!(v, XfconfValue::Array(_))) {
                return Err(Error::InvalidValue);
            }
        }
        Ok(Self {
            inner,
            string_vector: false,
        })
    }

    pub fn strings(strings: Vec<String>) -> Result<Self, Error> {
        let mut value = Self::new(XfconfValue::Array(
            strings.into_iter().map(XfconfValue::String).collect(),
        ))?;
        value.string_vector = true;
        Ok(value)
    }

    pub fn inner(&self) -> &XfconfValue {
        &self.inner
    }
    pub fn is_string_vector(&self) -> bool {
        self.string_vector
    }

    // Conservative bound including variant tags, lengths and alignment.
    fn cost(&self) -> usize {
        fn size(v: &XfconfValue) -> usize {
            32 + match v {
                XfconfValue::String(s) => s.len(),
                XfconfValue::Array(values) => values.iter().map(size).sum(),
                _ => 0,
            }
        }
        size(&self.inner)
    }
}

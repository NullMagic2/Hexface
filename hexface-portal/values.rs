//! Module: hexface.portal.values
//! Purpose: Translate portal requests and results between D-Bus values and plain types.
//! Created: 2026-12-22
//! Architecture: Pure functions without a bus or display. Unknown options are ignored, as the
//! portal protocol requires, and values of the wrong type count as absent.
use hex_toolkit::desktop_bus::BusValue as V;

/// The code that tells an application how its request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Success = 0,
    Cancelled = 1,
    Failed = 2,
}

/// Our name inside restore tokens. Tokens of other desktops are not ours to read.
const RESTORE_VENDOR: &str = "hexface";
const RESTORE_VERSION: u32 = 1;
/// The portal's number for a whole monitor as a source.
pub const MONITOR: u32 = 1;

/// The value of one entry of an options dictionary.
pub fn option<'a>(options: &'a V, name: &str) -> Option<&'a V> {
    let V::Array { values, .. } = options else {
        return None;
    };
    values.iter().find_map(|entry| match entry {
        V::DictEntry(key, value) => match (&**key, &**value) {
            (V::String(key), V::Variant(value)) if key == name => Some(&**value),
            _ => None,
        },
        _ => None,
    })
}

pub fn flag(options: &V, name: &str) -> bool {
    matches!(option(options, name), Some(V::Bool(true)))
}

pub fn number(options: &V, name: &str) -> Option<u32> {
    match option(options, name) {
        Some(V::U32(value)) => Some(*value),
        _ => None,
    }
}

pub fn dictionary(entries: Vec<(&str, V)>) -> V {
    V::Array {
        element_signature: "{sv}".into(),
        values: entries
            .into_iter()
            .map(|(name, value)| {
                V::DictEntry(
                    Box::new(V::String(name.into())),
                    Box::new(V::Variant(Box::new(value))),
                )
            })
            .collect(),
    }
}

pub fn answer(response: Response, results: Vec<(&str, V)>) -> Vec<V> {
    vec![V::U32(response as u32), dictionary(results)]
}

/// The token an application can hand back to share the same monitors again.
pub fn restore_token(outputs: &[String]) -> V {
    V::Struct(vec![
        V::String(RESTORE_VENDOR.into()),
        V::U32(RESTORE_VERSION),
        V::Variant(Box::new(V::Array {
            element_signature: "s".into(),
            values: outputs.iter().cloned().map(V::String).collect(),
        })),
    ])
}

/// The monitors named by a token of ours, or none for any other token.
pub fn restored(options: &V) -> Vec<String> {
    let Some(V::Struct(token)) = option(options, "restore_data") else {
        return Vec::new();
    };
    let [
        V::String(vendor),
        V::U32(RESTORE_VERSION),
        V::Variant(names),
    ] = token.as_slice()
    else {
        return Vec::new();
    };
    match &**names {
        V::Array { values, .. } if vendor == RESTORE_VENDOR => values
            .iter()
            .filter_map(|name| match name {
                V::String(name) => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// One shared monitor as the portal describes it: its node, place and size on the desktop.
pub struct Shared {
    pub node: u32,
    pub name: String,
    pub position: [i32; 2],
    pub size: [i32; 2],
}

pub fn streams(shared: &[Shared]) -> V {
    let pair = |[a, b]: [i32; 2]| V::Struct(vec![V::I32(a), V::I32(b)]);
    V::Array {
        element_signature: "(ua{sv})".into(),
        values: shared
            .iter()
            .map(|stream| {
                V::Struct(vec![
                    V::U32(stream.node),
                    dictionary(vec![
                        ("id", V::String(stream.name.clone())),
                        ("position", pair(stream.position)),
                        ("size", pair(stream.size)),
                        ("source_type", V::U32(MONITOR)),
                    ]),
                ])
            })
            .collect(),
    }
}

/// A file address with every byte escaped that has a meaning in one.
pub fn file_uri(path: &std::path::Path) -> String {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(byte) {
            uri.push(char::from(*byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

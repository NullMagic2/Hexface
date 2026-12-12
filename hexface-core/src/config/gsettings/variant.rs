//! Keep GLib's GVariant text grammar at the compatibility boundary. No
//! GObject, schema or GVariant pointer escapes this module.
use super::super::{
    MAX_XFCONF_VALUE_BYTES, MAX_XFCONF_VALUE_NODES, Value, XfconfError as Error, XfconfValue as X,
    xml,
};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{self, NonNull},
};
type VariantPtr = *mut c_void;
#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_variant_type_string_is_valid(s: *const c_char) -> c_int;
    fn g_variant_type_is_definite(t: *const c_char) -> c_int;
    fn g_variant_parse(
        t: *const c_char,
        text: *const c_char,
        limit: *const c_char,
        end: *mut *const c_char,
        error: *mut *mut c_void,
    ) -> VariantPtr;
    fn g_variant_unref(v: VariantPtr);
    fn g_variant_get_type_string(v: VariantPtr) -> *const c_char;
    fn g_variant_print(v: VariantPtr, annotate: c_int) -> *mut c_char;
    fn g_variant_get_string(v: VariantPtr, size: *mut usize) -> *const c_char;
    fn g_variant_n_children(v: VariantPtr) -> usize;
    fn g_variant_get_child_value(v: VariantPtr, index: usize) -> VariantPtr;
    fn g_variant_get_variant(v: VariantPtr) -> VariantPtr;
    fn g_free(p: *mut c_void);
}
struct Variant(NonNull<c_void>);
impl Drop for Variant {
    fn drop(&mut self) {
        // SAFETY: each instance owns exactly one non-floating reference.
        unsafe { g_variant_unref(self.0.as_ptr()) }
    }
}
impl Variant {
    fn parse(signature: &str, text: &str) -> Option<Self> {
        if signature.len() > 255 || text.len() > MAX_XFCONF_VALUE_BYTES * 8 {
            return None;
        }
        let t = CString::new(signature).ok()?;
        let text = CString::new(text).ok()?;
        // SAFETY: both strings are terminated. A validated type string has
        // the GLib GVariantType representation. Null end requires full input.
        unsafe {
            if g_variant_type_string_is_valid(t.as_ptr()) == 0
                || g_variant_type_is_definite(t.as_ptr()) == 0
            {
                return None;
            }
            NonNull::new(g_variant_parse(
                t.as_ptr(),
                text.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            ))
            .map(Self)
        }
    }
    fn signature(&self) -> &str {
        // SAFETY: the type string borrows this live, immutable variant.
        unsafe { CStr::from_ptr(g_variant_get_type_string(self.0.as_ptr())) }
            .to_str()
            .unwrap_or("")
    }
    fn text(&self) -> String {
        // SAFETY: GLib returns an allocated UTF-8 string. Copy before freeing.
        unsafe {
            let s = g_variant_print(self.0.as_ptr(), 0);
            let text = CStr::from_ptr(s).to_string_lossy().into_owned();
            g_free(s.cast());
            text
        }
    }
    fn basic(&self) -> Option<X> {
        let kind = match self.signature() {
            "s" => {
                // SAFETY: checked string type, copied before dropping self.
                let text = unsafe {
                    CStr::from_ptr(g_variant_get_string(self.0.as_ptr(), ptr::null_mut()))
                };
                return Some(X::String(text.to_str().ok()?.into()));
            }
            "b" => "bool",
            "y" => "uchar",
            "i" | "n" => "int",
            "q" | "u" => "uint",
            "x" => "int64",
            "t" => "uint64",
            "d" => "double",
            _ => return None,
        };
        xml::scalar(kind, &self.text(), &mut xml::Entry::default(), 0).ok()
    }
    fn items(&self) -> Option<Vec<X>> {
        if !matches!(self.signature(), "av" | "as") {
            return None;
        }
        // SAFETY: only arrays reach this point. Each index is in range and
        // both child functions return owned references. Only unbox type v.
        unsafe {
            let n = g_variant_n_children(self.0.as_ptr());
            if n >= MAX_XFCONF_VALUE_NODES {
                return None;
            }
            (0..n)
                .map(|i| {
                    let child = Self(NonNull::new(g_variant_get_child_value(self.0.as_ptr(), i))?);
                    if child.signature() == "v" {
                        Self(NonNull::new(g_variant_get_variant(child.0.as_ptr()))?).basic()
                    } else {
                        child.basic()
                    }
                })
                .collect()
        }
    }
}

pub(super) fn encode(signature: &str, text: &str) -> Result<Value, Error> {
    let invalid = Error::Invalid("GSettings variant");
    let v =
        Variant::parse(signature, text).ok_or(Error::Invalid("GSettings signature or value"))?;
    let value = match signature {
        "as" => Value::strings(
            v.items()
                .ok_or(Error::Invalid("string vector"))?
                .into_iter()
                .map(|x| match x {
                    X::String(s) => Ok(s),
                    _ => Err(Error::Invalid("string vector item")),
                })
                .collect::<Result<_, _>>()?,
        ),
        "av" => Value::new(X::Array(v.items().ok_or(Error::Invalid("variant array"))?)),
        _ => Value::new(v.basic().unwrap_or_else(|| X::String(v.text()))),
    };
    value.map_err(|_| invalid)
}

fn literal(x: &X) -> (&'static str, String) {
    match x {
        X::Byte(n) => ("y", n.to_string()),
        X::Bool(n) => ("b", n.to_string()),
        X::I16(n) => ("n", n.to_string()),
        X::U16(n) => ("q", n.to_string()),
        X::I32(n) => ("i", n.to_string()),
        X::U32(n) => ("u", n.to_string()),
        X::I64(n) => ("x", n.to_string()),
        X::U64(n) => ("t", n.to_string()),
        X::Double(n) => ("d", format!("{n:?}")),
        X::String(s) => (
            "s",
            format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        ),
        X::Array(items) => (
            "av",
            format!(
                "[{}]",
                items
                    .iter()
                    .map(|v| {
                        let (kind, text) = literal(v);
                        format!("<@{kind} {text}>")
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
    }
}

/// A type mismatch or malformed serialized value leaves the schema default
/// in control. Do not reinterpret arbitrary numbers as a different type.
pub(super) fn decode(expected: &str, value: &Value) -> Option<String> {
    let x = value.inner();
    let text = match x {
        X::String(s) if expected != "s" => s.clone(),
        X::Array(items) if expected == "as" => {
            if !items.iter().all(|x| matches!(x, X::String(_))) {
                return None;
            }
            format!(
                "[{}]",
                items
                    .iter()
                    .map(|v| literal(v).1)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        X::I32(n) if expected == "n" => i16::try_from(*n).ok()?.to_string(),
        X::U32(n) if expected == "q" => u16::try_from(*n).ok()?.to_string(),
        _ => {
            let (signature, text) = literal(x);
            if signature != expected || value.is_string_vector() {
                return None;
            }
            text
        }
    };
    Variant::parse(expected, &text).map(|v| v.text())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variant_round_trips() {
        for (kind, text) in [
            ("s", r#""quotes' and \\ backslash\n""#),
            ("b", "true"),
            ("y", "255"),
            ("n", "-32768"),
            ("q", "65535"),
            ("t", "18446744073709551615"),
            ("d", "1.25"),
            ("as", "['α','']"),
            ("as", "[]"),
            ("av", "[<uint32 42>, <'x'>, <false>]"),
            ("(is)", "(42, 'desk')"),
            ("a{sv}", "{'high': <true>}"),
        ] {
            let v = encode(kind, text).unwrap();
            let restored = decode(kind, &v).unwrap();
            assert_eq!(encode(kind, &restored).unwrap(), v, "{kind} {text}");
        }
    }
    #[test]
    fn malformed_values_leave_defaults() {
        for (kind, text) in [
            ("i", "42 trailing"),
            ("a", "[]"),
            ("*", "1"),
            ("b", "1"),
            ("q", "65536"),
            ("i", ""),
            ("s", "'a\0b'"),
            ("d", "nan"),
        ] {
            assert!(encode(kind, text).is_err(), "{kind} {text}");
        }
        assert_eq!(decode("i", &encode("b", "true").unwrap()), None);
        assert_eq!(decode("(ii)", &encode("s", "'garbage'").unwrap()), None);
    }
}

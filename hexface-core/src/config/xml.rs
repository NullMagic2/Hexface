//! Bounded Xfconf 1.x channel format. Publish a layer only after the entire
//! document has been parsed and all typed values have passed validation.
use super::{
    Error, Identity, Key, Scope, Value,
    reader::{self, Event},
    store::CHANNEL_BUDGET,
};
use crate::xfconf::{MAX_XFCONF_PROPERTIES, MAX_XFCONF_VALUE_NODES, XfconfValue as X};
use Error::ReadFailure as Bad;
use indexmap::IndexMap;
use std::collections::BTreeMap;

pub(super) const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Default, Clone)]
pub(super) struct Entry {
    pub value: Option<Value>,
    pub lock: Option<bool>,
    // char and float are wider on D-Bus. Preserve their XML spelling on unrelated edits.
    narrow: BTreeMap<usize, &'static str>,
}

impl Entry {
    pub fn new(value: Value) -> Self {
        Self {
            value: Some(value),
            ..Self::default()
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Layer {
    pub locked: bool,
    pub properties: IndexMap<String, Entry>,
}

impl Layer {
    pub fn cost(&self) -> Result<usize, Error> {
        let size: usize = self
            .properties
            .iter()
            .map(|(path, e)| {
                128 + path.len() + e.value.as_ref().map_or(0, Value::cost) + 32 * e.narrow.len()
            })
            .sum();
        if size > CHANNEL_BUDGET || self.properties.len() > MAX_XFCONF_PROPERTIES {
            Err(Bad)
        } else {
            Ok(size)
        }
    }
    pub fn merge(&mut self, other: Self) -> Result<(), Error> {
        if self.locked && !other.locked {
            return Ok(());
        }
        if other.locked && !self.locked {
            self.properties.clear();
            self.locked = true;
        }
        for (key, mut entry) in other.properties {
            if entry.lock.is_none() {
                entry.lock = self.properties.get(&key).and_then(|e| e.lock);
            }
            self.properties.insert(key, entry);
        }
        self.cost().map(|_| ())
    }
}

fn integer(text: &str) -> Result<i128, Error> {
    let s = text.trim_start();
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (base, digits) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if digits.starts_with('0') {
        (8, digits)
    } else {
        (10, digits)
    };
    if digits.starts_with(['-', '+']) {
        return Err(Bad);
    }
    let n = i128::from_str_radix(digits, base).map_err(|_| Bad)?;
    Ok(if s.starts_with('-') { -n } else { n })
}

pub(super) fn scalar(kind: &str, text: &str, entry: &mut Entry, index: usize) -> Result<X, Error> {
    let number = || integer(text);
    Ok(match kind {
        "string" => X::String(text.into()),
        "bool" => X::Bool(text.parse().map_err(|_| Bad)?),
        "uchar" => X::Byte(number()?.try_into().map_err(|_| Bad)?),
        "char" => {
            entry.narrow.insert(index, "char");
            X::I16(i8::try_from(number()?).map_err(|_| Bad)?.into())
        }
        "uint16" => X::U16(number()?.try_into().map_err(|_| Bad)?),
        "int16" => X::I16(number()?.try_into().map_err(|_| Bad)?),
        "uint" => X::U32(number()?.try_into().map_err(|_| Bad)?),
        "int" => X::I32(number()?.try_into().map_err(|_| Bad)?),
        "uint64" => X::U64(number()?.try_into().map_err(|_| Bad)?),
        "int64" => X::I64(number()?.try_into().map_err(|_| Bad)?),
        "float" => {
            entry.narrow.insert(index, "float");
            X::Double(text.parse::<f32>().map_err(|_| Bad)?.into())
        }
        "double" => X::Double(text.parse().map_err(|_| Bad)?),
        _ => return Err(Bad),
    })
}

enum Frame {
    Channel,
    Property {
        path: String,
        entry: Entry,
        array: Option<Vec<X>>,
    },
    Value,
}

pub(super) fn parse(input: &str, channel: &str, system: Option<&Identity>) -> Result<Layer, Error> {
    if input.len() > MAX_FILE {
        return Err(Bad);
    }
    let mut stack = Vec::new();
    let mut layer = Layer::default();
    let mut root = false;
    let mut count = 0;
    reader::read(input, |event| {
        match event {
            Event::Start(tag, mut attrs) => {
                let mut policy = || {
                    let locked = attrs.remove("locked").unwrap_or_default();
                    let unlocked = attrs.remove("unlocked").unwrap_or_default();
                    system.and_then(|id| id.policy(&locked, &unlocked))
                };
                let frame = match tag.as_str() {
                    "channel" if stack.is_empty() && !root => {
                        root = true;
                        layer.locked = policy().unwrap_or(false);
                        let version = attrs.remove("version").ok_or(Bad)?;
                        if attrs.remove("name").as_deref() != Some(channel)
                            || version.split('.').next() != Some("1")
                            || version
                                .split('.')
                                .any(|v| v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()))
                        {
                            return Err(Bad);
                        }
                        Frame::Channel
                    }
                    "property" if stack.len() <= MAX_DEPTH => {
                        let lock = policy();
                        let parent = match stack.last() {
                            Some(Frame::Channel) => "",
                            Some(Frame::Property { path, .. }) => path,
                            _ => return Err(Bad),
                        };
                        let name = attrs.remove("name").ok_or(Bad)?;
                        if name.contains('/') {
                            return Err(Bad);
                        }
                        let path = format!("{parent}/{name}");
                        Key::new(channel, &path, Scope::Property).map_err(|_| Bad)?;
                        count += 1;
                        if count > MAX_XFCONF_PROPERTIES {
                            return Err(Bad);
                        }
                        let mut entry = Entry {
                            lock,
                            ..Entry::default()
                        };
                        let kind = attrs.remove("type").ok_or(Bad)?;
                        let array = match kind.as_str() {
                            "empty" => None,
                            "array" => Some(Vec::new()),
                            _ => {
                                let raw = attrs.remove("value").ok_or(Bad)?;
                                entry.value = Some(
                                    Value::new(scalar(&kind, &raw, &mut entry, 0)?)
                                        .map_err(|_| Bad)?,
                                );
                                None
                            }
                        };
                        Frame::Property { path, entry, array }
                    }
                    "value" => {
                        let Some(Frame::Property {
                            entry,
                            array: Some(items),
                            ..
                        }) = stack.last_mut()
                        else {
                            return Err(Bad);
                        };
                        if items.len() >= MAX_XFCONF_VALUE_NODES - 1 {
                            return Err(Bad);
                        }
                        let kind = attrs.remove("type").ok_or(Bad)?;
                        let raw = attrs.remove("value").ok_or(Bad)?;
                        items.push(scalar(&kind, &raw, entry, items.len())?);
                        Frame::Value
                    }
                    _ => return Err(Bad),
                };
                if !attrs.is_empty() {
                    return Err(Bad);
                }
                stack.push(frame);
            }
            Event::End => {
                if let Frame::Property {
                    path,
                    mut entry,
                    array,
                } = stack.pop().ok_or(Bad)?
                {
                    if let Some(items) = array {
                        entry.value = Some(Value::new(X::Array(items)).map_err(|_| Bad)?);
                    }
                    if layer.properties.insert(path, entry).is_some() {
                        return Err(Bad);
                    }
                }
            }
        }
        Ok(())
    })?;
    if !root || !stack.is_empty() {
        return Err(Bad);
    }
    layer.cost()?;
    Ok(layer)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}

fn attributes(v: &X, narrow: Option<&&str>) -> Result<String, Error> {
    let (kind, raw) = match v {
        X::Bool(b) => ("bool", b.to_string()),
        X::Byte(n) => ("uchar", n.to_string()),
        X::I16(n) => ("int16", n.to_string()),
        X::U16(n) => ("uint16", n.to_string()),
        X::I32(n) => ("int", n.to_string()),
        X::U32(n) => ("uint", n.to_string()),
        X::I64(n) => ("int64", n.to_string()),
        X::U64(n) => ("uint64", n.to_string()),
        X::Double(n) => ("double", n.to_string()),
        X::String(s) => ("string", escape(s)),
        X::Array(_) => return Err(Error::WriteFailure),
    };
    let kind = narrow.copied().unwrap_or(kind);
    Ok(format!(r#"type="{kind}" value="{raw}""#))
}

#[derive(Default)]
struct Node<'a> {
    entry: Option<&'a Entry>,
    children: IndexMap<&'a str, Node<'a>>,
}

impl Node<'_> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        for (name, node) in &self.children {
            out.push_str(&format!("<property name=\"{}\" ", escape(name)));
            if let Some((e, v)) = node
                .entry
                .and_then(|e| Some((e, e.value.as_ref()?.inner())))
            {
                if let X::Array(items) = v {
                    out.push_str("type=\"array\">\n");
                    for (i, item) in items.iter().enumerate() {
                        out.push_str(&format!(
                            "<value {}/>\n",
                            attributes(item, e.narrow.get(&i))?
                        ));
                    }
                } else {
                    out.push_str(&attributes(v, e.narrow.get(&0))?);
                    out.push_str(">\n");
                }
            } else {
                out.push_str("type=\"empty\">\n");
            }
            node.write(out)?;
            out.push_str("</property>\n");
            if out.len() > MAX_FILE {
                return Err(Error::WriteFailure);
            }
        }
        Ok(())
    }
}

pub(super) fn encode(name: &str, layer: &Layer) -> Result<String, Error> {
    let mut root = Node::default();
    for (path, entry) in &layer.properties {
        let mut node = &mut root;
        for (depth, part) in path[1..].split('/').enumerate() {
            if depth >= MAX_DEPTH {
                return Err(Error::WriteFailure);
            }
            node = node.children.entry(part).or_default();
        }
        node.entry = Some(entry);
    }
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<channel name=\"{name}\" version=\"1.0\">\n"
    );
    root.write(&mut out)?;
    out.push_str("</channel>\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(body: &str) -> String {
        format!(r#"<channel name="fixture" version="1.0">{body}</channel>"#)
    }

    #[test]
    fn typed_tree_round_trip() {
        let xml = channel(
            r#"<property name="panel" type="empty">
          <property name="items" type="array">
            <value type="char" value="-128"/>
            <value type="uchar" value="255"/>
            <value type="int16" value="-32768"/>
            <value type="uint16" value="65535"/>
            <value type="int" value="-2147483648"/>
            <value type="uint" value="0xffffffff"/>
            <value type="int64" value="-9223372036854775808"/>
            <value type="uint64" value="18446744073709551615"/>
            <value type="double" value="-0.000000000000001"/>
            <value type="float" value="1.25"/>
            <value type="bool" value="false"/>
            <value type="string" value="&lt;Ctrl&gt;&amp;&quot;&#10;&#13;&#9;©"/>
            <property name="child" type="array"/>
          </property>
        </property>"#,
        );
        let layer = parse(&xml, "fixture", None).unwrap();
        assert!(layer.properties["/panel"].value.is_none());
        let expected = X::Array(vec![
            X::I16(-128),
            X::Byte(255),
            X::I16(i16::MIN),
            X::U16(u16::MAX),
            X::I32(i32::MIN),
            X::U32(u32::MAX),
            X::I64(i64::MIN),
            X::U64(u64::MAX),
            X::Double(-1e-15),
            X::Double(1.25),
            X::Bool(false),
            X::String("<Ctrl>&\"\n\r\t©".into()),
        ]);
        let encoded = encode("fixture", &layer).unwrap();
        assert!(encoded.contains("type=\"char\"") && encoded.contains("type=\"float\""));
        for parsed in [layer, parse(&encoded, "fixture", None).unwrap()] {
            assert_eq!(
                parsed.properties["/panel/items"]
                    .value
                    .as_ref()
                    .unwrap()
                    .inner(),
                &expected
            );
            assert_eq!(
                parsed.properties["/panel/items/child"]
                    .value
                    .as_ref()
                    .unwrap()
                    .inner(),
                &X::Array(vec![])
            );
        }
    }

    #[test]
    fn reject_invalid_or_unbounded_documents() {
        for body in [
            r#"<property name="a" type="empty"/><property name="a" type="empty"/>"#,
            r#"<property name="a" type="string" value="&unknown;"/>"#,
            r#"<property name="a" type="uint" value="-1"/>"#,
            r#"<property name="a" type="int16" value="32768"/>"#,
            r#"<property name="a" type="uint64" value="18446744073709551616"/>"#,
            r#"<property name="a" type="double" value="NaN"/>"#,
            r#"<property name="a" type="unknown"/>"#,
            r#"<property name="a" type="array"><value type="array"/></property>"#,
            r#"<property name="bad/path" type="empty"/>"#,
            r#"<property name="a" type="empty"><value type="int" value="1"/></property>"#,
            r#"<property name="a" type="empty" unexpected="1"/>"#,
            r#"<property name="a" type="empty">text</property>"#,
        ] {
            assert!(parse(&channel(body), "fixture", None).is_err(), "{body}");
        }
        let body = format!(
            "{}{}",
            r#"<property name="a" type="empty">"#.repeat(MAX_DEPTH + 1),
            "</property>".repeat(MAX_DEPTH + 1)
        );
        assert!(parse(&channel(&body), "fixture", None).is_err());
        assert!(
            parse(
                &format!("<!DOCTYPE channel>{}", channel("")),
                "fixture",
                None
            )
            .is_err()
        );
        assert!(parse(&channel(""), "other", None).is_err());
        assert!(parse(&" ".repeat(MAX_FILE + 1), "fixture", None).is_err());
    }

    #[test]
    fn channel_policy_controls_layer_precedence() {
        let id = Identity::new("alice", &["users"]);
        let read = |key: &str, policy: &str| {
            parse(&format!(r#"<channel name="fixture" version="1.0" {policy}><property name="{key}" type="int" value="1"/></channel>"#),"fixture",Some(&id)).unwrap()
        };
        let mut layer = read("discarded", "");
        layer.merge(read("admin", r#"locked="@users""#)).unwrap();
        layer.merge(read("ignored", r#"unlocked="alice""#)).unwrap();
        layer.merge(read("also", r#"locked="alice""#)).unwrap();
        assert!(layer.locked);
        assert_eq!(
            layer
                .properties
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["/admin", "/also"]
        );
    }
}

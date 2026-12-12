//! The hexconf command. Parse and validate the entire operation before
//! connecting. A bad item in a repeated -s list cannot publish a prefix.
use super::{Key, Scope, Value, XfconfValue as X, wire::Connection, xml};
use std::{
    io::{self, Write},
    time::Duration,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const USAGE: &str = "[OPTIONS]
  -c, --channel NAME    Select a channel
  -p, --property PATH   Read a property or restrict a list or monitor
  -l, --list            List channels or properties
  -v, --verbose         Include values when listing or monitoring
  -n, --create          Allow creating a missing property
  -t, --type TYPE       string, bool, int, uint, int64, uint64, double,
                        char, uchar, int16 or uint16
  -s, --set VALUE       Set a value (repeat -t and -s for arrays)
  -a, --force-array     Write even a single value as an array
  -T, --toggle          Invert a boolean
  -r, --reset           Restore the default or remove an override
  -R, --recursive       Reset descendants too (requires -r)
  -m, --monitor         Watch changes until interrupted";

#[derive(Default, Debug)]
struct Options<'a> {
    channel: Option<&'a str>,
    path: Option<&'a str>,
    types: Vec<&'a str>,
    values: Vec<&'a str>,
    list: bool,
    verbose: bool,
    create: bool,
    reset: bool,
    recursive: bool,
    array: bool,
    toggle: bool,
    monitor: bool,
}
impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        let mut o = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            let (flags, inline) = if let Some(long) = arg.strip_prefix("--") {
                let (name, value) = long
                    .split_once('=')
                    .map_or((long, None), |(n, v)| (n, Some(v)));
                let flag = match name {
                    "channel" => "c",
                    "property" => "p",
                    "type" => "t",
                    "set" => "s",
                    "create" => "n",
                    "list" => "l",
                    "verbose" => "v",
                    "reset" => "r",
                    "recursive" => "R",
                    "force-array" => "a",
                    "toggle" => "T",
                    "monitor" => "m",
                    _ => return Err(format!("Unknown option {arg}").into()),
                };
                if value.is_some() && !matches!(flag, "c" | "p" | "t" | "s") {
                    return Err(format!("Unexpected argument for --{name}").into());
                }
                (flag, value)
            } else {
                (
                    arg.strip_prefix('-')
                        .filter(|s| !s.is_empty())
                        .ok_or("Expected an option")?,
                    None,
                )
            };
            let mut chars = flags.chars();
            while let Some(flag) = chars.next() {
                match flag {
                    'c' | 'p' | 's' | 't' => {
                        let val = inline
                            .or_else(|| {
                                if chars.as_str().is_empty() {
                                    args.next()
                                } else {
                                    Some(chars.as_str())
                                }
                            })
                            .ok_or_else(|| format!("Missing argument for -{flag}"))?;
                        match flag {
                            'c' => o.channel = Some(val),
                            'p' => o.path = Some(val),
                            's' => o.values.push(val),
                            _ => o.types.push(val),
                        }
                        break;
                    }
                    'l' => o.list = true,
                    'v' => o.verbose = true,
                    'r' => o.reset = true,
                    'R' => o.recursive = true,
                    'T' => o.toggle = true,
                    'm' => o.monitor = true,
                    'a' => o.array = true,
                    'n' => o.create = true,
                    _ => return Err(format!("Unknown option -{flag}").into()),
                }
            }
        }
        let set = !o.values.is_empty();
        if [o.list, o.monitor, o.toggle, o.reset, set]
            .into_iter()
            .filter(|v| *v)
            .count()
            > 1
        {
            return Err("Choose only one of --list, --monitor, --toggle, --reset or --set".into());
        }
        if o.recursive && !o.reset {
            return Err("--recursive requires --reset".into());
        }
        if !set && (o.create || o.array || !o.types.is_empty()) {
            return Err("--create, --force-array and --type require --set".into());
        }
        if !o.types.is_empty() && o.types.len() != o.values.len() {
            return Err("Supply one type per value".into());
        }
        if o.channel.is_none() && (!o.list || o.path.is_some()) {
            return Err("No channel specified".into());
        }
        if let Some(path) = o.path {
            let scope = if o.monitor || o.list || o.recursive {
                Scope::Tree
            } else {
                Scope::Property
            };
            let key = if o.monitor && path != "/" {
                path.strip_suffix('/').unwrap_or(path)
            } else {
                path
            };
            if key.is_empty() || Key::new(o.channel.unwrap_or_default(), key, scope).is_err() {
                return Err("Invalid channel or property".into());
            }
        } else if !o.monitor && !o.list {
            return Err("No property specified".into());
        }
        Ok(o)
    }
    fn replacement(&self, old: Option<&Value>) -> Result<Value> {
        if old.is_none() && !self.create {
            return Err("Property does not exist. Use --create to create it".into());
        }
        let array = self.array || self.values.len() > 1;
        let inferred;
        let types = if !self.types.is_empty() {
            self.types.as_slice()
        } else {
            inferred = match old.map(Value::inner) {
                Some(X::Array(items)) if array => items.iter().map(type_name).collect(),
                Some(X::Array(_)) => {
                    return Err("Specify a type to replace an array with a scalar".into());
                }
                Some(v) if !array => vec![type_name(v)],
                _ => return Err("Specify a type for each new value".into()),
            };
            &inferred
        };
        if types.len() != self.values.len() {
            return Err("Value count differs from the existing array length".into());
        }
        let mut values = Vec::new();
        for (i, (&kind, text)) in types.iter().zip(&self.values).enumerate() {
            if kind == "float" {
                return Err("Use double for floating point values".into());
            }
            let value = xml::scalar(kind, text, &mut xml::Entry::default(), 0)
                .map_err(|_| format!("Cannot convert item {i} to {kind}"))?;
            values.push(value);
        }
        let value = if array {
            X::Array(values)
        } else {
            values.pop().ok_or("Missing value")?
        };
        Value::new(value).map_err(|_| "Invalid or oversized value".into())
    }
}

fn type_name(x: &X) -> &'static str {
    match x {
        X::Bool(_) => "bool",
        X::String(_) => "string",
        X::Byte(_) => "uchar",
        X::I16(_) => "int16",
        X::U16(_) => "uint16",
        X::I32(_) => "int",
        X::U32(_) => "uint",
        X::I64(_) => "int64",
        X::U64(_) => "uint64",
        X::Double(_) => "double",
        X::Array(_) => "array",
    }
}
fn display(x: &X) -> String {
    match x {
        X::Bool(n) => n.to_string(),
        X::String(s) => s.clone(),
        X::Byte(n) => n.to_string(),
        X::I16(n) => n.to_string(),
        X::U16(n) => n.to_string(),
        X::I32(n) => n.to_string(),
        X::U32(n) => n.to_string(),
        X::I64(n) => n.to_string(),
        X::U64(n) => n.to_string(),
        X::Double(n) => format!("{n:.6}"),
        X::Array(items) => format!(
            "[{}]",
            items.iter().map(display).collect::<Vec<_>>().join(",")
        ),
    }
}
fn list(c: &mut Connection, o: &Options, out: &mut impl Write) -> Result<()> {
    if o.channel.is_none() {
        let names = c.channels()?;
        writeln!(out, "Channels:")?;
        for name in names {
            writeln!(out, "  {name}")?
        }
    } else {
        let entries = c.tree(o.path.unwrap_or("/"))?;
        let width = entries.keys().map(String::len).max().unwrap_or(0) + 2;
        for (path, value) in entries {
            if o.verbose {
                writeln!(out, "{path:width$}{}", display(value.inner()))?
            } else {
                writeln!(out, "{path}")?
            }
        }
    }
    Ok(())
}
fn monitor(c: &mut Connection, o: &Options, out: &mut impl Write) -> Result<()> {
    writeln!(
        out,
        "Start monitoring channel \"{}\":\n",
        o.channel.ok_or("Missing channel")?
    )?;
    out.flush()?;
    loop {
        let Some(event) = c.receive(Duration::from_secs(1))? else {
            continue;
        };
        let path = event.path;
        // xfconf-query deliberately uses a raw prefix here, unlike tree reads.
        if !path.starts_with(o.path.unwrap_or("")) {
            continue;
        }
        match event.value {
            None => writeln!(out, "reset: {path}")?,
            // The 4.20 monitor uses the scalar formatter even for arrays.
            Some(v) if o.verbose && matches!(v.inner(), X::Array(_)) => {
                writeln!(out, "set: {path} ((null))")?
            }
            Some(v) if o.verbose => writeln!(out, "set: {path} ({})", display(v.inner()))?,
            Some(_) => writeln!(out, "set: {path}")?,
        }
        out.flush()?;
    }
}
pub fn run(args: &[String]) -> Result<()> {
    let o = Options::parse(args)?;
    let mut c = Connection::open(o.channel.unwrap_or("hexconf"), o.monitor)?;
    let mut out = io::stdout().lock();
    if o.list {
        return list(&mut c, &o, &mut out);
    }
    if o.monitor {
        return monitor(&mut c, &o, &mut out);
    }
    let path = o.path.ok_or("No property specified")?;
    if o.reset {
        return Ok(c.write(path, None, o.recursive)?);
    }
    let old = c.get(path)?;
    if !o.values.is_empty() {
        let value = o.replacement(old.as_ref())?;
        c.write(path, Some(&value), false)?;
    } else {
        let prior = old.ok_or_else(|| {
            format!(
                "Property \"{path}\" does not exist on channel \"{}\"",
                o.channel.unwrap_or_default()
            )
        })?;
        match prior.inner() {
            X::Bool(v) if o.toggle => {
                let next = Value::new(X::Bool(!v)).map_err(|_| "Invalid boolean")?;
                c.write(path, Some(&next), false)?;
            }
            _ if o.toggle => return Err("--toggle only works with boolean values".into()),
            X::Array(items) => {
                writeln!(out, "Value is an array with {} items:\n", items.len())?;
                for v in items {
                    writeln!(out, "{}", display(v))?
                }
            }
            v => writeln!(out, "{}", display(v))?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn property_syntax_and_mode_conflicts() {
        for args in [
            "-c test -p / -r",
            "-c test -p /x -T -r",
            "-p /x -t int -s 1",
            "-c test -p /x -m -l",
            "-c test -p /x -t int -t bool -s 1",
            "-c test --reset --property /x --create",
            "-c test -p /x --type",
        ] {
            let args = args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            assert!(Options::parse(&args).is_err(), "{args:?}");
        }
    }
    #[test]
    fn checked_widths_and_single_element_arrays() {
        for (kind, text, expected) in [
            ("int16", "-32768", X::I16(i16::MIN)),
            ("uint16", "65535", X::U16(u16::MAX)),
            ("uint64", "0xffffffffffffffff", X::U64(u64::MAX)),
            ("int", "010", X::I32(8)),
        ] {
            let o = Options {
                types: vec![kind],
                values: vec![text],
                create: true,
                array: true,
                ..Default::default()
            };
            assert_eq!(
                o.replacement(None).unwrap().inner(),
                &X::Array(vec![expected])
            );
        }
        for (kind, text) in [
            ("uint", "-1"),
            ("int16", "32768"),
            ("uint64", "18446744073709551616"),
            ("double", "inf"),
            ("bool", "1"),
        ] {
            let o = Options {
                types: vec![kind],
                values: vec![text],
                create: true,
                ..Default::default()
            };
            assert!(o.replacement(None).is_err(), "{kind} {text}");
        }
    }
}

//! Compatibility expansion for configuration strings. Values inserted here
//! are literal. Use desktop::parse_arguments for the interactive Run dialog.
use std::{env, io, process::Command};
const LIMIT: usize = 1024 * 1024;

fn append(out: &mut String, value: &str) -> io::Result<()> {
    if value.contains('\0') || value.len() > LIMIT - out.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid or oversized expansion",
        ));
    }
    out.push_str(value);
    Ok(())
}

/// Resolve $NAME and ~user/ in one pass. The simple Xfce format treats
/// quotes and backslashes as literal characters, including before a dollar.
pub fn expand_variables(
    input: &str,
    home: &str,
    variable: impl Fn(&str) -> Option<String>,
    mut account: impl FnMut(&str) -> Option<String>,
) -> io::Result<String> {
    let mut out = String::new();
    let mut rest = input;
    while let Some(pos) = rest.find(['~', '$']) {
        append(&mut out, &rest[..pos])?;
        let prefix = input.len() - rest.len() + pos;
        let marker = rest.as_bytes()[pos];
        rest = &rest[pos + 1..];
        if marker == b'$' {
            let n = rest
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count();
            if n == 0 {
                append(&mut out, "$")?;
            } else {
                if let Some(value) = variable(&rest[..n]) {
                    append(&mut out, &value)?;
                }
                rest = &rest[n..];
            }
        } else if prefix == 0
            || matches!(
                input.as_bytes()[prefix - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'=' | b'\'' | b'"'
            )
        {
            let name = rest.split('/').next().unwrap_or_default();
            if name.is_empty() {
                append(&mut out, home)?;
            } else if let Some(dir) = account(name) {
                append(&mut out, &dir)?;
            } else {
                append(&mut out, "~")?;
                append(&mut out, name)?;
            }
            rest = &rest[name.len()..];
        } else {
            append(&mut out, "~")?;
        }
    }
    append(&mut out, rest)?;
    Ok(out)
}

pub fn expand_current(input: &str, overrides: &[(&str, &str)]) -> io::Result<String> {
    let home = env::home_dir().ok_or_else(|| io::Error::other("missing home directory"))?;
    let home = home
        .to_str()
        .ok_or_else(|| io::Error::other("invalid home encoding"))?;
    let mut accounts = std::collections::HashMap::new();
    expand_variables(
        input,
        home,
        |key| {
            overrides
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
                .or_else(|| env::var(key).ok())
        },
        |name| {
            if name.len() > 256
                || name.contains(['\0', ':'])
                || name.chars().any(char::is_whitespace)
            {
                return None;
            }
            accounts
                .entry(name.to_owned())
                .or_insert_with(|| {
                    let result = Command::new("/usr/bin/getent")
                        .args(["--", "passwd", name])
                        .output()
                        .ok()?;
                    let record = std::str::from_utf8(&result.stdout).ok()?;
                    let mut fields = record.split(':');
                    if !result.status.success() || fields.next()? != name {
                        return None;
                    }
                    fields.nth(4).map(String::from)
                })
                .clone()
        },
    )
}

/// The reference implementation tests the starting byte offset of each scalar.
pub fn remove_controls(text: &str, limit: Option<usize>) -> String {
    text.char_indices()
        .map(|(at, c)| {
            if limit.is_none_or(|n| at < n) && ('\x01'..='\x1f').contains(&c) {
                ' '
            } else {
                c
            }
        })
        .collect()
}
/// Nonpositive counts mean unlimited, as in xfce_utf8_strndup.
pub fn prefix(text: &str, count: isize) -> &str {
    if count <= 0 {
        return text;
    }
    text.char_indices()
        .nth(count as usize)
        .map_or(text, |(at, _)| &text[..at])
}
pub fn quote_argument(value: &str) -> io::Result<String> {
    let mut out = String::new();
    append(&mut out, "'")?;
    for (i, part) in value.split('\'').enumerate() {
        if i != 0 {
            append(&mut out, "'\\''")?;
        }
        append(&mut out, part)?;
    }
    append(&mut out, "'")?;
    Ok(out)
}

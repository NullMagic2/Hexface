//! Parse before substitution. File names, URIs and translated strings cannot
//! introduce new quoting, field codes or commands.
use hextk::uri_launcher::file_uri_path;
use std::{io, path::PathBuf};
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn unescape_value(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => result.push(' '),
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some('\\') => result.push('\\'),
            other => {
                result.push('\\');
                result.extend(other);
            }
        }
    }
    result
}

#[derive(Default)]
pub struct Fields<'a> {
    pub uris: &'a [String],
    pub icon: Option<&'a str>,
    pub name: Option<&'a str>,
    pub location: Option<&'a str>,
}

const LIMIT: usize = 1024 * 1024;

pub struct Exec {
    args: Vec<String>,
    operands: Vec<char>,
    strict: bool,
}
impl Exec {
    /// Parse an already unescaped Exec value. Desktop launchers can impose
    /// the stricter single-operand policy via launch_plans.
    pub fn parse(command: &str) -> io::Result<Self> {
        let args = parse_arguments(command, None)?;
        let mut operands = vec![];
        let mut strict = true;
        for arg in &args {
            let mut chars = arg.chars();
            while let Some(ch) = chars.next() {
                if ch != '%' {
                    continue;
                }
                match chars.next() {
                    Some(c @ ('f' | 'F' | 'u' | 'U')) => operands.push(c),
                    Some(c) if "%ickdDnNvm".contains(c) => (),
                    _ => strict = false,
                }
            }
        }
        Ok(Self {
            args,
            operands,
            strict,
        })
    }
    pub fn expand(&self, fields: &Fields<'_>) -> io::Result<Vec<String>> {
        let mut remaining = LIMIT;
        self.arguments(fields, fields.uris, false, &mut remaining)
    }
    /// The panel opens single-file launchers once per item and refuses
    /// unsupported input instead of silently dropping a selection.
    pub fn launch_plans(&self, fields: &Fields<'_>) -> io::Result<Vec<Vec<String>>> {
        let mut remaining = LIMIT;
        if !self.strict || self.operands.len() > 1 {
            return Err(invalid("invalid or repeated Exec field"));
        }
        if !fields.uris.is_empty() && self.operands.is_empty() {
            return Err(invalid("launcher does not accept operands"));
        }
        if matches!(self.operands.first(), Some('f' | 'u')) && !fields.uris.is_empty() {
            fields
                .uris
                .chunks(1)
                .map(|items| self.arguments(fields, items, true, &mut remaining))
                .collect()
        } else {
            Ok(vec![self.arguments(
                fields,
                fields.uris,
                true,
                &mut remaining,
            )?])
        }
    }
    fn arguments(
        &self,
        fields: &Fields<'_>,
        uris: &[String],
        strict: bool,
        remaining: &mut usize,
    ) -> io::Result<Vec<String>> {
        let mut args = Vec::new();
        let local = |uri: &str| -> io::Result<Option<String>> {
            match file_uri_path(uri) {
                Some(p) => Ok(Some(
                    p.into_os_string()
                        .into_string()
                        .map_err(|_| invalid("file operand encoding"))?,
                )),
                None if strict => Err(invalid("file operand requires a local file URI")),
                None => Ok(None),
            }
        };
        fn push(args: &mut Vec<String>, remaining: &mut usize, arg: String) -> io::Result<()> {
            *remaining = remaining
                .checked_sub(arg.len() + 1)
                .ok_or_else(|| invalid("Exec expansion too large"))?;
            if arg.contains('\0') {
                return Err(invalid("Exec NUL"));
            }
            args.push(arg);
            Ok(())
        }
        for token in &self.args {
            match token.as_str() {
                "%F" | "%U" => {
                    for uri in uris {
                        if token == "%U" {
                            push(&mut args, remaining, uri.clone())?;
                        } else if let Some(path) = local(uri)? {
                            push(&mut args, remaining, path)?;
                        }
                    }
                    continue;
                }
                "%i" => {
                    if let Some(icon) = fields.icon.filter(|s| !s.is_empty()) {
                        push(&mut args, remaining, "--icon".into())?;
                        push(&mut args, remaining, icon.into())?;
                    }
                    continue;
                }
                _ => (),
            }
            let mut chars = token.chars();
            let mut value = String::new();
            let mut removed = false;
            while let Some(c) = chars.next() {
                if c != '%' {
                    value.push(c);
                    continue;
                }
                let path;
                let part = match chars.next() {
                    Some('%') | None => Some("%"),
                    Some('c') => fields.name.filter(|s| !s.is_empty()),
                    Some('k') => fields.location.filter(|s| !s.is_empty()),
                    Some('u') => uris.first().map(String::as_str),
                    Some('f') => {
                        path = uris.first().map(|uri| local(uri)).transpose()?.flatten();
                        path.as_deref()
                    }
                    Some('F' | 'U' | 'i') => {
                        return Err(invalid("multi-value Exec fields must be standalone"));
                    }
                    _ => None,
                };
                if let Some(s) = part {
                    if s.len() > remaining.saturating_sub(value.len()) {
                        return Err(invalid("Exec expansion too large"));
                    }
                    value.push_str(s);
                } else {
                    removed = true;
                }
            }
            if !removed || !value.is_empty() {
                push(&mut args, remaining, value)?;
            }
        }
        if args.first().is_none_or(|s| s.is_empty()) {
            return Err(invalid("empty Exec program"));
        }
        Ok(args)
    }
}
/// Wrap a checked argv with an available terminal, using the caller's selected PATH resolver.
pub fn terminal_argv(
    mut argv: Vec<String>,
    mut resolve: impl FnMut(&str) -> Option<PathBuf>,
) -> io::Result<Vec<String>> {
    let terminal = [
        ("xdg-terminal-exec", None),
        ("xfce4-terminal", Some("-x")),
        ("x-terminal-emulator", Some("-e")),
        ("xterm", Some("-e")),
    ]
    .into_iter()
    .find_map(|(name, flag)| resolve(name).map(|path| (path, flag)))
    .ok_or_else(|| invalid("terminal unavailable"))?;
    let mut prefix = vec![
        terminal
            .0
            .to_str()
            .ok_or_else(|| invalid("terminal path encoding"))?
            .to_owned(),
    ];
    prefix.extend(terminal.1.map(str::to_owned));
    prefix.append(&mut argv);
    Ok(prefix)
}

/// Run mode can substitute variables directly into an argument. Substituted
/// text is data, never another round of tokenization or field-code expansion.
pub fn parse_arguments(
    command: &str,
    lookup: Option<&dyn Fn(&str) -> Option<String>>,
) -> io::Result<Vec<String>> {
    if command.len() > LIMIT {
        return Err(invalid("Exec too large"));
    }
    let mut args = Vec::new();
    let mut value = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    let mut chars = command.chars().peekable();
    let mut budget = LIMIT;
    while let Some(c) = chars.next() {
        if c == '\0' {
            return Err(invalid("Exec NUL"));
        }
        if escaped {
            value.push(c);
            escaped = false;
            started = true;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
            continue;
        }
        if let Some(lookup) = lookup.filter(|_| quote != Some('\'')) {
            let home =
                c == '~' && !started && chars.peek().is_none_or(|v| *v == '/' || v.is_whitespace());
            if home
                || (c == '$'
                    && chars
                        .peek()
                        .is_some_and(|v| *v == '{' || *v == '_' || v.is_ascii_alphabetic()))
            {
                let mut name = String::new();
                if home {
                    name.push_str("HOME");
                } else {
                    let braced = chars.next_if_eq(&'{').is_some();
                    while let Some(ch) = chars.next_if(|v| *v == '_' || v.is_ascii_alphanumeric()) {
                        name.push(ch);
                    }
                    if braced
                        && (chars.next() != Some('}')
                            || name.is_empty()
                            || name.starts_with(|v: char| v.is_ascii_digit()))
                    {
                        return Err(invalid("Invalid variable reference"));
                    }
                }
                let replacement = lookup(&name).ok_or_else(|| invalid("Undefined variable"))?;
                budget = budget
                    .checked_sub(replacement.len())
                    .ok_or_else(|| invalid("Command expansion too large"))?;
                if replacement.contains('\0') {
                    return Err(invalid("variable contains NUL"));
                }
                value.push_str(&replacement);
                started = true;
                continue;
            }
        }
        if Some(c) == quote {
            quote = None;
            continue;
        }
        if quote.is_none() && (c == '\"' || c == '\'') {
            quote = Some(c);
            started = true;
            continue;
        }
        if quote.is_none() && c.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut value));
                started = false;
            }
        } else {
            value.push(c);
            started = true;
        }
    }
    if escaped || quote.is_some() {
        return Err(invalid("Exec quoting"));
    }
    if started {
        args.push(value);
    }
    Ok(args)
}

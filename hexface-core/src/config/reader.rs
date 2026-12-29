//! Small, forward-only pure-Rust XML reader for Xfconf channel files.
//! Accepts plain UTF-8 elements, comments, and whitespace only. Never loads
//! DTDs, expands custom entities, or performs error recovery.
use super::Error;
use std::collections::BTreeMap;

const MAX_ELEMENTS: usize = 65_536;
const MAX_ATTRS: usize = 5;

pub(super) enum Event {
    Start(String, BTreeMap<String, String>),
    End,
}

pub(super) fn read(
    input: &str,
    mut emit: impl FnMut(Event) -> Result<(), Error>,
) -> Result<(), Error> {
    use Error::ReadFailure as Bad;

    if input.contains("<!DOCTYPE") || input.contains('\0') {
        return Err(Bad);
    }
    let src = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = Parser { src, pos: 0 };
    parser.skip_ws();
    if parser.starts_with("<?xml") {
        parser.parse_xml_decl()?;
    }

    let mut open: Vec<String> = Vec::new();
    let mut count = 0usize;

    loop {
        parser.skip_ws();
        if parser.eof() {
            break;
        }
        if parser.starts_with("<!--") {
            parser.skip_comment()?;
            continue;
        }
        if !parser.starts_with("<") {
            // Non-whitespace character data is rejected by Xfconf channel grammar.
            return Err(Bad);
        }
        if parser.starts_with("</") {
            parser.pos += 2;
            let name = parser.parse_name()?;
            parser.skip_ws();
            if !parser.eat('>') {
                return Err(Bad);
            }
            let expected = open.pop().ok_or(Bad)?;
            if expected != name {
                return Err(Bad);
            }
            emit(Event::End)?;
            continue;
        }
        if parser.starts_with("<?") || parser.starts_with("<!") {
            return Err(Bad);
        }
        parser.pos += 1;
        count += 1;
        if count > MAX_ELEMENTS {
            return Err(Bad);
        }
        let name = parser.parse_name()?;
        let mut attrs = BTreeMap::new();
        let empty = loop {
            let before = parser.pos;
            parser.skip_ws();
            if parser.starts_with("/>") {
                parser.pos += 2;
                break true;
            }
            if parser.eat('>') {
                break false;
            }
            if parser.pos == before {
                return Err(Bad);
            }
            if attrs.len() >= MAX_ATTRS {
                return Err(Bad);
            }
            let key = parser.parse_name()?;
            parser.skip_ws();
            if !parser.eat('=') {
                return Err(Bad);
            }
            parser.skip_ws();
            let val = parser.parse_attr_value()?;
            if attrs.insert(key, val).is_some() {
                return Err(Bad);
            }
        };
        emit(Event::Start(name.clone(), attrs))?;
        if empty {
            emit(Event::End)?;
        } else {
            open.push(name);
        }
    }

    if !open.is_empty() {
        return Err(Bad);
    }
    Ok(())
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if matches!(ch, ' ' | '\t' | '\r' | '\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_xml_decl(&mut self) -> Result<(), Error> {
        use Error::ReadFailure as Bad;
        self.pos += 5; // "<?xml"
        if !matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) {
            return Err(Bad);
        }
        let end = self.rest().find("?>").ok_or(Bad)?;
        let inner = &self.rest()[..end];
        if inner.contains('<') || inner.contains('>') {
            return Err(Bad);
        }
        self.pos += end + 2;
        Ok(())
    }

    fn skip_comment(&mut self) -> Result<(), Error> {
        use Error::ReadFailure as Bad;
        self.pos += 4; // "<!--"
        let end = self.rest().find("-->").ok_or(Bad)?;
        if self.rest()[..end].contains("--") {
            return Err(Bad);
        }
        self.pos += end + 3;
        Ok(())
    }

    fn parse_name(&mut self) -> Result<String, Error> {
        use Error::ReadFailure as Bad;
        let start = self.pos;
        let first = self.peek().ok_or(Bad)?;
        if !is_name_start(first) {
            return Err(Bad);
        }
        self.pos += first.len_utf8();
        while let Some(ch) = self.peek() {
            if is_name_char(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        Ok(self.src[start..self.pos].to_owned())
    }

    fn parse_attr_value(&mut self) -> Result<String, Error> {
        use Error::ReadFailure as Bad;
        let quote = match self.bump() {
            Some(q @ ('"' | '\'')) => q,
            _ => return Err(Bad),
        };
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            if ch == quote {
                return Ok(out);
            }
            match ch {
                '<' => return Err(Bad),
                '&' => out.push(self.parse_entity()?),
                '\r' => {
                    let _ = self.eat('\n');
                    out.push(' ');
                }
                '\n' | '\t' => out.push(' '),
                other => out.push(other),
            }
        }
        Err(Bad)
    }

    fn parse_entity(&mut self) -> Result<char, Error> {
        use Error::ReadFailure as Bad;
        let semi = self.rest().find(';').ok_or(Bad)?;
        let body = &self.rest()[..semi];
        self.pos += semi + 1;
        match body {
            "amp" => Ok('&'),
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "quot" => Ok('"'),
            "apos" => Ok('\''),
            num if num.starts_with("#x") || num.starts_with("#X") => {
                let hex = &num[2..];
                if hex.is_empty() || hex.len() > 6 {
                    return Err(Bad);
                }
                let code = u32::from_str_radix(hex, 16).map_err(|_| Bad)?;
                valid_xml_char(code).ok_or(Bad)
            }
            num if num.starts_with('#') => {
                let dec = &num[1..];
                if dec.is_empty() || dec.len() > 7 {
                    return Err(Bad);
                }
                let code = dec.parse::<u32>().map_err(|_| Bad)?;
                valid_xml_char(code).ok_or(Bad)
            }
            _ => Err(Bad),
        }
    }
}

fn is_name_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || ch == ':' || (!ch.is_ascii() && ch.is_alphabetic())
}

fn is_name_char(ch: char) -> bool {
    is_name_start(ch) || ch.is_ascii_digit() || matches!(ch, '-' | '.')
}

fn valid_xml_char(code: u32) -> Option<char> {
    let valid = matches!(
        code,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    );
    valid.then(|| char::from_u32(code)).flatten()
}

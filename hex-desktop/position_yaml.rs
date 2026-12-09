//! Module: hexface.hex_desktop.position_yaml
//! Purpose: Parse the bounded block/flow YAML vocabulary used by xfdesktop position files.
//! Created: 2026-12-09
//! Architecture: Schema-oriented safe Rust; quoted strings retain type, duplicate keys,
//! aliases/tags/anchors/directives/multiple documents and excessive nesting are refused.
use std::{collections::BTreeMap, io};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Map(BTreeMap<String, Node>),
    Seq(Vec<Node>),
    Scalar(String, bool),
    Null,
}
fn bad(s: &str) -> io::Error {
    io::Error::other(s)
}
#[derive(Clone)]
struct Line {
    indent: usize,
    text: String,
}
fn split(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut escape = false;
    let mut depth = 0;
    let chars = text.char_indices().collect::<Vec<_>>();
    for (n, (i, c)) in chars.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if quote == Some('"') && *c == '\\' {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if *c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(*c),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ':' if depth == 0 && chars.get(n + 1).is_none_or(|(_, c)| c.is_whitespace()) => {
                return Some(*i);
            }
            _ => (),
        }
    }
    None
}
fn strip_comment(text: &str) -> &str {
    let mut quote = None;
    let mut escape = false;
    for (i, c) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if quote == Some('"') && c == '\\' {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '#' && (i == 0 || text.as_bytes()[i - 1].is_ascii_whitespace()) {
            return text[..i].trim_end();
        }
    }
    text.trim_end()
}
struct Flow<'a> {
    s: &'a str,
    p: usize,
    nodes: usize,
}
impl<'a> Flow<'a> {
    fn ws(&mut self) {
        while self
            .s
            .as_bytes()
            .get(self.p)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.p += 1;
        }
    }
    fn quoted(&mut self) -> io::Result<String> {
        let q = self.s.as_bytes()[self.p];
        let start = self.p;
        self.p += 1;
        let mut out = String::new();
        while self.p < self.s.len() {
            let c = self.s[self.p..].chars().next().unwrap();
            self.p += c.len_utf8();
            if c as u32 == u32::from(q) {
                if q == b'\'' && self.s.as_bytes().get(self.p) == Some(&b'\'') {
                    self.p += 1;
                    out.push('\'');
                    continue;
                }
                return if q == b'"' {
                    serde_json::from_str(&self.s[start..self.p]).map_err(io::Error::other)
                } else {
                    Ok(out)
                };
            }
            if q == b'"' && c == '\\' {
                if self.p == self.s.len() {
                    return Err(bad("YAML string escape"));
                }
                let c = self.s[self.p..].chars().next().unwrap();
                self.p += c.len_utf8();
            } else {
                out.push(c);
            }
        }
        Err(bad("Unterminated YAML string"))
    }
    fn scalar(&mut self, key: bool) -> io::Result<(String, bool)> {
        self.ws();
        if self
            .s
            .as_bytes()
            .get(self.p)
            .is_some_and(|b| *b == b'\'' || *b == b'"')
        {
            return self.quoted().map(|s| (s, true));
        }
        let start = self.p;
        while let Some(b) = self.s.as_bytes().get(self.p) {
            if b",]}".contains(b) || key && *b == b':' {
                break;
            }
            self.p += 1;
        }
        let s = self.s[start..self.p].trim();
        if s.is_empty() || s.starts_with(['&', '*', '!', '|', '>', '%']) {
            return Err(bad("Unsupported YAML scalar/alias/tag/block"));
        }
        Ok((s.into(), false))
    }
    fn node(&mut self, depth: usize) -> io::Result<Node> {
        self.ws();
        self.nodes += 1;
        if depth > 16 || self.nodes > 20000 {
            return Err(bad("YAML node/depth bound"));
        }
        match self.s.as_bytes().get(self.p) {
            Some(b'{') => {
                self.p += 1;
                let mut m = BTreeMap::new();
                loop {
                    self.ws();
                    if self.s.as_bytes().get(self.p) == Some(&b'}') {
                        self.p += 1;
                        break;
                    }
                    let (k, _) = self.scalar(true)?;
                    self.ws();
                    if self.s.as_bytes().get(self.p) != Some(&b':') {
                        return Err(bad("YAML flow map colon"));
                    }
                    self.p += 1;
                    let v = self.node(depth + 1)?;
                    if m.insert(k, v).is_some() {
                        return Err(bad("Duplicate YAML key"));
                    }
                    self.ws();
                    match self.s.as_bytes().get(self.p) {
                        Some(b',') => self.p += 1,
                        Some(b'}') => (),
                        _ => return Err(bad("YAML flow map delimiter")),
                    }
                }
                Ok(Node::Map(m))
            }
            Some(b'[') => {
                self.p += 1;
                let mut v = vec![];
                loop {
                    self.ws();
                    if self.s.as_bytes().get(self.p) == Some(&b']') {
                        self.p += 1;
                        break;
                    }
                    v.push(self.node(depth + 1)?);
                    self.ws();
                    match self.s.as_bytes().get(self.p) {
                        Some(b',') => self.p += 1,
                        Some(b']') => (),
                        _ => return Err(bad("YAML flow sequence delimiter")),
                    }
                }
                Ok(Node::Seq(v))
            }
            Some(_) => {
                let (s, q) = self.scalar(false)?;
                Ok(if !q && (s == "null" || s == "~") {
                    Node::Null
                } else {
                    Node::Scalar(s, q)
                })
            }
            None => Ok(Node::Null),
        }
    }
}
fn inline(s: &str) -> io::Result<Node> {
    let mut f = Flow { s, p: 0, nodes: 0 };
    let n = f.node(0)?;
    f.ws();
    if f.p != s.len() {
        return Err(bad("Trailing YAML scalar data"));
    }
    Ok(n)
}
struct Parser {
    lines: Vec<Line>,
    p: usize,
    nodes: usize,
}
impl Parser {
    fn block(&mut self, indent: usize, depth: usize) -> io::Result<Node> {
        self.nodes += 1;
        if depth > 16 || self.nodes > 20000 {
            return Err(bad("YAML block depth/node bound"));
        }
        if let Some(line) = self
            .lines
            .get(self.p)
            .filter(|l| l.indent == indent && l.text != "-" && split(&l.text).is_none())
            .cloned()
        {
            self.p += 1;
            return inline(&line.text);
        }
        let seq = self
            .lines
            .get(self.p)
            .is_some_and(|l| l.indent == indent && l.text == "-");
        if seq {
            let mut v = vec![];
            while self
                .lines
                .get(self.p)
                .is_some_and(|l| l.indent == indent && l.text == "-")
            {
                self.p += 1;
                if let Some(next) = self.lines.get(self.p).filter(|n| n.indent > indent) {
                    v.push(self.block(next.indent, depth + 1)?);
                } else {
                    v.push(Node::Null);
                }
            }
            return Ok(Node::Seq(v));
        }
        let mut map = BTreeMap::new();
        while let Some(line) = self
            .lines
            .get(self.p)
            .cloned()
            .filter(|l| l.indent == indent && l.text != "-")
        {
            let at = split(&line.text).ok_or_else(|| bad("YAML block mapping expected"))?;
            let key = match inline(line.text[..at].trim())? {
                Node::Scalar(k, _) => k,
                _ => return Err(bad("YAML scalar key expected")),
            };
            let rest = line.text[at + 1..].trim();
            self.p += 1;
            let value = if rest.is_empty() {
                if let Some(next) = self
                    .lines
                    .get(self.p)
                    .filter(|n| n.indent > indent || n.indent == indent && n.text == "-")
                {
                    self.block(next.indent, depth + 1)?
                } else {
                    Node::Null
                }
            } else {
                inline(rest)?
            };
            if map.insert(key, value).is_some() {
                return Err(bad("Duplicate YAML key"));
            }
        }
        Ok(Node::Map(map))
    }
}
pub fn parse(bytes: &[u8]) -> io::Result<Node> {
    if bytes.len() > 1024 * 1024 {
        return Err(bad("Position YAML byte bound"));
    }
    let s = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    if s.contains(['\0', '\t']) {
        return Err(bad("YAML NUL/tab indentation refused"));
    }
    let mut lines = vec![];
    let mut start = false;
    let mut end = false;
    for raw in s.lines() {
        let text = strip_comment(raw).trim_start();
        if text.is_empty() {
            continue;
        }
        if text == "---" {
            if start || !lines.is_empty() {
                return Err(bad("Multiple YAML documents"));
            }
            start = true;
            continue;
        }
        if text == "..." {
            end = true;
            continue;
        }
        if end {
            return Err(bad("Data after YAML document end"));
        }
        let indent = raw.len() - raw.trim_start().len();
        if indent > 64 || text.len() > 32768 || lines.len() > 20000 {
            return Err(bad("YAML line bound"));
        }
        if let Some(rest) = text.strip_prefix("- ") {
            lines.push(Line {
                indent,
                text: "-".into(),
            });
            if split(rest).is_some() {
                lines.push(Line {
                    indent: indent + 2,
                    text: rest.into(),
                });
            } else {
                lines.push(Line {
                    indent: indent + 2,
                    text: rest.into(),
                });
            }
        } else {
            lines.push(Line {
                indent,
                text: text.into(),
            });
        }
    }
    if lines.len() == 1 && (lines[0].text.starts_with('{') || lines[0].text.starts_with('[')) {
        return inline(&lines[0].text);
    }
    if lines.is_empty() {
        return Ok(Node::Map(BTreeMap::new()));
    }
    let indent = lines[0].indent;
    let mut p = Parser {
        lines,
        p: 0,
        nodes: 0,
    };
    let root = p.block(indent, 0)?;
    if p.p != p.lines.len() {
        return Err(bad("Unexpected YAML indentation/sequence"));
    }
    Ok(root)
}

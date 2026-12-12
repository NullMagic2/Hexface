//! Simple and layered Xfce RC documents. Edits splice only the selected
//! user lines so comments, unknown records and foreign translations survive.
use super::{
    locale::Languages,
    resources::{Resource, Resources, ensure_parents},
};
use crate::config::persistence;
use indexmap::{IndexMap, IndexSet};
use std::{
    fs,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
};

const LIMIT: usize = 8 * 1024 * 1024;
pub const ROOT: &str = "[NULL]";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}
fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn read_file(path: &Path, writable: bool) -> io::Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if writable && (meta.is_symlink() || meta.permissions().readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe or read-only RC target",
        ));
    }
    if !path.is_file() {
        return Err(invalid("expected a regular RC file"));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take((LIMIT + 1) as u64)
        .read_to_string(&mut text)?;
    if text.len() > LIMIT || text.contains('\0') {
        return Err(invalid("invalid or oversized RC file"));
    }
    Ok(Some(text))
}
fn unescape(raw: &str) -> String {
    let mut raw = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    while raw.ends_with(|c: char| c.is_ascii_whitespace()) {
        let shorter = &raw[..raw.len() - 1];
        if shorter.ends_with('\\') {
            break;
        }
        raw = shorter;
    }
    let mut value = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => value.push('\n'),
            Some('r') => value.push('\r'),
            Some('t') => value.push('\t'),
            Some(c @ (' ' | '\\')) => value.push(c),
            other => {
                value.push('\\');
                value.extend(other)
            }
        }
    }
    value
}
fn escape(value: &str) -> String {
    let mut s = String::new();
    let leading = value.len() - value.trim_start_matches(' ').len();
    let trailing = value.trim_end_matches(' ').len();
    for (i, c) in value.char_indices() {
        match c {
            ' ' if i < leading || i >= trailing => s.push_str("\\ "),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            '\\' => s.push_str("\\\\"),
            _ => s.push(c),
        }
    }
    s
}
#[derive(Default)]
struct Entry {
    plain: Option<String>,
    translated: IndexMap<String, String>,
    lines: Vec<Range<usize>>,
    last_plain: Option<Range<usize>>,
}
#[derive(Default)]
struct Group {
    entries: IndexMap<String, Entry>,
    sections: Vec<Range<usize>>,
}
struct Document {
    text: String,
    groups: IndexMap<String, Group>,
}
impl Document {
    fn parse(text: String) -> Self {
        let mut groups = IndexMap::<String, Group>::new();
        let mut group = groups.entry(ROOT.into()).or_default();
        let mut pos = 0;
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            let span = pos..pos + line.len();
            pos = span.end;
            let line = line
                .trim_end_matches(['\n', '\r'])
                .trim_start_matches(|c: char| c.is_ascii_whitespace());
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[') {
                if let Some((name, _)) = header.rsplit_once(']') {
                    group.sections.push(start..span.start);
                    start = span.start;
                    group = groups.entry(name.into()).or_default();
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim_end_matches(|c: char| c.is_ascii_whitespace());
            if key.is_empty() {
                continue;
            }
            let (name, lang) = if let Some(localized) = key.strip_suffix(']') {
                let Some((name, tag)) = localized.rsplit_once('[') else {
                    continue;
                };
                if name.is_empty() || tag.is_empty() {
                    continue;
                }
                (name, Some(tag))
            } else {
                (key, None)
            };
            let entry = group.entries.entry(name.into()).or_default();
            entry.lines.push(span.clone());
            match lang {
                Some(tag) => {
                    entry.translated.insert(tag.into(), unescape(value));
                }
                None => {
                    entry.plain = Some(unescape(value));
                    entry.last_plain = Some(span);
                }
            }
        }
        group.sections.push(start..pos);
        Self { text, groups }
    }
    fn splice(&mut self, ranges: &[Range<usize>], replacement: &str) -> io::Result<()> {
        let mut text = String::new();
        let mut cursor = 0;
        for range in ranges {
            text.push_str(&self.text[cursor..range.start]);
            text.push_str(replacement);
            cursor = range.end;
        }
        text.push_str(&self.text[cursor..]);
        if text.len() > LIMIT {
            return Err(invalid("RC file exceeds size limit"));
        }
        *self = Self::parse(text);
        Ok(())
    }
}

pub struct RcFile {
    path: PathBuf,
    root: Option<PathBuf>,
    access: Access,
    languages: Languages,
    group: String,
    saved: Option<String>,
    user: Document,
    defaults: Vec<Document>,
}
impl RcFile {
    pub fn open(path: impl AsRef<Path>, access: Access, languages: Languages) -> io::Result<Self> {
        Self::load(path.as_ref().to_owned(), access, languages, false)
    }
    fn load(
        path: PathBuf,
        access: Access,
        languages: Languages,
        layered: bool,
    ) -> io::Result<Self> {
        let saved = read_file(&path, access == Access::ReadWrite)?;
        if !layered && saved.is_none() && access == Access::ReadOnly {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(Self {
            path,
            root: None,
            access,
            languages,
            group: ROOT.into(),
            user: Document::parse(saved.clone().unwrap_or_default()),
            saved,
            defaults: Vec::new(),
        })
    }
    pub fn layered(
        resources: &Resources,
        kind: Resource,
        name: &str,
        access: Access,
        languages: Languages,
    ) -> io::Result<Self> {
        if name.is_empty() || name.ends_with('/') {
            return Err(invalid("missing RC filename"));
        }
        let path = resources.save_location(kind, name, false)?;
        let mut rc = Self::load(path, access, languages, true)?;
        rc.root = Some(resources.dirs(kind)[0].clone());
        for dir in &resources.dirs(kind)[1..] {
            let file = dir.join(name);
            if file != rc.path {
                if let Some(text) = read_file(&file, false)? {
                    rc.defaults.push(Document::parse(text))
                }
            }
        }
        Ok(rc)
    }
    fn layers(&self) -> impl Iterator<Item = &Document> {
        std::iter::once(&self.user).chain(&self.defaults)
    }
    pub fn groups(&self) -> Vec<&str> {
        self.layers()
            .flat_map(|doc| doc.groups.keys().map(String::as_str))
            .collect::<IndexSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn entries(&self, group: &str) -> Option<Vec<&str>> {
        let mut groups = self
            .layers()
            .filter_map(|doc| doc.groups.get(group))
            .peekable();
        groups.peek()?;
        Some(
            groups
                .flat_map(|g| g.entries.keys().map(String::as_str))
                .collect::<IndexSet<_>>()
                .into_iter()
                .collect(),
        )
    }
    pub fn group(&self) -> &str {
        &self.group
    }
    pub fn set_group(&mut self, group: &str) -> io::Result<()> {
        if group.is_empty() || group.contains(['\n', '\r', '\0', ']']) && group != ROOT {
            return Err(invalid("invalid RC group"));
        }
        self.group = group.into();
        Ok(())
    }
    pub fn has_group(&self, group: &str) -> bool {
        self.layers().any(|doc| doc.groups.contains_key(group))
    }
    fn value(&self, key: &str, translated: bool) -> Option<&str> {
        self.layers().find_map(|doc| {
            let entry = doc.groups.get(&self.group)?.entries.get(key)?;
            if translated {
                if let Some(value) = self
                    .languages
                    .select(entry.translated.iter().map(|(k, v)| (k.as_str(), v)))
                {
                    return Some(value.as_str());
                }
            }
            entry.plain.as_deref()
        })
    }
    pub fn read(&self, key: &str) -> Option<&str> {
        self.value(key, true)
    }
    pub fn untranslated(&self, key: &str) -> Option<&str> {
        self.value(key, false)
    }
    pub fn boolean(&self, key: &str, fallback: bool) -> bool {
        self.read(key).map_or(fallback, |v| {
            ["true", "on", "yes"]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(v))
        })
    }
    pub fn integer(&self, key: &str, fallback: i32) -> i32 {
        let Some(text) = self.read(key) else {
            return fallback;
        };
        let s = text.trim_start();
        let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
        let count = digits.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return 0;
        }
        s[..s.len() - digits.len() + count]
            .parse()
            .unwrap_or(fallback)
    }
    pub fn list(&self, key: &str, delimiter: &str) -> Option<Vec<&str>> {
        let text = self.read(key)?;
        if delimiter.is_empty() {
            return None;
        }
        Some(if text.is_empty() {
            Vec::new()
        } else {
            text.split(delimiter).collect()
        })
    }
    pub fn is_read_only(&self) -> bool {
        self.access == Access::ReadOnly
    }
    pub fn dirty(&self) -> bool {
        self.user.text != self.saved.as_deref().unwrap_or_default()
    }
    fn editable(&self) -> io::Result<()> {
        if self.is_read_only() {
            Err(io::ErrorKind::PermissionDenied.into())
        } else {
            Ok(())
        }
    }
    pub fn write(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.editable()?;
        if key.is_empty()
            || key.trim() != key
            || key.contains(['\n', '\r', '\0', '=', '[', ']'])
            || key.starts_with('#')
            || value.contains('\0')
        {
            return Err(invalid("invalid RC entry"));
        }
        let mut line = format!("{key}={}\n", escape(value));
        let group = self.user.groups.get(&self.group);
        let existing = group
            .and_then(|g| g.entries.get(key))
            .and_then(|e| e.last_plain.clone());
        let span = if let Some(range) = existing {
            range
        } else {
            let end = if let Some(last) = group.and_then(|g| g.sections.last()) {
                last.end
            } else {
                line.insert_str(0, &format!("[{}]\n", self.group));
                self.user.text.len()
            };
            if end > 0 && !self.user.text[..end].ends_with('\n') {
                line.insert(0, '\n')
            }
            end..end
        };
        self.user.splice(&[span], &line)
    }
    pub fn write_bool(&mut self, key: &str, value: bool) -> io::Result<()> {
        self.write(key, if value { "true" } else { "false" })
    }
    pub fn write_int(&mut self, key: &str, value: i32) -> io::Result<()> {
        self.write(key, &value.to_string())
    }
    pub fn write_list(&mut self, key: &str, items: &[&str], delimiter: &str) -> io::Result<()> {
        if delimiter.is_empty() {
            return Err(invalid("empty list delimiter"));
        }
        self.write(key, &items.join(delimiter))
    }
    pub fn delete_entry(&mut self, key: &str) -> io::Result<bool> {
        self.editable()?;
        let Some(entry) = self
            .user
            .groups
            .get(&self.group)
            .and_then(|g| g.entries.get(key))
        else {
            return Ok(false);
        };
        let lines = entry.lines.clone();
        self.user.splice(&lines, "")?;
        Ok(true)
    }
    pub fn delete_group(&mut self, group: &str) -> io::Result<bool> {
        self.editable()?;
        let Some(section) = self.user.groups.get(group) else {
            return Ok(false);
        };
        let ranges = section.sections.clone();
        self.user.splice(&ranges, "")?;
        Ok(true)
    }
    pub fn rollback(&mut self) {
        self.user = Document::parse(self.saved.clone().unwrap_or_default())
    }
    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty() {
            return Ok(());
        }
        self.editable()?;
        if let Some(root) = &self.root {
            let name = self.path.strip_prefix(root).map_err(io::Error::other)?;
            ensure_parents(root, name)?;
        }
        persistence::replace(&self.path, &self.user.text, || {
            if read_file(&self.path, true)? != self.saved {
                return Err(io::Error::other("RC file changed externally"));
            }
            Ok(())
        })?;
        self.saved = Some(self.user.text.clone());
        Ok(())
    }
    pub fn close(mut self) -> io::Result<()> {
        self.flush()
    }
}

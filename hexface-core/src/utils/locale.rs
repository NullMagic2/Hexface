//! Explicit language preferences shared by RC values, paths and message
//! catalogs. No process-wide setlocale or active-domain changes.
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

/// Match a candidate against a requested locale, in that order of specificity.
pub fn locale_match(requested: &str, candidate: &str) -> u8 {
    match requested.strip_prefix(candidate) {
        Some("") => 50,
        Some(s) if s.starts_with('@') => 3,
        Some(s) if s.starts_with('.') => 2,
        Some(s) if s.starts_with('_') => 1,
        _ => 0,
    }
}
fn component(s: &str) -> bool {
    !s.is_empty() && !matches!(s, "." | "..") && !s.contains(['/', '\0'])
}

#[derive(Clone, Debug, Default)]
pub struct Languages(Vec<String>);
impl Languages {
    pub fn new(list: &str) -> Self {
        Self(
            list.split(':')
                .take_while(|s| !matches!(*s, "C" | "POSIX"))
                .filter(|s| component(s) && s.len() <= 255)
                .map(String::from)
                .collect(),
        )
    }
    pub fn from_environment() -> Self {
        ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|k| env::var(k).ok())
            .find(|s| !s.is_empty())
            .map_or_else(Self::default, |s| Self::new(&s))
    }
    /// Only the preferred language, for a text that has its own source for all others.
    pub fn first(&self) -> Self {
        Self(self.0.iter().take(1).cloned().collect())
    }
    pub fn select<'a, T>(
        &self,
        entries: impl Iterator<Item = (&'a str, &'a T)> + Clone,
    ) -> Option<&'a T> {
        for lang in &self.0 {
            let mut best = 0;
            let mut choice = None;
            for (tag, value) in entries.clone() {
                let score = locale_match(lang, tag);
                if score > best {
                    best = score;
                    choice = Some(value);
                }
            }
            if choice.is_some() {
                return choice;
            }
        }
        None
    }
    fn suffixes(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|s| {
            std::iter::once(s.as_str()).chain(
                ['.', '@', '_']
                    .into_iter()
                    .filter_map(|ch| s.split_once(ch).map(|(prefix, _)| prefix))
                    .filter(|s| component(s)),
            )
        })
    }
    fn localized(&self, path: &Path, is_dir: bool) -> PathBuf {
        if path.parent().is_some_and(|p| !p.as_os_str().is_empty()) {
            for tag in self.suffixes() {
                let mut name = path.as_os_str().to_owned();
                name.push(".");
                name.push(tag);
                let candidate = PathBuf::from(name);
                if if is_dir {
                    candidate.is_dir()
                } else {
                    candidate.is_file()
                } {
                    return candidate;
                }
            }
        }
        path.to_owned()
    }
    pub fn file(&self, path: &Path) -> PathBuf {
        self.localized(path, false)
    }
    pub fn directory(&self, path: &Path) -> PathBuf {
        self.localized(path, true)
    }

    /// Expand %F (file), %N (application), %L (full locale) and %l
    /// (locale with fallbacks) in a colon-separated search string.
    pub fn find_path(
        &self,
        paths: &str,
        file: &str,
        program: &str,
        is_dir: bool,
    ) -> Option<PathBuf> {
        let full = self.0.first().map_or("C", String::as_str);
        for template in paths.split(':') {
            for tag in self.suffixes().chain(std::iter::once("C")) {
                let mut result = String::new();
                let mut chars = template.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '%' {
                        let substitution = match chars.peek() {
                            Some('F') => Some(file),
                            Some('N') => Some(program),
                            Some('L') => Some(full),
                            Some('l') => Some(tag),
                            _ => None,
                        };
                        if let Some(value) = substitution {
                            result.push_str(value);
                            chars.next();
                            continue;
                        }
                    }
                    result.push(ch);
                }
                let path = PathBuf::from(result);
                if if is_dir {
                    path.is_dir()
                } else {
                    path.is_file()
                } {
                    return Some(path);
                }
                if !template.contains("%l") {
                    break;
                }
            }
        }
        None
    }
    pub fn textdomain(&self, domain: &str, root: &Path) -> TextDomain {
        let mut catalogs = Vec::new();
        if component(domain) {
            let mut seen = std::collections::HashSet::new();
            // Avoid loading repeated fallback catalogs for related locales.
            let mut budget = 32 * 1024 * 1024;
            for tag in self.suffixes().filter(|tag| seen.insert(*tag)) {
                let path = root
                    .join(tag)
                    .join("LC_MESSAGES")
                    .join(format!("{domain}.mo"));
                if let Some(catalog) = Catalog::open(&path, budget) {
                    budget -= catalog.data.len();
                    catalogs.push(catalog)
                }
            }
        }
        TextDomain(catalogs)
    }
}

/// Singular gettext messages. An absent, corrupt or unsupported catalog
/// falls through to the next language and finally to the original message.
pub struct TextDomain(Vec<Catalog>);
impl TextDomain {
    pub fn gettext<'a>(&'a self, message: &'a str) -> &'a str {
        self.0
            .iter()
            .find_map(|c| c.lookup(message))
            .unwrap_or(message)
    }
}
struct Catalog {
    data: Vec<u8>,
    little: bool,
    count: usize,
    original: usize,
    translated: usize,
}
impl Catalog {
    fn open(path: &Path, budget: usize) -> Option<Self> {
        let limit = budget.min(16 * 1024 * 1024);
        if !path.is_file() {
            return None;
        }
        let mut data = Vec::new();
        fs::File::open(path)
            .ok()?
            .take((limit + 1) as u64)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > limit {
            return None;
        }
        let little = match data.get(..4)? {
            [0xde, 0x12, 0x04, 0x95] => true,
            [0x95, 0x04, 0x12, 0xde] => false,
            _ => return None,
        };
        let mut c = Self {
            data,
            little,
            count: 0,
            original: 0,
            translated: 0,
        };
        if c.word(4)? >> 16 > 1 {
            return None;
        }
        c.count = c.word(8)?;
        c.original = c.word(12)?;
        c.translated = c.word(16)?;
        for table in [c.original, c.translated] {
            c.data.get(table..)?.get(..c.count.checked_mul(8)?)?;
        }
        if let Some(header) = c.lookup("") {
            let lower = header.to_ascii_lowercase();
            if let Some((_, charset)) = lower.split_once("charset=") {
                let charset = charset.split([';', ' ', '\n', '\r']).next()?;
                if !matches!(charset, "utf-8" | "utf8" | "us-ascii") {
                    return None;
                }
            }
        }
        Some(c)
    }
    fn word(&self, offset: usize) -> Option<usize> {
        let data = self.data.get(offset..)?.get(..4)?.try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(data)
        } else {
            u32::from_be_bytes(data)
        } as usize)
    }
    fn string(&self, table: usize, i: usize) -> Option<&str> {
        let entry = table + i * 8;
        let len = self.word(entry)?;
        let raw = self.data.get(self.word(entry + 4)?..)?;
        if raw.get(len) != Some(&0) {
            return None;
        }
        std::str::from_utf8(&raw[..len]).ok()?.split('\0').next()
    }
    fn lookup(&self, key: &str) -> Option<&str> {
        let (mut start, mut end) = (0, self.count);
        while start < end {
            let i = start + (end - start) / 2;
            match self.string(self.original, i)?.cmp(key) {
                std::cmp::Ordering::Less => start = i + 1,
                std::cmp::Ordering::Greater => end = i,
                std::cmp::Ordering::Equal => {
                    return self.string(self.translated, i).filter(|s| !s.is_empty());
                }
            }
        }
        None
    }
}

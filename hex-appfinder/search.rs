//! M03 search keys, split matching, title order and age-weighted launch counts.
use super::catalog::{ALL, Catalog, HISTORY};
use crate::panel_applications::ApplicationEntry;
use crate::unicode_normalization::compatibility_casefold as fold;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    time::{SystemTime, UNIX_EPOCH},
};
#[path = "pattern.rs"]
mod pattern;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub count: u32,
    pub timestamp: u64,
}
impl Usage {
    pub fn score(self, clock: u64) -> u64 {
        let n = u64::from(self.count);
        match clock.checked_sub(self.timestamp) {
            Some(0..3600) => n * 4,
            Some(3600..86400) => n * 2,
            Some(86400..604800) => n / 2,
            Some(_) => n / 4,
            None => 0,
        }
    }
    pub fn parse(line: &str) -> Option<(&str, Self)> {
        let (rest, time) = line.rsplit_once(':')?;
        let (id, count) = rest.rsplit_once(':')?;
        if !id.ends_with(".desktop") {
            return None;
        }
        Some((
            id,
            Self {
                count: count.parse().ok()?,
                timestamp: time.parse().ok()?,
            },
        ))
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Index {
    pub title: String,
    key: String,
    pub command: String,
}
impl Index {
    pub fn new(entry: &ApplicationEntry) -> Self {
        let exec = entry.exec.as_deref().unwrap_or_default();
        // The source indexes only the bytes before the first percent, even
        // for a literal %% escape. Completion may retain that literal percent.
        let prefix = exec.split('%').next().unwrap_or_default();
        let key = fold(&format!(
            "{}\n{}\n{}{}{}",
            entry.name,
            prefix,
            entry.comment,
            entry.generic_name,
            entry.keywords.replace(';', "\n")
        ));
        let mut command = String::new();
        let mut chars = exec.chars();
        while let Some(ch) = chars.next() {
            if ch == '%' && chars.next() != Some('%') {
                break;
            }
            command.push(ch);
        }
        Self {
            title: fold(&entry.name),
            key,
            command: command.trim_end().to_owned(),
        }
    }
}

// Search on scalar boundaries, never in the middle of a UTF-8 sequence. Each
// split has a case-sensitive first part and a smart-case parameter suffix.
pub struct Query {
    pub text: String,
    splits: Vec<(usize, bool)>,
    patterns: Vec<pattern::Pattern>,
    too_long: bool,
}
impl Query {
    pub fn new(raw: &str, application: bool) -> Self {
        let too_long = raw.len() > 1024;
        let text = if too_long {
            String::new()
        } else if application {
            fold(raw)
        } else {
            raw.to_owned()
        };
        let mut splits = Vec::new();
        let mut patterns = Vec::new();
        let special = text.contains(['.', '^', '$', '[', '(', '|', '?', '*', '+', '\\', '{']);
        if !too_long && text.chars().count() <= 128 {
            for i in text
                .char_indices()
                .skip(1)
                .map(|(i, _)| i)
                .chain(std::iter::once(text.len()))
            {
                let insensitive =
                    !application && !text[i..].bytes().any(|b| b.is_ascii_uppercase());
                if special && text.len() <= 96 {
                    if let Some(p) = pattern::Pattern::compile(&text[..i], &text[i..], insensitive)
                    {
                        patterns.push(p);
                    }
                } else {
                    splits.push((i, insensitive));
                }
            }
        }
        Self {
            text,
            splits,
            patterns,
            too_long,
        }
    }
    pub fn matches(&self, source: &str) -> bool {
        if self.too_long {
            return false;
        }
        if self.text.is_empty() {
            return true;
        }
        if !self.patterns.is_empty() {
            let mut budget = 200_000;
            for line in source.split('\n') {
                for p in &self.patterns {
                    if p.matches(line, &mut budget) {
                        return true;
                    }
                    if budget == 0 {
                        return false;
                    }
                }
            }
            return false;
        }
        if source.contains(&self.text) {
            return true;
        }
        for line in source.split('\n') {
            for &(at, insensitive) in &self.splits {
                let (prefix, suffix) = self.text.split_at(at);
                // The first occurrence leaves the largest possible suffix.
                let Some((_, tail)) = line.split_once(prefix) else {
                    break;
                };
                if tail.contains(suffix) || (insensitive && tail.to_lowercase().contains(suffix)) {
                    return true;
                }
            }
        }
        false
    }
}

impl Catalog {
    pub fn rank(&mut self, usage: &BTreeMap<String, Usage>, clock: u64) {
        for (id, item) in &mut self.items {
            item.score = if self.prefs.rank {
                usage.get(id).copied().unwrap_or_default().score(clock)
            } else {
                0
            };
        }
        self.order.sort_by(|a, b| {
            let x = &self.items[a];
            let y = &self.items[b];
            (Reverse(x.score), &x.index.title, a).cmp(&(Reverse(y.score), &y.index.title, b))
        });
        let mut seen = BTreeSet::new();
        self.suggestions = self
            .commands
            .iter()
            .chain(self.order.iter().map(|id| &self.items[id].index.command))
            .filter(|s| !s.is_empty() && seen.insert(*s))
            .cloned()
            .collect();
    }
    /// Identical ordering for every result presentation. Stable ties use the
    /// normalized title and desktop ID from the initial model order.
    pub fn results(&self, group: &str, raw: &str) -> Vec<String> {
        let q = Query::new(raw, group != HISTORY);
        if group == HISTORY {
            let mut rows: Vec<_> = self.commands.iter().filter(|cmd| q.matches(cmd)).collect();
            let text = fold(raw);
            rows.sort_by_cached_key(|cmd| {
                let name = fold(cmd);
                (position(&name, &text), name)
            });
            return rows.into_iter().map(|c| format!("/cmd:{c}")).collect();
        }
        let mut rows: Vec<_> = self
            .order
            .iter()
            .filter(|id| {
                let i = &self.items[*id];
                (group == ALL || i.categories.contains(group)) && q.matches(&i.index.key)
            })
            .cloned()
            .collect();
        if !raw.is_empty() {
            rows.sort_by_cached_key(|id| {
                let i = &self.items[id];
                (Reverse(i.score), position(&i.index.title, &q.text))
            });
        }
        rows
    }
}
fn position(title: &str, text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        title.rfind(text).unwrap_or(usize::MAX)
    }
}

/// Only confirmed desktop launches contribute. Preserve unrelated records and
/// leave an unreadable, oversized or linked cache alone.
pub fn record(id: &str, clock: u64) -> super::Result<()> {
    if id.contains(['\n', '\r', ':']) {
        return Ok(());
    }
    update_cache("frecency", |old| {
        let mut count = 0;
        let mut next = String::new();
        for line in old.lines() {
            if let Some((key, u)) = Usage::parse(line) {
                if key == id {
                    count = u.count;
                    continue;
                }
            }
            next.push_str(line);
            next.push('\n');
        }
        next.push_str(&format!("{id}:{}:{clock}\n", count.saturating_add(1)));
        next
    })
}

pub fn save_command(text: &str) -> super::Result<()> {
    if text.contains(['\n', '\r']) || text.trim().is_empty() {
        return Ok(());
    }
    update_cache("history", |old| {
        let mut next = format!("{text}\n");
        for line in old.lines().filter(|line| *line != text) {
            next.push_str(line);
            next.push('\n');
        }
        next
    })
}

fn update_cache(file: &str, change: impl FnOnce(&str) -> String) -> super::Result<()> {
    use crate::display_scaling::{PolicyFileLock, replace_file};
    use std::io::Write;
    let Some(path) = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))
        .map(|p| p.join("xfce4/appfinder").join(file))
    else {
        return Ok(());
    };
    let Some(_lock) = PolicyFileLock::try_acquire(&path.with_extension("lock"))? else {
        return Ok(());
    };
    let old = match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {
            String::from_utf8(crate::panel_applications::read_bounded(&path, 1024 * 1024)?)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        _ => return Ok(()),
    };
    let next = change(&old);
    if next.len() <= 1024 * 1024 {
        replace_file(&path, false, |f| {
            f.write_all(next.as_bytes())?;
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::catalog::Item;
    use super::*;

    fn item(name: &str) -> Item {
        let entry = ApplicationEntry {
            id: format!("{name}.desktop"),
            name: name.into(),
            generic_name: "Oﬃce".into(),
            keywords: "Straße;editor;".into(),
            comment: "reader".into(),
            exec: Some("start 50%% hidden %U".into()),
            visible: true,
            path: Default::default(),
            icon: None,
            categories: Default::default(),
            terminal: false,
            directory: None,
            dbus: false,
            startup_notify: false,
            prefers_non_default_gpu: false,
            actions: vec![],
        };
        Item {
            index: Index::new(&entry),
            score: 0,
            entry,
            categories: Default::default(),
        }
    }

    #[test]
    fn metadata_and_exec_boundaries() {
        let index = item("Café").index;
        for q in [
            "CAFE\u{301}",
            "office",
            "strasse",
            "EDITOR",
            "reader",
            "START 50",
        ] {
            assert!(Query::new(q, true).matches(&index.key), "{q}");
        }
        assert_eq!(index.command, "start 50% hidden");
        for q in ["hidden", "%U", "%"] {
            assert!(!Query::new(q, true).matches(&index.key));
        }
    }

    #[test]
    fn split_case_and_patterns() {
        for (q, s, expected) in [
            ("", "", true),
            ("Cé", "Café", true),
            ("cé", "Café", false),
            ("runfoo", "run --FOO", true),
            ("runFoo", "run --FOO", false),
            ("ab", "b_a", false),
            ("ab", "a\nb", false),
            ("^g[ae]t$", "get", true),
            ("(get|put)", "put", true),
            ("a[", "a[", true),
            ("[", "foo", false),
        ] {
            assert_eq!(Query::new(q, false).matches(s), expected, "{q} in {s}");
        }
        assert!(!Query::new(&"a".repeat(1025), false).matches("a"));
        assert!(!Query::new("^(a+)+b$", false).matches(&"a".repeat(4096)));
    }

    #[test]
    fn usage_thresholds_and_invalid_records() {
        let u = Usage {
            count: 11,
            timestamp: 10,
        };
        for (age, n) in [
            (0, 44),
            (3599, 44),
            (3600, 22),
            (86399, 22),
            (86400, 5),
            (604799, 5),
            (604800, 2),
        ] {
            assert_eq!(u.score(10 + age), n);
        }
        assert_eq!(u.score(9), 0);
        assert_eq!(
            Usage::parse("a.desktop:4294967295:2").unwrap().1.score(2),
            4 * u64::from(u32::MAX)
        );
        for line in [
            "a:3:2",
            "a.desktop:3:-1",
            "b.desktop:4294967296:5",
            "a.desktop::5",
        ] {
            assert!(Usage::parse(line).is_none());
        }
    }

    #[test]
    fn initial_and_filtered_ties_use_last_position() {
        let mut c = Catalog::default();
        for (id, title) in [
            ("z", "Reader Reader"),
            ("b", "Breader"),
            ("a", "Breader"),
            ("x", "A"),
        ] {
            c.items.insert(id.into(), item(title));
            c.order.push(id.into());
        }
        let counts = BTreeMap::from([
            (
                "x".into(),
                Usage {
                    count: 5,
                    timestamp: 0,
                },
            ),
            (
                "z".into(),
                Usage {
                    count: 2,
                    timestamp: 86400,
                },
            ),
        ]);
        c.rank(&counts, 86400);
        assert_eq!(c.results(ALL, ""), ["x", "a", "b", "z"]);
        assert_eq!(c.results(ALL, "reader"), ["a", "b", "z", "x"]);
        c.prefs.rank = true;
        c.rank(&counts, 86400);
        assert_eq!(c.order, ["z", "x", "a", "b"]);
        assert_eq!(c.results(ALL, "reader"), ["z", "x", "a", "b"]);
        assert_eq!(c.suggestions, ["start 50% hidden"]);
    }
}

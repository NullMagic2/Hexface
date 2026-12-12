//! Private XDG stores and desktop overrides. A confirmed operation applies
//! only to the file the user saw. The collector remains the source of UI state.
use super::{
    Result,
    search::{Usage, pattern::Pattern},
};
use crate::display_scaling::{PolicyFileLock, replace_file};
use crate::panel_applications::{ApplicationEntry, MAX_ENTRIES, MAX_ENTRY_BYTES, desktop_path};
use crate::session_manager::{open_data_directory, rewrite_desktop_entry};
use crate::uri_launcher::DesktopDirectories;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINE: usize = 4096;
const NOFOLLOW_NONBLOCK: i32 = 0x20000 | 0x800;
fn root(key: &str, fallback: &str) -> Result<PathBuf> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(fallback))
        })
        .ok_or_else(|| "No user directory for finder data".into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    device: u64,
    inode: u64,
    uid: u32,
    mode: u32,
    changed: (i64, i64),
    bytes: Vec<u8>,
}
fn version(path: &Path, limit: usize) -> Result<Option<Version>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let before = file.metadata()?;
    if !before.is_file() || before.len() > limit as u64 || before.nlink() != 1 {
        return Err("Expected a regular file with one link within the finder size limit".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    let m = file.metadata()?;
    if bytes.len() > limit
        || before.len() != bytes.len() as u64
        || (before.ctime(), before.ctime_nsec()) != (m.ctime(), m.ctime_nsec())
    {
        return Err("File changed while it was being read".into());
    }
    Ok(Some(Version {
        device: m.dev(),
        inode: m.ino(),
        uid: m.uid(),
        mode: m.mode(),
        changed: (m.ctime(), m.ctime_nsec()),
        bytes,
    }))
}

struct LocalFile {
    _lock: PolicyFileLock,
    dir: File,
    path: PathBuf,
}
impl LocalFile {
    fn lock(path: &Path, create: bool) -> Result<Self> {
        let dir = open_data_directory(path.parent().ok_or("Missing parent")?, create)?;
        let name = path.file_name().ok_or("Missing filename")?;
        let anchor = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let path = anchor.join(name);
        let meta = dir.metadata()?;
        if meta.uid() != fs::metadata("/proc/self")?.uid() || meta.permissions().readonly() {
            return Err("This directory is not writable by its owner".into());
        }
        let lock = PolicyFileLock::try_acquire(&anchor.join(".hex-appfinder.lock"))?
            .ok_or("Finder data is busy. Try again.")?;
        Ok(Self {
            _lock: lock,
            dir,
            path,
        })
    }
    fn verify(&self, expected: Option<&Version>) -> Result<()> {
        if version(&self.path, MAX_BYTES)?.as_ref() != expected {
            return Err("The file has changed. Review it and try again.".into());
        }
        if let Some(old) = expected {
            if old.uid != self.dir.metadata()?.uid() || old.mode & 0o200 == 0 {
                return Err("This file is not a writable user file".into());
            }
        }
        Ok(())
    }
    fn publish(&self, old: Option<&Version>, bytes: &[u8], desktop: bool) -> Result<()> {
        let limit = if desktop { MAX_ENTRY_BYTES } else { MAX_BYTES };
        if bytes.len() > limit {
            return Err("Finder data exceeds its size limit".into());
        }
        self.verify(old)?;
        replace_file(&self.path, false, |f| {
            f.write_all(bytes)?;
            if desktop {
                if let Some(old) = old {
                    f.set_permissions(fs::Permissions::from_mode(old.mode & 0o777))?;
                }
            }
            self.verify(old)
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(())
        })?;
        Ok(())
    }
    fn remove(&self, expected: &Version) -> Result<()> {
        self.verify(Some(expected))?;
        fs::remove_file(&self.path)?;
        self.dir.sync_all()?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Records {
    History,
    Bookmarks,
    Usage,
}
impl Records {
    fn path(self) -> Result<PathBuf> {
        let (base, name) = match self {
            Self::History => (root("XDG_CACHE_HOME", ".cache")?, "history"),
            Self::Bookmarks => (root("XDG_CONFIG_HOME", ".config")?, "bookmarks"),
            Self::Usage => (root("XDG_CACHE_HOME", ".cache")?, "frecency"),
        };
        Ok(base.join("xfce4/appfinder").join(name))
    }
    pub fn lines(self) -> Vec<String> {
        self.path()
            .and_then(|p| version(&p, MAX_BYTES))
            .ok()
            .flatten()
            .map(|v| {
                valid_lines(&v.bytes)
                    .take(MAX_ENTRIES)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
    fn update(self, change: impl FnOnce(&[u8]) -> Result<Vec<u8>>) -> Result<()> {
        let file = LocalFile::lock(&self.path()?, true)?;
        let old = version(&file.path, MAX_BYTES)?;
        let data = old.as_ref().map(|o| o.bytes.as_slice()).unwrap_or_default();
        let next = change(data)?;
        if next != data {
            file.publish(old.as_ref(), &next, false)?;
        }
        Ok(())
    }
}
fn valid_lines(data: &[u8]) -> impl Iterator<Item = &str> {
    data.split(|b| *b == b'\n')
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .filter(|s| !s.trim().is_empty() && s.len() <= MAX_LINE && !s.contains(['\0', '\r']))
}
fn unique_lines<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for line in lines {
        if !seen.insert(line) {
            continue;
        }
        if seen.len() > MAX_ENTRIES || out.len() + line.len() + 1 > MAX_BYTES {
            break;
        }
        out.extend(line.as_bytes());
        out.push(b'\n');
    }
    out
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct HistoryPolicy {
    disabled: bool,
    rules: Option<Vec<(bool, String, bool)>>,
}
impl HistoryPolicy {
    pub fn read(c: &XfconfChannel) -> Self {
        let disabled = matches!(c.cached("/save-history"), Some(V::Bool(false)));
        let rules = if let Some(V::Array(ids)) = c.cached("/actions") {
            let mut rules = Vec::new();
            for key in ids.iter().take(MAX_ENTRIES) {
                let V::I32(id) = key else { continue };
                let get = |field: &str| c.cached(&format!("/actions/action-{id}/{field}"));
                let regex = match get("type") {
                    Some(V::I32(1)) => true,
                    Some(V::I32(0)) | None => false,
                    _ => continue,
                };
                let (Some(V::String(pattern)), Some(V::String(command))) =
                    (get("pattern"), get("command"))
                else {
                    continue;
                };
                if !pattern.is_empty() && !command.is_empty() {
                    rules.push((
                        regex,
                        pattern.clone(),
                        matches!(get("save"), Some(V::Bool(true))),
                    ));
                }
            }
            rules.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
            Some(rules)
        } else {
            None
        };
        Self { disabled, rules }
    }
    // Only the save decision belongs here. Substitutions and the rule editor
    // belong to the custom actions milestone.
    fn saves(&self, text: &str) -> bool {
        if self.disabled {
            return false;
        }
        let Some(rules) = &self.rules else {
            return !["file://", "http://", "https://", "!w", "#", "/"]
                .iter()
                .any(|prefix| text.starts_with(prefix));
        };
        let mut budget = 100_000;
        for (regex, pattern, save) in rules {
            let matched = if *regex {
                if pattern.len() > MAX_LINE {
                    return false;
                }
                let Some(re) = Pattern::compile("^", pattern, false) else {
                    continue;
                };
                let matches = re.matches(text, &mut budget);
                if budget == 0 {
                    return false;
                }
                matches
            } else {
                text.starts_with(pattern)
            };
            if matched {
                return *save;
            }
        }
        true
    }
}
pub fn save_command(text: &str, policy: &HistoryPolicy) -> Result<()> {
    if text.len() <= MAX_LINE
        && !text.trim().is_empty()
        && !text.contains(['\n', '\r', '\0'])
        && policy.saves(text)
    {
        Records::History
            .update(|data| Ok(unique_lines(std::iter::once(text).chain(valid_lines(data)))))?;
    }
    Ok(())
}
pub fn observe_history() -> Result<Version> {
    version(&Records::History.path()?, MAX_BYTES)?
        .ok_or_else(|| "History has already been cleared".into())
}
pub fn clear_history(expected: &Version) -> Result<()> {
    LocalFile::lock(&Records::History.path()?, false)?.remove(expected)
}
pub fn bookmark(id: &str, add: bool) -> Result<()> {
    if !id.ends_with(".desktop") || id.len() > MAX_LINE || id.contains(['\n', '\r', '/', '\0']) {
        return Err("Invalid desktop ID".into());
    }
    Records::Bookmarks.update(|data| {
        let mut entries: BTreeSet<_> = valid_lines(data)
            .filter(|s| s.ends_with(".desktop") && !s.contains('/'))
            .collect();
        if add {
            entries.insert(id);
        } else {
            entries.remove(id);
        }
        if entries.len() > MAX_ENTRIES {
            return Err("Bookmark limit reached".into());
        }
        let mut next = Vec::new();
        for line in entries {
            next.extend(line.as_bytes());
            next.push(b'\n');
        }
        Ok(next)
    })
}

/// Record a successful spawn, independent of whether sorting by usage is on.
/// Preserve unrelated and malformed records byte-for-byte.
pub fn record(id: &str, clock: u64) -> Result<()> {
    if !id.ends_with(".desktop") || id.contains(['\n', '\r', '\0']) {
        return Err("Invalid desktop ID".into());
    }
    Records::Usage.update(|old| Ok(increment(old, id, clock)))
}
fn increment(old: &[u8], id: &str, clock: u64) -> Vec<u8> {
    let mut count = 0;
    let mut next = Vec::new();
    for raw in old.split_inclusive(|b| *b == b'\n') {
        if let Some((key, u)) = std::str::from_utf8(raw)
            .ok()
            .and_then(|s| Usage::parse(s.trim_end_matches(['\r', '\n'])))
        {
            if key == id {
                count = u.count;
                continue;
            }
        }
        next.extend(raw);
    }
    if !next.is_empty() && !next.ends_with(b"\n") {
        next.push(b'\n');
    }
    next.extend(format!("{id}:{}:{clock}\n", count.saturating_add(1)).bytes());
    next
}

/// The confirmation owns both versions. Replacing even a byte-identical
/// launcher while its menu is open invalidates the pending operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherFile {
    pub source: PathBuf,
    pub local: PathBuf,
    original: Version,
    fallback: Option<(PathBuf, Version)>,
}
impl LauncherFile {
    pub fn observe(entry: &ApplicationEntry, dirs: &DesktopDirectories) -> Result<Self> {
        let user = root("XDG_DATA_HOME", ".local/share")?.join("applications");
        if entry.id.contains(['/', '\0', '\r', '\n'])
            || !entry.id.ends_with(".desktop")
            || !entry.path.is_absolute()
            || dirs.data.first().map(|d| d.join("applications")).as_ref() != Some(&user)
        {
            return Err("Cannot identify the user's application directory".into());
        }
        let system: Vec<_> = dirs
            .data
            .iter()
            .skip(1)
            .map(|p| p.join("applications"))
            .collect();
        if system
            .iter()
            .any(|p| user.starts_with(p) || p.starts_with(&user))
            || user.starts_with("/usr/share/applications")
            || user.starts_with("/usr/local/share/applications")
        {
            return Err("The user applications directory overlaps a system directory".into());
        }
        let local_path = desktop_path(std::slice::from_ref(&user), &entry.id)?;
        let lower = desktop_path(&system, &entry.id)?;
        let custom = entry.path.starts_with(&user);
        if local_path
            .as_ref()
            .or(lower.as_ref())
            .is_some_and(|p| p != &entry.path)
            || custom && local_path.is_none()
        {
            return Err("The effective desktop file changed. Refresh the selection.".into());
        }
        let relative = std::iter::once(&user)
            .chain(&system)
            .find_map(|p| entry.path.strip_prefix(p).ok())
            .unwrap_or(Path::new(&entry.id));
        if relative
            .components()
            .any(|p| !matches!(p, std::path::Component::Normal(_)))
            || relative
                .to_str()
                .is_none_or(|s| s.replace('/', "-") != entry.id)
        {
            return Err("Desktop file path does not match its ID".into());
        }
        let local = user.join(relative);
        let original = version(&entry.path, MAX_ENTRY_BYTES)?.ok_or("Desktop file was removed")?;
        if custom && original.uid != fs::metadata("/proc/self")?.uid() {
            return Err("Desktop file is not user-owned".into());
        }
        let languages = crate::localization::MessageLanguages::from_environment()
            .map(|l| l.names().to_vec())
            .unwrap_or_default();
        let mut current =
            ApplicationEntry::read(&entry.id, &entry.path, &dirs.desktops, &languages)?
                .ok_or("Desktop file no longer available")?;
        // The catalog also accepts Xfce/Hexface compatibility aliases.
        current.visible = entry.visible;
        if &current != entry {
            return Err("Desktop file changed. Review the new entry.".into());
        }
        let fallback = if custom {
            if let Some(path) = lower {
                let snapshot =
                    version(&path, MAX_ENTRY_BYTES)?.ok_or("System launcher was removed")?;
                Some((path, snapshot))
            } else {
                None
            }
        } else {
            None
        };
        Ok(Self {
            source: entry.path.clone(),
            local,
            original,
            fallback,
        })
    }
    pub fn can_revert(&self) -> bool {
        self.local == self.source && self.fallback.is_some()
    }
    pub fn check(&self, entry: &ApplicationEntry, dirs: &DesktopDirectories) -> Result<()> {
        if &Self::observe(entry, dirs)? != self {
            return Err("The launcher changed. Review it and try again.".into());
        }
        Ok(())
    }
    pub fn revert(&self, entry: &ApplicationEntry, dirs: &DesktopDirectories) -> Result<()> {
        if !self.can_revert() {
            return Err("Only a user override can be reverted".into());
        }
        let local = LocalFile::lock(&self.local, false)?;
        self.check(entry, dirs)?;
        local.remove(&self.original)
    }
    pub fn hide(&self, entry: &ApplicationEntry, dirs: &DesktopDirectories) -> Result<()> {
        let local = LocalFile::lock(&self.local, true)?;
        self.check(entry, dirs)?;
        if self.source == self.local {
            let data = rewrite_desktop_entry(
                std::str::from_utf8(&self.original.bytes)?,
                &BTreeMap::from([("Hidden", "true".to_owned())]),
            )?;
            local.publish(Some(&self.original), data.as_bytes(), true)
        } else {
            local.publish(None, b"[Desktop Entry]\nHidden=true\n", true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_recovery_preserves_text_and_applies_save_policy() {
        assert_eq!(
            unique_lines(valid_lines(b"  run 'x y' \r\nbad\xff\nok\nok\nx\0y\nlast")),
            b"  run 'x y' \nok\nlast\n"
        );
        let policy = HistoryPolicy {
            disabled: false,
            rules: Some(vec![
                (false, "private".into(), false),
                (true, "^record .*secret".into(), false),
            ]),
        };
        assert!(!policy.saves("private command"));
        assert!(!policy.saves("record my secret"));
        assert!(policy.saves("record text"));
        assert!(
            !HistoryPolicy {
                disabled: true,
                ..Default::default()
            }
            .saves("record text")
        );
    }
    #[test]
    fn usage_preserves_other_ids_and_counts_only_one_increment() {
        let initial = b"other.desktop:2:3\nbroken\xff\nold.desktop:2:12\nold.desktop:5:20\n";
        let next = increment(initial, "old.desktop", 111);
        assert_eq!(next, b"other.desktop:2:3\nbroken\xff\nold.desktop:6:111\n");
        let restored = Usage::parse(valid_lines(&next).last().unwrap()).unwrap().1;
        assert_eq!(restored.score(112), 24);
        assert_eq!(
            increment(b"old.desktop:4294967295:1", "old.desktop", 123),
            b"old.desktop:4294967295:123\n"
        );
    }
}

//! Module: hexface.panel_menus
//! Purpose: Validate directory/window menu preferences and resolve fresh, bounded selections.
//! Created: 2026-12-07
//! Architecture: Filesystem identities and immutable desktop snapshots own membership checks;
//! native adapters present the result using installed SDK menus and dispatch services.

use crate::desktop_shell::{DesktopSnapshot, DesktopTask};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const MAX_DIRECTORY_ITEMS: usize = 256;
pub const MAX_DIRECTORY_DEPTH: usize = 5;
const MAX_TEXT: usize = 4096;
const MAX_PATTERNS: usize = 32;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectorySettings {
    pub base: PathBuf,
    pub hidden: bool,
    pub pattern: String,
}
impl Default for DirectorySettings {
    fn default() -> Self {
        Self {
            base: std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| "/".into()),
            hidden: false,
            pattern: String::new(),
        }
    }
}
impl DirectorySettings {
    pub fn validate(&self) -> io::Result<()> {
        if !self.base.is_absolute()
            || self.base.as_os_str().len() > MAX_TEXT
            || self.pattern.len() > MAX_TEXT
            || self.pattern.contains('\0')
            || self.pattern.split(';').count() > MAX_PATTERNS
        {
            return Err(invalid("directory menu settings"));
        }
        Ok(())
    }
    pub fn value(&self) -> Value {
        json!({"base":self.base,"hidden":self.hidden,"pattern":self.pattern})
    }
    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(v, &["base", "hidden", "pattern"])?;
        let s = Self {
            base: PathBuf::from(text(v, "base")?),
            hidden: flag(v, "hidden")?,
            pattern: text(v, "pattern")?,
        };
        s.validate()?;
        Ok(s)
    }
    pub fn matches(&self, name: &str, directory: bool) -> bool {
        (self.hidden || !name.starts_with('.'))
            && (directory
                || self
                    .pattern
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .any(|p| glob(p, name)))
    }
}
// Upstream GPatternSpec uses whole-name * and ? patterns; two rows bound matching storage.
pub fn glob(pattern: &str, name: &str) -> bool {
    let chars = name.chars().collect::<Vec<_>>();
    let mut row = vec![false; chars.len() + 1];
    row[0] = true;
    for p in pattern.chars() {
        let mut next = vec![false; row.len()];
        if p == '*' {
            next[0] = row[0];
        }
        for (i, c) in chars.iter().enumerate() {
            next[i + 1] = if p == '*' {
                row[i + 1] || next[i]
            } else {
                row[i] && (p == '?' || p == *c)
            };
        }
        row = next;
    }
    row[chars.len()]
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryEntry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
    pub target: PathBuf,
    pub device: u64,
    pub inode: u64,
}
impl DirectoryEntry {
    pub fn observe(path: &Path) -> io::Result<Self> {
        let m = std::fs::metadata(path)?;
        if !(m.is_file() || m.is_dir()) {
            return Err(invalid("not a regular file or directory"));
        }
        Ok(Self {
            path: path.into(),
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            directory: m.is_dir(),
            target: std::fs::canonicalize(path)?,
            device: m.dev(),
            inode: m.ino(),
        })
    }
    pub fn current(&self) -> io::Result<()> {
        let now = Self::observe(&self.path)?;
        if now.target != self.target
            || now.device != self.device
            || now.inode != self.inode
            || now.directory != self.directory
        {
            return Err(invalid("File changed while its menu was open"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct DirectoryListing {
    pub directory: DirectoryEntry,
    pub entries: Vec<DirectoryEntry>,
    pub truncated: bool,
}
pub fn list_directory(path: &Path, settings: &DirectorySettings) -> io::Result<DirectoryListing> {
    settings.validate()?;
    let directory = DirectoryEntry::observe(path)?;
    if !directory.directory {
        return Err(invalid("Not a directory"));
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    for (scanned, entry) in std::fs::read_dir(path)?.enumerate() {
        if scanned >= MAX_DIRECTORY_ITEMS {
            truncated = true;
            break;
        }
        let entry = entry?;
        if let Ok(item) = DirectoryEntry::observe(&entry.path()) {
            if settings.matches(&item.name, item.directory) {
                entries.push(item);
            }
        }
    }
    entries.sort_by_key(|e| {
        (
            !e.directory,
            !e.name.starts_with('.'),
            e.name.to_lowercase(),
            e.name.clone(),
        )
    });
    directory.current()?;
    Ok(DirectoryListing {
        directory,
        entries,
        truncated,
    })
}
pub fn validate_selection(
    root: &DirectoryEntry,
    entry: &DirectoryEntry,
    settings: &DirectorySettings,
) -> io::Result<()> {
    root.current()?;
    entry.current()?;
    if !entry.path.starts_with(&root.path)
        || (!settings.matches(&entry.name, entry.directory) && entry.path != root.path)
    {
        return Err(invalid("File no longer belongs to this directory menu"));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowMenuSettings {
    pub all_workspaces: bool,
    pub workspace_names: bool,
    pub urgent: bool,
}
impl Default for WindowMenuSettings {
    fn default() -> Self {
        Self {
            all_workspaces: false,
            workspace_names: true,
            urgent: true,
        }
    }
}
impl WindowMenuSettings {
    pub fn value(&self) -> Value {
        json!({"all_workspaces":self.all_workspaces,"workspace_names":self.workspace_names,"urgent":self.urgent})
    }
    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(v, &["all_workspaces", "workspace_names", "urgent"])?;
        Ok(Self {
            all_workspaces: flag(v, "all_workspaces")?,
            workspace_names: flag(v, "workspace_names")?,
            urgent: flag(v, "urgent")?,
        })
    }
    pub fn includes(
        &self,
        task: &DesktopTask,
        scene: &DesktopSnapshot,
        urgent: &BTreeSet<u32>,
    ) -> bool {
        self.all_workspaces
            || task.workspace.is_none_or(|w| w == scene.workspace)
            || (self.urgent && urgent.contains(&task.window))
    }
    pub fn windows<'a>(
        &self,
        scene: &'a DesktopSnapshot,
        urgent: &BTreeSet<u32>,
    ) -> Vec<&'a DesktopTask> {
        scene
            .tasks
            .iter()
            .filter(|t| self.includes(t, scene, urgent))
            .collect()
    }
}
fn text(v: &Value, k: &str) -> io::Result<String> {
    v[k].as_str()
        .filter(|s| s.len() <= MAX_TEXT && !s.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(|| invalid("menu text"))
}
fn flag(v: &Value, k: &str) -> io::Result<bool> {
    v[k].as_bool().ok_or_else(|| invalid("menu boolean"))
}
fn fields(v: &Value, keys: &[&str]) -> io::Result<()> {
    if v.as_object()
        .is_none_or(|o| o.len() != keys.len() || o.keys().any(|k| !keys.contains(&k.as_str())))
    {
        return Err(invalid("menu settings fields"));
    }
    Ok(())
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

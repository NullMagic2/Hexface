//! Rename plans keep the original identity, current location and requested name separate.
use super::*;
use crate::jobs::{Target, child};
use std::collections::BTreeSet;

fn bad(text: &str) -> io::Error {
    io::Error::other(text)
}
#[derive(Clone, Debug)]
pub struct Item {
    pub original: PathBuf,
    pub current: Target,
    pub proposed: PathBuf,
    pub conflict: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Batch {
    pub rows: Vec<Item>,
    pub rule: String,
}
fn number(v: Option<&str>) -> io::Result<usize> {
    v.and_then(|n| n.parse().ok())
        .filter(|n| *n <= 1_000_000)
        .ok_or_else(|| bad("Expected a nonnegative number up to 1000000"))
}
fn pos(text: &str, n: usize) -> io::Result<usize> {
    text.char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .nth(n)
        .ok_or_else(|| bad("Position outside name"))
}
pub fn transform(rule: &str, path: &Path, index: usize) -> io::Result<String> {
    let name = path
        .file_stem()
        .and_then(OsStr::to_str)
        .ok_or_else(|| bad("Rule needs a UTF-8 name"))?;
    let directory = path.symlink_metadata()?.is_dir();
    let name = if directory {
        path.file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| bad("Invalid directory name"))?
    } else {
        name
    };
    if rule.len() > 1024 {
        return Err(bad("Rename rule too long"));
    }
    let (op, args) = rule.split_once(' ').unwrap_or((rule, ""));
    let mut fields = args.splitn(3, ' ');
    let mut new = match op {
        "lower" if args.is_empty() => name.to_lowercase(),
        "upper" if args.is_empty() => name.to_uppercase(),
        "title" if args.is_empty() => {
            let mut start = true;
            name.chars()
                .map(|c| {
                    let next = if start {
                        c.to_uppercase().to_string()
                    } else {
                        c.to_lowercase().to_string()
                    };
                    start = !c.is_alphanumeric();
                    next
                })
                .collect()
        }
        "number" => {
            let start = number(fields.next())?;
            let width = number(fields.next())?;
            if width > 12 {
                return Err(bad("Number width must be at most 12"));
            }
            let prefix = fields.next().unwrap_or(name);
            format!(
                "{prefix}{:0width$}",
                start
                    .checked_add(index)
                    .ok_or_else(|| bad("Sequence overflow"))?
            )
        }
        "date" if args.is_empty() => {
            let t = path
                .symlink_metadata()?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| bad("Unsupported date"))?;
            format!("{}-{name}", &crate::view::utc(t.as_secs())[..10])
        }
        "insert" => {
            let (n, text) = args
                .split_once(' ')
                .ok_or_else(|| bad("Use insert POSITION TEXT"))?;
            let mut v = name.to_owned();
            v.insert_str(pos(name, number(Some(n))?)?, text);
            v
        }
        "remove" => {
            let n = number(fields.next())?;
            let count = number(fields.next())?;
            if fields.next().is_some() || count == 0 {
                return Err(bad("Use remove START COUNT"));
            }
            let mut v = name.to_owned();
            v.replace_range(pos(name, n)?..pos(name, n + count)?, "");
            v
        }
        "replace" => {
            let (old, new) = args
                .split_once("=>")
                .filter(|(old, _)| !old.is_empty())
                .ok_or_else(|| bad("Use replace OLD=>NEW with a non-empty literal"))?;
            name.replace(old, new)
        }
        _ => return Err(bad("Unknown rename rule")),
    };
    if new.is_empty() {
        return Err(bad("Empty name"));
    }
    if !directory && let Some(ext) = path.extension() {
        new.push('.');
        new.push_str(ext.to_str().ok_or_else(|| bad("Invalid extension"))?)
    }
    Ok(new)
}
impl Batch {
    pub fn new(items: Vec<Target>) -> io::Result<Self> {
        if items.is_empty() || items.len() > 4096 {
            return Err(bad("Select 1 to 4096 items"));
        }
        let mut seen = BTreeSet::new();
        for item in &items {
            if !seen.insert(item.path.clone()) || item.path.parent() != items[0].path.parent() {
                return Err(bad("Choose distinct items in one folder"));
            }
        }
        Ok(Self {
            rows: items
                .into_iter()
                .map(|current| Item {
                    original: current.path.clone(),
                    proposed: current.path.clone(),
                    current,
                    conflict: None,
                })
                .collect(),
            rule: String::new(),
        })
    }
    pub fn preview(&mut self, rule: &str) {
        self.rule = rule.into();
        for (i, row) in self.rows.iter_mut().enumerate() {
            match transform(rule, &row.original, i) {
                Ok(name) if !name.contains('/') => row.proposed = row.original.with_file_name(name),
                Ok(_) => {
                    row.conflict = Some("Invalid file name".into());
                    row.proposed = PathBuf::new();
                    continue;
                }
                Err(e) => {
                    row.conflict = Some(e.to_string());
                    row.proposed = PathBuf::new();
                    continue;
                }
            }
            row.conflict = None;
            if let Some(name) = row.proposed.file_name() {
                if row.proposed.parent() != row.original.parent()
                    || name.len() > 255
                    || child(row.original.parent().unwrap_or(Path::new("/")), name).is_err()
                {
                    row.conflict = Some("Invalid file name".into());
                }
            } else {
                row.conflict = Some("Invalid file name".into())
            }
        }
        self.validate()
    }
    pub fn edit(&mut self, i: usize, name: &str) -> io::Result<()> {
        let row = self.rows.get_mut(i).ok_or_else(|| bad("Unknown row"))?;
        if name.len() > 255 {
            return Err(bad("File name too long"));
        }
        row.proposed = child(
            row.original.parent().ok_or_else(|| bad("No parent"))?,
            name.as_ref(),
        )?;
        row.conflict = None;
        self.validate();
        Ok(())
    }
    /// Append the entire drop or leave the existing plan untouched.
    pub fn append(&mut self, items: Vec<Target>) -> io::Result<()> {
        if items.is_empty() {
            return Err(bad("Select files to add"));
        }
        for item in &items {
            item.check()?;
        }
        let mut combined = Self::new(
            self.rows
                .iter()
                .map(|r| r.current.clone())
                .chain(items)
                .collect(),
        )?;
        combined.preview(&self.rule);
        for (new, old) in combined.rows.iter_mut().zip(&self.rows) {
            *new = old.clone()
        }
        combined.validate();
        *self = combined;
        Ok(())
    }
    pub fn reorder(&mut self, i: usize, j: usize) {
        if i < self.rows.len() && j < self.rows.len() {
            let row = self.rows.remove(i);
            self.rows.insert(j, row);
            if !self.rule.is_empty() {
                self.preview(&self.rule.clone())
            }
        }
    }
    fn validate(&mut self) {
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        let originals = self
            .rows
            .iter()
            .map(|r| r.original.clone())
            .collect::<BTreeSet<_>>();
        for row in &self.rows {
            if !seen.insert(row.proposed.clone()) {
                duplicates.insert(row.proposed.clone());
            }
        }
        for row in &mut self.rows {
            if row.proposed.as_os_str().is_empty()
                || row.conflict.as_deref() == Some("Invalid file name")
            {
                continue;
            }
            row.conflict = if duplicates.contains(&row.proposed) {
                Some("Duplicate output".into())
            } else if row.current.check().is_err() {
                Some("Source changed".into())
            } else if !originals.contains(&row.proposed) && row.proposed.symlink_metadata().is_ok()
            {
                Some("Name occupied".into())
            } else {
                None
            }
        }
    }
    pub fn ready(&self) -> bool {
        self.rows.iter().all(|r| r.conflict.is_none())
            && self.rows.iter().any(|r| r.original != r.proposed)
    }
    pub(crate) fn execute(
        &mut self,
        rollback: bool,
        mut checkpoint: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if !rollback && !self.ready() {
            return Err(bad("Resolve preview conflicts first"));
        }
        let goals = self
            .rows
            .iter()
            .map(|r| {
                if rollback {
                    r.original.clone()
                } else {
                    r.proposed.clone()
                }
            })
            .collect::<Vec<_>>();
        let mut pending = (0..self.rows.len())
            .filter(|&i| self.rows[i].current.path != goals[i])
            .collect::<BTreeSet<_>>();
        let mut occupied = self
            .rows
            .iter()
            .map(|r| r.current.path.clone())
            .collect::<BTreeSet<_>>();
        while let Some(&first) = pending.first() {
            let free = pending
                .iter()
                .find(|&&i| !occupied.contains(&goals[i]))
                .copied();
            let i = free.unwrap_or(first);
            let row = &mut self.rows[i];
            checkpoint(&row.current.path)?;
            row.current.check()?;
            // Break cycles with a private no-clobber name in the same directory.
            let dest = if free.is_some() {
                goals[i].clone()
            } else {
                (0..1000)
                    .map(|n| {
                        row.current.path.with_file_name(format!(
                            ".hexface-rename-{}-{i}-{n}",
                            std::process::id()
                        ))
                    })
                    .find(|p| {
                        !goals.contains(p)
                            && p.symlink_metadata()
                                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                    })
                    .ok_or_else(|| bad("No staging name"))?
            };
            crate::jobs::rename(&row.current.path, &dest, false)
                .map_err(|e| io::Error::other(format!("{} — {e}", dest.display())))?;
            occupied.remove(&row.current.path);
            occupied.insert(dest.clone());
            row.current.path = dest;
            let updated = Target::new(&row.current.path)?;
            if (updated.stamp.dev, updated.stamp.ino)
                != (row.current.stamp.dev, row.current.stamp.ino)
            {
                return Err(bad("Renamed item changed"));
            }
            row.current = updated;
            if free.is_some() {
                pending.remove(&i);
            }
        }
        Ok(())
    }
}

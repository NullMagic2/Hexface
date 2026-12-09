//! Module: hexface.default_applications
//! Purpose: Edit user MIME defaults and preferred browser/mail/file-manager associations.
//! Created: 2026-12-07
//! Architecture: Installed SDK registries own fresh lookup/launch and MIME resolution. Rust
//! owns bounded, stale-checked user mimeapps.list edits, including higher desktop-specific
//! overrides. Comments, unknown groups and unrelated types survive; system files are read-only.
//! File order follows the freedesktop MIME Apps specification; multi-file failures are reported
//! and attempt compare-before-restore rather than claiming a cross-file atomic transaction.
use crate::display_scaling::PolicyFileLock;
use crate::panel_applications::{ApplicationCatalog, find_program, parse_exec};
use crate::uri_launcher::{DesktopAppRegistry, DesktopApplication, DesktopDirectories};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_TYPES: usize = 16;
const MAX_MIME: usize = 255;
const MAX_DESKTOPS: usize = 16;
const DEFAULTS: &str = "Default Applications";
const ADDED: &str = "Added Associations";
const REMOVED: &str = "Removed Associations";
const MIMEAPPS: &str = "mimeapps.list";
pub const PREFERRED: &[(&str, &[&str])] = &[
    (
        "Web browser",
        &[
            "x-scheme-handler/http",
            "x-scheme-handler/https",
            "text/html",
        ],
    ),
    (
        "Mail reader",
        &["x-scheme-handler/mailto", "message/rfc822"],
    ),
    ("File manager", &["inode/directory"]),
];
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn validate_mime(mime: &str) -> io::Result<()> {
    let Some((major, sub)) = mime.split_once('/') else {
        return Err(invalid("Enter a MIME type such as text/plain"));
    };
    if mime.len() > MAX_MIME
        || major.is_empty()
        || sub.is_empty()
        || !mime
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-/".contains(&b))
        || sub.contains('/')
    {
        return Err(invalid("Invalid MIME type"));
    }
    Ok(())
}

fn replace_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Association output limit"));
    }
    crate::display_scaling::replace_file(path, false, |file| {
        file.write_all(bytes)?;
        Ok(())
    })
    .map_err(io::Error::other)
}

fn read_file(path: &Path) -> io::Result<Option<String>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_BYTES {
        return Err(invalid("Association file must be a bounded regular file"));
    }
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_BYTES || text.contains('\0') {
        return Err(invalid("Invalid association file"));
    }
    validate_document(&text)?;
    Ok(Some(text))
}

fn validate_document(text: &str) -> io::Result<()> {
    let mut group = String::new();
    let mut groups = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'))
    {
        if line.starts_with('[') {
            if !line.ends_with(']') || !groups.insert(line.to_string()) {
                return Err(invalid(
                    "Ambiguous association section; repair it before editing",
                ));
            }
            group = line.to_string();
        } else if let Some((key, _)) = line.split_once('=') {
            if !keys.insert((group.clone(), key.trim().to_string())) {
                return Err(invalid(
                    "Duplicate association key; repair it before editing",
                ));
            }
        } else {
            return Err(invalid(
                "Malformed association file; existing bytes were preserved",
            ));
        }
    }
    Ok(())
}

fn list(text: &str, group: &str, key: &str) -> Vec<String> {
    let mut selected = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            selected = trimmed == format!("[{group}]");
        } else if selected {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim() == key {
                    return value
                        .split(';')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

fn set(text: &str, group: &str, key: &str, value: Option<&[String]>) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let header = format!("[{group}]");
    let start = lines.iter().position(|l| l.trim() == header);
    if let Some(start) = start {
        let end = lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, l)| l.trim_start().starts_with('['))
            .map_or(lines.len(), |(i, _)| i);
        let position = (start + 1..end).find(|i| {
            lines[*i]
                .split_once('=')
                .is_some_and(|(name, _)| name.trim() == key)
        });
        match (position, value) {
            (Some(i), Some(v)) => lines[i] = format!("{key}={};", v.join(";")),
            (Some(i), None) => {
                lines.remove(i);
            }
            (None, Some(v)) => lines.insert(end, format!("{key}={};", v.join(";"))),
            _ => return text.into(),
        }
    } else if let Some(v) = value {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(header);
        lines.push(format!("{key}={};", v.join(";")));
    } else {
        return text.into();
    }
    format!("{}\n", lines.join("\n"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssociationObservation {
    pub types: Vec<String>,
    pub current: BTreeMap<String, Option<String>>,
    pub applications: Vec<DesktopApplication>,
    files: BTreeMap<PathBuf, Option<String>>,
    revision: u64,
}

pub struct DefaultApplications {
    pub directories: DesktopDirectories,
}
impl DefaultApplications {
    pub fn new(directories: DesktopDirectories) -> io::Result<Self> {
        if directories.config.first().is_none_or(|p| !p.is_absolute())
            || directories.desktops.len() > MAX_DESKTOPS
            || directories.desktops.iter().any(|s| {
                s.is_empty()
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            })
        {
            return Err(invalid(
                "An absolute user config directory and valid desktop names are required",
            ));
        }
        Ok(Self { directories })
    }

    fn catalog(&self) -> io::Result<ApplicationCatalog> {
        let roots = self
            .directories
            .data
            .iter()
            .map(|p| p.join("applications"))
            .collect::<Vec<_>>();
        let languages =
            crate::localization::MessageLanguages::from_environment().map_err(io::Error::other)?;
        ApplicationCatalog::load(&roots, &self.directories.desktops, languages.names())
    }

    fn canonical(&self, mime: &str) -> io::Result<String> {
        validate_mime(mime)?;
        let mut aliases = BTreeMap::new();
        for root in &self.directories.data {
            let path = root.join("mime/aliases");
            if let Ok(file) = std::fs::File::open(path) {
                let mut data = String::new();
                file.take(MAX_BYTES + 1).read_to_string(&mut data)?;
                if data.len() as u64 > MAX_BYTES {
                    return Err(invalid("MIME alias catalog limit"));
                }
                for line in data.lines() {
                    let mut w = line.split_whitespace();
                    if let (Some(a), Some(b)) = (w.next(), w.next()) {
                        aliases.entry(a.to_string()).or_insert(b.to_string());
                    }
                }
            }
        }
        let mut current = mime.to_string();
        let mut visited = BTreeSet::new();
        while let Some(next) = aliases.get(&current) {
            if !visited.insert(current) {
                return Err(invalid("Cyclic MIME aliases"));
            }
            current = next.clone();
            validate_mime(&current)?;
        }
        Ok(current)
    }

    pub fn observe(&self, types: &[String]) -> io::Result<AssociationObservation> {
        if types.is_empty() || types.len() > MAX_TYPES {
            return Err(invalid("MIME selection count"));
        }
        let mut types = types
            .iter()
            .map(|m| self.canonical(m))
            .collect::<io::Result<Vec<_>>>()?;
        types.sort();
        types.dedup();
        let config = &self.directories.config[0];
        let mut paths = vec![config.join(MIMEAPPS)];
        paths.extend(
            self.directories
                .desktops
                .iter()
                .map(|d| config.join(format!("{d}-{MIMEAPPS}"))),
        );
        let data_user = self
            .directories
            .data
            .first()
            .ok_or_else(|| invalid("A user data directory is required"))?
            .join("applications");
        if !data_user.is_absolute() {
            return Err(invalid("The user data directory must be absolute"));
        }
        paths.push(data_user.join(MIMEAPPS));
        paths.push(data_user.join("defaults.list"));
        paths.extend(
            self.directories
                .desktops
                .iter()
                .map(|d| data_user.join(format!("{d}-{MIMEAPPS}"))),
        );
        let files = paths
            .into_iter()
            .map(|p| Ok((p.clone(), read_file(&p)?)))
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        let catalog = self.catalog()?;
        let registry = DesktopAppRegistry::new(&self.directories);
        let mut applications = registry.applications();
        applications.retain(|app| {
            app.should_show
                && catalog.entries.get(&app.id).is_some_and(|e| {
                    e.visible
                        && crate::panel_applications::launch_plan(
                            e,
                            &["file:///tmp/hexface-mime-validation".into()],
                            None,
                        )
                        .is_ok()
                        && (e.dbus || app.opens_files)
                        && (e.dbus
                            || e.exec
                                .as_deref()
                                .and_then(|s| parse_exec(s).ok())
                                .and_then(|a| a.first().and_then(|p| find_program(p)))
                                .is_some())
                })
        });
        applications.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        let current = types
            .iter()
            .map(|m| (m.clone(), registry.default_for_type(m)))
            .collect();
        Ok(AssociationObservation {
            types,
            current,
            applications,
            files,
            revision: catalog.revision,
        })
    }

    pub fn choose(
        &self,
        expected: &AssociationObservation,
        application: Option<&str>,
    ) -> io::Result<AssociationObservation> {
        let config = &self.directories.config[0];
        let _lease = PolicyFileLock::acquire(&config.join(".hexface-mimeapps.lock"))?;
        let current = self.observe(&expected.types)?;
        if current != *expected {
            return Err(invalid(
                "Associations or applications changed; Reload before applying",
            ));
        }
        if let Some(id) = application {
            if id.len() > MAX_MIME
                || id.contains([';', '\n', '\r', '\0', '/'])
                || !current.applications.iter().any(|a| a.id == id)
            {
                return Err(invalid(
                    "The selected application is missing, hidden, invalid or cannot open files",
                ));
            }
        }
        let generic = config.join(MIMEAPPS);
        let mut plan = Vec::new();
        for (path, old) in &current.files {
            let mut text = old.clone().unwrap_or_default();
            for mime in &current.types {
                if path == &generic {
                    if let Some(id) = application {
                        text = set(&text, DEFAULTS, mime, Some(&[id.to_string()]));
                        let mut added = vec![id.to_string()];
                        added.extend(list(&text, ADDED, mime).into_iter().filter(|s| s != id));
                        text = set(&text, ADDED, mime, Some(&added));
                        let removed = list(&text, REMOVED, mime)
                            .into_iter()
                            .filter(|s| s != id)
                            .collect::<Vec<_>>();
                        text = set(
                            &text,
                            REMOVED,
                            mime,
                            if removed.is_empty() {
                                None
                            } else {
                                Some(&removed)
                            },
                        );
                    } else {
                        for group in [DEFAULTS, ADDED, REMOVED] {
                            text = set(&text, group, mime, None);
                        }
                    }
                } else if application.is_none() {
                    for group in [DEFAULTS, ADDED, REMOVED] {
                        text = set(&text, group, mime, None);
                    }
                } else if path.parent() == Some(config.as_path()) {
                    text = set(&text, DEFAULTS, mime, None);
                }
            }
            if text != old.clone().unwrap_or_default() {
                plan.push((path.clone(), old.clone(), text));
            }
        }
        let mut committed: Vec<(PathBuf, Option<String>, String)> = Vec::new();
        for (path, old, text) in plan {
            let outcome = (|| {
                if read_file(&path)? != old {
                    return Err(invalid("Association file changed during publication"));
                }
                replace_private_file(&path, text.as_bytes()).map_err(io::Error::other)
            })();
            if let Err(error) = outcome {
                let mut failures = Vec::new();
                for (path, before, after) in committed.iter().rev() {
                    let restored = (|| {
                        if read_file(path)?.as_ref() != Some(after) {
                            return Err(invalid("Association rollback skipped an external edit"));
                        }
                        match before {
                            Some(bytes) => replace_private_file(path, bytes.as_bytes())
                                .map_err(io::Error::other),
                            None => std::fs::remove_file(path),
                        }
                    })();
                    if let Err(e) = restored {
                        failures.push(e.to_string());
                    }
                }
                return Err(invalid(&format!(
                    "Association publication failed: {error}; rollback issues: {failures:?}; Reload to observe current state"
                )));
            }
            committed.push((path, old, text));
        }
        let after = self.observe(&expected.types)?;
        if let Some(id) = application {
            if after
                .current
                .values()
                .any(|value| value.as_deref() != Some(id))
            {
                return Err(invalid(
                    "Files were saved but a higher-priority association still wins; Reload to inspect",
                ));
            }
        }
        Ok(after)
    }
}

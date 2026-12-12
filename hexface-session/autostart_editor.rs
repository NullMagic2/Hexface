//! Module: hexface.session_manager.autostart_editor
//! Purpose: Observe and edit effective autostarts through checked user overrides.
//! Created: 2026-12-09
//! Architecture: Reuses SM09 precedence and command validation; pinned Linux directory handles,
//! bounded observations and a cooperative writer lease protect literal desktop-file transactions.
use super::*;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::sync::atomic::{AtomicU64, Ordering};

const NO_FOLLOW: i32 = 0x20000;
const DIRECTORY: i32 = 0x10000;
const NONBLOCK: i32 = 0x800;
const MAX_ENTRIES: usize = 512;
const MAX_SCAN: usize = 4096;
const LEASE: &str = ".hexface-autostart.lock";
static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileVersion {
    device: u64,
    inode: u64,
    bytes: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutostartFields {
    pub name: String,
    pub comment: String,
    pub command: String,
    pub hook: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutostartObservation {
    pub basename: String,
    pub path: PathBuf,
    pub fields: AutostartFields,
    pub enabled: bool,
    pub eligible: bool,
    pub reason: String,
    versions: Vec<Option<FileVersion>>,
}

pub struct AutostartEditor {
    environment: SessionEnvironment,
    roots: Vec<PathBuf>,
}

fn basename(value: &str) -> io::Result<()> {
    if value.len() > MAX_NAME_BYTES
        || value.starts_with('.')
        || !value.ends_with(".desktop")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(invalid("Use a simple .desktop filename"));
    }
    Ok(())
}

pub(crate) fn directory(path: &Path, create: bool) -> io::Result<std::fs::File> {
    if !path.is_absolute()
        || path.components().any(|p| {
            matches!(
                p,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(invalid("Directory path must be absolute and normalized"));
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW | DIRECTORY)
        .open("/")?;
    for part in path.components() {
        let std::path::Component::Normal(name) = part else {
            continue;
        };
        let child = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name);
        match OpenOptions::new()
            .read(true)
            .custom_flags(NO_FOLLOW | DIRECTORY)
            .open(&child)
        {
            Ok(next) => dir = next,
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(&child)?;
                dir = OpenOptions::new()
                    .read(true)
                    .custom_flags(NO_FOLLOW | DIRECTORY)
                    .open(child)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(dir)
}

fn anchored(dir: &std::fs::File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name)
}

fn read_version(root: &Path, name: &str) -> io::Result<Option<FileVersion>> {
    let dir = match directory(&root.join("autostart"), false) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW | NONBLOCK)
        .open(anchored(&dir, name))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    if !before.is_file() || before.nlink() != 1 || before.len() > startup::MAX_ENTRY_BYTES as u64 {
        return Err(invalid("Unsafe or oversized autostart file"));
    }
    let mut bytes = String::new();
    Read::by_ref(&mut file)
        .take(startup::MAX_ENTRY_BYTES as u64 + 1)
        .read_to_string(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() > startup::MAX_ENTRY_BYTES
        || before.len() != after.len()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
    {
        return Err(invalid("Autostart changed while reading"));
    }
    Ok(Some(FileVersion {
        device: after.dev(),
        inode: after.ino(),
        bytes,
    }))
}

pub(crate) fn rewrite(text: &str, changes: &BTreeMap<&str, String>) -> io::Result<String> {
    let file = startup::key_file(text)?;
    if !file.contains_key("Desktop Entry") {
        return Err(invalid("Missing Desktop Entry group"));
    }
    let mut output = String::new();
    let mut group = false;
    let mut remaining = changes.clone();
    for line in text.lines() {
        let trim = line.trim();
        if trim.starts_with('[') && trim.ends_with(']') {
            if group {
                for (key, value) in &remaining {
                    output.push_str(&format!("{key}={value}\n"));
                }
                remaining.clear();
            }
            group = trim == "[Desktop Entry]";
        }
        if group && !trim.starts_with(['#', ';']) {
            if let Some((key, _)) = line.split_once('=') {
                if let Some(value) = remaining.remove(key.trim()) {
                    output.push_str(&format!("{}={value}\n", key.trim()));
                    continue;
                }
            }
        }
        output.push_str(line);
        output.push('\n');
    }
    if group {
        for (key, value) in remaining {
            output.push_str(&format!("{key}={value}\n"));
        }
    }
    if output.len() > startup::MAX_ENTRY_BYTES {
        return Err(invalid("Desktop file byte limit"));
    }
    Ok(output)
}

fn scalar_text(value: &str, empty: bool) -> io::Result<String> {
    if (!empty && value.trim().is_empty())
        || value.len() > MAX_NAME_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(invalid("Invalid autostart text"));
    }
    Ok(value.replace('\\', "\\\\"))
}

struct Lease {
    file: std::fs::File,
    path: PathBuf,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|m| {
            self.file
                .metadata()
                .is_ok_and(|own| m.dev() == own.dev() && m.ino() == own.ino())
        }) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl AutostartEditor {
    pub fn new(environment: SessionEnvironment) -> io::Result<Self> {
        let roots = AutostartInventory::roots(&environment)?;
        Ok(Self { environment, roots })
    }

    pub fn observe(&self, name: &str) -> io::Result<Option<AutostartObservation>> {
        basename(name)?;
        let versions = self
            .roots
            .iter()
            .map(|r| read_version(r, name))
            .collect::<io::Result<Vec<_>>>()?;
        let Some(index) = versions.iter().position(Option::is_some) else {
            return Ok(None);
        };
        let text = &versions[index].as_ref().unwrap().bytes;
        let file = startup::key_file(text)?;
        let values = file
            .get("Desktop Entry")
            .ok_or_else(|| invalid("Missing Desktop Entry group"))?;
        let hook = values
            .get("RunHook")
            .map(|v| v.parse::<u8>().map_err(other))
            .transpose()?
            .unwrap_or(0);
        if hook > RunHook::SwitchUser as u8 {
            return Err(invalid("Invalid RunHook"));
        }
        let path = self.roots[index].join("autostart").join(name);
        let entry = AutostartEntry::evaluate(
            name,
            path.clone(),
            text,
            &self.environment,
            &["Hexface".into(), "XFCE".into()],
            false,
            hook,
        );
        let fields = AutostartFields {
            name: entry.name.clone(),
            comment: values
                .get("Comment")
                .map(|v| startup::scalar(v))
                .transpose()?
                .unwrap_or_default(),
            command: entry.exec.clone().unwrap_or_default(),
            hook,
        };
        let hidden = values.get("Hidden").is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "true" | "yes" | "on"
            )
        });
        Ok(Some(AutostartObservation {
            basename: name.into(),
            path,
            fields,
            enabled: !hidden
                && entry.reason != "desktop not included"
                && entry.reason != "excluded desktop",
            eligible: entry.eligible,
            reason: entry.reason,
            versions,
        }))
    }

    pub fn catalog(&self) -> io::Result<Vec<AutostartObservation>> {
        let mut names = BTreeSet::new();
        let mut scanned = 0;
        for root in &self.roots {
            let dir = match directory(&root.join("autostart"), false) {
                Ok(d) => d,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for item in std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
                scanned += 1;
                if scanned > MAX_SCAN {
                    return Err(invalid("Autostart scan bound"));
                }
                let item = item?;
                let name = item.file_name();
                let Some(name) = name.to_str() else { continue };
                if name.ends_with(".desktop") {
                    basename(name)?;
                    names.insert(name.to_owned());
                }
                if names.len() > MAX_ENTRIES {
                    return Err(invalid("Autostart entry bound"));
                }
            }
        }
        names
            .iter()
            .map(|name| {
                self.observe(name)?
                    .ok_or_else(|| invalid("Autostart disappeared during inventory"))
            })
            .collect()
    }

    fn checked(&self, observed: &AutostartObservation) -> io::Result<String> {
        if self.observe(&observed.basename)?.as_ref() != Some(observed) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Autostart changed; refresh before editing",
            ));
        }
        Ok(observed
            .versions
            .iter()
            .flatten()
            .next()
            .unwrap()
            .bytes
            .clone())
    }

    fn validate(&self, name: &str, text: &str) -> io::Result<()> {
        let fields = startup::key_file(text)?;
        let values = fields
            .get("Desktop Entry")
            .ok_or_else(|| invalid("Missing Desktop Entry group"))?;
        let hook = values
            .get("RunHook")
            .map(|v| v.parse::<u8>().map_err(other))
            .transpose()?
            .unwrap_or(0);
        let mut entry = AutostartEntry::evaluate(
            name,
            self.roots[0].join("autostart").join(name),
            text,
            &self.environment,
            &["Hexface".into(), "XFCE".into()],
            false,
            hook,
        );
        if hook > RunHook::SwitchUser as u8
            || entry.exec.as_ref().is_none_or(|s| s.trim().is_empty())
        {
            return Err(invalid("Invalid autostart command or RunHook"));
        }
        entry.eligible = true;
        entry.command(&self.environment)?;
        Ok(())
    }

    fn publish(
        &self,
        name: &str,
        observed: Option<&AutostartObservation>,
        text: Option<&str>,
    ) -> io::Result<()> {
        basename(name)?;
        let path = self.roots[0].join("autostart");
        let dir = directory(&path, true)?;
        let meta = dir.metadata()?;
        if meta.uid() != std::fs::metadata("/proc/self")?.uid()
            || meta.mode() & 0o022 != 0
            || meta.mode() & 0o200 == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Autostart directory is not writable by its owner alone",
            ));
        }
        let lock = anchored(&dir, LEASE);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(NO_FOLLOW)
            .open(&lock)?;
        let _lease = Lease { file, path: lock };
        if let Some(observed) = observed {
            self.checked(observed)?;
        } else if self.observe(name)?.is_some() {
            return Err(invalid("Autostart filename already exists"));
        }
        if let Some(m) = std::fs::symlink_metadata(anchored(&dir, name)).ok() {
            if m.uid() != meta.uid() || !m.is_file() || m.nlink() != 1 {
                return Err(invalid("Unsafe user autostart override"));
            }
        }
        let now = directory(&path, false)?.metadata()?;
        if (now.dev(), now.ino()) != (meta.dev(), meta.ino()) {
            return Err(invalid("Autostart directory changed"));
        }
        if let Some(text) = text {
            let temp = format!(
                ".hexface-{}-{}.tmp",
                std::process::id(),
                NEXT_WRITE.fetch_add(1, Ordering::Relaxed)
            );
            let temporary = anchored(&dir, &temp);
            let outcome = (|| -> io::Result<()> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(NO_FOLLOW)
                    .open(&temporary)?;
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                if let Some(observed) = observed {
                    self.checked(observed)?;
                } else if self.observe(name)?.is_some() {
                    return Err(invalid("Autostart filename appeared"));
                }
                std::fs::rename(&temporary, anchored(&dir, name))?;
                dir.sync_all()?;
                Ok(())
            })();
            let _ = std::fs::remove_file(temporary);
            outcome?;
            if read_version(&self.roots[0], name)?
                .as_ref()
                .map(|v| v.bytes.as_str())
                != Some(text)
            {
                return Err(invalid("Autostart publication changed; refresh"));
            }
        } else {
            std::fs::remove_file(anchored(&dir, name))?;
            dir.sync_all()?;
        }
        Ok(())
    }

    pub fn add(&self, name: &str, fields: &AutostartFields) -> io::Result<AutostartObservation> {
        basename(name)?;
        let text = self.edit_text(
            "[Desktop Entry]\nType=Application\nHidden=false\nOnlyShowIn=Hexface;XFCE;\n",
            fields,
        )?;
        self.validate(name, &text)?;
        self.publish(name, None, Some(&text))?;
        self.observe(name)?
            .ok_or_else(|| invalid("Added entry disappeared"))
    }

    fn edit_text(&self, text: &str, fields: &AutostartFields) -> io::Result<String> {
        if fields.hook > RunHook::SwitchUser as u8
            || fields.command.is_empty()
            || fields.command.len() > startup::MAX_ENTRY_BYTES
            || fields.command.chars().any(char::is_control)
        {
            return Err(invalid("Invalid command or RunHook"));
        }
        rewrite(
            text,
            &BTreeMap::from([
                ("Name", scalar_text(&fields.name, false)?),
                ("Comment", scalar_text(&fields.comment, true)?),
                ("Exec", fields.command.clone()),
                ("RunHook", fields.hook.to_string()),
            ]),
        )
    }

    pub fn edit(
        &self,
        observed: &AutostartObservation,
        fields: &AutostartFields,
    ) -> io::Result<AutostartObservation> {
        let text = self.edit_text(&self.checked(observed)?, fields)?;
        self.validate(&observed.basename, &text)?;
        self.publish(&observed.basename, Some(observed), Some(&text))?;
        self.observe(&observed.basename)?
            .ok_or_else(|| invalid("Edited entry disappeared"))
    }

    pub fn set_enabled(
        &self,
        observed: &AutostartObservation,
        enabled: bool,
    ) -> io::Result<AutostartObservation> {
        let original = self.checked(observed)?;
        let mut changes = BTreeMap::from([("Hidden", (!enabled).to_string())]);
        if enabled {
            let file = startup::key_file(&original)?;
            let v = &file["Desktop Entry"];
            if let Some(only) = v.get("OnlyShowIn") {
                if !startup::escaped_list(only, ';')?
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case("XFCE") || s.eq_ignore_ascii_case("Hexface"))
                {
                    changes.insert("X-XFCE-Autostart-Override", "true".into());
                }
            }
            if let Some(not) = v.get("NotShowIn") {
                let keep = startup::escaped_list(not, ';')?
                    .into_iter()
                    .filter(|s| {
                        !s.eq_ignore_ascii_case("XFCE") && !s.eq_ignore_ascii_case("Hexface")
                    })
                    .collect::<Vec<_>>();
                changes.insert(
                    "NotShowIn",
                    if keep.is_empty() {
                        String::new()
                    } else {
                        format!("{};", keep.join(";"))
                    },
                );
            }
        }
        let text = rewrite(&original, &changes)?;
        if enabled {
            self.validate(&observed.basename, &text)?;
        }
        self.publish(&observed.basename, Some(observed), Some(&text))?;
        self.observe(&observed.basename)?
            .ok_or_else(|| invalid("Toggled entry disappeared"))
    }

    pub fn remove(&self, observed: &AutostartObservation) -> io::Result<()> {
        let original = self.checked(observed)?;
        if observed.versions.iter().skip(1).any(Option::is_some) {
            let text = rewrite(&original, &BTreeMap::from([("Hidden", "true".into())]))?;
            self.publish(&observed.basename, Some(observed), Some(&text))
        } else {
            self.publish(&observed.basename, Some(observed), None)
        }
    }
}

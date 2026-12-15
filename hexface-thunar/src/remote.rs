//! A cancellable GIO folder provider. Remote names are never local paths.
use super::*;
use crate::volumes::bad;
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};
#[derive(Debug, Clone)]
pub struct Folder {
    pub address: String,
    pub entries: Vec<Entry>,
    pub previous: Option<String>,
}
/// Virtual lists contain references to other locations. Never apply file
/// operations to a reference as though it were an ordinary remote child.
pub fn is_virtual(address: &str) -> bool {
    matches!(
        address,
        "computer:///" | "recent:///" | "network:///" | "smb:///"
    )
}
pub fn provider(scheme: &str) -> bool {
    matches!(scheme, "computer" | "network" | "recent")
        && std::env::var_os("GIO_USE_VFS").as_deref() != Some(OsStr::new("local"))
        && Path::new("/usr/bin/gio").is_file()
        && Path::new("/usr/share/gvfs/mounts")
            .join(format!("{scheme}.mount"))
            .is_file()
}
pub fn recent_enabled() -> bool {
    if !provider("recent") {
        return false;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(config) = config {
        for version in ["gtk-3.0", "gtk-4.0"] {
            if let Ok(data) = fs::read_to_string(config.join(version).join("settings.ini")) {
                for line in data.lines() {
                    if let Some((k, v)) = line.split_once('=')
                        && matches!(
                            k.trim(),
                            "gtk-recent-files-enabled" | "gtk-recent-files-max-age"
                        )
                        && matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no")
                    {
                        return false;
                    }
                }
            }
        }
    }
    !Command::new("/usr/bin/gsettings")
        .args(["get", "org.gnome.desktop.privacy", "remember-recent-files"])
        .output()
        .is_ok_and(|v| v.status.success() && v.stdout.trim_ascii() == b"false")
}
pub fn virtual_label(address: &str) -> Option<&'static str> {
    match address {
        "computer:///" => Some("Computer"),
        "recent:///" => Some("Recent"),
        "network:///" | "smb:///" => Some("Browse Network"),
        _ => None,
    }
}
fn virtual_listing(address: String, previous: Option<String>, text: &str) -> io::Result<Folder> {
    let mut seen = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut entries = Vec::new();
    for line in text.lines().take(10000) {
        let mut fields = line.splitn(4, '\t');
        let Some(uri) = fields.next() else { continue };
        let size = fields
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        let Some(kind) = fields.next() else { continue };
        let attrs = fields.next().unwrap_or_default();
        let attr = |key: &str| {
            attrs
                .rsplit_once(key)
                .map(|(_, v)| v.split(" standard::").next().unwrap_or(v))
        };
        let target = attr("standard::target-uri=").unwrap_or(uri);
        let local = target.starts_with("file:")
            && matches!(address.as_str(), "computer:///" | "recent:///");
        let directory = if local {
            let Ok(path) = local_path(Path::new("/"), target.as_ref()) else {
                continue;
            };
            if !path.exists() {
                continue;
            }
            path.is_dir()
        } else {
            if target == address || validate(target).is_err() || address == "recent:///" {
                continue;
            }
            matches!(kind, "(directory)" | "(shortcut)" | "(mountable)")
        };
        if !seen.insert(target.to_string()) {
            continue;
        }
        let caption = attr("standard::display-name=").unwrap_or(uri);
        let base = display(caption.as_ref());
        let mut name = base.clone();
        let mut suffix = 1;
        while !names.insert(name.clone()) {
            suffix += 1;
            name = format!("{base} ({suffix})");
        }
        entries.push(Entry {
            uri: target.to_owned(),
            name,
            directory,
            regular: !directory,
            size,
            revision: String::new(),
        });
    }
    Ok(Folder {
        address,
        previous,
        entries,
    })
}

pub fn validate(address: &str) -> io::Result<()> {
    if is_virtual(address) {
        return Ok(());
    }

    let (scheme, rest) = address
        .split_once("://")
        .ok_or_else(|| bad("Expected a network address"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    if !matches!(
        scheme,
        "smb" | "sftp" | "ftp" | "ftps" | "dav" | "davs" | "afp"
    ) || authority.is_empty()
        || address.len() > 8192
        || address
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
        || authority
            .split_once('@')
            .is_some_and(|(user, host)| user.contains(':') || host.is_empty() || host.contains('@'))
    {
        return Err(bad(
            "Use a supported network URI without an embedded password",
        ));
    }
    Ok(())
}
fn run(args: &[&str], stop: &AtomicBool) -> io::Result<String> {
    transfer(args, Stdio::null(), Stdio::piped(), stop)
}
fn transfer(args: &[&str], input: Stdio, output: Stdio, stop: &AtomicBool) -> io::Result<String> {
    check_running(stop)?;
    let mut child = Command::new("/usr/bin/gio")
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(input)
        .stdout(output)
        .stderr(Stdio::piped())
        .spawn()?;
    let read = |mut stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = vec![];
            stream
                .by_ref()
                .take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut buf)?;
            if buf.len() > 4 * 1024 * 1024 {
                return Err(bad("Network directory too large"));
            }
            String::from_utf8(buf).map_err(bad)
        })
    };
    let out = child.stdout.take().map(|stream| read(Box::new(stream)));
    let errors = read(Box::new(
        child
            .stderr
            .take()
            .ok_or_else(|| bad("No provider diagnostics"))?,
    ));
    let limit = match args.first().copied() {
        Some("cat" | "save") => Duration::from_secs(600),
        _ => Duration::from_secs(20),
    };
    let start = Instant::now();
    let status = loop {
        if stop.load(Ordering::Acquire) || start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            check_running(stop)?;
            return Err(bad("Remote provider timed out"));
        }
        if let Some(result) = child.try_wait()? {
            break result;
        }
        std::thread::sleep(Duration::from_millis(30))
    };
    let message = errors.join().map_err(|_| bad("Provider error"))??;
    let data = match out {
        Some(out) => out.join().map_err(|_| bad("Provider interrupted"))??,
        None => String::new(),
    };
    if !status.success() {
        return Err(bad(if message.is_empty() {
            "Remote provider disconnected".into()
        } else {
            message.trim().chars().take(500).collect::<String>()
        }));
    }
    Ok(data)
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub uri: String,
    pub name: String,
    pub directory: bool,
    pub regular: bool,
    revision: String,
    pub(crate) size: u64,
}
impl Entry {
    pub fn etag(&self) -> Option<&str> {
        self.revision
            .split_once("etag::value=")
            .map(|(_, s)| s.split(" time::").next().unwrap_or(s))
            .filter(|s| !s.is_empty())
    }
}
fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(bad(
            "Enter one file name without slashes or control characters",
        ));
    }
    Ok(())
}
fn decode_name(raw: &str) -> io::Result<String> {
    let mut bytes = raw.bytes();
    let mut result = vec![];
    while let Some(c) = bytes.next() {
        if c == b'%' {
            let mut digit = || {
                bytes
                    .next()
                    .and_then(|d| (d as char).to_digit(16))
                    .ok_or_else(|| bad("Invalid URI escape"))
            };
            result.push((digit()? * 16 + digit()?) as u8)
        } else {
            result.push(c)
        }
    }
    let name = String::from_utf8(result).map_err(bad)?;
    validate_name(&name)?;
    Ok(name)
}
/// Preserve the provider's encoded segments and authority, including ports.
pub fn ancestors(address: &str) -> Vec<String> {
    if is_virtual(address) {
        return vec![address.to_owned()];
    }
    let mut path = address.trim_end_matches('/');
    let mut result = vec![path.to_string()];
    while let Some((parent, _)) = path.rsplit_once('/') {
        if !parent.contains("://") {
            break;
        }
        result.push(parent.into());
        path = parent;
    }
    result.reverse();
    result[0].push('/');
    result
}
pub fn child(address: &str, name: &str) -> io::Result<String> {
    use std::fmt::Write;
    validate_name(name)?;
    let mut address = format!("{}/", address.trim_end_matches('/'));
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            address.push(b as char)
        } else {
            write!(address, "%{b:02X}").map_err(bad)?
        }
    }
    validate(&address)?;
    Ok(address)
}
pub fn parse(address: &str, previous: Option<String>, text: &str) -> io::Result<Folder> {
    validate(address)?;
    let mut entries = vec![];
    let mut seen = BTreeSet::new();
    for row in text.lines() {
        let mut fields = row.splitn(4, '\t');
        let uri = fields.next().unwrap_or_default();
        let size = fields.next().unwrap_or_default().parse().map_err(bad)?;
        let kind = fields
            .next()
            .ok_or_else(|| bad("Incomplete remote listing"))?;
        validate(uri)?;
        let raw = uri
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let name = decode_name(raw)?;
        if !seen.insert(name.clone()) {
            return Err(bad("Ambiguous remote listing"));
        }
        if entries.len() >= 10000 {
            return Err(bad("Remote listing exceeds 10,000 items"));
        }
        entries.push(Entry {
            uri: uri.into(),
            name,
            directory: matches!(kind, "(directory)" | "(mountable)" | "(shortcut)"),
            regular: kind == "(regular)",
            size,
            revision: fields.next().unwrap_or_default().into(),
        })
    }
    entries.sort_by(|a, b| b.directory.cmp(&a.directory).then(a.name.cmp(&b.name)));
    Ok(Folder {
        address: address.into(),
        entries,
        previous,
    })
}
pub fn read(
    address: String,
    previous: Option<String>,
    connect: bool,
    stop: &AtomicBool,
) -> io::Result<Folder> {
    validate(&address)?;
    if is_virtual(&address) {
        if address == "recent:///" && !recent_enabled() {
            return Err(bad("Recent file history is disabled"));
        }
        let text = run(
            &[
                "list",
                "-u",
                "-l",
                "-h",
                "-n",
                "-a",
                "standard::display-name,standard::target-uri",
                &address,
            ],
            stop,
        )?;
        check_running(stop)?;
        return virtual_listing(address, previous, &text);
    }
    if connect {
        run(&["mount", &address], stop)?;
    }
    let text = run(
        &[
            "list",
            "-u",
            "-l",
            "-h",
            "-n",
            "-a",
            "etag::value,time::modified",
            &address,
        ],
        stop,
    )?;
    check_running(stop)?;
    parse(&address, previous, &text)
}

use crate::{exchange::Destination, jobs::Target};
#[derive(Clone, Debug)]
pub enum Change {
    NewFile(String),
    NewFolder(String),
    Rename(Entry, String),
    Delete(Entry),
    Upload(Vec<Target>),
    Replace(Entry, Target),
    Download(Entry, Destination, String),
}

fn local_input(item: &Target) -> io::Result<Stdio> {
    item.check()?;
    // O_NOFOLLOW and O_NONBLOCK prevent a substituted link or FIFO from being read.
    let file = File::options()
        .read(true)
        .custom_flags(0o400000 | 0o4000)
        .open(&item.path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || crate::jobs::Stamp::from(&meta) != item.stamp {
        return Err(bad("Choose an unchanged regular file"));
    }
    Ok(file.into())
}
fn download(entry: &Entry, dest: &Destination, name: &str, stop: &AtomicBool) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if !entry.regular {
        return Err(bad("Select a regular file"));
    }
    validate_name(name)?;
    dest.check(&[])?;
    let target = crate::jobs::child(&dest.path, name.as_ref())?;
    if target.try_exists()? {
        return Err(bad("Local name already exists. Choose another name."));
    }
    let temp = dest.path.join(format!(
        ".hexface-download-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| {
        transfer(
            &["cat", &entry.uri],
            Stdio::null(),
            file.try_clone()?.into(),
            stop,
        )?;
        check_running(stop)?;
        dest.check(&[])?;
        let meta = file.metadata()?;
        let disk = temp.symlink_metadata()?;
        if meta.len() != entry.size || (meta.dev(), meta.ino()) != (disk.dev(), disk.ino()) {
            return Err(bad("Incomplete or changed download"));
        }
        file.sync_all()?;
        crate::jobs::rename(&temp, &target, false)
    })();
    if result.is_err()
        && dest.check(&[]).is_ok()
        && let (Ok(a), Ok(b)) = (file.metadata(), temp.symlink_metadata())
        && (a.dev(), a.ino()) == (b.dev(), b.ino())
    {
        let _ = fs::remove_file(temp);
    }
    result
}

impl Folder {
    fn vacant(&self, name: &str) -> io::Result<String> {
        if self.entries.iter().any(|e| e.name == name) {
            return Err(bad(format!("Already exists · {name}")));
        }
        child(&self.address, name)
    }
    fn check(&self, entry: &Entry) -> io::Result<()> {
        // Only operate on a direct child from the current listing, never a redirect target.
        let parent = entry
            .uri
            .trim_end_matches('/')
            .rsplit_once('/')
            .map(|(p, _)| p);
        if parent != Some(self.address.trim_end_matches('/')) || !self.entries.contains(entry) {
            return Err(bad(
                "Remote item or folder changed. Reload before continuing.",
            ));
        }
        Ok(())
    }
    pub fn apply(&self, change: &Change, stop: &AtomicBool) -> io::Result<String> {
        if is_virtual(&self.address) {
            return Err(bad("Virtual locations are read-only"));
        }
        let current = read(self.address.clone(), None, false, stop)?;
        match change {
            Change::NewFile(name) => {
                run(&["save", "--create", &current.vacant(name)?], stop)?;
                Ok("File created".into())
            }
            Change::NewFolder(name) => {
                run(&["mkdir", &current.vacant(name)?], stop)?;
                Ok("Folder created".into())
            }
            Change::Rename(entry, name) => {
                current.check(entry)?;
                let target = current.vacant(name)?;
                // No input is available to accept an overwrite. Disable copy/delete fallback.
                run(&["move", "-T", "-C", "-i", &entry.uri, &target], stop)?;
                let after = read(self.address.clone(), None, false, stop)?;
                if after.entries.iter().any(|v| v.name == entry.name)
                    || !after.entries.iter().any(|v| v.name == *name)
                {
                    return Err(bad("Rename not confirmed. Reload the folder."));
                }
                Ok("Renamed".into())
            }
            Change::Delete(entry) => {
                current.check(entry)?;
                if entry.directory
                    && !read(entry.uri.clone(), None, false, stop)?
                        .entries
                        .is_empty()
                {
                    return Err(bad("Only empty network folders can be removed"));
                }
                run(&["remove", &entry.uri], stop)?;
                Ok("Deleted".into())
            }
            Change::Upload(items) => {
                if items.is_empty() {
                    return Err(bad("Select files to upload"));
                }
                let mut names = BTreeSet::new();
                let mut targets = vec![];
                for item in items {
                    item.check()?;
                    if !item.path.symlink_metadata()?.is_file() {
                        return Err(bad("Select regular files for upload"));
                    }
                    let name = item
                        .path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .ok_or_else(|| bad("Unsupported file name"))?;
                    if !names.insert(name) {
                        return Err(bad("Duplicate upload name"));
                    }
                    targets.push(current.vacant(name)?)
                }
                for (n, (item, target)) in items.iter().zip(targets).enumerate() {
                    let save = || {
                        transfer(
                            &["save", "--create", &target],
                            local_input(item)?,
                            Stdio::piped(),
                            stop,
                        )
                    };
                    save().map_err(|e| bad(format!("{n} of {} uploaded · {e}", items.len())))?;
                }
                Ok(format!("Uploaded {} file(s)", items.len()))
            }
            Change::Replace(entry, item) => {
                current.check(entry)?;
                if !entry.regular {
                    return Err(bad("Choose a regular file"));
                }
                let etag = entry.etag().ok_or_else(|| {
                    bad("This provider has no version tag. Upload under a new name.")
                })?;
                transfer(
                    &["save", "--etag", etag, &entry.uri],
                    local_input(item)?,
                    Stdio::piped(),
                    stop,
                )?;
                Ok("Remote file replaced".into())
            }
            Change::Download(entry, dest, name) => {
                current.check(entry)?;
                download(entry, dest, name, stop)?;
                Ok(format!("Downloaded to {}", dest.path.join(name).display()))
            }
        }
    }
}

//! Module: hexface.hex_desktop.icon_metadata
//! Purpose: Resolve revisioned decorative file metadata without granting execution authority.
//! Created: 2026-12-09
//! Architecture: Nonblocking bounded reads, installed SDK MIME/codecs/text/time services and
//! literal paths feed a worker cache. Native emblem/monitor hints use a bounded URI-keyed JSON
//! store; GVfs binary metadata caches and thumbnail service queues are independent protocols.
use super::icon_policy::Kind;
use crate::{image::ImagePixels, uri_launcher::DesktopDirectories};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{Metadata, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};
pub const MAX_TEXT: usize = 4096;
pub const MAX_ENTRY: usize = 64 * 1024;
pub const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp(
    pub u64,
    pub u64,
    pub u64,
    pub u32,
    pub i64,
    pub i64,
    pub i64,
    pub i64,
);
impl Stamp {
    pub fn of(m: &Metadata) -> Self {
        Self(
            m.dev(),
            m.ino(),
            m.len(),
            m.mode(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }
    pub fn at(p: &Path) -> Option<Self> {
        std::fs::symlink_metadata(p).ok().map(|m| Self::of(&m))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hint {
    pub emblems: Vec<String>,
    pub monitor: Option<String>,
}
pub fn hints(file: &Path) -> io::Result<BTreeMap<String, Hint>> {
    let bytes = match read(file, 256 * 1024) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e),
    };
    let d: serde_json::Value = serde_json::from_slice(&bytes)?;
    let object = d
        .as_object()
        .ok_or_else(|| bad("Icon metadata must be an object"))?;
    if object
        .keys()
        .any(|k| !["version", "items"].contains(&k.as_str()))
        || d["version"] != 1
    {
        return Err(bad("Icon metadata version/fields"));
    }
    let values = d["items"]
        .as_object()
        .ok_or_else(|| bad("Icon metadata items"))?;
    if values.len() > 1024 {
        return Err(bad("Icon metadata item bound"));
    }
    let mut result = BTreeMap::new();
    for (uri, v) in values {
        if uri.len() > 16 * 1024 || crate::uri_launcher::file_uri_path(uri).is_none() {
            return Err(bad("Icon metadata file URI"));
        }
        let v = v.as_object().ok_or_else(|| bad("Icon metadata entry"))?;
        if v.keys()
            .any(|k| !["emblems", "monitor"].contains(&k.as_str()))
        {
            return Err(bad("Unknown icon metadata field"));
        }
        let monitor = v
            .get("monitor")
            .map(|v| {
                v.as_str()
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
                    })
                    .map(str::to_owned)
                    .ok_or_else(|| bad("Icon monitor hint"))
            })
            .transpose()?;
        let mut emblems = vec![];
        if let Some(v) = v.get("emblems") {
            let list = v
                .as_array()
                .filter(|a| a.len() <= 8)
                .ok_or_else(|| bad("Icon emblem count"))?;
            for name in list {
                let name = name
                    .as_str()
                    .filter(|s| valid_icon(s))
                    .ok_or_else(|| bad("Invalid emblem name"))?;
                if !emblems.iter().any(|n| n == name) {
                    emblems.push(name.to_owned());
                }
            }
        }
        result.insert(uri.clone(), Hint { emblems, monitor });
    }
    Ok(result)
}
fn bad(s: &str) -> io::Error {
    io::Error::other(s)
}
pub fn valid_icon(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && s != "."
        && s != ".."
}
pub fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(0x800)
        .open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > limit as u64 {
        return Err(bad("Metadata file bound/type"));
    }
    let mut bytes = vec![];
    (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit || Stamp::of(&before) != Stamp::of(&file.metadata()?) {
        return Err(bad("Metadata file changed during read"));
    }
    Ok(bytes)
}
pub fn text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '\0' || c.is_control() {
                '�'
            } else {
                c
            }
        })
        .take(MAX_TEXT)
        .collect()
}
pub fn languages(value: &str) -> Vec<String> {
    let mut out = vec![];
    for locale in value.split(':').filter(|s| !s.is_empty()) {
        let locale = locale.split('.').next().unwrap_or(locale);
        let plain = locale.split('@').next().unwrap_or(locale);
        for name in [locale, plain, plain.split('_').next().unwrap_or(plain)] {
            if !out.iter().any(|s| s == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}
fn ini(bytes: &[u8]) -> io::Result<BTreeMap<String, String>> {
    let s = std::str::from_utf8(bytes).map_err(|_| bad("Desktop entry UTF-8"))?;
    if s.contains('\0') {
        return Err(bad("Desktop entry NUL"));
    }
    let mut active = false;
    let mut out = BTreeMap::new();
    for line in s.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            active = line == "[Desktop Entry]";
            continue;
        }
        if active && !line.starts_with('#') {
            if let Some((k, v)) = line.split_once('=') {
                let mut value = String::new();
                let mut chars = v.chars();
                while let Some(c) = chars.next() {
                    if c != '\\' {
                        value.push(c);
                    } else {
                        match chars.next() {
                            Some('s') => value.push(' '),
                            Some('n') => value.push('\n'),
                            Some('t') => value.push('\t'),
                            Some('r') => value.push('\r'),
                            Some('\\') => value.push('\\'),
                            Some(c) => {
                                value.push('\\');
                                value.push(c)
                            }
                            None => return Err(bad("Desktop entry escape")),
                        }
                    }
                }
                out.insert(k.trim().into(), value);
            }
        }
    }
    Ok(out)
}
fn local(v: &BTreeMap<String, String>, key: &str, languages: &[String]) -> String {
    languages
        .iter()
        .find_map(|l| v.get(&format!("{key}[{l}]")))
        .or_else(|| v.get(key))
        .map(|s| text(s))
        .unwrap_or_default()
}
#[derive(Clone)]
pub struct Item {
    pub identity: Option<String>,
    pub device: Option<super::devices::Device>,
    pub trash: Option<super::special_places::Trash>,
    pub id: u64,
    pub uri: String,
    pub path: Option<PathBuf>,
    pub name: String,
    pub label: String,
    pub kind: Kind,
    pub directory: bool,
    pub available: bool,
    pub mime: String,
    pub icons: Vec<String>,
    pub emblems: Vec<String>,
    pub tooltip: String,
    pub assigned: Option<String>,
    pub stamp: Option<Stamp>,
    pub target_stamp: Option<Stamp>,
    pub link: Option<PathBuf>,
    pub dependencies: Vec<(PathBuf, Option<Stamp>, Option<Stamp>)>,
    pub custom: Option<Arc<ImagePixels>>,
    pub error: Option<String>,
}
impl Item {
    pub fn identity_key(&self) -> &str {
        self.identity.as_deref().unwrap_or(&self.uri)
    }
    pub fn position_key(&self) -> &str {
        if let Some(id) = &self.identity {
            return id;
        }
        self.path
            .as_deref()
            .and_then(|p| p.to_str())
            .unwrap_or(&self.uri)
    }
    /// The names this item may have in the saved positions, the present one first.
    pub fn position_keys(&self) -> Vec<&str> {
        let path = self.path.as_deref().and_then(|p| p.to_str());
        [Some(self.position_key()), Some(&self.uri), path]
            .into_iter()
            .flatten()
            .collect()
    }

    // Creating a file inside Home changes the directory timestamps, but
    // neither the special icon nor its tooltip. Keep full stamps for actions.
    pub fn same_icon(&self, b: &Self) -> bool {
        if matches!(self.kind, Kind::Home | Kind::Filesystem) {
            let identity = |s: &Option<Stamp>| s.as_ref().map(|v| (v.0, v.1, v.3));
            self.same_metadata(b)
                && identity(&self.stamp) == identity(&b.stamp)
                && identity(&self.target_stamp) == identity(&b.target_stamp)
        } else {
            self.same(b)
        }
    }
    pub fn same(&self, b: &Self) -> bool {
        self.stamp == b.stamp && self.target_stamp == b.target_stamp && self.same_metadata(b)
    }
    fn same_metadata(&self, b: &Self) -> bool {
        self.identity == b.identity
            && self.device == b.device
            && self.trash == b.trash
            && self.uri == b.uri
            && match (&self.custom, &b.custom) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.name == b.name
            && self.label == b.label
            && self.kind == b.kind
            && self.directory == b.directory
            && self.available == b.available
            && self.mime == b.mime
            && self.icons == b.icons
            && self.emblems == b.emblems
            && self.tooltip == b.tooltip
            && self.assigned == b.assigned
            && self.link == b.link
            && self.dependencies == b.dependencies
            && self.error == b.error
    }
    pub fn order_key(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|s| !s.chars().any(char::is_control))
            .map(str::to_owned)
            .unwrap_or_else(|| self.uri.clone())
    }
    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({"identity":self.identity,"media":self.device.as_ref().map(|d|serde_json::json!({"id":d.id,"owner":d.owner,"mounted":d.mounts,"mount":d.can_mount,"unmount":d.can_unmount,"eject":d.can_eject})),"trash":self.trash.as_ref().map(|t|serde_json::json!({"count":t.count,"full":t.full,"owner":t.owner,"error":t.error})),"id":self.id,"uri":self.uri,"name":self.name,"label":self.label,"kind":format!("{:?}",self.kind),"directory":self.directory,"available":self.available,"mime":self.mime,"icon_names":self.icons,"emblems":self.emblems,"tooltip":self.tooltip,"assigned_monitor":self.assigned,"custom_icon":self.custom.is_some(),"link_target":self.link.as_ref().map(|p|p.to_string_lossy()),"error":self.error})
    }
}
pub(super) fn custom_icon(path: &Path) -> io::Result<Arc<ImagePixels>> {
    custom_icon_at_edge(path, super::assets::DEFAULT_ICON_EDGE)
}
pub(super) fn custom_icon_at_edge(path: &Path, edge: u32) -> io::Result<Arc<ImagePixels>> {
    let bytes = read(path, MAX_ICON_BYTES)?;
    if crate::svg::is_svg(&bytes) {
        let document = crate::svg::SvgDocument::parse(&bytes).map_err(|e| bad(&e.to_string()))?;
        let (width, height) = document.intrinsic_size();
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
            || width > 1024.0
            || height > 1024.0
            || width * height > 1024.0 * 1024.0
        {
            return Err(bad("Custom SVG icon raster bound"));
        }
    }
    let image = super::assets::decode(
        &bytes,
        crate::png::PngDecodeOptions {
            max_bytes: MAX_ICON_BYTES,
            max_decoded_bytes: 4 * 1024 * 1024,
            ..Default::default()
        },
        Some(edge),
    )
    .map_err(|e| bad(&e.to_string()))?;
    if image.dimensions().pixel_count() > 1024 * 1024 {
        return Err(bad("Custom icon raster bound"));
    }
    Ok(image)
}
fn access(metadata: &Metadata, bit: u32) -> bool {
    let uid = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX);
    if uid == 0 {
        return true;
    }
    let groups = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let group = groups
        .lines()
        .find_map(|l| l.strip_prefix("Groups:"))
        .is_some_and(|s| {
            s.split_whitespace()
                .any(|n| n.parse::<u32>().ok() == Some(metadata.gid()))
        });
    metadata.mode()
        & if uid == metadata.uid() {
            bit << 6
        } else if group {
            bit << 3
        } else {
            bit
        }
        != 0
}
pub fn observe(
    path: &Path,
    dirs: &DesktopDirectories,
    languages: &[String],
    hidden_names: &BTreeSet<Vec<u8>>,
    thumbnails: bool,
) -> io::Result<Item> {
    observe_at_edge(
        path,
        dirs,
        languages,
        hidden_names,
        thumbnails,
        super::assets::DEFAULT_ICON_EDGE,
    )
}
pub fn observe_at_edge(
    path: &Path,
    dirs: &DesktopDirectories,
    languages: &[String],
    hidden_names: &BTreeSet<Vec<u8>>,
    thumbnails: bool,
    edge: u32,
) -> io::Result<Item> {
    let meta = std::fs::symlink_metadata(path)?;
    let target = std::fs::metadata(path).ok();
    let stamp = Stamp::of(&meta);
    let target_stamp = target.as_ref().map(Stamp::of);
    let directory = target.as_ref().is_some_and(Metadata::is_dir);
    let raw = path.file_name().ok_or_else(|| bad("Desktop filename"))?;
    let name = text(&raw.to_string_lossy());
    let uri = super::policy::file_uri(path).map_err(|e| bad(&e.to_string()))?;
    let mut hidden = raw.as_bytes().starts_with(b".")
        || raw.as_bytes().ends_with(b"~")
        || hidden_names.contains(raw.as_bytes());
    let mut label = name.clone();
    let mut comment = String::new();
    let mut custom_name = None;
    let mut error = None;
    if path.extension().is_some_and(|e| e == "desktop")
        && target.as_ref().is_some_and(Metadata::is_file)
    {
        match read(path, MAX_ENTRY).and_then(|b| ini(&b)) {
            Ok(entry) => {
                let localized = local(&entry, "Name", languages);
                if !localized.is_empty() {
                    label = localized;
                }
                comment = local(&entry, "Comment", languages);
                custom_name = entry
                    .get("Icon")
                    .filter(|s| !s.is_empty() && s.len() <= MAX_TEXT)
                    .cloned();
                hidden |= entry.get("Hidden").is_some_and(|s| s == "true")
                    || entry
                        .get("OnlyShowIn")
                        .is_some_and(|s| !s.split(';').any(|v| v == "XFCE"))
                    || entry
                        .get("NotShowIn")
                        .is_some_and(|s| s.split(';').any(|v| v == "XFCE"));
            }
            Err(e) => error = Some(e.to_string()),
        }
    }
    let mime = if target.is_none() && meta.file_type().is_symlink() {
        "inode/symlink".into()
    } else {
        crate::uri_launcher::query_file_content_type(dirs, path)
            .unwrap_or_else(|_| "application/octet-stream".into())
    };
    let mut icons = vec![];
    let mut dependencies = vec![];
    let mut custom = None;
    let dependency = |path: &Path, values: &mut Vec<(PathBuf, Option<Stamp>, Option<Stamp>)>| {
        values.push((
            path.to_owned(),
            Stamp::at(path),
            std::fs::metadata(path).ok().map(|m| Stamp::of(&m)),
        ));
    };
    if let Some(icon) = custom_name {
        let path = PathBuf::from(&icon);
        if path.is_absolute() {
            dependency(&path, &mut dependencies);
            match custom_icon_at_edge(&path, edge) {
                Ok(p) => custom = Some(p),
                Err(e) => error = Some(e.to_string()),
            }
        } else if valid_icon(&icon) {
            icons.push(icon.clone());
            for suffix in [".png", ".svg", ".xpm"] {
                if let Some(base) = icon.strip_suffix(suffix) {
                    if valid_icon(base) {
                        icons.push(base.into());
                    }
                }
            }
        }
    }
    if directory && thumbnails && custom.is_none() {
        for name in [
            "Folder.jpg",
            "folder.jpg",
            "Folder.JPG",
            "folder.JPG",
            "folder.jpeg",
            "folder.JPEG",
            "Folder.JPEG",
            "Folder.jpeg",
            "Cover.jpg",
            "cover.jpg",
            "Cover.jpeg",
            "cover.jpeg",
            "albumart.jpg",
            "albumart.jpeg",
            "fanart.jpg",
            "Fanart.jpg",
            "fanart.JPG",
            "Fanart.JPG",
            "FANART.JPG",
            "FANART.jpg",
        ] {
            let file = path.join(name);
            let stamp = Stamp::at(&file);
            dependency(&file, &mut dependencies);
            if stamp.is_some() {
                if let Ok(pixels) = custom_icon_at_edge(&file, edge) {
                    custom = Some(pixels);
                    break;
                }
            }
        }
    }
    if directory {
        icons.push("folder".into());
    } else {
        icons.push(mime.replace('/', "-"));
        icons.push(
            match mime.split('/').next() {
                Some("image") => "image-x-generic",
                Some("audio") => "audio-x-generic",
                Some("video") => "video-x-generic",
                Some("text") => "text-x-generic",
                _ if path.extension().is_some_and(|e| e == "desktop") => "application-x-desktop",
                _ if target.as_ref().is_some_and(|m| m.mode() & 0o111 != 0) => {
                    "application-x-executable"
                }
                _ => "text-x-generic",
            }
            .into(),
        );
    }
    icons.push("text-x-generic".into());
    icons.push("image-missing".into());
    icons.dedup();
    let mut emblems = vec![];
    if let Some(target) = &target {
        if !access(target, 4) {
            emblems.push("emblem-unreadable".into());
        } else if !access(target, 2) {
            emblems.push("emblem-readonly".into());
        }
    }
    let link = if meta.file_type().is_symlink() {
        emblems.push("emblem-symbolic-link".into());
        std::fs::read_link(path).ok()
    } else {
        None
    };
    if link.is_some() && target.is_none() {
        emblems.push("emblem-unreadable".into());
    }
    let info = target.as_ref().unwrap_or(&meta);
    let date = crate::local_time::CivilDate::from_days_since_epoch(info.mtime().div_euclid(86400));
    let seconds = info.mtime().rem_euclid(86400);
    let size = if info.len() < 1000 {
        format!("{} bytes", info.len())
    } else {
        format!("{:.1} kB", info.len() as f64 / 1000.0)
    };
    let tooltip = format!(
        "{}Name: {label}\nType: {mime}\nSize: {size}\nLast modified: {:04}-{:02}-{:02} {:02}:{:02} UTC{}",
        if comment.is_empty() {
            String::new()
        } else {
            format!("{comment}\n")
        },
        date.year,
        date.month,
        date.day,
        seconds / 3600,
        seconds % 3600 / 60,
        link.as_ref()
            .map(|p| format!(
                "\nLink: {}{}",
                text(&p.to_string_lossy()),
                if target.is_none() { " (broken)" } else { "" }
            ))
            .unwrap_or_default()
    );
    if Stamp::at(path) != Some(stamp.clone())
        || dependencies.iter().any(|(path, stamp, target)| {
            Stamp::at(path) != *stamp
                || std::fs::metadata(path).ok().map(|m| Stamp::of(&m)) != *target
        })
        || std::fs::metadata(path).ok().map(|m| Stamp::of(&m)) != target_stamp
    {
        return Err(bad("Desktop file changed during metadata observation"));
    }
    Ok(Item {
        identity: None,
        device: None,
        trash: None,
        id: 0,
        uri,
        path: Some(path.into()),
        name,
        label,
        kind: Kind::File { hidden },
        directory,
        available: true,
        mime,
        icons,
        emblems,
        tooltip,
        assigned: None,
        stamp: Some(stamp),
        target_stamp,
        link,
        dependencies,
        custom,
        error,
    })
}
pub fn special(uri: String, name: &str, kind: Kind, icon: &str, path: Option<PathBuf>) -> Item {
    Item {
        identity: None,
        device: None,
        trash: None,
        id: 0,
        uri,
        path,
        name: name.into(),
        label: name.into(),
        kind,
        directory: true,
        available: true,
        mime: "inode/directory".into(),
        icons: vec![icon.into(), "folder".into()],
        emblems: vec![],
        tooltip: name.into(),
        assigned: None,
        stamp: None,
        target_stamp: None,
        link: None,
        dependencies: vec![],
        custom: None,
        error: None,
    }
}

//! Module: hexface.panel_applications
//! Purpose: Resolve live application-menu trees and typed desktop-entry launcher plans.
//! Created: 2026-12-07
//! Architecture: Bounded XDG file observations feed pure menu/Exec policy. Native adapters
//! own widgets and drops; std processes and installed SDK codecs perform explicit launches.

use crate::uri_launcher::{DesktopDirectories, UriLaunchRequest, file_uri_path};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_ENTRIES: usize = 4096;
pub const MAX_ENTRY_BYTES: usize = 64 * 1024;
pub const MAX_MENU_BYTES: usize = 1024 * 1024;
pub const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_GROUP_ENTRIES: usize = 32;
pub const MAX_DROP_BYTES: usize = 64 * 1024;
pub const MAX_DROP_URIS: usize = 256;
const MAX_DEPTH: usize = 24;
const MAX_XML_NODES: usize = 8192;
const MAX_MERGES: usize = 64;
const MAX_TEXT: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplicationsSettings {
    pub custom_file: Option<PathBuf>,
    pub generic_names: bool,
    pub icons: bool,
    pub tooltips: bool,
    pub title: String,
    pub button_icon: String,
    pub show_title: bool,
}
impl Default for ApplicationsSettings {
    fn default() -> Self {
        Self {
            custom_file: None,
            generic_names: false,
            icons: true,
            tooltips: true,
            title: "Start".into(),
            button_icon: "applications-other".into(),
            show_title: true,
        }
    }
}
impl ApplicationsSettings {
    pub fn validate(&self) -> io::Result<()> {
        if self.title.len() > MAX_TEXT
            || self.title.contains('\0')
            || self.button_icon.len() > MAX_TEXT
            || self.button_icon.contains('\0')
            || self
                .custom_file
                .as_ref()
                .is_some_and(|p| !p.is_absolute() || p.as_os_str().len() > MAX_TEXT)
        {
            return Err(invalid("application menu preferences"));
        }
        Ok(())
    }
    pub fn value(&self) -> Value {
        json!({"custom_file":self.custom_file,"generic_names":self.generic_names,"icons":self.icons,"tooltips":self.tooltips,"title":self.title,"button_icon":self.button_icon,"show_title":self.show_title})
    }
    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(
            v,
            &[
                "custom_file",
                "generic_names",
                "icons",
                "tooltips",
                "title",
                "button_icon",
                "show_title",
            ],
        )?;
        let s = Self {
            custom_file: if v["custom_file"].is_null() {
                None
            } else {
                Some(PathBuf::from(text(v, "custom_file")?))
            },
            generic_names: flag(v, "generic_names")?,
            icons: flag(v, "icons")?,
            tooltips: flag(v, "tooltips")?,
            title: text(v, "title")?,
            button_icon: text(v, "button_icon")?,
            show_title: flag(v, "show_title")?,
        };
        s.validate()?;
        Ok(s)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LauncherSettings {
    pub entries: Vec<String>,
    pub show_label: bool,
    pub tooltips: bool,
    pub move_first: bool,
    pub internal_arrow: bool,
}
impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            show_label: true,
            tooltips: true,
            move_first: false,
            internal_arrow: false,
        }
    }
}
impl LauncherSettings {
    pub fn validate(&self) -> io::Result<()> {
        if self.entries.len() > MAX_GROUP_ENTRIES
            || self
                .entries
                .iter()
                .any(|s| !desktop_id(s) || s.starts_with("hexface-import-"))
            || self.entries.iter().collect::<BTreeSet<_>>().len() != self.entries.len()
        {
            return Err(invalid("launcher group: use unique installed desktop IDs"));
        }
        Ok(())
    }
    pub fn value(&self) -> Value {
        json!({"entries":self.entries,"show_label":self.show_label,"tooltips":self.tooltips,"move_first":self.move_first,"internal_arrow":self.internal_arrow})
    }
    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(
            v,
            &[
                "entries",
                "show_label",
                "tooltips",
                "move_first",
                "internal_arrow",
            ],
        )?;
        let s = Self {
            entries: v["entries"]
                .as_array()
                .ok_or_else(|| invalid("launcher entries"))?
                .iter()
                .map(|s| {
                    s.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("launcher entry"))
                })
                .collect::<io::Result<_>>()?,
            show_label: flag(v, "show_label")?,
            tooltips: flag(v, "tooltips")?,
            move_first: flag(v, "move_first")?,
            internal_arrow: flag(v, "internal_arrow")?,
        };
        s.validate()?;
        Ok(s)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    pub exec: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ApplicationEntry {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic_name: String,
    pub comment: String,
    pub keywords: String,
    pub icon: Option<String>,
    pub categories: BTreeSet<String>,
    pub visible: bool,
    pub exec: Option<String>,
    pub terminal: bool,
    pub directory: Option<PathBuf>,
    pub dbus: bool,
    pub startup_notify: bool,
    pub prefers_non_default_gpu: bool,
    pub actions: Vec<DesktopAction>,
}
impl ApplicationEntry {
    pub fn read(
        id: &str,
        path: &Path,
        desktops: &[String],
        languages: &[String],
    ) -> io::Result<Option<Self>> {
        Self::parse(
            id,
            path,
            desktops,
            languages,
            &read_bounded(path, MAX_ENTRY_BYTES)?,
        )
    }
    fn parse(
        id: &str,
        path: &Path,
        desktops: &[String],
        languages: &[String],
        bytes: &[u8],
    ) -> io::Result<Option<Self>> {
        let ini = parse_ini(bytes)?;
        let Some(main) = ini.get("Desktop Entry") else {
            return Ok(None);
        };
        if main.get("Type").map(String::as_str) != Some("Application") || truth(main, "Hidden") {
            return Ok(None);
        }
        let name = localized(main, "Name", languages);
        if name.is_empty() {
            return Ok(None);
        }
        let exec = main.get("Exec").filter(|s| !s.is_empty()).cloned();
        let dbus = truth(main, "DBusActivatable");
        if exec.is_none() && !dbus {
            return Ok(None);
        }
        let visible = !truth(main, "NoDisplay")
            && main
                .get("OnlyShowIn")
                .is_none_or(|s| list(s).iter().any(|d| desktops.contains(d)))
            && main
                .get("NotShowIn")
                .is_none_or(|s| !list(s).iter().any(|d| desktops.contains(d)))
            && main
                .get("TryExec")
                .is_none_or(|s| find_program(s).is_some());
        let actions = list(main.get("Actions").map(String::as_str).unwrap_or(""))
            .into_iter()
            .filter_map(|id| {
                let group = ini.get(&format!("Desktop Action {id}"))?;
                let name = localized(group, "Name", languages);
                let exec = group.get("Exec")?.clone();
                (!name.is_empty()).then_some(DesktopAction { id, name, exec })
            })
            .collect();
        Ok(Some(Self {
            id: id.into(),
            path: path.into(),
            name,
            generic_name: localized(main, "GenericName", languages),
            comment: localized(main, "Comment", languages),
            keywords: localized(main, "Keywords", languages),
            icon: main.get("Icon").filter(|s| !s.is_empty()).cloned(),
            categories: list(main.get("Categories").map(String::as_str).unwrap_or(""))
                .into_iter()
                .collect(),
            visible,
            exec,
            terminal: truth(main, "Terminal"),
            directory: main
                .get("Path")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            dbus,
            startup_notify: truth(main, "StartupNotify"),
            prefers_non_default_gpu: truth(main, "PrefersNonDefaultGPU"),
            actions,
        }))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ApplicationCatalog {
    pub entries: BTreeMap<String, ApplicationEntry>,
    pub revision: u64,
}
impl ApplicationCatalog {
    pub fn load(roots: &[PathBuf], desktops: &[String], languages: &[String]) -> io::Result<Self> {
        Self::collect(roots, desktops, languages, None)
    }
    fn collect(
        roots: &[PathBuf],
        desktops: &[String],
        languages: &[String],
        stop: Option<&AtomicBool>,
    ) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let mut bytes = 0usize;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for root in roots {
            scan(root, root, 0, &mut files, stop)?;
        }
        let mut entries = BTreeMap::new();
        for (id, path) in files {
            checkpoint(stop)?;
            let data = match read_bounded(&path, MAX_ENTRY_BYTES) {
                Ok(data) => data,
                // A broken or disappearing override still masks lower priority entries.
                Err(_) if stop.is_some() => continue,
                Err(error) => return Err(error),
            };
            bytes = bytes
                .checked_add(data.len())
                .ok_or_else(|| invalid("catalog capacity"))?;
            if bytes > MAX_CATALOG_BYTES {
                return Err(invalid("catalog byte limit"));
            }
            path.hash(&mut hasher);
            data.hash(&mut hasher);
            if let Ok(Some(entry)) = ApplicationEntry::parse(&id, &path, desktops, languages, &data)
            {
                entry.hash(&mut hasher);
                entries.insert(id, entry);
            }
        }
        Ok(Self {
            entries,
            revision: hasher.finish(),
        })
    }
}
fn checkpoint(stop: Option<&AtomicBool>) -> io::Result<()> {
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}
/// Resolve one identity using the same precedence and nested-ID rules as
/// the catalog, including a hidden or broken higher-priority override.
pub(crate) fn desktop_path(roots: &[PathBuf], id: &str) -> io::Result<Option<PathBuf>> {
    let mut files = BTreeMap::new();
    for root in roots {
        scan(root, root, 0, &mut files, None)?;
        if let Some(path) = files.remove(id) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
fn scan(
    root: &Path,
    path: &Path,
    depth: usize,
    files: &mut BTreeMap<String, PathBuf>,
    stop: Option<&AtomicBool>,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(invalid("application directory depth"));
    }
    let entries = match std::fs::read_dir(path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut entries = entries.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        checkpoint(stop)?;
        let ty = entry.file_type()?;
        let path = entry.path();
        if ty.is_dir() {
            scan(root, &path, depth + 1, files, stop)?;
        } else if path.extension().is_some_and(|x| x == "desktop") && path.is_file() {
            let id = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "-");
            files.entry(id).or_insert(path);
            if files.len() > MAX_ENTRIES {
                return Err(invalid("application entry count"));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MenuNode {
    Application(String),
    Menu {
        id: String,
        name: String,
        icon: Option<String>,
        children: Vec<MenuNode>,
    },
    Separator,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MenuModel {
    pub entries: Vec<MenuNode>,
    pub revision: u64,
    pub source: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct XmlNode {
    tag: String,
    text: String,
    attrs: BTreeMap<String, String>,
    children: Vec<XmlNode>,
}
struct Xml<'a> {
    rest: &'a str,
    nodes: usize,
}
impl Xml<'_> {
    fn skip(&mut self) -> io::Result<()> {
        loop {
            self.rest = self.rest.trim_start();
            let end = if self.rest.starts_with("<!--") {
                Some("-->")
            } else if self.rest.starts_with("<?xml") {
                Some("?>")
            } else if self.rest.starts_with("<!DOCTYPE") {
                let index = self.rest.find('>').ok_or_else(|| invalid("menu doctype"))?;
                if self.rest[..index].contains('[') {
                    return Err(invalid("menu entities are unsupported"));
                }
                Some(">")
            } else {
                None
            };
            let Some(end) = end else {
                return Ok(());
            };
            let i = self
                .rest
                .find(end)
                .ok_or_else(|| invalid("XML declaration"))?;
            self.rest = &self.rest[i + end.len()..];
        }
    }
    fn node(&mut self, depth: usize) -> io::Result<XmlNode> {
        self.skip()?;
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_XML_NODES || !self.rest.starts_with('<') {
            return Err(invalid("menu XML bounds"));
        }
        self.rest = &self.rest[1..];
        let mut quote = None;
        let end = self
            .rest
            .char_indices()
            .find_map(|(i, c)| {
                if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c == '>' {
                    return Some(i);
                }
                None
            })
            .ok_or_else(|| invalid("XML start tag"))?;
        let start = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        let empty = start.trim_end().ends_with('/');
        let mut header = start.trim_end_matches('/').trim();
        let n = header.find(char::is_whitespace).unwrap_or(header.len());
        let tag = header[..n].to_owned();
        if tag.is_empty() || tag.starts_with(['!', '/', '?']) {
            return Err(invalid("menu XML tag"));
        }
        header = header[n..].trim();
        let mut attrs = BTreeMap::new();
        while !header.is_empty() {
            let equal = header.find('=').ok_or_else(|| invalid("XML attribute"))?;
            let key = header[..equal].trim();
            header = header[equal + 1..].trim_start();
            let q = header
                .chars()
                .next()
                .filter(|c| *c == '\'' || *c == '"')
                .ok_or_else(|| invalid("XML attribute quotes"))?;
            header = &header[q.len_utf8()..];
            let end = header.find(q).ok_or_else(|| invalid("XML attribute end"))?;
            if attrs
                .insert(key.into(), unescape_xml(&header[..end])?)
                .is_some()
            {
                return Err(invalid("duplicate XML attribute"));
            }
            header = header[end + q.len_utf8()..].trim_start();
        }
        let mut node = XmlNode {
            tag,
            text: String::new(),
            attrs,
            children: Vec::new(),
        };
        if empty {
            return Ok(node);
        }
        loop {
            self.skip()?;
            if self.rest.starts_with("</") {
                let end = self
                    .rest
                    .find('>')
                    .ok_or_else(|| invalid("XML closing tag"))?;
                if self.rest[2..end].trim() != node.tag {
                    return Err(invalid("mismatched XML tag"));
                }
                self.rest = &self.rest[end + 1..];
                node.text = node.text.trim().into();
                return Ok(node);
            }
            if self.rest.starts_with('<') {
                node.children.push(self.node(depth + 1)?);
            } else {
                let end = self
                    .rest
                    .find('<')
                    .ok_or_else(|| invalid("XML unclosed element"))?;
                node.text.push_str(&unescape_xml(&self.rest[..end])?);
                self.rest = &self.rest[end..];
            }
        }
    }
}
fn unescape_xml(s: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.find(';').ok_or_else(|| invalid("XML entity"))?;
        let entity = &rest[..end];
        let c = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            s if s.starts_with("#x") => char::from_u32(
                u32::from_str_radix(&s[2..], 16).map_err(|_| invalid("XML character"))?,
            )
            .ok_or_else(|| invalid("XML character"))?,
            s if s.starts_with('#') => {
                char::from_u32(s[1..].parse().map_err(|_| invalid("XML character"))?)
                    .ok_or_else(|| invalid("XML character"))?
            }
            _ => return Err(invalid("external XML entity")),
        };
        if c == '\0' {
            return Err(invalid("XML NUL"));
        }
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[derive(Clone)]
pub struct MenuInventory {
    pub catalog: ApplicationCatalog,
    pub model: MenuModel,
}
impl MenuInventory {
    pub fn load(
        directories: &DesktopDirectories,
        languages: &[String],
        settings: &ApplicationsSettings,
    ) -> io::Result<Self> {
        Self::resolve(directories, languages, settings, None)
    }
    /// The finder collects menu pools, including items omitted from a panel Layout.
    pub(crate) fn finder(
        directories: &DesktopDirectories,
        languages: &[String],
        stop: &AtomicBool,
    ) -> io::Result<Self> {
        Self::resolve(
            directories,
            languages,
            &ApplicationsSettings::default(),
            Some(stop),
        )
    }
    fn resolve(
        directories: &DesktopDirectories,
        languages: &[String],
        settings: &ApplicationsSettings,
        stop: Option<&AtomicBool>,
    ) -> io::Result<Self> {
        settings.validate()?;
        let source = if let Some(file) = &settings.custom_file {
            Some(file.clone())
        } else {
            let prefix = std::env::var("XDG_MENU_PREFIX").unwrap_or_else(|_| "xfce-".into());
            directories
                .config
                .iter()
                .flat_map(|d| {
                    [
                        d.join("menus").join(format!("{prefix}applications.menu")),
                        d.join("menus/applications.menu"),
                        d.join("menus/xfce-applications.menu"),
                    ]
                })
                .find(|p| p.is_file())
        };
        let mut loader = MenuLoader {
            stop,
            directories,
            languages,
            visited: BTreeSet::new(),
            app_dirs: directories
                .data
                .iter()
                .map(|p| p.join("applications"))
                .collect(),
            directory_dirs: directories
                .data
                .iter()
                .map(|p| p.join("desktop-directories"))
                .collect(),
            revision: std::collections::hash_map::DefaultHasher::new(),
            bytes: 0,
        };
        let mut tree = source.as_ref().map(|p| loader.load(p, 0)).transpose()?;
        if let Some(tree) = &mut tree {
            check_tree(tree, 0, &mut 0)?;
            apply_moves(tree, 0)?;
            check_tree(tree, 0, &mut 0)?;
        }
        let catalog =
            ApplicationCatalog::collect(&loader.app_dirs, &directories.desktops, languages, stop)?;
        catalog.revision.hash(&mut loader.revision);
        let mut allocated = BTreeSet::new();
        if let Some(tree) = &tree {
            preallocate(tree, &catalog, &mut allocated, stop)?;
        }
        let entries = if let Some(tree) = tree {
            loader.render(&tree, &catalog, &mut allocated, None)?
        } else {
            default_categories(&catalog)
        };
        Ok(Self {
            catalog,
            model: MenuModel {
                entries,
                revision: loader.revision.finish(),
                source,
            },
        })
    }
}
struct MenuLoader<'a> {
    stop: Option<&'a AtomicBool>,
    directories: &'a DesktopDirectories,
    languages: &'a [String],
    visited: BTreeSet<PathBuf>,
    app_dirs: Vec<PathBuf>,
    directory_dirs: Vec<PathBuf>,
    revision: std::collections::hash_map::DefaultHasher,
    bytes: usize,
}
impl MenuLoader<'_> {
    fn load(&mut self, path: &Path, depth: usize) -> io::Result<XmlNode> {
        if depth > MAX_DEPTH || self.visited.len() >= MAX_MERGES {
            return Err(invalid("menu merge limit"));
        }
        let path = path.canonicalize()?;
        if !self.visited.insert(path.clone()) {
            return Err(invalid("cyclic menu merge"));
        }
        let data = read_bounded(&path, MAX_MENU_BYTES)?;
        self.bytes += data.len();
        if self.bytes > MAX_CATALOG_BYTES {
            return Err(invalid("merged menu byte limit"));
        }
        path.hash(&mut self.revision);
        data.hash(&mut self.revision);
        let text = std::str::from_utf8(&data).map_err(|_| invalid("menu UTF-8"))?;
        let mut parser = Xml {
            rest: text,
            nodes: 0,
        };
        let mut node = parser.node(0)?;
        parser.skip()?;
        if !parser.rest.is_empty() || node.tag != "Menu" {
            return Err(invalid("menu root"));
        }
        self.expand(&mut node, &path, depth)?;
        self.visited.remove(&path);
        Ok(node)
    }
    fn expand(&mut self, node: &mut XmlNode, file: &Path, depth: usize) -> io::Result<()> {
        let mut children = Vec::new();
        for mut child in std::mem::take(&mut node.children) {
            match child.tag.as_str() {
                "Menu" => {
                    self.expand(&mut child, file, depth)?;
                    if let Some(old) = children
                        .iter_mut()
                        .find(|n: &&mut XmlNode| n.tag == "Menu" && name(n) == name(&child))
                    {
                        old.children.extend(child.children);
                    } else {
                        children.push(child);
                    }
                }
                "AppDir" => self.app_dirs.insert(0, relative(file, &child.text)),
                "DirectoryDir" => self.directory_dirs.insert(0, relative(file, &child.text)),
                "DefaultAppDirs" | "DefaultDirectoryDirs" => (),
                "MergeFile" => {
                    let merge = if child.attrs.get("type").is_some_and(|s| s == "parent") {
                        self.parent_menu(file)
                    } else {
                        Some(relative(file, &child.text))
                    };
                    if let Some(path) = merge.filter(|p| p.is_file()) {
                        let merged = self.load(&path, depth + 1)?;
                        children.extend(merged.children);
                    }
                }
                "MergeDir" | "DefaultMergeDirs" => {
                    let dirs = if child.tag == "MergeDir" {
                        vec![relative(file, &child.text)]
                    } else {
                        let stem = file
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("applications");
                        self.directories
                            .config
                            .iter()
                            .rev()
                            .map(|d| d.join("menus").join(format!("{stem}-merged")))
                            .collect()
                    };
                    for dir in dirs {
                        if let Ok(list) = std::fs::read_dir(&dir) {
                            let mut files = list
                                .filter_map(Result::ok)
                                .map(|e| e.path())
                                .filter(|p| p.extension().is_some_and(|s| s == "menu"))
                                .collect::<Vec<_>>();
                            files.sort();
                            for path in files {
                                let merged = self.load(&path, depth + 1)?;
                                children.extend(merged.children);
                            }
                        }
                    }
                }
                _ => children.push(child),
            }
        }
        // MenuSpec merges menus with identical internal names, retaining declaration order.
        let mut merged: Vec<XmlNode> = Vec::new();
        for child in children {
            if child.tag == "Menu" {
                if let Some(old) = merged
                    .iter_mut()
                    .find(|n| n.tag == "Menu" && name(n) == name(&child))
                {
                    old.children.extend(child.children);
                    continue;
                }
            }
            merged.push(child);
        }
        node.children = merged;
        Ok(())
    }
    fn parent_menu(&self, file: &Path) -> Option<PathBuf> {
        let name = file.file_name()?;
        let mut after = false;
        for root in &self.directories.config {
            let p = root.join("menus").join(name);
            if p.canonicalize().ok().as_deref() == Some(file) {
                after = true;
                continue;
            }
            if after && p.is_file() {
                return Some(p);
            }
        }
        None
    }
    fn render(
        &mut self,
        node: &XmlNode,
        catalog: &ApplicationCatalog,
        allocated: &mut BTreeSet<String>,
        inherited: Option<&XmlNode>,
    ) -> io::Result<Vec<MenuNode>> {
        checkpoint(self.stop)?;
        if last_flag(node, "Deleted", "NotDeleted") {
            return Ok(Vec::new());
        }
        let only = last_flag(node, "OnlyUnallocated", "NotOnlyUnallocated");
        let mut children = Vec::new();
        let default = node
            .children
            .iter()
            .rev()
            .find(|n| n.tag == "DefaultLayout")
            .or(inherited);
        for menu in node
            .children
            .iter()
            .filter(|n| n.tag == "Menu" && !last_flag(n, "OnlyUnallocated", "NotOnlyUnallocated"))
            .chain(node.children.iter().filter(|n| {
                n.tag == "Menu" && last_flag(n, "OnlyUnallocated", "NotOnlyUnallocated")
            }))
        {
            let mut title = name(menu);
            let mut icon = None;
            let mut hidden = false;
            if let Some(directory) = menu.children.iter().rev().find(|n| n.tag == "Directory") {
                if let Some(path) = self
                    .directory_dirs
                    .iter()
                    .map(|p| p.join(&directory.text))
                    .find(|p| p.is_file())
                {
                    let data = read_bounded(&path, MAX_ENTRY_BYTES)?;
                    data.hash(&mut self.revision);
                    if let Ok(ini) = read_ini(&path) {
                        if let Some(main) = ini.get("Desktop Entry") {
                            let localized = localized(main, "Name", self.languages);
                            if !localized.is_empty() {
                                title = localized;
                            }
                            icon = main.get("Icon").cloned();
                            hidden = truth(main, "NoDisplay")
                                || truth(main, "Hidden")
                                || main.get("OnlyShowIn").is_some_and(|s| {
                                    !list(s)
                                        .iter()
                                        .any(|d| self.directories.desktops.contains(d))
                                })
                                || main.get("NotShowIn").is_some_and(|s| {
                                    list(s)
                                        .iter()
                                        .any(|d| self.directories.desktops.contains(d))
                                });
                        }
                    }
                }
            }
            if hidden {
                continue;
            }
            let items = self.render(menu, catalog, allocated, default)?;
            if !items.is_empty() {
                children.push(MenuNode::Menu {
                    id: name(menu),
                    name: title,
                    icon,
                    children: items,
                });
            }
        }
        for app in catalog.entries.values().filter(|a| a.visible) {
            let include = node
                .children
                .iter()
                .filter(|n| n.tag == "Include")
                .any(|n| n.children.iter().any(|r| matches_rule(r, app)));
            let exclude = node
                .children
                .iter()
                .filter(|n| n.tag == "Exclude")
                .any(|n| n.children.iter().any(|r| matches_rule(r, app)));
            if include && !exclude && (!only || !allocated.contains(&app.id)) {
                children.push(MenuNode::Application(app.id.clone()));
                allocated.insert(app.id.clone());
            }
        }
        if self.stop.is_some() {
            return Ok(children);
        }
        children.sort_by_key(|n| node_label(n, catalog).to_lowercase());
        let layout = node
            .children
            .iter()
            .rev()
            .find(|n| n.tag == "Layout")
            .or(default);
        if let Some(layout) = layout {
            let mut output = Vec::new();
            for order in &layout.children {
                match order.tag.as_str() {
                    "Separator" => {
                        if !output.is_empty() && !matches!(output.last(), Some(MenuNode::Separator))
                        {
                            output.push(MenuNode::Separator)
                        }
                    }
                    "Filename" | "Menuname" => {
                        let position = children.iter().position(|n| match n {
                            MenuNode::Application(id) => {
                                order.tag == "Filename" && id == &order.text
                            }
                            MenuNode::Menu { id, .. } => {
                                order.tag == "Menuname" && id == &order.text
                            }
                            _ => false,
                        });
                        if let Some(i) = position {
                            output.push(children.remove(i));
                        }
                    }
                    "Merge" => {
                        let kind = order.attrs.get("type").map(String::as_str).unwrap_or("all");
                        let mut i = 0;
                        while i < children.len() {
                            let reserved = layout.children.iter().any(|n| match &children[i] {
                                MenuNode::Application(id) => n.tag == "Filename" && n.text == *id,
                                MenuNode::Menu { id, .. } => n.tag == "Menuname" && n.text == *id,
                                _ => false,
                            });
                            if !reserved
                                && (kind == "all"
                                    || kind == "menus"
                                        && matches!(children[i], MenuNode::Menu { .. })
                                    || kind == "files"
                                        && matches!(children[i], MenuNode::Application(_)))
                            {
                                output.push(children.remove(i));
                            } else {
                                i += 1;
                            }
                        }
                    }
                    _ => return Err(invalid("unsupported menu layout element")),
                }
            }
            while matches!(output.last(), Some(MenuNode::Separator)) {
                output.pop();
            }
            Ok(output)
        } else {
            Ok(children)
        }
    }
}
// Allocate regular menus before OnlyUnallocated, independent of sibling/layout order.
fn preallocate(
    node: &XmlNode,
    catalog: &ApplicationCatalog,
    allocated: &mut BTreeSet<String>,
    stop: Option<&AtomicBool>,
) -> io::Result<()> {
    checkpoint(stop)?;
    if last_flag(node, "Deleted", "NotDeleted") {
        return Ok(());
    }
    if !last_flag(node, "OnlyUnallocated", "NotOnlyUnallocated") {
        for app in catalog.entries.values().filter(|a| a.visible) {
            if node
                .children
                .iter()
                .filter(|n| n.tag == "Include")
                .any(|n| n.children.iter().any(|r| matches_rule(r, app)))
                && !node
                    .children
                    .iter()
                    .filter(|n| n.tag == "Exclude")
                    .any(|n| n.children.iter().any(|r| matches_rule(r, app)))
            {
                allocated.insert(app.id.clone());
            }
        }
    }
    for menu in node.children.iter().filter(|n| n.tag == "Menu") {
        preallocate(menu, catalog, allocated, stop)?;
    }
    Ok(())
}
fn check_tree(node: &XmlNode, depth: usize, count: &mut usize) -> io::Result<()> {
    *count += 1;
    if depth > MAX_DEPTH || *count > MAX_XML_NODES {
        return Err(invalid("merged menu tree bounds"));
    }
    for child in &node.children {
        check_tree(child, depth + 1, count)?;
    }
    Ok(())
}
fn apply_moves(node: &mut XmlNode, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(invalid("moved menu depth"));
    }
    let moves = node
        .children
        .iter()
        .filter(|n| n.tag == "Move")
        .cloned()
        .collect::<Vec<_>>();
    for movement in moves {
        let old = movement
            .children
            .iter()
            .find(|n| n.tag == "Old")
            .ok_or_else(|| invalid("menu Move requires Old"))?
            .text
            .clone();
        let new = movement
            .children
            .iter()
            .find(|n| n.tag == "New")
            .ok_or_else(|| invalid("menu Move requires New"))?
            .text
            .clone();
        let old = menu_path(&old)?;
        let new = menu_path(&new)?;
        if old == new {
            continue;
        }
        if let Some(mut moving) = take_menu(node, &old) {
            moving.children.retain(|n| n.tag != "Name");
            moving.children.insert(
                0,
                XmlNode {
                    tag: "Name".into(),
                    text: new.last().unwrap().to_string(),
                    attrs: BTreeMap::new(),
                    children: Vec::new(),
                },
            );
            insert_menu(node, &new, moving);
        }
    }
    node.children.retain(|n| n.tag != "Move");
    for child in node.children.iter_mut().filter(|n| n.tag == "Menu") {
        apply_moves(child, depth + 1)?;
    }
    Ok(())
}
fn menu_path(path: &str) -> io::Result<Vec<&str>> {
    let parts = path.split('/').collect::<Vec<_>>();
    if parts.len() > MAX_DEPTH
        || parts
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(invalid("menu Move path"));
    }
    Ok(parts)
}
fn take_menu(node: &mut XmlNode, path: &[&str]) -> Option<XmlNode> {
    let index = node
        .children
        .iter()
        .position(|n| n.tag == "Menu" && name(n) == path[0])?;
    if path.len() == 1 {
        Some(node.children.remove(index))
    } else {
        take_menu(&mut node.children[index], &path[1..])
    }
}
fn insert_menu(node: &mut XmlNode, path: &[&str], moving: XmlNode) {
    if let Some(index) = node
        .children
        .iter()
        .position(|n| n.tag == "Menu" && name(n) == path[0])
    {
        if path.len() == 1 {
            node.children[index].children.extend(moving.children);
        } else {
            insert_menu(&mut node.children[index], &path[1..], moving);
        }
    } else if path.len() == 1 {
        node.children.push(moving);
    } else {
        let mut parent = XmlNode {
            tag: "Menu".into(),
            text: String::new(),
            attrs: BTreeMap::new(),
            children: vec![XmlNode {
                tag: "Name".into(),
                text: path[0].into(),
                attrs: BTreeMap::new(),
                children: Vec::new(),
            }],
        };
        insert_menu(&mut parent, &path[1..], moving);
        node.children.push(parent);
    }
}

fn matches_rule(rule: &XmlNode, app: &ApplicationEntry) -> bool {
    match rule.tag.as_str() {
        "All" => true,
        "Filename" => rule.text == app.id,
        "Category" => app.categories.contains(&rule.text),
        "And" => rule.children.iter().all(|r| matches_rule(r, app)),
        "Or" => rule.children.iter().any(|r| matches_rule(r, app)),
        "Not" => !rule.children.iter().any(|r| matches_rule(r, app)),
        _ => false,
    }
}
fn last_flag(node: &XmlNode, yes: &str, no: &str) -> bool {
    node.children
        .iter()
        .rev()
        .find(|n| n.tag == yes || n.tag == no)
        .is_some_and(|n| n.tag == yes)
}
fn name(node: &XmlNode) -> String {
    node.children
        .iter()
        .find(|n| n.tag == "Name")
        .map(|n| n.text.clone())
        .unwrap_or_default()
}
fn node_label(node: &MenuNode, c: &ApplicationCatalog) -> String {
    match node {
        MenuNode::Application(id) => c
            .entries
            .get(id)
            .map(|a| a.name.clone())
            .unwrap_or_default(),
        MenuNode::Menu { name, .. } => name.clone(),
        MenuNode::Separator => String::new(),
    }
}
fn default_categories(catalog: &ApplicationCatalog) -> Vec<MenuNode> {
    let categories = [
        ("Development", "Development"),
        ("Education", "Education"),
        ("Game", "Games"),
        ("Graphics", "Graphics"),
        ("Network", "Internet"),
        ("AudioVideo", "Multimedia"),
        ("Office", "Office"),
        ("Settings", "Settings"),
        ("System", "System"),
        ("Utility", "Accessories"),
    ];
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for (key, label) in categories {
        let mut entries = catalog
            .entries
            .values()
            .filter(|a| a.visible && a.categories.contains(key))
            .map(|a| {
                used.insert(a.id.clone());
                MenuNode::Application(a.id.clone())
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|n| node_label(n, catalog).to_lowercase());
        if !entries.is_empty() {
            out.push(MenuNode::Menu {
                id: key.into(),
                name: label.into(),
                icon: None,
                children: entries,
            });
        }
    }
    let mut others = catalog
        .entries
        .values()
        .filter(|a| a.visible && !used.contains(&a.id))
        .map(|a| MenuNode::Application(a.id.clone()))
        .collect::<Vec<_>>();
    others.sort_by_key(|n| node_label(n, catalog).to_lowercase());
    if !others.is_empty() {
        out.push(MenuNode::Menu {
            id: "Other".into(),
            name: "Other".into(),
            icon: None,
            children: others,
        });
    }
    out
}
fn relative(file: &Path, value: &str) -> PathBuf {
    let p = Path::new(value);
    if p.is_absolute() {
        p.into()
    } else {
        file.parent().unwrap_or(Path::new("/")).join(p)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandPlan {
    pub argv: Vec<String>,
    pub directory: Option<PathBuf>,
    pub terminal: bool,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LaunchPlan {
    Commands(Vec<CommandPlan>),
    Bus {
        name: String,
        uris: Vec<String>,
        action: Option<String>,
    },
}

pub fn validate_uris(uris: &[String]) -> io::Result<()> {
    if uris.is_empty()
        || uris.len() > MAX_DROP_URIS
        || uris.iter().map(String::len).sum::<usize>() > MAX_DROP_BYTES
    {
        return Err(invalid("drop URI count/size"));
    }
    for uri in uris {
        let file = uri.starts_with("file:");
        let valid = if file {
            file_uri_path(uri).is_some()
        } else {
            UriLaunchRequest::new(uri).is_ok()
        };
        let bytes = uri.as_bytes();
        let bad_escape = bytes.iter().enumerate().any(|(i, b)| {
            *b == b'%'
                && (i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit())
        });
        if uri.chars().any(|c| c.is_control() || c.is_whitespace()) || !valid || bad_escape {
            return Err(invalid("invalid drop URI"));
        }
    }
    Ok(())
}
pub fn launch_plan(
    app: &ApplicationEntry,
    uris: &[String],
    action: Option<&str>,
) -> io::Result<LaunchPlan> {
    if !uris.is_empty() {
        validate_uris(uris)?;
    }
    let exec = if let Some(action) = action {
        Some(
            app.actions
                .iter()
                .find(|a| a.id == action)
                .ok_or_else(|| invalid("removed desktop action"))?
                .exec
                .as_str(),
        )
    } else {
        app.exec.as_deref()
    };
    if app.dbus {
        let name = app
            .id
            .strip_suffix(".desktop")
            .filter(|s| {
                s.contains('.')
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            .ok_or_else(|| invalid("D-Bus application identity"))?;
        return Ok(LaunchPlan::Bus {
            name: name.into(),
            uris: uris.into(),
            action: action.map(str::to_owned),
        });
    }
    let args = parse_exec(exec.ok_or_else(|| invalid("missing Exec"))?)
        .map_err(|_| invalid("Exec quoting"))?;
    let mut codes = Vec::new();
    for arg in &args {
        let mut chars = arg.chars();
        while let Some(c) = chars.next() {
            if c == '%' {
                let code = chars.next().ok_or_else(|| invalid("trailing Exec field"))?;
                if "fFuU".contains(code) {
                    codes.push(code);
                } else if !"%ickdDnNvm".contains(code) {
                    return Err(invalid("invalid Exec field"));
                }
            }
        }
    }
    if codes.len() > 1 {
        return Err(invalid("multiple operand fields"));
    }
    if !uris.is_empty() && codes.is_empty() {
        return Err(invalid("launcher does not accept file/URI operands"));
    }
    let inputs = if matches!(codes.first(), Some('f' | 'u')) && !uris.is_empty() {
        uris.iter().map(|s| vec![s.clone()]).collect::<Vec<_>>()
    } else {
        vec![uris.to_vec()]
    };
    let mut commands = Vec::new();
    for inputs in inputs {
        let mut argv = Vec::new();
        for token in &args {
            if token == "%F" || token == "%U" {
                for uri in &inputs {
                    argv.push(if token == "%F" {
                        local_operand(uri)?
                    } else {
                        uri.clone()
                    });
                }
                continue;
            }
            if token == "%i" {
                if let Some(icon) = &app.icon {
                    argv.extend(["--icon".into(), icon.clone()]);
                }
                continue;
            }
            let mut value = String::new();
            let mut chars = token.chars();
            let mut removed = false;
            while let Some(c) = chars.next() {
                if c != '%' {
                    value.push(c);
                    continue;
                }
                match chars.next().ok_or_else(|| invalid("Exec field"))? {
                    '%' => value.push('%'),
                    'c' => value.push_str(&app.name),
                    'k' => value.push_str(
                        app.path
                            .to_str()
                            .ok_or_else(|| invalid("desktop-file path"))?,
                    ),
                    'f' | 'u' if inputs.is_empty() => removed = true,
                    'f' => value.push_str(&local_operand(&inputs[0])?),
                    'u' => value.push_str(&inputs[0]),
                    'F' | 'U' | 'i' => {
                        return Err(invalid("multi-value Exec fields must be standalone"));
                    }
                    'd' | 'D' | 'n' | 'N' | 'v' | 'm' => removed = true,
                    _ => return Err(invalid("Exec field")),
                }
            }
            if !removed || !value.is_empty() {
                argv.push(value);
            }
        }
        if argv.first().is_none_or(|s| s.is_empty()) {
            return Err(invalid("empty Exec program"));
        }
        commands.push(CommandPlan {
            argv,
            directory: app.directory.clone(),
            terminal: app.terminal,
        });
    }
    Ok(LaunchPlan::Commands(commands))
}
fn local_operand(uri: &str) -> io::Result<String> {
    let path =
        file_uri_path(uri).ok_or_else(|| invalid("file operand requires a local file URI"))?;
    let path = path
        .to_str()
        .filter(|p| !p.contains('\0'))
        .ok_or_else(|| invalid("file operand encoding"))?;
    Ok(path.into())
}

/// Wrap a checked argv with an available terminal, using the caller's selected PATH resolver.
pub fn terminal_argv(
    mut argv: Vec<String>,
    mut resolve: impl FnMut(&str) -> Option<PathBuf>,
) -> io::Result<Vec<String>> {
    let terminal = [
        ("xdg-terminal-exec", None),
        ("xfce4-terminal", Some("-x")),
        ("x-terminal-emulator", Some("-e")),
        ("xterm", Some("-e")),
    ]
    .into_iter()
    .find_map(|(name, flag)| resolve(name).map(|path| (path, flag)))
    .ok_or_else(|| invalid("terminal unavailable"))?;
    let mut prefix = vec![
        terminal
            .0
            .to_str()
            .ok_or_else(|| invalid("terminal path encoding"))?
            .to_owned(),
    ];
    prefix.extend(terminal.1.map(str::to_owned));
    prefix.append(&mut argv);
    Ok(prefix)
}

pub fn execute_plan(plan: LaunchPlan, display: &str) -> io::Result<()> {
    execute_plan_with_context(plan, display, None)
}

pub fn execute_plan_with_context(
    plan: LaunchPlan,
    display: &str,
    time: Option<u32>,
) -> io::Result<()> {
    execute_plan_platform(plan, Some(display), time)
}

/// A native launch inherits the Wayland session and supplies no fabricated X11 identity.
pub fn execute_plan_wayland(plan: LaunchPlan) -> io::Result<()> {
    execute_plan_platform(plan, None, None)
}

fn execute_plan_platform(
    plan: LaunchPlan,
    display: Option<&str>,
    time: Option<u32>,
) -> io::Result<()> {
    match plan {
        LaunchPlan::Commands(commands) => {
            for plan in commands {
                let mut argv = plan.argv;
                if plan.terminal {
                    argv = terminal_argv(argv, find_program)?;
                }
                let mut command = std::process::Command::new(&argv[0]);
                command.args(&argv[1..]);
                if let Some(display) = display {
                    command.env("DISPLAY", display);
                } else {
                    command.env_remove("DISPLAY").env_remove("XAUTHORITY");
                }
                if let Some(time) = time {
                    command.env("DESKTOP_STARTUP_ID", format!("_TIME{time}"));
                }
                if let Some(directory) = plan.directory {
                    command.current_dir(directory);
                }
                let mut child = command.spawn()?;
                std::thread::Builder::new()
                    .name("hexface-launcher-reaper".into())
                    .spawn(move || {
                        let _ = child.wait();
                    })?;
            }
        }
        LaunchPlan::Bus { name, uris, action } => {
            use crate::desktop_bus::{BusMessage, BusMessageKind, BusValue, DesktopBusConnection};
            let mut body = Vec::new();
            let member = if let Some(action) = action {
                body.push(BusValue::String(action));
                body.push(BusValue::Array {
                    element_signature: "v".into(),
                    values: Vec::new(),
                });
                "ActivateAction"
            } else if uris.is_empty() {
                "Activate"
            } else {
                body.push(BusValue::Array {
                    element_signature: "s".into(),
                    values: uris.into_iter().map(BusValue::String).collect(),
                });
                "Open"
            };
            body.push(BusValue::Array {
                element_signature: "{sv}".into(),
                values: time
                    .into_iter()
                    .map(|t| {
                        BusValue::DictEntry(
                            Box::new(BusValue::String("desktop-startup-id".into())),
                            Box::new(BusValue::Variant(Box::new(BusValue::String(format!(
                                "_TIME{t}"
                            ))))),
                        )
                    })
                    .collect(),
            });
            let mut message = BusMessage::new(BusMessageKind::MethodCall, body);
            message.path = Some(format!("/{}", name.replace('.', "/").replace('-', "_")));
            message.destination = Some(name);
            message.interface = Some("org.freedesktop.Application".into());
            message.member = Some(member.into());
            DesktopBusConnection::connect_session()
                .and_then(|mut b| b.send(message))
                .map_err(io::Error::other)?;
        }
    }
    Ok(())
}

pub fn read_bounded(path: &Path, maximum: usize) -> io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > maximum as u64 {
        return Err(invalid("file byte limit"));
    }
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(invalid("file byte limit"));
    }
    Ok(bytes)
}
pub(crate) fn read_ini(path: &Path) -> io::Result<BTreeMap<String, BTreeMap<String, String>>> {
    parse_ini(&read_bounded(path, MAX_ENTRY_BYTES)?)
}
fn parse_ini(bytes: &[u8]) -> io::Result<BTreeMap<String, BTreeMap<String, String>>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("desktop entry UTF-8"))?;
    if text.contains('\0') {
        return Err(invalid("desktop entry NUL"));
    }
    let mut groups = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut group = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            group = line[1..line.len() - 1].into();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            groups
                .entry(group.clone())
                .or_default()
                .insert(key.trim().into(), desktop_unescape(value)?);
        }
    }
    Ok(groups)
}
fn desktop_unescape(value: &str) -> io::Result<String> {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => result.push(' '),
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some('\\') => result.push('\\'),
            Some(c) => {
                result.push('\\');
                result.push(c);
            }
            None => return Err(invalid("desktop entry escape")),
        }
    }
    Ok(result)
}
pub(crate) fn localized(
    values: &BTreeMap<String, String>,
    key: &str,
    languages: &[String],
) -> String {
    languages
        .iter()
        .find_map(|l| values.get(&format!("{key}[{l}]")))
        .or_else(|| values.get(key))
        .cloned()
        .unwrap_or_default()
}
fn truth(values: &BTreeMap<String, String>, key: &str) -> bool {
    values.get(key).is_some_and(|s| s == "true")
}
fn list(value: &str) -> Vec<String> {
    value
        .split(';')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
pub fn find_program(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &Path| {
        p.is_file()
            && p.metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    };
    let p = Path::new(program);
    if p.is_absolute() {
        return executable(p).then(|| p.into());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|p| p.join(program))
        .find(|p| executable(p))
}
fn desktop_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_TEXT && s.ends_with(".desktop") && !s.contains(['/', '\0'])
}
fn fields(v: &Value, expected: &[&str]) -> io::Result<()> {
    let object = v.as_object().ok_or_else(|| invalid("preferences object"))?;
    if object.len() != expected.len() || object.keys().any(|k| !expected.contains(&k.as_str())) {
        return Err(invalid("preferences fields"));
    }
    Ok(())
}
fn text(v: &Value, key: &str) -> io::Result<String> {
    v[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("preference string"))
}
fn flag(v: &Value, key: &str) -> io::Result<bool> {
    v[key]
        .as_bool()
        .ok_or_else(|| invalid("preference boolean"))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// Desktop Exec is tokenized without invoking a shell; single and double quotes preserve spaces.
pub fn parse_exec(command: &str) -> io::Result<Vec<String>> {
    parse_arguments(command, None)
}

/// Run mode can substitute variables directly into an argument. Substituted
/// text is data, never another round of tokenization or field-code expansion.
pub(crate) fn parse_arguments(
    command: &str,
    lookup: Option<&dyn Fn(&str) -> Option<String>>,
) -> io::Result<Vec<String>> {
    let mut args = Vec::new();
    let mut value = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    let mut chars = command.chars().peekable();
    let mut budget = 1024usize * 1024;
    while let Some(c) = chars.next() {
        if c == '\0' {
            return Err(invalid("Exec NUL"));
        }
        if escaped {
            value.push(c);
            escaped = false;
            started = true;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
            continue;
        }
        if let Some(lookup) = lookup.filter(|_| quote != Some('\'')) {
            let home =
                c == '~' && !started && chars.peek().is_none_or(|v| *v == '/' || v.is_whitespace());
            if home
                || (c == '$'
                    && chars
                        .peek()
                        .is_some_and(|v| *v == '{' || *v == '_' || v.is_ascii_alphabetic()))
            {
                let mut name = String::new();
                if home {
                    name.push_str("HOME");
                } else {
                    let braced = chars.next_if_eq(&'{').is_some();
                    while let Some(ch) = chars.next_if(|v| *v == '_' || v.is_ascii_alphanumeric()) {
                        name.push(ch);
                    }
                    if braced
                        && (chars.next() != Some('}')
                            || name.is_empty()
                            || name.starts_with(|v: char| v.is_ascii_digit()))
                    {
                        return Err(invalid("Invalid variable reference"));
                    }
                }
                let replacement = lookup(&name).ok_or_else(|| invalid("Undefined variable"))?;
                budget = budget
                    .checked_sub(replacement.len())
                    .ok_or_else(|| invalid("Command expansion too large"))?;
                value.push_str(&replacement);
                started = true;
                continue;
            }
        }
        if Some(c) == quote {
            quote = None;
            continue;
        }
        if quote.is_none() && (c == '\"' || c == '\'') {
            quote = Some(c);
            started = true;
            continue;
        }
        if quote.is_none() && c.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut value));
                started = false;
            }
        } else {
            value.push(c);
            started = true;
        }
    }
    if escaped || quote.is_some() {
        return Err(invalid("Exec quoting"));
    }
    if started {
        args.push(value);
    }
    Ok(args)
}

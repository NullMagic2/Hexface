//! Module: hexface.panel_profiles
//! Purpose: Preview, back up and migrate Xfconf XML or exported native panel profiles.
//! Created: 2026-12-06
//! Architecture: Bounded app-owned parsing maps known values to existing policy records.
//! Opaque source data remains exportable; explicit diagnostics precede optimistic publication.

use crate::desktop_panel::layout::{PERCENT_UNITS, PanelEdge, PanelLayout, PanelMode};
use crate::desktop_panel::visibility::{AutohideMode, VisibilitySettings};
use crate::desktop_panel::{PanelConfiguration, PanelItems};
use crate::panel_customization::{
    BackgroundStyle, BuiltinItem, PanelCustomizationStore, PanelItemId, publish_records,
};
use crate::panel_plugins::{PanelPluginRegistry, PluginSettings, SeparatorStyle};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_PROFILE_BYTES: usize = 1024 * 1024;
const MAX_XML_DEPTH: usize = 32;
const MAX_XML_NODES: usize = 4096;
const PROFILE_VERSION: u64 = 1;
const BUNDLE_FIELDS: &[&str] = &["format", "version", "records", "scope"];
const PERCENT_SCALE: f64 = 100.0;
const MAX_UPSTREAM_CONFIG_VERSION: u32 = 2;
const IMPORT_LAUNCHER_INTERNAL_ARROW: u32 = 5;
const RGBA_COMPONENTS: usize = 4;
const ALPHA_INDEX: usize = 3;
const MAX_RGB_COMPONENT: f64 = u8::MAX as f64;
const IMPORT_MODES: [PanelMode; 3] = [
    PanelMode::Horizontal,
    PanelMode::Vertical,
    PanelMode::Deskbar,
];
const IMPORT_HIDE_MODES: [AutohideMode; 3] = [
    AutohideMode::Never,
    AutohideMode::Intelligent,
    AutohideMode::Always,
];
const IMPORT_BACKGROUNDS: [BackgroundStyle; 3] = [
    BackgroundStyle::Theme,
    BackgroundStyle::Color,
    BackgroundStyle::Image,
];
const IMPORT_SEPARATORS: [SeparatorStyle; 4] = [
    SeparatorStyle::Transparent,
    SeparatorStyle::Line,
    SeparatorStyle::Handle,
    SeparatorStyle::Dots,
];
// Indexed by Xfce 4.20.8 SnapPosition. The final flag marks absolute-coordinate semantics
// that need an explicit approximation notice when mapping to relative native placement.
const IMPORT_SNAPS: [(PanelEdge, u32, bool); 13] = [
    (PanelEdge::Floating, CENTER, true),
    (PanelEdge::Right, 0, true),
    (PanelEdge::Right, 0, false),
    (PanelEdge::Right, CENTER, false),
    (PanelEdge::Right, PERCENT_UNITS, false),
    (PanelEdge::Left, 0, true),
    (PanelEdge::Left, 0, false),
    (PanelEdge::Left, CENTER, false),
    (PanelEdge::Left, PERCENT_UNITS, false),
    (PanelEdge::Top, CENTER, false),
    (PanelEdge::Bottom, CENTER, false),
    (PanelEdge::Top, 0, true),
    (PanelEdge::Bottom, 0, true),
];
const CENTER: u32 = PERCENT_UNITS / 2;
static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
const RECORD_NAMES: [&str; 4] = [
    "panels.json",
    "plugins.json",
    "customization.json",
    "retained.json",
];

pub struct ProfilePlan {
    pub diagnostics: Vec<String>,
    pub panel_count: usize,
    source: PathBuf,
    source_bytes: Vec<u8>,
    paths: Vec<PathBuf>,
    originals: Vec<Option<Vec<u8>>>,
    prepared: Vec<Vec<u8>>,
}

fn paths(config: &Path) -> Vec<PathBuf> {
    vec![
        PanelItems::path_for(config),
        PanelPluginRegistry::path_for(config),
        PanelCustomizationStore::path_for(config),
        config.with_extension("panel-profile-retained.json"),
    ]
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let metadata = match std::fs::metadata(path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() || metadata.len() > MAX_PROFILE_BYTES as u64 {
        return Err(invalid("profile must be a bounded regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_PROFILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err(invalid("profile byte limit"));
    }
    Ok(Some(bytes))
}

struct Stage(PathBuf, bool);
impl Stage {
    fn new(parent: &Path, prefix: &str) -> io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        for _ in 0..MAX_XML_NODES {
            let sequence = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{prefix}-{}-{sequence}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path, false)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        Err(invalid("profile directory capacity"))
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn canonical(
    stage: &Stage,
    records: &[Option<Vec<u8>>],
) -> io::Result<(PanelItems, PanelPluginRegistry, PanelCustomizationStore)> {
    for (index, bytes) in records.iter().take(3).enumerate() {
        if let Some(bytes) = bytes {
            write_new(&stage.0.join(RECORD_NAMES[index]), bytes)?;
        }
    }
    let panels = PanelItems::load(&stage.0.join(RECORD_NAMES[0])).map_err(other)?;
    let plugins = PanelPluginRegistry::load(&stage.0.join(RECORD_NAMES[1]))?;
    let mut custom = PanelCustomizationStore::load(&stage.0.join(RECORD_NAMES[2]))?;
    custom.synchronize(&panels, &plugins)?;
    Ok((panels, plugins, custom))
}

fn serialize(
    stage: &Stage,
    panels: &PanelItems,
    plugins: &PanelPluginRegistry,
    custom: &PanelCustomizationStore,
    retained: &Value,
) -> io::Result<Vec<Vec<u8>>> {
    panels.save(&stage.0.join(RECORD_NAMES[0])).map_err(other)?;
    plugins.save(&stage.0.join(RECORD_NAMES[1]))?;
    custom.save(&stage.0.join(RECORD_NAMES[2]))?;
    let mut records = RECORD_NAMES[..3]
        .iter()
        .map(|name| std::fs::read(stage.0.join(name)))
        .collect::<io::Result<Vec<_>>>()?;
    records.push(serde_json::to_vec_pretty(retained)?);
    if records.iter().any(|v| v.len() > MAX_PROFILE_BYTES) {
        return Err(invalid("retained profile byte limit"));
    }
    Ok(records)
}

impl ProfilePlan {
    /// Outputs are ordered with the primary connector first. Explicit disconnected bindings
    /// remain saved and are reported; automatic bindings use the supplied connected outputs.
    pub fn preview(config: &Path, source: &Path, outputs: &[String]) -> io::Result<Self> {
        let source_bytes = read(source)?.ok_or_else(|| invalid("profile is missing"))?;
        let paths = paths(config);
        if paths.iter().any(|p| p == source) {
            return Err(invalid(
                "choose an exported bundle or upstream XML, not a live record",
            ));
        }
        let originals = paths
            .iter()
            .map(|p| read(p))
            .collect::<io::Result<Vec<_>>>()?;
        let stage = Stage::new(&std::env::temp_dir(), "hexface-profile-validate")?;
        let current = canonical(&stage, &originals)?;
        if current.2.panels.values().any(|p| p.locked) {
            return Err(invalid(
                "unlock current item layouts before replacing the profile",
            ));
        }
        let mut diagnostics = Vec::new();
        let source_text = std::str::from_utf8(&source_bytes)
            .map_err(other)?
            .trim_start_matches('\u{feff}');
        let (panels, plugins, custom, retained) = if source_text.trim_start().starts_with('<') {
            let text = source_text;
            let (panels, plugins, custom) = import_xml(text, outputs, &mut diagnostics)?;
            let retained =
                json!({"format":"xfce4-panel-xml","source":text,"unsupported":diagnostics});
            (panels, plugins, custom, retained)
        } else {
            let v: Value = serde_json::from_str(source_text)?;
            if v["format"] != "hexface-panel-profile"
                || v["version"] != PROFILE_VERSION
                || !v["scope"].is_string()
                || v.as_object().is_none_or(|o| {
                    o.len() != BUNDLE_FIELDS.len()
                        || o.keys().any(|key| !BUNDLE_FIELDS.contains(&key.as_str()))
                })
            {
                return Err(invalid("unsupported profile format/version"));
            }
            let r = v["records"]
                .as_array()
                .filter(|r| r.len() == RECORD_NAMES.len())
                .ok_or_else(|| invalid("profile records"))?;
            let raw = r[..3]
                .iter()
                .map(|v| serde_json::to_vec(v).map(Some).map_err(Into::into))
                .collect::<io::Result<Vec<_>>>()?;
            let stage = Stage::new(&std::env::temp_dir(), "hexface-profile-import")?;
            let (p, g, c) = canonical(&stage, &raw)?;
            diagnostics.push("Native schema versions were validated and migrated; opaque retained source remains in the export.".into());
            (p, g, c, r[3].clone())
        };
        let prepared = serialize(&stage, &panels, &plugins, &custom, &retained)?;
        diagnostics.push("This replaces all panel records. External desktop files and background PNGs remain external; no applications are launched.".into());
        Ok(Self {
            diagnostics,
            panel_count: panels.panels.len(),
            source: source.into(),
            source_bytes,
            paths,
            originals,
            prepared,
        })
    }

    /// Every input and replaced record is archived before the first live write. A failed commit
    /// retains this archive for recovery; returned-error rollback cannot guarantee crash atomicity.
    pub fn apply(self) -> io::Result<PathBuf> {
        if read(&self.source)?.as_deref() != Some(self.source_bytes.as_slice()) {
            return Err(invalid("profile source changed; preview again"));
        }
        for (path, original) in self.paths.iter().zip(&self.originals) {
            if read(path)? != *original {
                return Err(invalid("panel profile changed; preview again"));
            }
        }
        let parent = self.paths[0]
            .parent()
            .ok_or_else(|| invalid("profile parent"))?
            .join("panel-profile-backups");
        let mut backup = Stage::new(&parent, "import")?;
        write_new(&backup.0.join("input.profile"), &self.source_bytes)?;
        for (index, bytes) in self.originals.iter().enumerate() {
            if let Some(bytes) = bytes {
                write_new(&backup.0.join(RECORD_NAMES[index]), bytes)?;
            }
        }
        write_new(
            &backup.0.join("manifest.json"),
            &serde_json::to_vec_pretty(
                &json!({"version":PROFILE_VERSION,"records":self.paths.iter().zip(&self.originals).map(|(p,b)|json!({"path":p,"existed":b.is_some()})).collect::<Vec<_>>(),"diagnostics":self.diagnostics}),
            )?,
        )?;
        let backup_path = backup.0.clone();
        backup.1 = true;
        publish_records(&self.paths, &self.originals, &self.prepared)
            .map_err(|e| io::Error::other(format!("{e}; backup: {}", backup_path.display())))?;
        Ok(backup_path)
    }
}

/// Export canonical supported records plus the untouched upstream source/unsupported entries.
/// Creating a new destination prevents silent replacement of a prior export.
pub fn export_profile(config: &Path, destination: &Path) -> io::Result<()> {
    let paths = paths(config);
    let raw = paths
        .iter()
        .map(|p| read(p))
        .collect::<io::Result<Vec<_>>>()?;
    let stage = Stage::new(&std::env::temp_dir(), "hexface-profile-export")?;
    let (panels, plugins, custom) = canonical(&stage, &raw)?;
    let retained = match &raw[3] {
        Some(v) => serde_json::from_slice(v)?,
        None => Value::Null,
    };
    let records = serialize(&stage, &panels, &plugins, &custom, &retained)?
        .iter()
        .map(|b| serde_json::from_slice::<Value>(b))
        .collect::<Result<Vec<_>, _>>()?;
    for (path, original) in paths.iter().zip(&raw) {
        if read(path)? != *original {
            return Err(invalid("profile changed during export; retry"));
        }
    }
    let bytes = serde_json::to_vec_pretty(
        &json!({"format":"hexface-panel-profile","version":PROFILE_VERSION,"records":records,"scope":"Native panel records; external launcher and PNG assets are referenced, not bundled."}),
    )?;
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err(invalid("export byte limit"));
    }
    write_new(destination, &bytes)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[derive(Clone)]
struct Property {
    kind: String,
    value: Value,
}

struct XmlNode {
    tag: String,
    attrs: BTreeMap<String, String>,
    children: Vec<XmlNode>,
}

struct Xml<'a> {
    rest: &'a str,
    nodes: usize,
}
impl<'a> Xml<'a> {
    fn spaces(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\n', '\t', '\r']);
    }
    fn skip(&mut self) -> io::Result<()> {
        loop {
            self.spaces();
            let end = if self.rest.starts_with("<!--") {
                Some("-->")
            } else if self.rest.starts_with("<?xml ") {
                Some("?>")
            } else {
                None
            };
            let Some(end) = end else {
                return Ok(());
            };
            let index = self
                .rest
                .find(end)
                .ok_or_else(|| invalid("unclosed XML comment/declaration"))?;
            self.rest = &self.rest[index + end.len()..];
        }
    }
    fn name(&mut self) -> io::Result<String> {
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':')))
            .unwrap_or(self.rest.len());
        if end == 0 {
            return Err(invalid("XML name"));
        }
        let name = self.rest[..end].to_owned();
        self.rest = &self.rest[end..];
        Ok(name)
    }
    fn node(&mut self, depth: usize) -> io::Result<XmlNode> {
        self.skip()?;
        self.nodes += 1;
        if depth > MAX_XML_DEPTH || self.nodes > MAX_XML_NODES || !self.rest.starts_with('<') {
            return Err(invalid("XML node/depth limit or missing element"));
        }
        self.rest = &self.rest[1..];
        let tag = self.name()?;
        let mut attrs = BTreeMap::new();
        loop {
            let before = self.rest.len();
            self.spaces();
            if self.rest.starts_with("/>") {
                self.rest = &self.rest[2..];
                return Ok(XmlNode {
                    tag,
                    attrs,
                    children: Vec::new(),
                });
            }
            if self.rest.starts_with('>') {
                self.rest = &self.rest[1..];
                break;
            }
            if before == self.rest.len() {
                return Err(invalid("XML attribute spacing"));
            }
            let name = self.name()?;
            self.spaces();
            if !self.rest.starts_with('=') {
                return Err(invalid("XML attribute assignment"));
            }
            self.rest = &self.rest[1..];
            self.spaces();
            let quote = self
                .rest
                .chars()
                .next()
                .filter(|c| matches!(c, '\'' | '"'))
                .ok_or_else(|| invalid("XML attribute quote"))?;
            self.rest = &self.rest[1..];
            let end = self
                .rest
                .find(quote)
                .ok_or_else(|| invalid("XML attribute end"))?;
            let value = entities(&self.rest[..end])?;
            self.rest = &self.rest[end + 1..];
            if attrs.insert(name, value).is_some() {
                return Err(invalid("duplicate XML attribute"));
            }
        }
        let mut children = Vec::new();
        loop {
            self.skip()?;
            if self.rest.starts_with("</") {
                self.rest = &self.rest[2..];
                let close = self.name()?;
                self.spaces();
                if close != tag || !self.rest.starts_with('>') {
                    return Err(invalid("mismatched XML element"));
                }
                self.rest = &self.rest[1..];
                return Ok(XmlNode {
                    tag,
                    attrs,
                    children,
                });
            }
            children.push(self.node(depth + 1)?);
        }
    }
}

fn entities(text: &str) -> io::Result<String> {
    let mut result = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix('&') {
            let end = tail
                .find(';')
                .ok_or_else(|| invalid("unterminated XML entity"))?;
            let name = &tail[..end];
            let character = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = if let Some(hex) = name.strip_prefix("#x") {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        name.strip_prefix('#').and_then(|n| n.parse().ok())
                    };
                    number
                        .and_then(char::from_u32)
                        .ok_or_else(|| invalid("unsupported XML entity"))?
                }
            };
            if character.is_control() && !matches!(character, '\t' | '\n' | '\r') {
                return Err(invalid("XML control character"));
            }
            result.push(character);
            rest = &tail[end + 1..];
        } else {
            let c = rest.chars().next().unwrap();
            if c == '<' || c.is_control() && !matches!(c, '\t' | '\n' | '\r') {
                return Err(invalid("XML attribute character"));
            }
            result.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    Ok(result)
}

fn attribute<'a>(node: &'a XmlNode, key: &str) -> io::Result<&'a str> {
    node.attrs
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| invalid("missing profile XML attribute"))
}
fn xml_value(node: &XmlNode) -> io::Result<Value> {
    let kind = attribute(node, "type")?;
    if kind == "array" {
        return node
            .children
            .iter()
            .filter(|n| n.tag != "property")
            .map(|n| {
                if n.tag != "value" {
                    return Err(invalid("array value element"));
                }
                xml_value(n)
            })
            .collect::<io::Result<Vec<_>>>()
            .map(Value::Array);
    }
    let value = attribute(node, "value")?;
    Ok(match kind {
        "bool" => match value {
            "true" => json!(true),
            "false" => json!(false),
            _ => return Err(invalid("XML boolean")),
        },
        "int" | "int64" => json!(value.parse::<i64>().map_err(other)?),
        "uint" | "uint64" => json!(value.parse::<u64>().map_err(other)?),
        "double" => {
            let n = value.parse::<f64>().map_err(other)?;
            if !n.is_finite() {
                return Err(invalid("XML finite number"));
            }
            json!(n)
        }
        _ => json!(value),
    })
}

fn flatten(
    node: &XmlNode,
    parent: &str,
    properties: &mut BTreeMap<String, Property>,
) -> io::Result<()> {
    if node.tag != "property" {
        return Err(invalid("expected Xfconf property"));
    }
    let name = attribute(node, "name")?;
    if name.is_empty() || name.contains('/') || name.chars().any(char::is_control) {
        return Err(invalid("profile property name"));
    }
    let path = format!("{parent}/{name}");
    let kind = attribute(node, "type")?;
    if properties.contains_key(&path) {
        return Err(invalid("duplicate profile property"));
    }
    properties.insert(
        path.clone(),
        Property {
            kind: kind.into(),
            value: if kind == "empty" {
                Value::Null
            } else {
                xml_value(node)?
            },
        },
    );
    for child in &node.children {
        if kind == "array" && child.tag == "value" {
            continue;
        }
        flatten(child, &path, properties)?;
    }
    Ok(())
}

struct Settings {
    props: BTreeMap<String, Property>,
    used: BTreeSet<String>,
}
impl Settings {
    fn get(&mut self, path: &str) -> Option<Value> {
        let value = self.props.get(path)?.value.clone();
        self.used.insert(path.into());
        Some(value)
    }
    fn number(&mut self, path: &str) -> io::Result<Option<u32>> {
        self.get(path)
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| invalid(&format!("expected unsigned setting: {path}")))
            })
            .transpose()
    }
    fn boolean(&mut self, path: &str) -> io::Result<Option<bool>> {
        self.get(path)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| invalid(&format!("expected bool setting: {path}")))
            })
            .transpose()
    }
    fn text(&mut self, path: &str) -> io::Result<Option<String>> {
        self.get(path)
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| invalid(&format!("expected string setting: {path}")))
            })
            .transpose()
    }
}

fn import_xml(
    text: &str,
    outputs: &[String],
    diagnostics: &mut Vec<String>,
) -> io::Result<(PanelItems, PanelPluginRegistry, PanelCustomizationStore)> {
    let mut parser = Xml {
        rest: text.trim_start_matches('\u{feff}'),
        nodes: 0,
    };
    let root = parser.node(0)?;
    parser.skip()?;
    if !parser.rest.is_empty()
        || root.tag != "channel"
        || attribute(&root, "name")? != "xfce4-panel"
        || attribute(&root, "version")? != "1.0"
    {
        return Err(invalid("unsupported Xfconf panel XML channel/version"));
    }
    let mut settings = Settings {
        props: BTreeMap::new(),
        used: BTreeSet::new(),
    };
    for node in &root.children {
        flatten(node, "", &mut settings.props)?;
    }
    if let Some(version) = settings.number("/configver")? {
        if version > MAX_UPSTREAM_CONFIG_VERSION {
            return Err(invalid("unsupported upstream panel configuration version"));
        }
    }
    let panel_ids = settings
        .get("/panels")
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| invalid("upstream panels array required"))?;
    if panel_ids.is_empty() || panel_ids.len() > crate::desktop_panel::MAX_PANELS {
        return Err(invalid("panel import capacity"));
    }
    let mut panels = PanelItems::default();
    let mut registry_items = Vec::new();
    let mut orders = BTreeMap::new();
    let mut task_preferences = BTreeMap::new();
    let mut application_preferences = BTreeMap::new();
    let mut launcher_preferences = BTreeMap::new();
    let mut navigation_preferences =
        BTreeMap::<String, crate::panel_navigation::NavigationSettings>::new();
    let mut used_plugin_ids = BTreeSet::new();
    let mut next_plugin = 1;
    for (index, value) in panel_ids.iter().enumerate() {
        let id = value
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| invalid("panel ID"))?;
        if panels.panels.values().any(|p| p.id == id) {
            return Err(invalid("duplicate upstream panel ID"));
        }
        let base = format!("/panels/panel-{id}");
        let output = settings
            .text(&format!("{base}/output-name"))?
            .filter(|s| !s.is_empty() && s != "Automatic");
        let output = if output.as_deref() == Some("Primary") {
            diagnostics.push(format!(
                "{base}/output-name: Primary maps to the current primary output."
            ));
            Some(
                outputs
                    .first()
                    .cloned()
                    .ok_or_else(|| invalid("primary output unavailable"))?,
            )
        } else {
            output
        };
        let bound = output
            .or_else(|| outputs.get(index % outputs.len().max(1)).cloned())
            .ok_or_else(|| invalid("import requires a target output"))?;
        if !outputs.contains(&bound) {
            diagnostics.push(format!(
                "{base}/output-name: {bound} is disconnected; the binding is retained."
            ));
        }
        let home = if panels.panels.contains_key(&bound) {
            format!("import-panel-{id}")
        } else {
            bound.clone()
        };
        if panels.panels.contains_key(&home) {
            return Err(invalid("imported panel home identity collision"));
        }
        let mut panel = PanelConfiguration {
            id,
            height: None,
            layout: PanelLayout {
                output: Some(bound),
                ..Default::default()
            },
            visibility: VisibilitySettings::default(),
            launchers: Vec::new(),
        };
        macro_rules! num {
            ($key:literal,$target:expr) => {
                if let Some(v) = settings.number(&format!("{base}/{}", $key))? {
                    $target = v;
                }
            };
        }
        macro_rules! flag {
            ($key:literal,$target:expr) => {
                if let Some(v) = settings.boolean(&format!("{base}/{}", $key))? {
                    $target = v;
                }
            };
        }
        if let Some(v) = settings.number(&format!("{base}/size"))? {
            panel.height = Some(i32::try_from(v).map_err(other)?);
        }
        num!("nrows", panel.layout.rows);
        num!("icon-size", panel.layout.icon_size);
        flag!("position-locked", panel.layout.locked);
        flag!("span-monitors", panel.layout.span);
        flag!("length-adjust", panel.layout.auto_length);
        if let Some(v) = settings.get(&format!("{base}/length")) {
            let p = v
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 1.0 && *v <= PERCENT_SCALE)
                .ok_or_else(|| invalid("panel length percentage"))?;
            panel.layout.length = (p * PERCENT_SCALE).round() as u32;
        }
        if let Some(v) = settings.number(&format!("{base}/length-max"))? {
            panel.layout.maximum_length = v
                .checked_mul(PERCENT_SCALE as u32)
                .ok_or_else(|| invalid("maximum length"))?;
        }
        let mode = settings.number(&format!("{base}/mode"))?.unwrap_or(0);
        panel.layout.mode = *IMPORT_MODES
            .get(mode as usize)
            .ok_or_else(|| invalid("panel mode"))?;
        panel.layout.edge = if panel.layout.mode.horizontal() {
            PanelEdge::Top
        } else {
            PanelEdge::Left
        };
        if let Some(position) = settings.text(&format!("{base}/position"))? {
            let parts: Vec<_> = position.split(';').collect();
            let p = parts
                .first()
                .and_then(|v| v.strip_prefix("p="))
                .and_then(|v| v.parse::<u32>().ok())
                .ok_or_else(|| invalid("panel snap position"))?;
            let &(edge, fraction, approximate) = IMPORT_SNAPS
                .get(p as usize)
                .ok_or_else(|| invalid("unknown panel snap position"))?;
            panel.layout.edge = edge;
            panel.layout.position = fraction;
            panel.layout.floating_x = fraction;
            panel.layout.floating_y = fraction;
            if approximate {
                diagnostics.push(format!("{base}/position: absolute pixel offsets retained in source; initial placement uses reachable relative coordinates."));
            }
        }
        let hide = settings
            .number(&format!("{base}/autohide-behavior"))?
            .unwrap_or(0);
        panel.visibility.mode = *IMPORT_HIDE_MODES
            .get(hide as usize)
            .ok_or_else(|| invalid("autohide behavior"))?;
        flag!("disable-struts", panel.visibility.reserve_space);
        if settings
            .props
            .contains_key(&format!("{base}/disable-struts"))
        {
            panel.visibility.reserve_space = !panel.visibility.reserve_space;
        }
        panel.layout.validate()?;
        panel.visibility.validate()?;
        let ids = settings
            .get(&format!("{base}/plugin-ids"))
            .unwrap_or_else(|| json!([]));
        let ids = ids.as_array().ok_or_else(|| invalid("plugin IDs array"))?;
        let mut order = Vec::new();
        for value in ids {
            let plugin_id = value
                .as_u64()
                .filter(|v| *v > 0 && *v < i32::MAX as u64)
                .ok_or_else(|| invalid("plugin ID"))?;
            if !used_plugin_ids.insert(plugin_id) {
                return Err(invalid("duplicate plugin membership"));
            }
            next_plugin = next_plugin.max(plugin_id + 1);
            let key = format!("/plugins/plugin-{plugin_id}");
            let kind = settings.text(&key)?.ok_or_else(|| invalid("plugin kind"))?;
            if matches!(kind.as_str(), "xfsm-logout-plugin" | "actions") {
                diagnostics.push(format!("{key}: skipped obsolete session menu."));
                continue;
            }
            let builtin = match kind.as_str() {
                "applicationsmenu" => Some(BuiltinItem::Applications),
                "pager" => Some(BuiltinItem::Workspaces),
                "showdesktop" => Some(BuiltinItem::ShowDesktop),
                "tasklist" => Some(BuiltinItem::Tasks),
                "power-manager-plugin" => Some(BuiltinItem::PowerIndicator),
                _ => None,
            };
            if let Some(builtin) = builtin {
                if builtin == BuiltinItem::Applications {
                    let mut preferences =
                        crate::panel_applications::ApplicationsSettings::default();
                    for (name, target) in [
                        ("show-generic-names", &mut preferences.generic_names),
                        ("show-menu-icons", &mut preferences.icons),
                        ("show-tooltips", &mut preferences.tooltips),
                        ("show-button-title", &mut preferences.show_title),
                    ] {
                        if let Some(v) = settings.boolean(&format!("{key}/{name}"))? {
                            *target = v;
                        }
                    }
                    if let Some(v) = settings.text(&format!("{key}/button-title"))? {
                        preferences.title = v;
                    }
                    if let Some(v) = settings.text(&format!("{key}/button-icon"))? {
                        preferences.button_icon = v;
                    }
                    let file = settings.text(&format!("{key}/custom-menu-file"))?;
                    if settings
                        .boolean(&format!("{key}/custom-menu"))?
                        .unwrap_or(false)
                    {
                        preferences.custom_file = file.filter(|s| !s.is_empty()).map(PathBuf::from);
                    }
                    preferences.validate()?;
                    application_preferences.insert(home.clone(), preferences);
                }
                if matches!(builtin, BuiltinItem::Workspaces | BuiltinItem::ShowDesktop) {
                    let navigation = navigation_preferences.entry(home.clone()).or_default();
                    if builtin == BuiltinItem::Workspaces {
                        for (name, target) in [
                            ("miniature-view", &mut navigation.miniature),
                            ("numbering", &mut navigation.numbering),
                            ("workspace-scrolling", &mut navigation.scrolling),
                            ("wrap-workspaces", &mut navigation.wrap),
                        ] {
                            if let Some(value) = settings.boolean(&format!("{key}/{name}"))? {
                                *target = value;
                            }
                        }
                        if let Some(rows) = settings.number(&format!("{key}/rows"))? {
                            navigation.rows = rows;
                        }
                    } else if let Some(value) = settings.boolean(&format!("{key}/show-on-hover"))? {
                        navigation.show_on_hover = value;
                    }
                    navigation.validate()?;
                }
                if builtin == BuiltinItem::Tasks {
                    let mut tasks = crate::panel_tasks::TaskSettings::default();
                    for (name, target) in [
                        ("grouping", &mut tasks.grouping),
                        ("include-all-workspaces", &mut tasks.all_workspaces),
                        ("include-all-monitors", &mut tasks.all_monitors),
                        ("include-all-blinking", &mut tasks.include_urgent),
                        ("show-only-minimized", &mut tasks.only_minimized),
                        ("window-scrolling", &mut tasks.wheel_cycle),
                        ("wrap-windows", &mut tasks.wrap_cycle),
                    ] {
                        if let Some(value) = settings.boolean(&format!("{key}/{name}"))? {
                            *target = value;
                        }
                    }
                    if let Some(order) = settings.number(&format!("{key}/sort-order"))? {
                        tasks.sort = *crate::panel_tasks::TaskSort::ALL
                            .get(order as usize)
                            .ok_or_else(|| invalid("task sort order"))?;
                    }
                    task_preferences.insert(home.clone(), tasks);
                }
                let item = PanelItemId::Builtin(builtin);
                if order.contains(&item) {
                    return Err(invalid("duplicate built-in plugin in one panel"));
                }
                order.push(item);
                continue;
            }
            if kind == "launcher" {
                let entries = settings
                    .get(&format!("{key}/items"))
                    .ok_or_else(|| invalid("launcher items required"))?;
                let entries = entries
                    .as_array()
                    .ok_or_else(|| invalid("launcher items array"))?;
                let mut desktop_ids = Vec::new();
                for entry in entries {
                    let desktop = entry
                        .as_str()
                        .filter(|v| {
                            v.ends_with(".desktop")
                                && !v.contains('/')
                                && !v.chars().any(char::is_control)
                        })
                        .ok_or_else(|| invalid("launcher desktop IDs must be basenames"))?;
                    desktop_ids.push(desktop.to_owned());
                }
                if desktop_ids.is_empty() {
                    return Err(invalid("launcher requires an entry"));
                }
                let primary = desktop_ids.remove(0);
                panel.launchers.push(primary);
                let ordinal = panel.launchers.len() as u64;
                order.push(PanelItemId::Launcher(ordinal));
                let mut preferences = crate::panel_applications::LauncherSettings {
                    entries: desktop_ids,
                    show_label: false,
                    ..Default::default()
                };
                for (name, target) in [
                    ("show-label", &mut preferences.show_label),
                    ("disable-tooltips", &mut preferences.tooltips),
                    ("move-first", &mut preferences.move_first),
                ] {
                    if let Some(v) = settings.boolean(&format!("{key}/{name}"))? {
                        *target = if name == "disable-tooltips" { !v } else { v };
                    }
                }
                if let Some(position) = settings.number(&format!("{key}/arrow-position"))? {
                    if position > IMPORT_LAUNCHER_INTERNAL_ARROW {
                        return Err(invalid("launcher arrow position"));
                    }
                    preferences.internal_arrow = position == IMPORT_LAUNCHER_INTERNAL_ARROW;
                    if position > 0 && position < IMPORT_LAUNCHER_INTERNAL_ARROW {
                        diagnostics.push(format!("{key}/arrow-position: directional external arrow maps to automatic placement."));
                    }
                }
                preferences.validate()?;
                launcher_preferences.insert((home.clone(), ordinal), preferences);
                diagnostics.push(format!("{key}: launcher IDs imported; companion desktop files must be installed separately."));
                continue;
            }
            let mut config = PluginSettings::defaults(&kind)
                .unwrap_or_else(|_| PluginSettings::Unavailable(json!({})));
            match &mut config {
                PluginSettings::Clock(clock) => {
                    if let Some(v) = settings.text(&format!("{key}/digital-format"))? {
                        clock.format = v;
                    }
                    if let Some(v) = settings.text(&format!("{key}/timezone"))? {
                        clock.timezone = v;
                    }
                    if let Some(mode) = settings.number(&format!("{key}/mode"))? {
                        clock.mode = *crate::panel_clock::ClockMode::ALL
                            .get(mode as usize)
                            .ok_or_else(|| invalid("clock mode"))?;
                    }
                    for (name, target) in [
                        ("show-seconds", &mut clock.show_seconds),
                        ("show-military", &mut clock.military),
                    ] {
                        if let Some(v) = settings.boolean(&format!("{key}/{name}"))? {
                            *target = v;
                        }
                    }
                    if let Some(v) = settings.number(&format!("{key}/fuzziness"))? {
                        clock.fuzziness = v;
                    }
                    clock.validate()?;
                }
                PluginSettings::Notifications | PluginSettings::Mixer => (),
                PluginSettings::Tray(tray) => {
                    if let Some(v) = settings.number(&format!("{key}/icon-size"))? {
                        tray.icon_size = v;
                    }
                    tray.validate()?;
                }
                PluginSettings::Separator(separator) => {
                    if let Some(v) = settings.number(&format!("{key}/style"))? {
                        separator.style = *IMPORT_SEPARATORS
                            .get(v as usize)
                            .ok_or_else(|| invalid("separator style"))?;
                    }
                    if let Some(v) = settings.boolean(&format!("{key}/expand"))? {
                        separator.expand = v;
                    }
                }
                PluginSettings::Directory(menu) => {
                    if let Some(v) = settings.text(&format!("{key}/base-directory"))? {
                        menu.base = v.into();
                    }
                    if let Some(v) = settings.text(&format!("{key}/file-pattern"))? {
                        menu.pattern = v;
                    }
                    if let Some(v) = settings.boolean(&format!("{key}/hidden-files"))? {
                        menu.hidden = v;
                    }
                    menu.validate()?;
                }
                PluginSettings::Windows(menu) => {
                    for (name, target) in [
                        ("all-workspaces", &mut menu.all_workspaces),
                        ("workspace-names", &mut menu.workspace_names),
                    ] {
                        if let Some(v) = settings.boolean(&format!("{key}/{name}"))? {
                            *target = v;
                        }
                    }
                }
                PluginSettings::Unavailable(raw) => {
                    let values: BTreeMap<_, _> = settings
                        .props
                        .iter()
                        .filter(|(p, _)| p.starts_with(&format!("{key}/")))
                        .map(|(p, v)| (p.clone(), json!({"type":v.kind,"value":v.value})))
                        .collect();
                    *raw = json!(values);
                    diagnostics.push(format!("{key}: {kind} is unavailable; all settings retained, no provider will be launched."));
                }
            }
            registry_items
                .push(json!({"id":plugin_id,"output":home,"kind":kind,"settings":config.value()}));
            order.push(PanelItemId::Plugin(plugin_id));
        }
        orders.insert(home.clone(), order);
        panels.panels.insert(home, panel);
    }
    panels.selected_panel = panels.panels.keys().next().cloned();
    panels.validate().map_err(other)?;
    let stage = Stage::new(&std::env::temp_dir(), "hexface-upstream-plugins")?;
    write_new(
        &stage.0.join("plugins.json"),
        &serde_json::to_vec(
            &json!({"version":crate::panel_plugins::RECORD_VERSION,"items":registry_items,"initialized_outputs":panels.panels.keys().collect::<Vec<_>>(),"next_id":next_plugin}),
        )?,
    )?;
    let plugins = PanelPluginRegistry::load(&stage.0.join("plugins.json"))?;
    let mut custom = PanelCustomizationStore::default();
    custom.synchronize(&panels, &plugins)?;
    for (home, mut order) in orders {
        let record = custom.panels.get_mut(&home).unwrap();
        if let Some(applications) = application_preferences.remove(&home) {
            record.applications = applications;
        }
        for (index, binding) in record.launchers.iter().enumerate() {
            if let Some(preferences) =
                launcher_preferences.remove(&(home.clone(), index as u64 + 1))
            {
                record.launcher_settings.insert(binding.id, preferences);
            }
        }
        if let Some(navigation) = navigation_preferences.remove(&home) {
            record.navigation = navigation;
        }
        if let Some(tasks) = task_preferences.remove(&home) {
            record.tasks = tasks;
        }
        for id in &mut order {
            if let PanelItemId::Launcher(ordinal) = id {
                *ordinal = record
                    .launchers
                    .get(*ordinal as usize - 1)
                    .ok_or_else(|| invalid("launcher identity mapping"))?
                    .id;
            }
        }
        let panel = &panels.panels[&home];
        let base = format!("/panels/panel-{}", panel.id);
        if let Some(style) = settings.number(&format!("{base}/background-style"))? {
            record.appearance.style = *IMPORT_BACKGROUNDS
                .get(style as usize)
                .ok_or_else(|| invalid("background style"))?;
        }
        if let Some(color) = settings.get(&format!("{base}/background-rgba")) {
            let rgba = color
                .as_array()
                .filter(|v| v.len() == RGBA_COMPONENTS)
                .ok_or_else(|| invalid("RGBA array"))?;
            let numbers = rgba
                .iter()
                .map(|v| {
                    v.as_f64()
                        .filter(|n| (0.0..=1.0).contains(n))
                        .ok_or_else(|| invalid("RGBA component"))
                })
                .collect::<io::Result<Vec<_>>>()?;
            record.appearance.color = format!(
                "#{:02x}{:02x}{:02x}",
                (numbers[0] * MAX_RGB_COMPONENT).round() as u8,
                (numbers[1] * MAX_RGB_COMPONENT).round() as u8,
                (numbers[2] * MAX_RGB_COMPONENT).round() as u8
            );
            if numbers[ALPHA_INDEX] != 1.0 {
                diagnostics.push(format!("{base}/background-rgba: alpha retained in source; use enter/leave opacity for native transparency."));
            }
        }
        if let Some(image) = settings.text(&format!("{base}/background-image"))? {
            if !image.is_empty() {
                record.appearance.image = Some(PathBuf::from(image));
            }
        }
        if let Some(opacity) = settings.number(&format!("{base}/enter-opacity"))? {
            record.appearance.enter_opacity = opacity;
        }
        if let Some(opacity) = settings.number(&format!("{base}/leave-opacity"))? {
            record.appearance.leave_opacity = opacity;
        }
        record.appearance.validate()?;
        for item in &mut record.items {
            item.enabled = order.contains(&item.id);
        }
        record.items.sort_by_key(|i| {
            order
                .iter()
                .position(|id| *id == i.id)
                .unwrap_or(usize::MAX)
        });
    }
    for (path, p) in settings.props {
        if p.kind != "empty" && !settings.used.contains(&path) {
            diagnostics.push(format!(
                "Unsupported setting retained without applying: {path} ({})",
                p.kind
            ));
        }
    }
    Ok((panels, plugins, custom))
}

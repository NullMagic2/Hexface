//! Module: hexface.hex_desktop.policy
//! Purpose: Bound native desktop action settings and durable wallpaper/icon order.
//! Created: 2026-12-09
//! Architecture: This application-owned profile is separate from exact-scale settings.
//! Typed Xfconf cycling policy is separate; icon-position migration remains its own XD row.
use super::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
const MAX_BYTES: usize = 256 * 1024;
pub const MAX_ITEMS: usize = 512;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backdrop {
    pub enabled: bool,
    pub images: Vec<PathBuf>,
    pub current: Option<PathBuf>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub backdrops: BTreeMap<String, Backdrop>,
    pub icon_order: Vec<String>,
    pub icons: bool,
    pub menu: bool,
    pub windowlist: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            backdrops: BTreeMap::new(),
            icon_order: vec![],
            icons: true,
            menu: true,
            windowlist: true,
        }
    }
}
fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    let object = value
        .as_object()
        .ok_or("Desktop action settings must be an object")?;
    if object.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("Unknown desktop action setting".into());
    }
    Ok(())
}
fn boolean(value: &Value, key: &str, default: bool) -> Result<bool> {
    match value.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{key} must be boolean").into()),
    }
}
fn path(value: &Value) -> Result<PathBuf> {
    let s = value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
        .ok_or("Invalid wallpaper path")?;
    let p = PathBuf::from(s);
    if !p.is_absolute() {
        return Err("Wallpaper paths must be absolute".into());
    }
    Ok(p)
}
impl Policy {
    pub fn path_for(scales: &Path) -> PathBuf {
        scales.with_extension("hex-desktop.json")
    }
    pub fn load(file: &Path) -> Result<Self> {
        let bytes = match crate::panel_applications::read_bounded(
            &super::names::read_path(file),
            MAX_BYTES,
        ) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        Self::parse(&serde_json::from_slice(&bytes)?)
    }
    pub fn parse(v: &Value) -> Result<Self> {
        fields(
            v,
            &[
                "version",
                "backdrops",
                "icon_order",
                "icons",
                "menu",
                "windowlist",
            ],
        )?;
        if v["version"].as_u64() != Some(1) {
            return Err("Unsupported desktop action profile version".into());
        }
        let mut policy = Self {
            icons: boolean(v, "icons", true)?,
            menu: boolean(v, "menu", true)?,
            windowlist: boolean(v, "windowlist", true)?,
            ..Self::default()
        };
        if let Some(value) = v.get("backdrops") {
            let outputs = value.as_object().ok_or("Backdrops must be an object")?;
            if outputs.len() > 64 {
                return Err("Too many backdrop outputs".into());
            }
            for (name, value) in outputs {
                if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
                    return Err("Invalid backdrop output identity".into());
                }
                fields(value, &["enabled", "images", "current"])?;
                let values = value["images"]
                    .as_array()
                    .ok_or("Backdrop images must be an array")?;
                if values.len() > MAX_ITEMS {
                    return Err("Too many backdrop images".into());
                }
                let images = values.iter().map(path).collect::<Result<Vec<_>>>()?;
                let unique = images.iter().collect::<BTreeSet<_>>();
                if unique.len() != images.len() {
                    return Err("Duplicate backdrop image".into());
                }
                let current = match value.get("current") {
                    None | Some(Value::Null) => images.first().cloned(),
                    Some(v) => Some(path(v)?),
                };
                if current.as_ref().is_some_and(|p| !images.contains(p)) {
                    return Err("Current backdrop is outside its admitted list".into());
                }
                policy.backdrops.insert(
                    name.clone(),
                    Backdrop {
                        enabled: boolean(value, "enabled", false)?,
                        images,
                        current,
                    },
                );
            }
        }
        if let Some(value) = v.get("icon_order") {
            let values = value.as_array().ok_or("Icon order must be an array")?;
            if values.len() > MAX_ITEMS {
                return Err("Too many desktop icons".into());
            }
            let mut seen = BTreeSet::new();
            for v in values {
                let name = v
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 4096
                            && *s != "."
                            && *s != ".."
                            && (!s.contains('/') || crate::uri_launcher::file_uri_path(s).is_some())
                            && !s.contains('\0')
                            && !s.chars().any(char::is_control)
                    })
                    .ok_or("Invalid desktop icon identity")?;
                if !seen.insert(name) {
                    return Err("Duplicate desktop icon identity".into());
                }
                policy.icon_order.push(name.into());
            }
        }
        Ok(policy)
    }
    pub fn value(&self) -> Value {
        json!({"version":1,"backdrops":self.backdrops.iter().map(|(k,b)|(k.clone(),json!({"enabled":b.enabled,"images":b.images,"current":b.current}))).collect::<BTreeMap<_,_>>(),"icon_order":self.icon_order,"icons":self.icons,"menu":self.menu,"windowlist":self.windowlist})
    }
    pub fn save(&self, file: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.value())?;
        if bytes.len() > MAX_BYTES {
            return Err("Desktop profile size limit".into());
        }
        Self::parse(&self.value())?;
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::display_scaling::replace_private_file(file, &bytes)?;
        Ok(())
    }
    pub fn backdrop(&self, output: &str) -> Option<&Backdrop> {
        self.backdrops
            .get(output)
            .or_else(|| self.backdrops.get("*"))
    }
    pub fn advance(&mut self, outputs: &[String]) -> bool {
        let keys = outputs
            .iter()
            .filter_map(|name| {
                if self.backdrops.contains_key(name) {
                    Some(name.clone())
                } else if self.backdrops.contains_key("*") {
                    Some("*".into())
                } else {
                    None
                }
            })
            .collect::<BTreeSet<_>>();
        let mut changed = false;
        for key in keys {
            let b = self.backdrops.get_mut(&key).unwrap();
            // The frozen cycler does nothing when disabled or without a current image.
            if b.enabled && !b.images.is_empty() && b.current.is_some() {
                let current = b
                    .images
                    .iter()
                    .position(|p| Some(p) == b.current.as_ref())
                    .map_or(0, |n| (n + 1) % b.images.len());
                let next = b.images[current].clone();
                changed |= b.current.as_ref() != Some(&next);
                b.current = Some(next);
            }
        }
        changed
    }
}
pub fn file_uri(path: &Path) -> Result<String> {
    use std::os::unix::ffi::OsStrExt;
    if !path.is_absolute() {
        return Err("File URI needs an absolute path".into());
    }
    let mut out = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(out)
}
pub fn desktop_directory() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let directories = crate::uri_launcher::DesktopDirectories::from_environment();
    if let Some(config) = directories.config.first() {
        if let Ok(bytes) =
            crate::panel_applications::read_bounded(&config.join("user-dirs.dirs"), 16 * 1024)
        {
            for line in String::from_utf8_lossy(&bytes).lines() {
                if let Some(value) = line
                    .trim()
                    .strip_prefix("XDG_DESKTOP_DIR=\"")
                    .and_then(|s| s.strip_suffix('"'))
                {
                    if !value.contains(['`', '\0']) {
                        let path = value
                            .strip_prefix("$HOME/")
                            .map(|s| home.join(s))
                            .unwrap_or_else(|| PathBuf::from(value));
                        if path.is_absolute() {
                            return path;
                        }
                    }
                }
            }
        }
    }
    home.join("Desktop")
}

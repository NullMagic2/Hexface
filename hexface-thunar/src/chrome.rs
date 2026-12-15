//! User-controlled toolbar order and status fields. Changes are committed in one
//! atomic replacement, so other windows never observe a half-written layout.
use super::*;
use serde_json::json;
pub const TOOLS: &[(&str, &str, &str)] = &[
    ("thunar-0", "Back", "←"),
    ("thunar-1", "Forward", "→"),
    ("thunar-2", "Up", "↑"),
    ("home", "Home", "⌂"),
    ("thunar-3", "Reload", "↻"),
    ("location", "Location", "✎"),
    ("search", "Search", "⌕"),
    ("split", "Split view", "◫"),
    ("bookmark", "Add bookmark", "★"),
    ("sidebar", "Sidebar", "☰"),
    ("zoom-out", "Zoom out", "−"),
    ("zoom-in", "Zoom in", "+"),
    ("Icons", "Icon view", "▦"),
    ("Details", "Detailed list", "☷"),
    ("Compact", "Compact view", "▤"),
    ("columns", "Configure columns", "☰"),
    ("thunar-4", "Show hidden files", "◉"),
    ("preview", "Preview pane", "▥"),
    ("new-tab", "New tab", "+"),
    ("new-window", "New window", "□"),
    ("undo", "Undo", "↶"),
    ("redo", "Redo", "↷"),
];
pub const FIELDS: &[&str] = &[
    "Selection totals",
    "Free space",
    "File type",
    "Modified",
    "Hidden count",
    "Zoom",
];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chrome {
    pub order: Vec<usize>,
    pub hidden: Vec<usize>,
    pub fields: [bool; 6],
    pub breadcrumbs: bool,
    pub always_show_tabs: bool,
}
impl Default for Chrome {
    fn default() -> Self {
        Self {
            order: (0..TOOLS.len()).collect(),
            hidden: (0..TOOLS.len())
                .filter(|id| !matches!(id, 0..=3 | 5 | 6))
                .collect(),
            breadcrumbs: false,
            always_show_tabs: false,
            fields: [true, true, true, false, false, true],
        }
    }
}
impl Chrome {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("window.json");
        if !path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() < 65536)
        {
            return Self::default();
        }
        let data = crate::view::read_json(&path);
        let ids = |name: &str| {
            let mut ids = Vec::new();
            for value in data[name].as_array().into_iter().flatten() {
                if let Some(i) = TOOLS.iter().position(|t| Some(t.0) == value.as_str()) {
                    if !ids.contains(&i) {
                        ids.push(i)
                    }
                }
            }
            ids
        };
        let mut config = Self::default();
        config.always_show_tabs = data["always_show_tabs"].as_bool().unwrap_or(false);
        config.breadcrumbs = data["breadcrumbs"].as_bool().unwrap_or(false);
        if data["order"].is_array() || data["hidden"].is_array() {
            config.hidden = ids("hidden");
            config.order = ids("order");
            // A saved layout predating optional tools must not gain extra buttons.
            if !data["breadcrumbs"].is_boolean() {
                config.breadcrumbs = true;
                for id in 10..TOOLS.len() {
                    if !config.order.contains(&id) && !config.hidden.contains(&id) {
                        config.hidden.push(id);
                    }
                }
            }
        }
        for i in 0..TOOLS.len() {
            if !config.order.contains(&i) {
                config.order.push(i)
            }
        }
        for (i, b) in config.fields.iter_mut().enumerate() {
            *b = data["fields"][i].as_bool().unwrap_or(*b)
        }
        config
    }
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let names = |ids: &[usize]| {
            ids.iter()
                .filter_map(|&i| TOOLS.get(i).map(|t| t.0))
                .collect::<Vec<_>>()
        };
        crate::view::write_json(
            &dir.join("window.json"),
            &json!({"order":names(&self.order),"hidden":names(&self.hidden),"fields":self.fields,"breadcrumbs":self.breadcrumbs,"always_show_tabs":self.always_show_tabs}),
        )
    }
}

// Query on a worker, at most once per mounted location per refresh. An
// unavailable filesystem or stat utility simply omits the optional field.
pub fn free_space(path: &Path) -> io::Result<u64> {
    let data = std::process::Command::new("/usr/bin/stat")
        .args(["-f", "--format=%a %S", "--"])
        .arg(path)
        .output()?;
    let text = String::from_utf8_lossy(&data.stdout);
    let mut parts = text.split_whitespace().map(|n| n.parse::<u64>().ok());
    let blocks = parts.next().flatten().zip(parts.next().flatten());
    blocks
        .and_then(|(a, b)| a.checked_mul(b))
        .filter(|_| data.status.success())
        .ok_or_else(|| io::Error::other("Free space unavailable"))
}

/// One serialized shortcut map prevents partially applied swaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys(pub [String; 5]);
pub const COMMANDS: [&str; 5] = ["Reload", "Rename", "Split view", "Sidebar", "Preview"];
impl Default for Keys {
    fn default() -> Self {
        Self(["F5", "F2", "F3", "F9", "F12"].map(str::to_owned))
    }
}
impl Keys {
    pub fn valid(key: &str) -> bool {
        matches!(
            key,
            "F2" | "F3" | "F4" | "F5" | "F7" | "F8" | "F9" | "F11" | "F12"
        )
    }
    pub fn load(value: &str, legacy: &str) -> Self {
        if let Ok(keys) =
            <[String; 5]>::try_from(value.split(',').map(str::to_string).collect::<Vec<_>>())
            && keys
                .iter()
                .enumerate()
                .all(|(i, k)| Self::valid(k) && !keys[..i].contains(k))
        {
            return Self(keys);
        }
        let mut keys = Self::default();
        if Self::valid(legacy) {
            keys.assign(0, legacy);
        }
        keys
    }
    pub fn assign(&mut self, i: usize, key: &str) -> Option<usize> {
        if i >= 5 || !Self::valid(key) {
            return None;
        }
        let collision = self.0.iter().position(|k| k == key).filter(|j| *j != i);
        if let Some(j) = collision {
            self.0.swap(i, j)
        }
        self.0[i] = key.to_owned();
        collision
    }
}

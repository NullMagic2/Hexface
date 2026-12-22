//! Native Keyway configuration (`~/.config/keyway/config.toml`), shortcut
//! parsing, layout cycling (`list` / `recent` / direct shortcuts), and X11/Sway
//! global shortcut binding support.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchOrder {
    List,
    Recent,
}

impl SwitchOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Recent => "recent",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "recent" => Self::Recent,
            _ => Self::List,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumLockPolicy {
    Ignored,
    Required,
}

impl NumLockPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ignored => "ignored",
            Self::Required => "required",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "required" => Self::Required,
            _ => Self::Ignored,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardTheme {
    Light,
    Dark,
}

impl KeyboardTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodePage {
    pub oem: u16,
    pub ansi: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeywayConfig {
    pub next: String,
    pub previous: Option<String>,
    pub order: SwitchOrder,
    pub direct: BTreeMap<String, String>,
    pub alt_codes_enabled: bool,
    pub alt_codes_numlock: NumLockPolicy,
    pub alt_codes_hex_numpad: bool,
    pub alt_codes_unicode_above_255: bool,
    pub alt_codes_code_pages: BTreeMap<String, CodePage>,
    pub indicator_flags: bool,
    pub keyboard_theme: KeyboardTheme,
    pub interface_language: Option<String>,
    pub devices_exclude: Vec<String>,
}

impl Default for KeywayConfig {
    fn default() -> Self {
        Self {
            next: "Alt+Shift".into(),
            previous: None,
            order: SwitchOrder::List,
            direct: BTreeMap::new(),
            alt_codes_enabled: true,
            alt_codes_numlock: NumLockPolicy::Ignored,
            alt_codes_hex_numpad: false,
            alt_codes_unicode_above_255: false,
            alt_codes_code_pages: BTreeMap::new(),
            indicator_flags: true,
            keyboard_theme: KeyboardTheme::Light,
            interface_language: None,
            devices_exclude: Vec::new(),
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("keyway").join("config.toml"))
}

pub fn config_mtime() -> Option<SystemTime> {
    fs::metadata(config_path()?).ok()?.modified().ok()
}

fn unquote(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let mut out = String::new();
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next()? {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else {
                out.push(c);
            }
        }
        return Some(out);
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Some(s[1..s.len() - 1].to_owned());
    }
    None
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => (),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => (),
        }
    }
    line
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let s = raw.trim();
    let Some(inner) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Vec::new();
    };
    inner.split(',').filter_map(|part| unquote(part)).collect()
}

fn parse_code_page(raw: &str) -> Option<CodePage> {
    let inner = raw.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut oem = None;
    let mut ansi = None;
    for pair in inner.split(',') {
        let (k, v) = pair.split_once('=')?;
        let num = v.trim().parse::<u16>().ok()?;
        match k.trim() {
            "oem" => oem = Some(num),
            "ansi" => ansi = Some(num),
            _ => (),
        }
    }
    Some(CodePage {
        oem: oem?,
        ansi: ansi?,
    })
}

impl KeywayConfig {
    pub fn load() -> Self {
        let Some(path) = config_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_toml(&text)
    }

    pub fn parse_toml(text: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::new();
        for raw in text.lines() {
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = header.trim().to_owned();
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = unquote(raw_key).unwrap_or_else(|| raw_key.trim().to_owned());
            let val = raw_val.trim();
            match section.as_str() {
                "switching" => match key.as_str() {
                    "next" => {
                        if let Some(s) = unquote(val) {
                            cfg.next = s;
                        }
                    }
                    "previous" => {
                        if let Some(s) = unquote(val) {
                            cfg.previous = (!s.trim().is_empty()).then_some(s);
                        }
                    }
                    "order" => {
                        if let Some(s) = unquote(val) {
                            cfg.order = SwitchOrder::parse(&s);
                        }
                    }
                    _ => (),
                },
                "switching.direct" => {
                    if let Some(chord) = unquote(val)
                        && !key.is_empty()
                        && !chord.trim().is_empty()
                    {
                        cfg.direct.insert(key, chord);
                    }
                }
                "alt_codes" => match key.as_str() {
                    "enabled" => {
                        if let Ok(b) = val.parse::<bool>() {
                            cfg.alt_codes_enabled = b;
                        }
                    }
                    "numlock" => {
                        if let Some(s) = unquote(val) {
                            cfg.alt_codes_numlock = NumLockPolicy::parse(&s);
                        }
                    }
                    "hex_numpad" => {
                        if let Ok(b) = val.parse::<bool>() {
                            cfg.alt_codes_hex_numpad = b;
                        }
                    }
                    "unicode_above_255" => {
                        if let Ok(b) = val.parse::<bool>() {
                            cfg.alt_codes_unicode_above_255 = b;
                        }
                    }
                    _ => (),
                },
                "alt_codes.code_pages" => {
                    if let Some(cp) = parse_code_page(val)
                        && !key.is_empty()
                    {
                        cfg.alt_codes_code_pages.insert(key, cp);
                    }
                }
                "indicator" => {
                    if key == "flags"
                        && let Ok(b) = val.parse::<bool>()
                    {
                        cfg.indicator_flags = b;
                    }
                }
                "keyboard" => {
                    if key == "theme"
                        && let Some(s) = unquote(val)
                    {
                        cfg.keyboard_theme = KeyboardTheme::parse(&s);
                    }
                }
                "interface" => {
                    if key == "language"
                        && let Some(s) = unquote(val)
                    {
                        cfg.interface_language = (!s.trim().is_empty()).then_some(s);
                    }
                }
                "devices" => {
                    if key == "exclude" {
                        cfg.devices_exclude = parse_string_array(val);
                    }
                }
                _ => (),
            }
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str("[switching]\n");
        out.push_str(&format!("next = {}\n", quote(self.next.trim())));
        if let Some(prev) = self
            .previous
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!("previous = {}\n", quote(prev)));
        }
        out.push_str(&format!("order = {}\n", quote(self.order.as_str())));
        if !self.direct.is_empty() {
            out.push_str("\n[switching.direct]\n");
            for (id, chord) in &self.direct {
                if !chord.trim().is_empty() {
                    out.push_str(&format!("{} = {}\n", quote(id), quote(chord.trim())));
                }
            }
        }
        out.push_str("\n[alt_codes]\n");
        out.push_str(&format!("enabled = {}\n", self.alt_codes_enabled));
        out.push_str(&format!(
            "numlock = {}\n",
            quote(self.alt_codes_numlock.as_str())
        ));
        out.push_str(&format!("hex_numpad = {}\n", self.alt_codes_hex_numpad));
        out.push_str(&format!(
            "unicode_above_255 = {}\n",
            self.alt_codes_unicode_above_255
        ));
        if !self.alt_codes_code_pages.is_empty() {
            out.push_str("\n[alt_codes.code_pages]\n");
            for (id, cp) in &self.alt_codes_code_pages {
                out.push_str(&format!(
                    "{} = {{ oem = {}, ansi = {} }}\n",
                    quote(id),
                    cp.oem,
                    cp.ansi
                ));
            }
        }
        out.push_str("\n[indicator]\n");
        out.push_str(&format!("flags = {}\n", self.indicator_flags));
        out.push_str("\n[keyboard]\n");
        out.push_str(&format!(
            "theme = {}\n",
            quote(self.keyboard_theme.as_str())
        ));
        if let Some(lang) = self
            .interface_language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("\n[interface]\n");
            out.push_str(&format!("language = {}\n", quote(lang)));
        }
        if !self.devices_exclude.is_empty() {
            out.push_str("\n[devices]\n");
            let items: Vec<_> = self.devices_exclude.iter().map(|s| quote(s)).collect();
            out.push_str(&format!("exclude = [{}]\n", items.join(", ")));
        }
        out
    }

    pub fn save(&self) -> io::Result<()> {
        let path = config_path().ok_or_else(|| io::Error::other("Missing config directory"))?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        crate::display_scaling::replace_private_file(path, self.to_toml().as_bytes())
            .map_err(io::Error::other)
    }

    /// True if any configured Keyway shortcut uses `Alt+Tab` (without extra modifiers).
    pub fn uses_alt_tab(&self) -> bool {
        let chords = std::iter::once(self.next.as_str())
            .chain(self.previous.as_deref())
            .chain(self.direct.values().map(String::as_str));
        chords.filter_map(Chord::parse).any(|c| c.is_alt_tab())
    }

    /// True if any configured Keyway shortcut uses `Alt+Shift+Tab`.
    pub fn uses_alt_shift_tab(&self) -> bool {
        let chords = std::iter::once(self.next.as_str())
            .chain(self.previous.as_deref())
            .chain(self.direct.values().map(String::as_str));
        chords
            .filter_map(Chord::parse)
            .any(|c| c.is_alt_shift_tab())
    }

    /// Native XKB `grp:*_toggle` option when this configuration is a simple
    /// list-order toggle with no `previous` or `[switching.direct]` bindings.
    pub fn native_xkb_toggle(&self) -> Option<&'static str> {
        if self.previous.is_some() || self.order != SwitchOrder::List || !self.direct.is_empty() {
            return None;
        }
        let chord = Chord::parse(&self.next)?;
        match (
            chord.ctrl,
            chord.alt,
            chord.shift,
            chord.super_key,
            chord.key.as_deref(),
        ) {
            (false, true, true, false, None) => Some("grp:alt_shift_toggle"),
            (true, false, true, false, None) => Some("grp:ctrl_shift_toggle"),
            (true, true, false, false, None) => Some("grp:ctrl_alt_toggle"),
            (false, false, false, true, Some("space")) => Some("grp:win_space_toggle"),
            (false, false, false, false, Some("Caps_Lock")) => Some("grp:caps_toggle"),
            _ => None,
        }
    }

    /// Generate Sway `bindsym` lines for all configured Keyway shortcuts.
    /// Skips `next` when `native_xkb_toggle()` handles it inside libxkbcommon.
    pub fn sway_bindings(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.native_xkb_toggle().is_none()
            && let Some(chord) = Chord::parse(&self.next)
        {
            lines.extend(chord.sway_lines("nop hexface-keyway-next"));
        }
        if let Some(prev) = self.previous.as_deref().and_then(Chord::parse) {
            lines.extend(prev.sway_lines("nop hexface-keyway-prev"));
        }
        for (id, raw) in &self.direct {
            if !valid_layout_id(id) {
                continue;
            }
            if let Some(chord) = Chord::parse(raw) {
                lines.extend(chord.sway_lines(&format!("nop hexface-keyway-select {id}")));
            }
        }
        lines
    }

    /// Generate Sway `unbindsym` lines for removing previously registered bindings.
    pub fn sway_unbindings(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.native_xkb_toggle().is_none()
            && let Some(chord) = Chord::parse(&self.next)
        {
            lines.extend(chord.sway_unlines());
        }
        if let Some(prev) = self.previous.as_deref().and_then(Chord::parse) {
            lines.extend(prev.sway_unlines());
        }
        for raw in self.direct.values() {
            if let Some(chord) = Chord::parse(raw) {
                lines.extend(chord.sway_unlines());
            }
        }
        lines
    }
}

/// System XKB defaults parsed from `/etc/default/keyboard` (with `XKB_DEFAULT_*`
/// environment overrides taking precedence when present).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemKeyboard {
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: String,
}

impl SystemKeyboard {
    pub fn load() -> Self {
        let mut kb = Self::default();
        if let Ok(text) = fs::read_to_string("/etc/default/keyboard") {
            for raw in text.lines() {
                let line = raw.split('#').next().unwrap_or("").trim();
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                let val = v.trim().trim_matches('"').trim_matches('\'').to_owned();
                match k.trim() {
                    "XKBMODEL" => kb.model = val,
                    "XKBLAYOUT" => kb.layout = val,
                    "XKBVARIANT" => kb.variant = val,
                    "XKBOPTIONS" => kb.options = val,
                    _ => (),
                }
            }
        }
        for (env_name, slot) in [
            ("XKB_DEFAULT_MODEL", &mut kb.model),
            ("XKB_DEFAULT_LAYOUT", &mut kb.layout),
            ("XKB_DEFAULT_VARIANT", &mut kb.variant),
            ("XKB_DEFAULT_OPTIONS", &mut kb.options),
        ] {
            if let Ok(v) = std::env::var(env_name)
                && !v.trim().is_empty()
            {
                *slot = v.trim().to_owned();
            }
        }
        kb
    }

    /// The layouts chosen in Keyway's settings, if any, instead of the system's.
    pub fn with_chosen_layouts(mut self) -> Self {
        use crate::keyboard_layout::{LayoutList, xkb_fields};
        if let Some(ids) = LayoutList::connect().ok().and_then(|list| list.ids()) {
            (self.layout, self.variant) = xkb_fields(&ids);
        }
        self
    }

    /// Merge existing non-toggle XKB options with Keyway's optional `grp:*_toggle`.
    pub fn merged_options(&self, cfg: &KeywayConfig) -> String {
        let mut opts: Vec<String> = self
            .options
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_xkb_toggle_option(s))
            .map(str::to_owned)
            .collect();
        if let Some(toggle) = cfg.native_xkb_toggle() {
            opts.push(toggle.to_owned());
        }
        opts.join(",")
    }
}

fn is_xkb_toggle_option(opt: &str) -> bool {
    opt.starts_with("grp:") && opt.ends_with("_toggle")
}

fn valid_layout_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+_-".contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Optional non-modifier trigger key (normalized X11/XKB keysym name).
    pub key: Option<String>,
}

impl Chord {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut chord = Self {
            ctrl: false,
            alt: false,
            shift: false,
            super_key: false,
            key: None,
        };
        for part in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "mod1" => chord.alt = true,
                "shift" => chord.shift = true,
                "super" | "win" | "meta" | "mod4" => chord.super_key = true,
                _ => {
                    if chord.key.is_some() {
                        return None;
                    }
                    chord.key = Some(normalize_key(part)?);
                }
            }
        }
        let mod_count = usize::from(chord.ctrl)
            + usize::from(chord.alt)
            + usize::from(chord.shift)
            + usize::from(chord.super_key);
        if chord.key.is_none() && mod_count < 2 {
            // Single modifier alone (like just "Alt") is not a valid chord; CapsLock is a key.
            return None;
        }
        Some(chord)
    }

    pub fn is_alt_tab(&self) -> bool {
        self.alt
            && !self.ctrl
            && !self.shift
            && !self.super_key
            && self.key.as_deref() == Some("Tab")
    }

    pub fn is_alt_shift_tab(&self) -> bool {
        self.alt
            && self.shift
            && !self.ctrl
            && !self.super_key
            && self.key.as_deref() == Some("Tab")
    }

    fn sway_specs(&self) -> Vec<(bool, String)> {
        let mut mods = Vec::new();
        if self.ctrl {
            mods.push("Control");
        }
        if self.alt {
            mods.push("Mod1");
        }
        if self.shift {
            mods.push("Shift");
        }
        if self.super_key {
            mods.push("Mod4");
        }
        if let Some(key) = &self.key {
            let mut spec = mods.join("+");
            if !spec.is_empty() {
                spec.push('+');
            }
            spec.push_str(key);
            return vec![(false, spec)];
        }
        // Modifier-only chord (e.g. Alt+Shift, Ctrl+Shift): trigger on release
        // of either modifier while the other modifier(s) are held. Include
        // Meta_L/Meta_R for Alt because XKB maps shifted <LALT>/<RALT> to Meta.
        let mut out = Vec::new();
        let entries: [(bool, &str, &[&str]); 4] = [
            (self.ctrl, "Control", &["Control_L", "Control_R"]),
            (self.alt, "Mod1", &["Alt_L", "Alt_R", "Meta_L", "Meta_R"]),
            (self.shift, "Shift", &["Shift_L", "Shift_R"]),
            (self.super_key, "Mod4", &["Super_L", "Super_R"]),
        ];
        for (i, &(enabled, _, syms)) in entries.iter().enumerate() {
            if !enabled {
                continue;
            }
            let held: Vec<&str> = entries
                .iter()
                .enumerate()
                .filter(|&(j, &(on, _, _))| j != i && on)
                .map(|(_, &(_, name, _))| name)
                .collect();
            let prefix = held.join("+");
            for sym in syms {
                out.push((true, format!("{prefix}+{sym}")));
            }
        }
        out
    }

    pub fn sway_lines(&self, command: &str) -> Vec<String> {
        self.sway_specs()
            .into_iter()
            .map(|(release, spec)| {
                if release {
                    format!("bindsym --to-code --release {spec} {command}")
                } else {
                    format!("bindsym --to-code {spec} {command}")
                }
            })
            .collect()
    }

    pub fn sway_unlines(&self) -> Vec<String> {
        self.sway_specs()
            .into_iter()
            .map(|(release, spec)| {
                if release {
                    format!("unbindsym --to-code --release {spec}")
                } else {
                    format!("unbindsym --to-code {spec}")
                }
            })
            .collect()
    }

    /// Convert to `(x11_modifier_mask, trigger_keysyms, trigger_on_release)`.
    /// Modifier mask uses core X11 bits: Shift=1, Control=4, Mod1=8, Mod4=64.
    pub fn x11_triggers(&self) -> Vec<(u16, u32, bool)> {
        let mask_of = |ctrl: bool, alt: bool, shift: bool, sup: bool| -> u16 {
            (if shift { 1 } else { 0 })
                | (if ctrl { 4 } else { 0 })
                | (if alt { 8 } else { 0 })
                | (if sup { 64 } else { 0 })
        };
        if let Some(key) = &self.key {
            let Some(sym) = keysym_for_name(key) else {
                return Vec::new();
            };
            let mask = mask_of(self.ctrl, self.alt, self.shift, self.super_key);
            return vec![(mask, sym, false)];
        }
        let mut out = Vec::new();
        let entries = [
            (self.ctrl, [0xffe3u32, 0xffe4]),
            (self.alt, [0xffe9, 0xffea]),
            (self.shift, [0xffe1, 0xffe2]),
            (self.super_key, [0xffeb, 0xffec]),
        ];
        for (i, &(enabled, syms)) in entries.iter().enumerate() {
            if !enabled {
                continue;
            }
            let mask = mask_of(
                i != 0 && self.ctrl,
                i != 1 && self.alt,
                i != 2 && self.shift,
                i != 3 && self.super_key,
            );
            for sym in syms {
                out.push((mask, sym, true));
            }
        }
        out
    }
}

fn normalize_key(part: &str) -> Option<String> {
    let lower = part.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "tab" => "Tab",
        "space" => "space",
        "capslock" | "caps_lock" | "caps" => "Caps_Lock",
        "return" | "enter" => "Return",
        "escape" | "esc" => "Escape",
        "backspace" => "BackSpace",
        "grave" | "tilde" | "`" => "grave",
        "minus" | "-" => "minus",
        "equal" | "=" => "equal",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "insert" => "Insert",
        "delete" => "Delete",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" => "Page_Up",
        "pagedown" | "page_down" => "Page_Down",
        "menu" => "Menu",
        "scrolllock" | "scroll_lock" => "Scroll_Lock",
        "numlock" | "num_lock" => "Num_Lock",
        "pause" => "Pause",
        "leftbracket" | "bracketleft" => "bracketleft",
        "rightbracket" | "bracketright" => "bracketright",
        "semicolon" => "semicolon",
        "apostrophe" => "apostrophe",
        "backslash" => "backslash",
        "comma" => "comma",
        "dot" | "period" => "period",
        "slash" => "slash",
        _ if lower.len() == 1 && lower.as_bytes()[0].is_ascii_alphanumeric() => {
            return Some(lower);
        }
        _ if lower.starts_with('f')
            && lower[1..]
                .parse::<u8>()
                .is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            return Some(format!("F{}", &lower[1..]));
        }
        _ => {
            if part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Some(part.to_owned());
            }
            return None;
        }
    };
    Some(mapped.to_owned())
}

fn keysym_for_name(name: &str) -> Option<u32> {
    Some(match name {
        "Tab" => 0xff09,
        "space" => 0x0020,
        "Caps_Lock" => 0xffe5,
        "Return" => 0xff0d,
        "Escape" => 0xff1b,
        "BackSpace" => 0xff08,
        "grave" => 0x0060,
        "minus" => 0x002d,
        "equal" => 0x003d,
        "Left" => 0xff51,
        "Up" => 0xff52,
        "Right" => 0xff53,
        "Down" => 0xff54,
        "Insert" => 0xff63,
        "Delete" => 0xffff,
        "Home" => 0xff50,
        "End" => 0xff57,
        "Page_Up" => 0xff55,
        "Page_Down" => 0xff56,
        "Menu" => 0xff67,
        "Scroll_Lock" => 0xff14,
        "Num_Lock" => 0xff7f,
        "bracketleft" => 0x005b,
        "bracketright" => 0x005d,
        "semicolon" => 0x003b,
        "apostrophe" => 0x0027,
        "backslash" => 0x005c,
        "comma" => 0x002c,
        "period" => 0x002e,
        "slash" => 0x002f,
        "Pause" => 0xff13,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
            u32::from(s.as_bytes()[0].to_ascii_lowercase())
        }
        s if s.starts_with('F') => {
            let n = s[1..].parse::<u32>().ok()?;
            if (1..=24).contains(&n) {
                0xffbd + n
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

/// Choose the next/previous layout index according to Keyway's `order` (`list`
/// or `recent`) while passing over layouts that have their own direct shortcut.
#[derive(Default)]
pub struct LayoutCycle {
    recent: Vec<String>,
}

impl LayoutCycle {
    pub fn observe(&mut self, active_id: &str) {
        if active_id.is_empty() {
            return;
        }
        if self.recent.first().map(String::as_str) != Some(active_id) {
            self.recent.retain(|s| s != active_id);
            self.recent.insert(0, active_id.to_owned());
        }
    }

    pub fn step(
        &mut self,
        ids: &[String],
        active: usize,
        reverse: bool,
        cfg: &KeywayConfig,
    ) -> Option<usize> {
        if ids.len() < 2 {
            return None;
        }
        if let Some(cur) = ids.get(active) {
            self.observe(cur);
        }
        // Layouts with a direct shortcut are passed over by next/previous.
        let eligible: Vec<usize> = ids
            .iter()
            .enumerate()
            .filter(|(_, id)| !cfg.direct.contains_key(id.as_str()))
            .map(|(i, _)| i)
            .collect();
        if eligible.is_empty() {
            return None;
        }
        if eligible.len() == 1 {
            return (eligible[0] != active).then_some(eligible[0]);
        }
        let target = match cfg.order {
            SwitchOrder::List => {
                if let Some(pos) = eligible.iter().position(|&i| i == active) {
                    let next_pos = if reverse {
                        (pos + eligible.len() - 1) % eligible.len()
                    } else {
                        (pos + 1) % eligible.len()
                    };
                    eligible[next_pos]
                } else {
                    eligible[0]
                }
            }
            SwitchOrder::Recent => {
                // Build ring: most-recently-used eligible layouts first, then unused in list order.
                let mut ring: Vec<usize> = Vec::with_capacity(eligible.len());
                for id in &self.recent {
                    if let Some(idx) = ids.iter().position(|s| s == id)
                        && eligible.contains(&idx)
                        && !ring.contains(&idx)
                    {
                        ring.push(idx);
                    }
                }
                for &idx in &eligible {
                    if !ring.contains(&idx) {
                        ring.push(idx);
                    }
                }
                let pos = ring.iter().position(|&i| i == active).unwrap_or(0);
                let next_pos = if reverse {
                    (pos + ring.len() - 1) % ring.len()
                } else {
                    (pos + 1) % ring.len()
                };
                ring[next_pos]
            }
        };
        if let Some(id) = ids.get(target) {
            self.observe(id);
        }
        Some(target)
    }
}

/// Remembers the layout each window was left with.
#[derive(Default)]
pub struct WindowLayouts {
    focused: Option<u64>,
    left: std::collections::HashMap<u64, String>,
}

impl WindowLayouts {
    const LIMIT: usize = 4096;

    /// `active` is the layout in use as `window` gets the focus. Returns the one to go back to;
    /// a window seen for the first time keeps the current one.
    pub fn focus(&mut self, window: u64, active: &str) -> Option<String> {
        if self.focused == Some(window) {
            return None;
        }
        if self.left.len() >= Self::LIMIT {
            self.left.clear();
        }
        if let Some(last) = self.focused.replace(window) {
            self.left.insert(last, active.to_owned());
        }
        self.left.get(&window).filter(|id| *id != active).cloned()
    }
}

/// Give a running Sway compositor another list of layouts.
pub fn apply_sway_layouts(ids: &[String]) {
    let (layouts, variants) = crate::keyboard_layout::xkb_fields(ids);
    // Each command takes effect at once, and a variant only fits its own layout.
    sway_commands(&[
        "input type:keyboard xkb_variant \"\"".into(),
        format!("input type:keyboard xkb_layout \"{layouts}\""),
        format!("input type:keyboard xkb_variant \"{variants}\""),
    ]);
}

/// Apply updated Keyway shortcuts live to a running Sway compositor via IPC.
pub fn apply_sway_shortcuts(old: &KeywayConfig, new: &KeywayConfig) -> io::Result<()> {
    let mut cmds = Vec::new();
    for line in old.sway_unbindings() {
        cmds.push(line);
    }
    if old.native_xkb_toggle() != new.native_xkb_toggle() {
        let kb = SystemKeyboard::load();
        let merged = kb.merged_options(new);
        cmds.push(format!("input type:keyboard xkb_options \"{merged}\""));
    }
    if old.uses_alt_tab() && !new.uses_alt_tab() {
        cmds.push("bindsym Mod1+Tab nop hexface-next-window".into());
    }
    if old.uses_alt_shift_tab() && !new.uses_alt_shift_tab() {
        cmds.push("bindsym Mod1+Shift+Tab nop hexface-previous-window".into());
    }
    if new.uses_alt_tab() {
        cmds.push("unbindsym Mod1+Tab".into());
    }
    if new.uses_alt_shift_tab() {
        cmds.push("unbindsym Mod1+Shift+Tab".into());
    }
    for line in new.sway_bindings() {
        cmds.push(line);
    }
    sway_commands(&cmds);
    Ok(())
}

fn sway_commands(cmds: &[String]) {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let Some(sock) = std::env::var_os("SWAYSOCK").filter(|s| !s.is_empty()) else {
        return;
    };
    for cmd in cmds {
        let Ok(mut stream) = UnixStream::connect(&sock) else {
            break;
        };
        let timeout = Some(Duration::from_secs(1));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        let mut msg = b"i3-ipc".to_vec();
        msg.extend_from_slice(&(cmd.len() as u32).to_ne_bytes());
        msg.extend_from_slice(&0u32.to_ne_bytes());
        msg.extend_from_slice(cmd.as_bytes());
        let _ = stream.write_all(&msg);
        let mut head = [0u8; 14];
        if stream.read_exact(&mut head).is_ok() {
            let len = u32::from_ne_bytes(head[6..10].try_into().unwrap()) as usize;
            if len <= 65536 {
                let mut buf = vec![0u8; len];
                let _ = stream.read_exact(&mut buf);
            }
        }
    }
}

/// Background X11 passive-grab listener for native Keyway shortcuts (`Alt+Shift`,
/// `Alt+Tab`, custom chords, and `[switching.direct]`). Watches `~/.config/keyway/config.toml`
/// for live updates and switches XKB groups directly without external daemons.
pub struct X11KeywayWorker {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl X11KeywayWorker {
    pub fn start(display: &str) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let display = display.to_owned();
        let thread = std::thread::Builder::new()
            .name("hexface-keyway-x11".into())
            .spawn(move || {
                let _ = run_x11_worker(&display, &running);
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for X11KeywayWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum KeywayAction {
    Next,
    Prev,
    Direct(String),
}

fn run_x11_worker(display: &str, stop: &AtomicBool) -> io::Result<()> {
    use std::collections::HashSet;
    use x11rb::{
        connection::Connection,
        protocol::{
            Event, xinput, xkb,
            xproto::{
                AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, GrabMode, ModMask,
            },
        },
    };
    const CORE: u16 = 256;
    const XI_ALL_MASTER_DEVICES: u16 = 1;
    let (conn, screen) = x11rb::connect(Some(display)).map_err(io::Error::other)?;
    if !xkb::use_extension(&conn, 1, 0)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?
        .supported
    {
        return Ok(());
    }
    let root = conn.setup().roots[screen].root;
    // Use XInput2 raw key events to observe modifier-only chords (like Alt+Shift
    // and Ctrl+Shift) in any press/release order without stealing modifiers from
    // apps or breaking Alt+Shift+Tab.
    let xi2_raw = xinput::xi_query_version(&conn, 2, 0)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.major_version >= 2)
        && xinput::xi_select_events(
            &conn,
            root,
            &[xinput::EventMask {
                deviceid: XI_ALL_MASTER_DEVICES,
                mask: vec![
                    xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_KEY_RELEASE,
                ],
            }],
        )
        .ok()
        .and_then(|c| c.check().ok())
        .is_some();
    let rules_atom = conn
        .intern_atom(false, b"_XKB_RULES_NAMES")
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?
        .atom;
    let active_window = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?
        .atom;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(io::Error::other)?;
    let mut layout_list = crate::keyboard_layout::LayoutList::connect().ok();
    let mut windows = WindowLayouts::default();
    let mut cfg = KeywayConfig::load();
    let mut mtime = config_mtime();
    let mut cycle = LayoutCycle::default();
    let mut grabs: Vec<(u8, u16, bool, KeywayAction)> = Vec::new();
    let mut mod_chords: Vec<(u16, KeywayAction)> = Vec::new();

    let keycodes_for = |syms: &[u32]| -> Vec<u8> {
        let min = conn.setup().min_keycode;
        let max = conn.setup().max_keycode;
        let Ok(cookie) = conn.get_keyboard_mapping(min, max - min + 1) else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        let per = usize::from(reply.keysyms_per_keycode);
        if per == 0 {
            return Vec::new();
        }
        let mut codes = Vec::new();
        for (i, chunk) in reply.keysyms.chunks_exact(per).enumerate() {
            if chunk.iter().take(4).any(|s| syms.contains(s)) {
                codes.push(min + i as u8);
            }
        }
        codes
    };

    let build_mod_map = || -> [HashSet<u8>; 4] {
        // [Shift (1), Control (4), Mod1/Alt (8), Mod4/Super (64)]
        [
            keycodes_for(&[0xffe1, 0xffe2]).into_iter().collect(),
            keycodes_for(&[0xffe3, 0xffe4]).into_iter().collect(),
            keycodes_for(&[0xffe9, 0xffea, 0xffe7, 0xffe8])
                .into_iter()
                .collect(),
            keycodes_for(&[0xffeb, 0xffec]).into_iter().collect(),
        ]
    };
    let mut mod_codes = build_mod_map();
    let mod_bit = |mod_codes: &[HashSet<u8>; 4], code: u8| -> u16 {
        if mod_codes[0].contains(&code) {
            1
        } else if mod_codes[1].contains(&code) {
            4
        } else if mod_codes[2].contains(&code) {
            8
        } else if mod_codes[3].contains(&code) {
            64
        } else {
            0
        }
    };

    let install_grabs = |cfg: &KeywayConfig,
                         grabs: &mut Vec<(u8, u16, bool, KeywayAction)>,
                         mod_chords: &mut Vec<(u16, KeywayAction)>|
     -> bool {
        for &(code, mask, _, _) in grabs.iter() {
            for lock in [0u16, 2, 16, 18] {
                let _ = conn.ungrab_key(code, root, ModMask::from(mask | lock));
            }
        }
        grabs.clear();
        mod_chords.clear();
        let mut items: Vec<(Chord, KeywayAction)> = Vec::new();
        if let Some(c) = Chord::parse(&cfg.next) {
            items.push((c, KeywayAction::Next));
        }
        if let Some(c) = cfg.previous.as_deref().and_then(Chord::parse) {
            items.push((c, KeywayAction::Prev));
        }
        for (id, raw) in &cfg.direct {
            if let Some(c) = Chord::parse(raw) {
                items.push((c, KeywayAction::Direct(id.clone())));
            }
        }
        let mut all_ok = true;
        for (chord, action) in items {
            if chord.key.is_none() && xi2_raw {
                let mask = (if chord.shift { 1 } else { 0 })
                    | (if chord.ctrl { 4 } else { 0 })
                    | (if chord.alt { 8 } else { 0 })
                    | (if chord.super_key { 64 } else { 0 });
                mod_chords.push((mask, action));
                continue;
            }
            for (mask, sym, on_release) in chord.x11_triggers() {
                for code in keycodes_for(&[sym]) {
                    let mut ok = true;
                    for lock in [0u16, 2, 16, 18] {
                        let granted = conn
                            .grab_key(
                                false,
                                root,
                                ModMask::from(mask | lock),
                                code,
                                GrabMode::ASYNC,
                                GrabMode::ASYNC,
                            )
                            .ok()
                            .and_then(|c| c.check().ok())
                            .is_some();
                        if !granted {
                            ok = false;
                            all_ok = false;
                            break;
                        }
                    }
                    if ok {
                        grabs.push((code, mask, on_release, action.clone()));
                    } else {
                        for lock in [0u16, 2, 16, 18] {
                            let _ = conn.ungrab_key(code, root, ModMask::from(mask | lock));
                        }
                    }
                }
            }
        }
        let _ = conn.flush();
        all_ok
    };

    let read_ids_and_options = || -> (Vec<String>, Vec<String>) {
        let Ok(ctrl) = xkb::get_controls(&conn, CORE).and_then(|c| Ok(c.reply())) else {
            return (Vec::new(), Vec::new());
        };
        let Ok(ctrl) = ctrl else {
            return (Vec::new(), Vec::new());
        };
        let count = ctrl.num_groups.min(4);
        let Ok(Ok(prop)) = conn
            .get_property(false, root, rules_atom, AtomEnum::STRING, 0, 4096)
            .map(|c| c.reply())
        else {
            return (Vec::new(), Vec::new());
        };
        let Ok(text) = std::str::from_utf8(&prop.value) else {
            return (Vec::new(), Vec::new());
        };
        let mut fields = text.split('\0');
        let layouts = fields.nth(2).unwrap_or_default().split(',');
        let mut variants = fields.next().unwrap_or_default().split(',');
        let options = fields
            .next()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let ids = layouts
            .take(count as usize)
            .filter(|s| !s.is_empty())
            .map(|l| match variants.next() {
                Some(v) if !v.is_empty() => format!("{l}+{v}"),
                _ => l.to_owned(),
            })
            .collect();
        (ids, options)
    };
    let dispatch = |cycle: &mut LayoutCycle, cfg: &KeywayConfig, action: &KeywayAction| {
        let (ids, options) = read_ids_and_options();
        if *action == KeywayAction::Next
            && let Some(toggle) = cfg.native_xkb_toggle()
            && options.iter().any(|opt| opt == toggle)
        {
            // XKB already toggled the group natively for this chord; do not double-toggle.
            return;
        }
        dispatch_x11_action(&conn, &ids, cycle, cfg, action);
    };

    let mut grabs_complete = install_grabs(&cfg, &mut grabs, &mut mod_chords);
    let mut last_check = std::time::Instant::now();
    let mut armed: Option<(u8, KeywayAction)> = None;
    let mut raw_held: HashSet<u8> = HashSet::new();
    let mut raw_dirty = false;
    let mut raw_armed: Option<KeywayAction> = None;

    while !stop.load(Ordering::Relaxed) {
        if last_check.elapsed() >= Duration::from_millis(500) {
            last_check = std::time::Instant::now();
            if let Some(list) = &mut layout_list {
                list.update();
            }
            let now_mtime = config_mtime();
            if now_mtime != mtime || !grabs_complete {
                mtime = now_mtime;
                cfg = KeywayConfig::load();
                grabs_complete = install_grabs(&cfg, &mut grabs, &mut mod_chords);
            }
        }
        while let Ok(Some(event)) = conn.poll_for_event() {
            match event {
                Event::XinputRawKeyPress(ev) => {
                    let code = ev.detail as u8;
                    let bit = mod_bit(&mod_codes, code);
                    if bit != 0 {
                        if raw_held.insert(code) && !raw_dirty {
                            let held_mask = raw_held
                                .iter()
                                .fold(0u16, |acc, &c| acc | mod_bit(&mod_codes, c));
                            if let Some((_, action)) =
                                mod_chords.iter().find(|(m, _)| *m == held_mask)
                            {
                                raw_armed = Some(action.clone());
                            } else if raw_armed.is_some() {
                                // Additional modifier pressed past the chord.
                                raw_armed = None;
                                raw_dirty = true;
                            }
                        }
                    } else {
                        raw_armed = None;
                        if !raw_held.is_empty() {
                            raw_dirty = true;
                        }
                    }
                }
                Event::XinputRawKeyRelease(ev) => {
                    let code = ev.detail as u8;
                    if raw_held.remove(&code) {
                        if let Some(action) = raw_armed.take()
                            && !raw_dirty
                        {
                            dispatch(&mut cycle, &cfg, &action);
                        }
                        if raw_held.is_empty() {
                            raw_dirty = false;
                        }
                    }
                }
                Event::KeyPress(ev) => {
                    let clean = u16::from(ev.state) & (1 | 4 | 8 | 64);
                    if let Some((_, _, on_release, action)) = grabs
                        .iter()
                        .find(|(code, mask, _, _)| *code == ev.detail && *mask == clean)
                    {
                        if *on_release {
                            armed = Some((ev.detail, action.clone()));
                        } else {
                            armed = None;
                            dispatch(&mut cycle, &cfg, action);
                        }
                    } else {
                        armed = None;
                    }
                }
                Event::KeyRelease(ev) => {
                    if let Some((code, action)) = armed.take() {
                        if code == ev.detail || mod_bit(&mod_codes, ev.detail) != 0 {
                            dispatch(&mut cycle, &cfg, &action);
                        }
                    }
                }
                Event::PropertyNotify(ev) if ev.atom == active_window => {
                    if !layout_list.as_ref().is_some_and(|list| list.per_window()) {
                        windows = WindowLayouts::default();
                        continue;
                    }
                    let window = conn
                        .get_property(false, root, active_window, AtomEnum::WINDOW, 0, 1)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .and_then(|r| r.value32()?.next())
                        .unwrap_or(0);
                    let Some(state) = xkb::get_state(&conn, CORE)
                        .ok()
                        .and_then(|c| c.reply().ok())
                    else {
                        continue;
                    };
                    let (ids, _) = read_ids_and_options();
                    if window != 0
                        && let Some(active) = ids.get(usize::from(u8::from(state.group)))
                        && let Some(id) = windows.focus(window.into(), active)
                    {
                        let action = KeywayAction::Direct(id);
                        dispatch_x11_action(&conn, &ids, &mut cycle, &cfg, &action);
                    }
                }
                Event::MappingNotify(_) => {
                    mod_codes = build_mod_map();
                    raw_held.clear();
                    raw_armed = None;
                    raw_dirty = false;
                    grabs_complete = install_grabs(&cfg, &mut grabs, &mut mod_chords);
                }
                _ => (),
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    for &(code, mask, _, _) in &grabs {
        for lock in [0u16, 2, 16, 18] {
            let _ = conn.ungrab_key(code, root, ModMask::from(mask | lock));
        }
    }
    let _ = conn.flush();
    Ok(())
}

fn dispatch_x11_action(
    conn: &x11rb::rust_connection::RustConnection,
    ids: &[String],
    cycle: &mut LayoutCycle,
    cfg: &KeywayConfig,
    action: &KeywayAction,
) {
    use x11rb::protocol::xkb;
    const CORE: u16 = 256;
    let Ok(Ok(state)) = xkb::get_state(conn, CORE).map(|c| c.reply()) else {
        return;
    };
    let active: u8 = state.group.into();
    let target = match action {
        KeywayAction::Next => cycle.step(ids, active as usize, false, cfg),
        KeywayAction::Prev => cycle.step(ids, active as usize, true, cfg),
        KeywayAction::Direct(id) => ids.iter().position(|s| s == id),
    };
    if let Some(idx) = target {
        let _ = xkb::latch_lock_state(
            conn,
            CORE,
            Default::default(),
            Default::default(),
            true,
            (idx as u8).into(),
            Default::default(),
            false,
            0,
        );
        let _ = x11rb::connection::Connection::flush(conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_get_back_the_layout_they_were_left_with() {
        let mut windows = WindowLayouts::default();
        assert_eq!(windows.focus(1, "br"), None);
        assert_eq!(windows.focus(2, "br"), None);
        assert_eq!(windows.focus(2, "gr"), None);
        assert_eq!(windows.focus(1, "gr").as_deref(), Some("br"));
        assert_eq!(windows.focus(2, "br").as_deref(), Some("gr"));
        assert_eq!(windows.focus(3, "gr"), None);
    }

    #[test]
    fn every_key_the_capture_dialog_names_can_be_bound() {
        for name in [
            "Minus",
            "Equal",
            "LeftBracket",
            "RightBracket",
            "Semicolon",
            "Apostrophe",
            "Grave",
            "Backslash",
            "Comma",
            "Dot",
            "Slash",
            "NumLock",
            "ScrollLock",
            "CapsLock",
            "Menu",
            "Pause",
            "Insert",
            "PageUp",
            "F12",
            "Q",
            "0",
            "Esc",
            "Backspace",
            "Enter",
            "Space",
        ] {
            let chord = Chord::parse(&format!("Super+{name}")).unwrap();
            assert!(!chord.x11_triggers().is_empty(), "{name}");
        }
    }

    #[test]
    fn roundtrip_keyway_toml_and_cycle() {
        let mut cfg = KeywayConfig::default();
        cfg.next = "Alt+Tab".into();
        cfg.previous = Some("Ctrl+Alt+Shift".into());
        cfg.order = SwitchOrder::Recent;
        cfg.direct.insert("gr+simple".into(), "Ctrl+Shift+2".into());
        cfg.alt_codes_numlock = NumLockPolicy::Required;
        cfg.alt_codes_hex_numpad = true;
        cfg.alt_codes_unicode_above_255 = true;
        cfg.alt_codes_code_pages.insert(
            "br".into(),
            CodePage {
                oem: 850,
                ansi: 1252,
            },
        );
        cfg.indicator_flags = false;
        cfg.keyboard_theme = KeyboardTheme::Dark;
        cfg.interface_language = Some("pt-BR".into());
        cfg.devices_exclude = vec!["Barcode Reader".into()];
        let text = cfg.to_toml();
        let parsed = KeywayConfig::parse_toml(&text);
        assert_eq!(cfg, parsed);
        assert!(parsed.uses_alt_tab());
        assert!(
            parsed
                .sway_bindings()
                .iter()
                .any(|s| s == "bindsym --to-code Mod1+Tab nop hexface-keyway-next")
        );

        let default_cfg = KeywayConfig::default();
        assert_eq!(default_cfg.next, "Alt+Shift");
        assert!(!default_cfg.uses_alt_tab());
        assert_eq!(
            default_cfg.native_xkb_toggle(),
            Some("grp:alt_shift_toggle")
        );
        assert!(default_cfg.sway_bindings().is_empty());

        let mut recent_cfg = KeywayConfig::default();
        recent_cfg.order = SwitchOrder::Recent;
        assert_eq!(recent_cfg.native_xkb_toggle(), None);
        let bindings = recent_cfg.sway_bindings();
        assert!(
            bindings
                .iter()
                .any(|s| s == "bindsym --to-code --release Mod1+Shift_L nop hexface-keyway-next")
        );
        assert!(
            bindings
                .iter()
                .any(|s| s == "bindsym --to-code --release Shift+Meta_L nop hexface-keyway-next")
        );

        let ids = vec!["us".into(), "br".into(), "gr+simple".into()];
        let mut cycle = LayoutCycle::default();
        // Direct layout gr+simple is passed over by next/prev.
        assert_eq!(cycle.step(&ids, 0, false, &parsed), Some(1));
        assert_eq!(cycle.step(&ids, 1, false, &parsed), Some(0));
    }
}

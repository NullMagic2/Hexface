//! Module: hexface.keyboard_layout
//! Purpose: Apply opted-in XKB models, layouts, variants and group/compose options.
//! Created: 2026-12-07
//! Architecture: Rust validates installed XKB rules, compiles a complete map before loading,
//! and preserves an independently compiled rollback. X.Org tools are platform endpoints, not
//! GTK bindings; standard MappingNotify lets the WM and command service rebuild owned grabs.
use crate::platform_command::{Scratch, run};
use crate::x11::*;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::BTreeMap;
use std::io;
use std::process::{Command, Stdio};
use std::time::Duration;
const SETXKBMAP: &str = "/usr/bin/setxkbmap";
const XKBCOMP: &str = "/usr/bin/xkbcomp";
const RULES: &str = "/usr/share/X11/xkb/rules/evdev.lst";
const PREFIX: &str = "/Default/";
const MAX_GROUPS: usize = 4;
const MAX_TOKEN: usize = 128;
const MAX_OPTIONS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutConfig {
    pub model: String,
    pub layouts: String,
    pub variants: String,
    pub options: Vec<String>,
}

impl LayoutConfig {
    pub fn query(display: &str) -> io::Result<Self> {
        let text = run(Command::new(SETXKBMAP)
            .args(["-display", display, "-query"])
            .stdin(Stdio::null()))?;
        let fields: BTreeMap<_, _> = text
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        Ok(Self {
            model: fields.get("model").unwrap_or(&"pc105").to_string(),
            layouts: fields.get("layout").unwrap_or(&"us").to_string(),
            variants: fields.get("variant").unwrap_or(&"").to_string(),
            options: fields
                .get("options")
                .unwrap_or(&"")
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    pub fn from_values(values: &BTreeMap<String, V>, current: &Self) -> io::Result<Option<Self>> {
        match values.get(&format!("{PREFIX}XkbDisable")) {
            None | Some(V::Bool(true)) => return Ok(None),
            Some(V::Bool(false)) => (),
            _ => return Err(invalid("XkbDisable must be boolean")),
        }
        let string = |key: &str, fallback: &str| match values.get(&format!("{PREFIX}{key}")) {
            None => Ok(fallback.to_string()),
            Some(V::String(s)) => Ok(s.clone()),
            _ => Err(invalid("XKB preference must be a string")),
        };
        let mut result = Self {
            model: string("XkbModel", &current.model)?,
            layouts: string("XkbLayout", &current.layouts)?,
            variants: string("XkbVariant", &current.variants)?,
            options: current.options.clone(),
        };
        for (key, prefix) in [("Group", "grp:"), ("Compose", "compose:")] {
            let path = format!("XkbOptions/{key}");
            if values.contains_key(&format!("{PREFIX}{path}")) {
                let value = string(&path, "")?;
                result.options.retain(|s| !s.starts_with(prefix));
                if !value.is_empty() {
                    if !value.starts_with(prefix) || value.contains(',') {
                        return Err(invalid("XKB option has the wrong category"));
                    }
                    result.options.push(value);
                }
            }
        }
        result.validate()?;
        Ok(Some(result))
    }

    pub fn validate(&self) -> io::Result<()> {
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= MAX_TOKEN
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_:+-".contains(&b))
        };
        let layouts: Vec<_> = self.layouts.split(',').collect();
        let variants: Vec<_> = self.variants.split(',').collect();
        if !valid(&self.model)
            || layouts.len() > MAX_GROUPS
            || layouts.iter().any(|s| !valid(s))
            || (self.variants != "" && variants.len() != layouts.len())
            || variants.iter().any(|s| !s.is_empty() && !valid(s))
            || self.options.len() > MAX_OPTIONS
            || self.options.iter().any(|s| !valid(s))
        {
            return Err(invalid("Invalid XKB token or layout/variant group count"));
        }
        let rules = std::fs::read_to_string(RULES)?;
        let mut section = "";
        let mut models = Vec::new();
        let mut known_layouts = Vec::new();
        let mut known_variants = Vec::new();
        let mut options = Vec::new();
        for line in rules.lines() {
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else { continue };
            if first == "!" {
                section = words.next().unwrap_or("");
                continue;
            }
            match section {
                "model" => models.push(first),
                "layout" => known_layouts.push(first),
                "option" => options.push(first),
                "variant" => {
                    if let Some(layout) = words.next() {
                        known_variants.push((layout.trim_end_matches(':'), first));
                    }
                }
                _ => (),
            }
        }
        if !models.contains(&self.model.as_str())
            || layouts.iter().any(|l| !known_layouts.contains(l))
            || self.options.iter().any(|o| !options.contains(&o.as_str()))
        {
            return Err(invalid(
                "XKB model, layout or option is absent from installed rules",
            ));
        }
        for (i, l) in layouts.iter().enumerate() {
            let v = variants.get(i).copied().unwrap_or("");
            if !v.is_empty() && !known_variants.contains(&(*l, v)) {
                return Err(invalid("XKB variant is not available for its layout"));
            }
        }
        Ok(())
    }

    pub fn apply(&self, display: &str) -> io::Result<()> {
        self.validate()?;
        let scratch = Scratch::new()?;
        let input = scratch.0.join("map.xkb");
        let compiled = scratch.0.join("map.xkm");
        let rollback = scratch.0.join("rollback.xkm");
        let text = run(Command::new(SETXKBMAP)
            .args([
                "-display",
                display,
                "-rules",
                "evdev",
                "-model",
                &self.model,
                "-layout",
                &self.layouts,
                "-variant",
                &self.variants,
                "-option",
                "",
                "-option",
                &self.options.join(","),
                "-print",
            ])
            .stdin(Stdio::null()))?;
        std::fs::write(&input, text)?;
        run(Command::new(XKBCOMP)
            .args(["-w", "0", "-xkm"])
            .arg(&input)
            .arg(&compiled)
            .stdin(Stdio::null()))?;
        let mut inventory = X11Connection::connect(
            X11Display::parse(display).map_err(io::Error::other)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            IO_TIMEOUT,
        )
        .map_err(io::Error::other)?;
        let devices = inventory.query_input_devices().map_err(io::Error::other)?;
        let keyboards: Vec<_> = devices
            .devices
            .iter()
            .filter(|d| {
                matches!(
                    d.use_,
                    crate::x11::input::X11InputDeviceUse::MasterKeyboard
                        | crate::x11::input::X11InputDeviceUse::SlaveKeyboard
                )
            })
            .map(|d| d.id.value().to_string())
            .collect();
        // Snapshot every master/slave map first. Xorg can copy a slave's map back to its
        // master on the next physical event, so applying only the core map is insufficient.
        let mut backups = Vec::new();
        for id in &keyboards {
            let path = rollback.with_file_name(format!("rollback-{id}.xkm"));
            run(Command::new(XKBCOMP)
                .args(["-w", "0", "-i", id, "-xkm", display])
                .arg(&path)
                .stdin(Stdio::null()))?;
            backups.push((id, path));
        }
        for (i, id) in keyboards.iter().enumerate() {
            if let Err(error) = run(Command::new(XKBCOMP)
                .args(["-w", "0", "-i", id])
                .arg(&compiled)
                .arg(display)
                .stdin(Stdio::null()))
            {
                let mut recovery = Vec::new();
                for (old, path) in backups.iter().take(i + 1).rev() {
                    if let Err(e) = run(Command::new(XKBCOMP)
                        .args(["-w", "0", "-i", old])
                        .arg(path)
                        .arg(display)
                        .stdin(Stdio::null()))
                    {
                        recovery.push(e.to_string());
                    }
                }
                return Err(invalid(&format!(
                    "XKB load failed: {error}; rollback failures: {recovery:?}"
                )));
            }
        }
        // xkbcomp changes the actual map; explicitly publish the matching rules metadata.
        let published = (|| {
            let mut x = X11Connection::connect(
                X11Display::parse(display).map_err(io::Error::other)?,
                crate::toolkit_init::xauthority_cookie(display).as_ref(),
                IO_TIMEOUT,
            )
            .map_err(io::Error::other)?;
            let root = x.peer_window(x.screen().root).map_err(io::Error::other)?;
            let property = x
                .intern_atom(
                    &X11AtomName::new(b"_XKB_RULES_NAMES".to_vec()).map_err(io::Error::other)?,
                    false,
                )
                .map_err(io::Error::other)?
                .ok_or_else(|| invalid("Missing XKB rules atom"))?;
            let string = x
                .intern_atom(
                    &X11AtomName::new(b"STRING".to_vec()).map_err(io::Error::other)?,
                    false,
                )
                .map_err(io::Error::other)?
                .ok_or_else(|| invalid("Missing STRING atom"))?;
            let data = format!(
                "evdev\0{}\0{}\0{}\0{}\0",
                self.model,
                self.layouts,
                self.variants,
                self.options.join(",")
            );
            x.change_peer_property(
                root,
                property,
                string,
                &X11PropertyData::from_bytes(data.into_bytes()).map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
            let barrier = x.synchronize().map_err(io::Error::other)?;
            if !barrier.errors.is_empty() || barrier.omitted != 0 {
                return Err(invalid("XKB rules metadata rejected"));
            }
            Ok(())
        })();
        if let Err(error) = published {
            let mut failed = Vec::new();
            for (id, path) in backups.iter().rev() {
                if let Err(e) = run(Command::new(XKBCOMP)
                    .args(["-w", "0", "-i", id])
                    .arg(path)
                    .arg(display)
                    .stdin(Stdio::null()))
                {
                    failed.push(e.to_string());
                }
            }
            return Err(invalid(&format!(
                "XKB metadata failed: {error}; rollback failures: {failed:?}"
            )));
        }
        Ok(())
    }
}

/// The layouts Keyway's settings edit, by ids such as "gr+simple". This is the list the X11
/// session applies while it runs and the Wayland session starts with.
pub struct LayoutList(XfconfChannel);

impl LayoutList {
    pub const LIMIT: usize = MAX_GROUPS;
    const PER_WINDOW: &str = "/Keyway/PerWindow";

    pub fn connect() -> io::Result<Self> {
        let mut channel =
            XfconfChannel::connect_session("keyboard-layout").map_err(io::Error::other)?;
        channel.refresh().map_err(io::Error::other)?;
        Ok(Self(channel))
    }

    /// Reads pending changes. True if anything changed.
    pub fn update(&mut self) -> bool {
        self.0.update().unwrap_or(false)
    }

    /// None while the system's own configuration is in use.
    pub fn ids(&self) -> Option<Vec<String>> {
        if self.0.cached("/Default/XkbDisable") != Some(&V::Bool(false)) {
            return None;
        }
        let text = |key: &str| match self.0.cached(&format!("{PREFIX}{key}")) {
            Some(V::String(s)) => s.as_str(),
            _ => "",
        };
        let ids = layout_ids(text("XkbLayout"), text("XkbVariant"));
        (!ids.is_empty()).then_some(ids)
    }

    /// Replaces the list. `model` is kept only if no keyboard model was chosen before.
    pub fn set_ids(&mut self, ids: &[String], model: &str) -> io::Result<()> {
        let (layouts, variants) = xkb_fields(ids);
        let model = match self.0.cached("/Default/XkbModel") {
            Some(V::String(s)) if !s.is_empty() => s.clone(),
            _ if model.is_empty() => "pc105".into(),
            _ => model.into(),
        };
        let wanted = LayoutConfig {
            model,
            layouts,
            variants,
            options: Vec::new(),
        };
        wanted.validate()?;
        // The service applies nothing while disabled, so it never sees half of the change.
        self.set("/Default/XkbDisable", V::Bool(true))?;
        let written = self
            .set("/Default/XkbModel", V::String(wanted.model))
            .and_then(|()| self.set("/Default/XkbLayout", V::String(wanted.layouts)))
            .and_then(|()| self.set("/Default/XkbVariant", V::String(wanted.variants)));
        self.set("/Default/XkbDisable", V::Bool(false))?;
        written
    }

    pub fn per_window(&self) -> bool {
        self.0.cached(Self::PER_WINDOW) == Some(&V::Bool(true))
    }

    pub fn set_per_window(&mut self, on: bool) -> io::Result<()> {
        self.set(Self::PER_WINDOW, V::Bool(on))
    }

    fn set(&mut self, path: &str, value: V) -> io::Result<()> {
        self.0.set(path, value).map_err(io::Error::other)
    }
}

/// Pairs XKB's comma separated layouts and variants, such as "br,gr" and ",simple".
pub fn layout_ids(layouts: &str, variants: &str) -> Vec<String> {
    let mut variants = variants.split(',');
    layouts
        .split(',')
        .map(|layout| (layout, variants.next().unwrap_or("")))
        .filter(|(layout, _)| !layout.is_empty())
        .map(|(layout, variant)| match variant {
            "" => layout.to_owned(),
            _ => format!("{layout}+{variant}"),
        })
        .collect()
}

/// The XKB layouts and variants for these ids.
pub fn xkb_fields(ids: &[String]) -> (String, String) {
    let (layouts, variants): (Vec<_>, Vec<_>) = ids
        .iter()
        .map(|id| id.split_once('+').unwrap_or((id, "")))
        .unzip();
    let variants = if variants.iter().all(|v| v.is_empty()) {
        String::new()
    } else {
        variants.join(",")
    };
    (layouts.join(","), variants)
}

pub struct LayoutService {
    display: String,
    channel: XfconfChannel,
    previous: Option<LayoutConfig>,
    observation: Option<Vec<u32>>,
}
impl LayoutService {
    pub fn connect(display: &str) -> io::Result<Self> {
        Ok(Self {
            display: display.into(),
            channel: XfconfChannel::connect_session("keyboard-layout").map_err(io::Error::other)?,
            previous: None,
            observation: None,
        })
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.update(true)
    }

    pub(crate) fn update(&mut self, force: bool) -> io::Result<()> {
        let changed = self.channel.update();
        if matches!(changed, Ok(false)) && !force {
            return Ok(());
        }
        if changed.is_err() {
            self.channel =
                XfconfChannel::connect_session("keyboard-layout").map_err(io::Error::other)?;
            self.channel.refresh().map_err(io::Error::other)?;
        }
        // Opt-out does not even invoke a configuration endpoint.
        if matches!(
            self.channel.cached("/Default/XkbDisable"),
            None | Some(V::Bool(true))
        ) {
            self.previous = None;
            self.observation = None;
            return Ok(());
        }
        let current = LayoutConfig::query(&self.display)?;
        if let Some(wanted) = LayoutConfig::from_values(self.channel.cached_properties(), &current)?
        {
            let observation = keyboard_observation(&self.display)?;
            if self.previous.as_ref() != Some(&wanted)
                || current != wanted
                || self.observation.as_ref() != Some(&observation)
            {
                wanted.apply(&self.display)?;
            }
            self.previous = Some(wanted);
            self.observation = Some(keyboard_observation(&self.display)?);
        }
        Ok(())
    }
}

fn keyboard_observation(display: &str) -> io::Result<Vec<u32>> {
    let mut x = X11Connection::connect(
        X11Display::parse(display).map_err(io::Error::other)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        IO_TIMEOUT,
    )
    .map_err(io::Error::other)?;
    let map = x.keyboard_mapping().map_err(io::Error::other)?;
    let mut values = vec![u32::from(map.columns())];
    for code in x.setup().minimum_keycode..=x.setup().maximum_keycode {
        values.extend(map.row(code).unwrap_or_default());
    }
    for device in x.query_input_devices().map_err(io::Error::other)?.devices {
        if matches!(
            device.use_,
            crate::x11::input::X11InputDeviceUse::MasterKeyboard
                | crate::x11::input::X11InputDeviceUse::SlaveKeyboard
        ) {
            values.push(u32::from(device.id.value()));
            values.extend(device.name.iter().map(|b| u32::from(*b)));
            values.push(0);
        }
    }
    Ok(values)
}

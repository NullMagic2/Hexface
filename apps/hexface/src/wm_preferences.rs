//! Module: hexface.wm_preferences
//! Purpose: Validate window-manager decoration and focus preferences from xfwm4.
//! Created: 2026-12-07
//! Architecture: Application policy reads the shared typed channel without owning persistence.
//! Native WM callers keep the last valid model on invalid updates; timestamp comparisons use
//! X11 serial arithmetic, and button geometry is shared by rendering and hit testing.
use crate::xfconf::XfconfValue as V;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;
const MAX_DELAY_MS: i32 = 10_000;
const DEFAULT_DELAY_MS: i32 = 250;
const MAX_CLICK_DISTANCE: i32 = 100;
const BUTTON_LOGICAL: i64 = 32;
const MAX_LAYOUT_BYTES: usize = 7;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleAction {
    None,
    Maximize,
    MaximizeHorizontal,
    MaximizeVertical,
    Minimize,
    Shade,
    Stick,
    Close,
    Lower,
    Menu,
    Move,
    Resize,
}
impl TitleAction {
    fn parse(value: &str) -> io::Result<Self> {
        Ok(match value {
            "move" => Self::Move,
            "resize" => Self::Resize,
            "none" => Self::None,
            "maximize" => Self::Maximize,
            "maximize_horiz" => Self::MaximizeHorizontal,
            "maximize_vert" => Self::MaximizeVertical,
            "hide" | "minimize" => Self::Minimize,
            "shade" => Self::Shade,
            "stick" => Self::Stick,
            "close" => Self::Close,
            "lower" => Self::Lower,
            "menu" => Self::Menu,
            _ => return Err(io::Error::other("Unsupported titlebar action")),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleAlignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WmPreferences {
    pub theme: String,
    pub title_font: Option<String>,
    pub button_layout: String,
    pub alignment: TitleAlignment,
    pub double_click: TitleAction,
    pub middle_click: TitleAction,
    pub double_click_time: Duration,
    pub double_click_distance: i64,
    pub borderless_maximize: bool,
    pub titleless_maximize: bool,
    pub click_to_focus: bool,
    pub focus_new: bool,
    pub focus_delay: Duration,
    pub raise_on_click: bool,
    pub raise_with_any_button: bool,
    pub raise_on_focus: bool,
    pub raise_delay: Duration,
    pub prevent_focus_stealing: bool,
    pub easy_click: String,
    pub placement: Option<(crate::window_placement::PlacementMode, u32)>,
    pub wrap_layout: bool,
    pub wrap_cycle: bool,
}
impl Default for WmPreferences {
    fn default() -> Self {
        Self::from_values(&BTreeMap::new()).expect("valid native defaults")
    }
}
impl WmPreferences {
    pub fn from_values(values: &BTreeMap<String, V>) -> io::Result<Self> {
        let key = |name: &str| format!("/general/{name}");
        let boolean = |name: &str, default| match values.get(&key(name)) {
            None => Ok(default),
            Some(V::Bool(b)) => Ok(*b),
            _ => Err(io::Error::other(format!("{name} requires bool"))),
        };
        let string = |name: &str, default: &str| match values.get(&key(name)) {
            None => Ok(default.to_string()),
            Some(V::String(s)) if s.len() <= 255 && !s.contains('\0') => Ok(s.clone()),
            _ => Err(io::Error::other(format!(
                "{name} requires a bounded string"
            ))),
        };
        let number = |name: &str, default, limit| match values.get(&key(name)) {
            None => Ok(default),
            Some(V::I32(n)) if (0..=limit).contains(n) => Ok(*n),
            _ => Err(io::Error::other(format!(
                "{name} requires int32 in 0..{limit}"
            ))),
        };
        let delay = |name, default| {
            number(name, default, MAX_DELAY_MS).map(|n| Duration::from_millis(n as u64))
        };
        let theme = string("theme", "Default")?;
        if theme.is_empty() || theme == "." || theme == ".." || theme.contains(['/', '\\']) {
            return Err(io::Error::other("Invalid WM theme name"));
        }
        let button_layout = string("button_layout", "|HMC")?;
        let mut seen = BTreeSet::new();
        if button_layout.len() > MAX_LAYOUT_BYTES
            || button_layout.bytes().filter(|b| *b == b'|').count() != 1
            || button_layout
                .bytes()
                .any(|b| !b"OTSHMC|".contains(&b) || !seen.insert(b))
        {
            return Err(io::Error::other(
                "Button layout needs unique O/T/S/H/M/C buttons and one separator",
            ));
        }
        let alignment = match string("title_alignment", "center")?.as_str() {
            "left" => TitleAlignment::Left,
            "center" => TitleAlignment::Center,
            "right" => TitleAlignment::Right,
            _ => return Err(io::Error::other("Invalid title alignment")),
        };
        let easy_click = string("easy_click", "Alt")?;
        if !["Alt", "Super", "Control", "None"].contains(&easy_click.as_str()) {
            return Err(io::Error::other("Unsupported drag modifier"));
        }
        Ok(Self {
            easy_click,
            placement: if values.contains_key(&key("placement_mode"))
                || values.contains_key(&key("placement_ratio"))
            {
                Some((
                    crate::window_placement::PlacementMode::parse(&string(
                        "placement_mode",
                        "center",
                    )?)?,
                    number("placement_ratio", 20, 100)? as u32,
                ))
            } else {
                None
            },
            wrap_layout: boolean("wrap_layout", true)?,
            wrap_cycle: boolean("wrap_cycle", true)?,
            theme,
            title_font: match values.get("/general/title_font") {
                None => None,
                Some(V::String(name))
                    if !name.is_empty()
                        && name.len() <= 255
                        && crate::text_attributes::TextFontDescriptionValue::from_string(name)
                            .is_ok() =>
                {
                    Some(name.clone())
                }
                _ => return Err(io::Error::other("Invalid title font")),
            },
            button_layout,
            alignment,
            double_click: TitleAction::parse(&string("double_click_action", "maximize")?)?,
            middle_click: TitleAction::parse(&string("middle_click_action", "lower")?)?,
            double_click_time: delay("double_click_time", DEFAULT_DELAY_MS)?,
            double_click_distance: i64::from(number(
                "double_click_distance",
                5,
                MAX_CLICK_DISTANCE,
            )?),
            // Preserve installed native frame geometry when no xfwm4 policy has been supplied.
            borderless_maximize: boolean("borderless_maximize", false)?,
            titleless_maximize: boolean("titleless_maximize", false)?,
            click_to_focus: boolean("click_to_focus", true)?,
            focus_new: boolean("focus_new", true)?,
            focus_delay: delay("focus_delay", DEFAULT_DELAY_MS)?,
            raise_on_click: boolean("raise_on_click", true)?,
            raise_with_any_button: boolean("raise_with_any_button", true)?,
            raise_on_focus: boolean("raise_on_focus", false)?,
            raise_delay: delay("raise_delay", DEFAULT_DELAY_MS)?,
            prevent_focus_stealing: boolean("prevent_focus_stealing", false)?,
        })
    }

    pub fn buttons(&self, width: u32, scale: crate::ScaleFactor) -> Vec<(u8, i64, i64)> {
        let button = scale
            .snap_edge(BUTTON_LOGICAL)
            .unwrap_or(BUTTON_LOGICAL)
            .max(1);
        let (left, right) = self
            .button_layout
            .split_once('|')
            .expect("validated layout");
        let mut result = Vec::new();
        let mut used = 0;
        for b in left.bytes() {
            if used + button > i64::from(width) {
                break;
            }
            result.push((b, used, button));
            used += button;
        }
        let mut end = i64::from(width);
        for b in right.bytes().rev() {
            if end - button < used {
                break;
            }
            end -= button;
            result.push((b, end, button));
        }
        result
    }
}

/// Zero is absence, rather than a recent timestamp. The half-range ambiguity is refused.
pub fn timestamp_at_least(candidate: u32, reference: u32) -> bool {
    candidate != 0 && (reference == 0 || candidate.wrapping_sub(reference) as i32 >= 0)
}

pub fn activation_allowed(
    prevention: bool,
    source: u32,
    requested: u32,
    last_user: u32,
    now: u32,
) -> bool {
    if source > 2 {
        return false;
    }
    if source == 2 || !prevention {
        return true;
    }
    timestamp_at_least(requested, last_user) && timestamp_at_least(now, requested)
}

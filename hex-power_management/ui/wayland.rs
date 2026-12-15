//! Wayland power frontends. Settings are ordinary xdg toplevels. Only the
//! panel host acquires a layer, with input restricted to its visible badge.
use super::{
    Result,
    power_settings::{Field, power_fields, saver_fields, theme_names},
};
use hex_power_management::manager::{
    preferences::{Action, Client, PREFIX, Snapshot, uint},
    saver,
};
use hex_toolkit::{
    Adjustment, Button, CheckButton, OwnedWidget, RangeAction, Scale, SpinButton, SpinType,
    hex_desktop::{
        backdrop::ImageStyle,
        selection::Rect,
        wayland_color::{WorkingFrame, render},
        wayland_scene::{PaintItem, Painter, fill, render_widget},
    },
    spin_button::SpinButtonPanel,
    surface::RgbaPixel,
    wayland::{
        Client as Display, Configure, Event,
        input::{InputEvent as Input, InputReceipt},
    },
    xfconf::XfconfValue as V,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs, io,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

type Bounds = [u32; 4];
const ROW: u32 = 38;
use saver::visual;
const THEMES: &str = "/saver/themes/list";
fn rect([x, y, w, h]: Bounds) -> Rect {
    Rect {
        x: x.into(),
        y: y.into(),
        width: w.into(),
        height: h.into(),
    }
}
fn rgb(c: u32) -> RgbaPixel {
    RgbaPixel::new((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
}

// A second launch delivers its device path and activation token to the
// existing window on this display. No bus methods or arbitrary commands.
struct Endpoint {
    socket: UnixDatagram,
    path: PathBuf,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Endpoint {
    fn open(role: &str, target: &Option<String>) -> Result<Option<Self>> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        env::var_os("WAYLAND_DISPLAY").hash(&mut hash);
        let runtime =
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("Missing runtime directory")?);
        if !runtime.is_absolute() || runtime.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err("Expected a private runtime directory".into());
        }
        let path = runtime.join(format!("hf-{role}-{:x}", hash.finish()));
        let socket = match UnixDatagram::bind(&path) {
            Ok(s) => s,
            Err(e)
                if e.kind() == io::ErrorKind::AddrInUse
                    && path.symlink_metadata()?.file_type().is_socket() =>
            {
                let peer = UnixDatagram::unbound()?;
                peer.set_nonblocking(true)?;
                let request = serde_json::to_vec(&(
                    target,
                    env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default(),
                ))?;
                if request.len() > 8192 {
                    return Err("Oversized activation request".into());
                }
                match peer.send_to(&request, &path) {
                    Ok(_) => return Ok(None),
                    Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?;
                        UnixDatagram::bind(&path)?
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e.into()),
        };
        socket.set_nonblocking(true)?;
        Ok(Some(Self { socket, path }))
    }
    fn receive(&self) -> Option<(Option<String>, String)> {
        let mut buf = [0; 8193];
        let n = self.socket.recv(&mut buf).ok()?;
        serde_json::from_slice(&buf[..n]).ok()
    }
}

#[derive(Clone)]
enum Op {
    Page(&'static str),
    Device(String),
    Edit(String, Option<V>),
    Adjust(String, V),
    Number(String, SpinButton),
    Toggle(String, CheckButton),
    Path(String),
    Preview(String),
    Launch(Option<String>),
    Presentation(CheckButton),
    Profile(String),
    Slider(Option<String>, Scale),
    Badge,
    Scroll(i32),
    Close,
}
struct Control {
    name: String,
    bounds: Bounds,
    op: Op,
    action: Option<Button>,
    title: String,
    active: bool,
}
impl Control {
    fn native(&self) -> Option<OwnedWidget> {
        Some(match &self.op {
            Op::Toggle(_, b) | Op::Presentation(b) => OwnedWidget::new(b.clone()),
            Op::Number(_, b) => OwnedWidget::new(b.clone()),
            Op::Slider(_, b) => OwnedWidget::new(b.clone()),
            _ => OwnedWidget::new(self.action.clone()?),
        })
    }
    fn kind(&self) -> &'static str {
        match &self.op {
            Op::Toggle(..) | Op::Presentation(_) => "CheckButton",
            Op::Number(..) => "SpinButton",
            Op::Slider(..) => "Scale",
            Op::Badge => "Indicator",
            _ => "Button",
        }
    }
    fn panel(&self, panel: SpinButtonPanel) -> Option<Bounds> {
        let Op::Number(_, spin) = &self.op else {
            return None;
        };
        let r = spin.panel_allocation(panel)?;
        Some([
            self.bounds[0] + r.x.max(0) as u32,
            self.bounds[1] + r.y.max(0) as u32,
            r.width.max(0) as u32,
            r.height.max(0) as u32,
        ])
    }
}
fn slider(low: u32, high: u32, value: u32) -> Result<Scale> {
    let adjustment = Adjustment::new(value.into(), low.into(), high.into(), 1., 10., 0.)?;
    let scale = Scale::horizontal(Some(adjustment))?;
    // A bare offscreen Scale has transparent subnodes in the system SDK.
    let css = hex_toolkit::css::CssProvider::new();
    css.load_from_data("scale trough { background-color: #becddd; min-height: 6px; border-radius: 8px; }
        scale highlight { background-color: #145593; border-radius: 8px; }
        scale slider { background-color: #a82059; min-width: 16px; min-height: 16px; border-radius: 8px; }",701)?;
    scale
        .widget()
        .get_style_context()?
        .add_css_provider(&css, 701);
    scale.set_digits(0)?;
    scale.set_draw_value(false)?;
    Ok(scale)
}
#[derive(Default)]
struct View {
    preview_area: Option<Bounds>,
    labels: Vec<PaintItem>,
    blocks: Vec<(Bounds, u32)>,
    buttons: Vec<Control>,
    rows: usize,
    visible: usize,
}
impl View {
    fn text(&mut self, b: Bounds, label: impl Into<String>, selected: bool, enabled: bool) {
        if b[2] < 2 || b[3] < 2 {
            return;
        }
        self.labels.push(PaintItem {
            bounds: rect(b),
            label: label.into(),
            selected,
            enabled,
            marker: None,
        })
    }
    fn button(&mut self, name: impl Into<String>, b: Bounds, title: &str, op: Op, active: bool) {
        if b[2] == 0 || b[3] == 0 {
            return;
        }
        let action = match &op {
            Op::Toggle(..) | Op::Presentation(_) | Op::Number(..) | Op::Slider(..) => None,
            _ => Some(Button::new(title)),
        };
        self.buttons.push(Control {
            name: name.into(),
            bounds: b,
            op,
            action,
            title: title.into(),
            active,
        });
    }
    fn hit(&self, x: u32, y: u32) -> Option<usize> {
        self.buttons.iter().position(|c| {
            let [a, b, w, h] = c.bounds;
            x >= a && x < a + w && y >= b && y < b + h
        })
    }
    fn row(&mut self, top: usize, y: u32) -> Option<u32> {
        let idx = self.rows;
        self.rows += 1;
        (top..top + self.visible)
            .contains(&idx)
            .then(|| y + (idx - top) as u32 * ROW)
    }
    fn paint(
        &self,
        painter: &mut Painter,
        t: &Configure,
        focus: Option<usize>,
        transparent: bool,
    ) -> Result<WorkingFrame> {
        let mut frame = render(
            t,
            if transparent {
                RgbaPixel::TRANSPARENT
            } else {
                rgb(0xf8f9fc)
            },
            None,
            ImageStyle::None,
        )?;
        for &(b, c) in &self.blocks {
            fill(t, &mut frame, rect(b), rgb(c))?
        }
        painter.paint(t, &mut frame, &self.labels, true)?;
        let style = hex_toolkit::css::CssProvider::new();
        style.load_from_data("button { background-color: #e6ebf3; color: #182d4b; }
            checkbutton check { min-width: 16px; min-height: 16px; background-color: #dae6f4; color: #182d4b; }
            spinbutton { background-color: #ffffff; color: #182d4b; }
            spinbutton button { background-color: #dae6f4; color: #182d4b; }",700)?;
        let selected = hex_toolkit::css::CssProvider::new();
        selected.load_from_data("button { background-color: #ffd9e7; color: #821a4c; }", 701)?;
        for (i, c) in self.buttons.iter().enumerate() {
            if let Some(widget) = c.native() {
                widget
                    .widget_state()
                    .get_style_context()?
                    .add_css_provider(&style, 700);
                if c.active && c.action.is_some() {
                    widget
                        .widget_state()
                        .get_style_context()?
                        .add_css_provider(&selected, 701);
                }
                widget
                    .widget_state()
                    .get_accessible()?
                    .set_name(Some(&c.title));
                render_widget(t, &mut frame, &widget, c.bounds, focus == Some(i))?;
            }
        }
        if let Some(control) = focus.and_then(|i| self.buttons.get(i)) {
            let [x, y, w, h] = control.bounds;
            fill(
                t,
                &mut frame,
                rect([x, y + h.saturating_sub(2), w, 2]),
                rgb(0xc12464),
            )?;
        }
        Ok(frame)
    }
}
fn number_like(v: V, old: Option<&V>, signed: bool) -> V {
    match v {
        V::U32(n) if signed || matches!(old, Some(V::I32(_))) => V::I32(n as i32),
        v => v,
    }
}
fn values(field: Field, old: Option<&V>) -> (String, V, V, V) {
    match field {
        Field::Path => {
            let path = if let Some(V::String(path)) = old {
                path.clone()
            } else {
                String::new()
            };
            let v = V::String(path.clone());
            (path, v.clone(), v.clone(), v)
        }
        Field::Flag(default) => {
            let b = match old {
                Some(V::Bool(v)) => *v,
                _ => default,
            };
            (
                if b { "On" } else { "Off" }.into(),
                V::Bool(!b),
                V::Bool(b),
                V::Bool(!b),
            )
        }
        Field::Num(lo, hi, d) => {
            let n = uint(old, d).clamp(lo, hi);
            (
                n.to_string(),
                V::U32(n.saturating_sub(1).max(lo)),
                V::U32(n),
                V::U32((n + 1).min(hi)),
            )
        }
        Field::Choice(list, d) => {
            let cur = old.unwrap_or(&d);
            let index = list.iter().position(|(v, _)| {
                v == cur || matches!(v,V::U32(n) if *n==uint(Some(cur),u32::MAX))
            });
            let i = index.unwrap_or(0);
            let n = list.len();
            (
                index.map_or_else(|| "Unavailable".into(), |j| list[j].1.clone()),
                list[(i + n - 1) % n].0.clone(),
                list[i].0.clone(),
                list[index.map_or(0, |j| (j + 1) % n)].0.clone(),
            )
        }
    }
}
struct State {
    data: Snapshot,
    page: &'static str,
    device: Option<String>,
    draft: BTreeMap<String, V>,
    typing: Option<(String, String)>,
    top: usize,
    preview: Option<visual::Visual>,
    editing_path: Option<String>,
    message: String,
    focus: Option<usize>,
}
impl State {
    fn new(saver: bool, device: Option<String>) -> Self {
        Self {
            data: Snapshot::default(),
            page: if saver {
                "Themes"
            } else if device.is_some() {
                "Devices"
            } else {
                "General"
            },
            device,
            draft: BTreeMap::new(),
            typing: None,
            top: 0,
            preview: None,
            editing_path: None,
            message: String::new(),
            focus: None,
        }
    }
    fn navigate(&mut self, page: &'static str) {
        self.typing = None;
        self.editing_path = None;
        self.page = page;
        self.top = 0;
        self.focus = None;
        self.message.clear();
        self.preview = None;
    }
    fn update(&mut self, snap: Snapshot, msg: Option<String>) {
        if self.page == "Battery" && !snap.live.has("has-battery")
            || self.page == "AC" && snap.live.owner.is_empty()
        {
            self.navigate("General")
        }
        if self.data.settings != snap.settings || self.data.live.owner != snap.live.owner {
            self.typing = None;
            self.editing_path = None;
            self.draft.clear();
            self.focus = None;
            if visual::KEYS
                .iter()
                .any(|k| self.data.settings.values.get(*k) != snap.settings.values.get(*k))
                || self.data.settings.values.get(THEMES) != snap.settings.values.get(THEMES)
                || self.data.settings.owner != snap.settings.owner
            {
                self.preview = None
            }
        }
        if let Some(m) = msg {
            self.message = m
        }
        self.data = snap;
        self.check_device();
    }
    fn check_device(&mut self) {
        if self
            .device
            .as_ref()
            .is_some_and(|id| !self.data.live.devices.iter().any(|d| d.path == *id))
        {
            self.device = None;
            self.message = "The selected device is no longer available".into();
            self.top = 0;
        }
    }
    fn settings(&self, [w, h]: [u32; 2], saver: bool) -> Result<View> {
        let mut v = View::default();
        let l = &self.data.live;
        let prefs = &self.data.settings;
        let mut pages = if saver {
            vec!["Themes", "Lock", "Floaters", "Slideshow"]
        } else {
            vec!["General", "AC", "Battery", "Devices"]
        };
        pages.retain(|p| match *p {
            "Battery" => l.has("has-battery"),
            "AC" => !l.owner.is_empty(),
            _ => true,
        });
        let slot = w.saturating_sub(48) / pages.len() as u32;
        for (i, page) in pages.into_iter().enumerate() {
            v.button(
                format!("page-{page}"),
                [6 + i as u32 * slot, 6, slot.saturating_sub(3), 32],
                page,
                Op::Page(page),
                page == self.page,
            );
        }
        v.button(
            "close",
            [w.saturating_sub(40), 6, 34, 32],
            "×",
            Op::Close,
            false,
        );
        let status = if prefs.owner.is_empty() {
            "Settings service unavailable"
        } else if !self.message.is_empty() {
            &self.message
        } else if saver {
            "Saved preferences apply without starting the saver"
        } else if l.owner.is_empty() {
            "Power manager unavailable"
        } else if self.page == "AC" || self.page == "Battery" {
            "0 min disables a timer • 9 sec disables dimming"
        } else if l.battery {
            "On battery"
        } else {
            "Connected to power"
        };
        v.text(
            [2, h.saturating_sub(35), w.saturating_sub(90), 32],
            status,
            false,
            true,
        );
        if prefs.owner.is_empty() || w < 32 || h < 80 {
            return Ok(v);
        }
        let mut start = 46;
        if self.preview.is_some() {
            let height = (h / 4).clamp(32, 140);
            let width = (height * 2).min(w.saturating_sub(120).max(10));
            v.preview_area = Some([8, start, width, height]);
            v.button(
                "preview-stop",
                [width + 14, start, w.saturating_sub(width + 22).min(100), 32],
                "Stop",
                Op::Preview(String::new()),
                false,
            );
            start += height + 6;
        }
        v.visible = (h.saturating_sub(start + 36) / ROW).max(1) as usize;
        let width = w.saturating_sub(16);
        if self.page == "Devices" {
            if l.devices.is_empty() {
                v.text(
                    [8, start, width, 32],
                    "No power devices connected",
                    false,
                    false,
                )
            }
            for dev in &l.devices {
                let selected = self.device.as_ref() == Some(&dev.path);
                if let Some(y) = v.row(self.top, start) {
                    v.button(
                        format!("device-{}", dev.path),
                        [8, y, width, 32],
                        &dev.description,
                        Op::Device(dev.path.clone()),
                        selected,
                    )
                }
                if selected {
                    for line in std::iter::once(format!("{}  ·  {}", dev.kind, dev.path))
                        .chain(dev.details.iter().cloned())
                    {
                        if let Some(y) = v.row(self.top, start) {
                            v.text([16, y, width.saturating_sub(12), 32], line, false, true)
                        }
                    }
                }
            }
        } else {
            let mut add = |key: &str, title: &str, field: Field| -> Result<()> {
                let key = if saver {
                    key.into()
                } else {
                    format!("{PREFIX}{key}")
                };
                let locked = prefs.locked.contains(&key);
                let old = prefs.values.get(&key);
                let Some(y) = v.row(self.top, start) else {
                    return Ok(());
                };
                if matches!(&field,Field::Choice(items,_) if items.is_empty()) {
                    v.text(
                        [0, y, width, 32],
                        format!("{title} • Unavailable"),
                        false,
                        false,
                    );
                    return Ok(());
                }
                let is_path = matches!(&field, Field::Path);
                let numeric = match &field {
                    Field::Num(low, high, _) => Some((*low, *high)),
                    _ => None,
                };
                let (value, left, current, right) = values(field, self.draft.get(&key).or(old));
                let signed = saver || key.ends_with("show-panel-label");
                let end = w - 8;
                let action = if w < 590 { 56 } else { 70 };
                let right_edge = end - 2 * action - 4;
                let editor = if w < 590 { 110 } else { 172 };
                let x = right_edge.saturating_sub(editor);
                let area = [x, y, editor, 32];
                if locked {
                    v.text([0, y, x, 32], title, false, false);
                    v.text(
                        [x, y, end - x, 32],
                        format!("Locked  ·  {value}"),
                        false,
                        false,
                    );
                } else {
                    if !is_path && !matches!(current, V::Bool(_)) {
                        v.text([0, y, x, 32], title, false, true);
                    }
                    if is_path {
                        let active = self.editing_path.as_ref() == Some(&key);
                        let title = if active {
                            format!(
                                "{}▏",
                                value
                                    .chars()
                                    .rev()
                                    .take(36)
                                    .collect::<String>()
                                    .chars()
                                    .rev()
                                    .collect::<String>()
                            )
                        } else if value.is_empty() {
                            title.into()
                        } else {
                            value
                        };
                        v.button(
                            format!("path-{key}"),
                            [6, y, end - 2 * action - 10, 32],
                            &title,
                            Op::Path(key.clone()),
                            active,
                        );
                    } else if let V::Bool(on) = current {
                        let check = CheckButton::new(title);
                        check.set_active(on)?;
                        v.button(
                            format!("toggle-{key}"),
                            [6, y, right_edge - 6, 32],
                            title,
                            Op::Toggle(key.clone(), check),
                            on,
                        );
                    } else if let Some((low, high)) = numeric {
                        let n = uint(Some(&current), low);
                        if key.contains("/brightness-level-on-") {
                            let scale = slider(low, high, n)?;
                            v.text([right_edge - 48, y, 48, 32], format!("{n}%"), false, true);
                            v.button(
                                format!("scale-{key}"),
                                [x, y, editor - 48, 32],
                                title,
                                Op::Slider(Some(key.clone()), scale),
                                false,
                            );
                        } else {
                            let spin = SpinButton::with_range(low.into(), high.into(), 1.)?;
                            spin.entry().set_width_chars(5);
                            spin.set_value(n.into())?;
                            if let Some((_, digits)) = self
                                .typing
                                .as_ref()
                                .filter(|(k, text)| k == &key && !text.is_empty())
                            {
                                spin.entry().set_text(digits)?;
                                spin.entry().editable().set_position(None);
                            }
                            v.button(
                                format!("number-{key}"),
                                area,
                                title,
                                Op::Number(key.clone(), spin),
                                false,
                            );
                        }
                    } else {
                        let step = 30;
                        v.button(
                            format!("less-{key}"),
                            [x, y, step, 32],
                            "−",
                            Op::Adjust(key.clone(), left),
                            false,
                        );
                        v.text([x + step, y, editor - 2 * step, 32], value, false, true);
                        v.button(
                            format!("more-{key}"),
                            [right_edge - step, y, step, 32],
                            "+",
                            Op::Adjust(key.clone(), right),
                            false,
                        );
                    }
                    v.button(
                        format!("apply-{key}"),
                        [end - 2 * action, y, action - 3, 32],
                        "Apply",
                        Op::Edit(key.clone(), Some(number_like(current, old, signed))),
                        self.draft.contains_key(&key),
                    );
                    v.button(
                        format!("reset-{key}"),
                        [end - action, y, action, 32],
                        "Reset",
                        Op::Edit(key, None),
                        false,
                    );
                }
                Ok(())
            };
            if w < 270 || h < 134 {
                v.text([0, start, w, 32], "Enlarge window to edit", false, true);
                return Ok(v);
            }
            if saver {
                saver_fields(self.page, &mut add)?
            } else {
                power_fields(self.page, &self.data, &mut add)?
            }
            if self.page == "Themes" {
                let (names, selected) = theme_names(&self.data);
                let random = uint(prefs.values.get("/saver/mode"), 0) == 1;
                for name in names {
                    let Some(y) = v.row(self.top, start) else {
                        continue;
                    };
                    let chosen = selected.contains(&name);
                    let available = saver::wayland_available(&name);
                    let label = if available {
                        name.clone()
                    } else {
                        format!("Unavailable • {name}")
                    };
                    v.text([0, y, w - 196, 32], label, false, available);
                    if visual::BUILTINS.contains(&name.as_str()) {
                        v.button(
                            if name == visual::SQUARES {
                                "preview".into()
                            } else {
                                format!("preview-{name}")
                            },
                            [w - 194, y, 92, 32],
                            "Preview",
                            Op::Preview(name.clone()),
                            self.preview.as_ref().is_some_and(|p| p.name() == name),
                        )
                    } else if available {
                        v.text([w - 194, y, 92, 32], "No preview", false, false)
                    }
                    if prefs.locked.contains(THEMES) {
                        v.text([w - 100, y, 98, 32], "Locked", false, false)
                    } else if available || chosen {
                        let mut list = if random { selected.clone() } else { vec![] };
                        if chosen {
                            list.retain(|n| n != &name)
                        } else {
                            list.push(name.clone())
                        }
                        v.button(
                            format!("theme-{name}"),
                            [w - 100, y, 92, 32],
                            if chosen { "Remove" } else { "Select" },
                            Op::Edit(
                                THEMES.into(),
                                Some(V::Array(list.into_iter().map(V::String).collect())),
                            ),
                            chosen,
                        )
                    }
                }
            }
        }
        v.footer(w, h, self.top);
        Ok(v)
    }
}
impl View {
    fn footer(&mut self, w: u32, h: u32, top: usize) {
        if self.rows > self.visible {
            for (i, delta, name, text) in [(0, -1, "up", "↑"), (1, 1, "down", "↓")] {
                if delta < 0 && top > 0 || delta > 0 && top + self.visible < self.rows {
                    self.button(
                        name,
                        [w.saturating_sub(82) + i * 39, h.saturating_sub(34), 36, 30],
                        text,
                        Op::Scroll(delta),
                        false,
                    )
                }
            }
        }
    }
}
impl State {
    fn badge(&self, [w, h]: [u32; 2]) -> View {
        let mut v = View::default();
        let l = &self.data.live;
        if l.owner.is_empty() || w < 60 || h < 36 {
            return v;
        }
        let d = l.display.as_ref();
        let label = d
            .map(|s| s.label(self.data.settings.number("show-panel-label", 1), false))
            .unwrap_or_else(|| "AC".into());
        let width = (if label.is_empty() {
            52
        } else {
            66 + label.len() as u32 * 8
        })
        .min(w);
        let x = w - width;
        let y = h - 36;
        v.blocks.push(([x, y, width, 36], 0xf9dde8));
        let charge = d.and_then(|d| d.percent).unwrap_or(0).min(100);
        let color = if d.is_some_and(|d| d.charging) {
            0x008260
        } else if charge <= 10 && l.battery {
            0xca2144
        } else {
            0x26335a
        };
        v.blocks.extend([
            ([x + 10, y + 10, 28, 16], 0x26335a),
            ([x + 38, y + 15, 3, 6], 0x26335a),
            ([x + 12, y + 12, 24, 12], 0xffffff),
        ]);
        if charge > 0 {
            v.blocks
                .push(([x + 13, y + 13, (22 * charge / 100).max(1), 10], color))
        }
        if !l.battery {
            v.blocks.push(([x + 10, y + 29, 28, 2], 0x008260))
        }
        if l.presentation && self.data.settings.flag("show-presentation-indicator") {
            v.blocks.push(([x, y, width, 3], 0xbf2466))
        }
        v.text([x + 38, y, width - 38, 36], label, false, true);
        v.buttons.push(Control {
            name: "indicator".into(),
            bounds: [x, y, width, 36],
            op: Op::Badge,
            action: None,
            title: String::new(),
            active: false,
        });
        v
    }
    fn menu(&self, [w, h]: [u32; 2], pending: Option<u32>) -> Result<View> {
        let mut v = View::default();
        let l = &self.data.live;
        v.visible = (h.saturating_sub(40) / ROW).max(1) as usize;
        let width = w.saturating_sub(12);
        if let Some((level, max)) = l.brightness.filter(|(_, max)| *max > 0) {
            if let Some(y) = v.row(self.top, 6) {
                let max = max as u32;
                let n = pending.unwrap_or(level.max(0) as u32).min(max);
                let pct = (100 * u64::from(n)) / u64::from(max);
                let label = width.min(124);
                v.text([6, y, label, 32], format!("Brightness {pct}%"), false, true);
                v.button(
                    "brightness",
                    [6 + label, y, width - label, 32],
                    "Brightness",
                    Op::Slider(None, slider(0, max, n)?),
                    false,
                );
            }
        }
        if let Some(y) = v.row(self.top, 6) {
            let title = if l.presentation {
                "End presentation mode"
            } else {
                "Enable presentation mode"
            };
            let check = CheckButton::new(title);
            check.set_active(l.presentation)?;
            v.button(
                "presentation",
                [6, y, width, 33],
                title,
                Op::Presentation(check),
                l.presentation,
            );
        }
        let key = format!(
            "{PREFIX}profile-on-{}",
            if l.battery { "battery" } else { "ac" }
        );
        for name in &l.profiles {
            if let Some(y) = v.row(self.top, 6) {
                let title = format!("Power profile   {name}");
                if self.data.settings.locked.contains(&key) || self.data.settings.owner.is_empty() {
                    v.text([6, y, width, 33], format!("{title} (locked)"), false, false)
                } else {
                    v.button(
                        format!("profile-{name}"),
                        [6, y, width, 33],
                        &title,
                        Op::Profile(name.clone()),
                        l.active_profile == *name,
                    )
                }
            }
        }
        for d in &l.devices {
            if let Some(y) = v.row(self.top, 6) {
                v.button(
                    format!("open-{}", d.path),
                    [6, y, width, 33],
                    &d.description,
                    Op::Launch(Some(d.path.clone())),
                    false,
                )
            }
        }
        for inhibitor in &l.inhibitors {
            if let Some(y) = v.row(self.top, 6) {
                v.text(
                    [6, y, width, 33],
                    format!("Keeping awake   {inhibitor}"),
                    false,
                    true,
                )
            }
        }
        if let Some(y) = v.row(self.top, 6) {
            v.button(
                "preferences",
                [6, y, width, 33],
                "Power settings",
                Op::Launch(None),
                false,
            )
        }
        v.text(
            [0, h.saturating_sub(35), w.saturating_sub(85), 30],
            if self.message.is_empty() {
                if l.battery {
                    "On battery"
                } else {
                    "Connected to power"
                }
            } else {
                &self.message
            },
            false,
            true,
        );
        v.footer(w, h, self.top);
        Ok(v)
    }
}
struct Host {
    panel: bool,
    saver: bool,
    output: Option<String>,
    current: Option<u32>,
    main: Option<u32>,
    popup: Option<u32>,
    popup_focus: bool,
    view: View,
    state: State,
    client: Client,
    pointer: BTreeMap<u32, (u32, u32, u32)>,
    dirty: bool,
    quit: bool,
    token: String,
    drag: Option<(u32, u32, String)>,
    pending: Option<(Instant, u32)>,
}
impl Host {
    fn dismiss(&mut self, c: &mut Display) -> Result<()> {
        if let Some(id) = self.popup.take() {
            c.retire_surface(id)?;
            self.popup_focus = false;
            self.state.top = 0;
            self.state.focus = None;
            self.dirty = true;
            self.drag = None;
            self.pending = None;
            self.view = View::default();
        }
        Ok(())
    }
    fn output(&mut self, c: &mut Display) -> Result<()> {
        let mut outputs = c.outputs();
        outputs.retain(|o| o.complete);
        let next = outputs
            .iter()
            .find(|o| Some(&o.name) == self.output.as_ref())
            .or_else(|| outputs.first())
            .map(|o| o.global);
        if next != self.current {
            self.dismiss(c)?;
            if let Some(id) = self.main.take() {
                c.retire_surface(id)?
            }
            self.current = next;
            self.main = next
                .map(|o| {
                    let id = c.create_overlay(o, "hexface-panel-power")?;
                    // On-demand focus allows the parent to receive Escape for
                    // its popup. Restrict input before attaching any pixels.
                    c.interactive_surface(id)?;
                    Ok::<_, io::Error>(id)
                })
                .transpose()?;
            self.view = View::default();
            self.dirty = true;
        }
        Ok(())
    }
    fn scroll(&mut self, delta: i32) {
        self.state.typing = None;
        self.drag = None;
        self.state.top = self
            .state
            .top
            .saturating_add_signed(delta as isize)
            .min(self.view.rows.saturating_sub(self.view.visible));
        self.state.focus = None;
        self.dirty = true;
    }
    fn slide(&mut self, index: usize, x: Option<u32>, key: Option<&str>) -> Result<()> {
        let Some(Control {
            op: Op::Slider(property, scale),
            bounds: [start, _, width, _],
            ..
        }) = self.view.buttons.get(index)
        else {
            return Ok(());
        };
        let (low, high) = (
            scale.adjustment().get_lower(),
            scale.adjustment().get_upper(),
        );
        if let Some(x) = x {
            // HexTk places the thumb center along the full trough width.
            let fraction = f64::from(x.saturating_sub(*start)) / f64::from(*width);
            scale.input_value((low + (high - low) * fraction.clamp(0., 1.)).round())?;
        } else {
            scale.move_slider(match key {
                Some("Left" | "Down") => RangeAction::StepBackward,
                Some("Right" | "Up") => RangeAction::StepForward,
                Some("Home") => RangeAction::Start,
                Some("End") => RangeAction::End,
                _ => return Ok(()),
            })?;
        }
        let n = scale.value().round() as u32;
        if let Some(k) = property {
            if self.state.data.settings.locked.contains(k) {
                return Ok(());
            }
            self.state.draft.insert(k.clone(), V::U32(n));
            self.state.message = "Apply to save this change".into();
        } else if self
            .state
            .data
            .live
            .brightness
            .is_some_and(|(_, max)| max > 0 && max as f64 == high)
        {
            self.pending = Some((Instant::now(), n));
        }
        self.dirty = true;
        Ok(())
    }
    fn step_number(&mut self, key: String, spin: &SpinButton, up: bool) -> Result<()> {
        spin.spin(
            if up {
                SpinType::StepForward
            } else {
                SpinType::StepBackward
            },
            0.,
        )?;
        self.state
            .draft
            .insert(key, V::U32(spin.value_as_int()? as u32));
        self.state.typing = None;
        self.state.message = "Apply to save this change".into();
        self.dirty = true;
        Ok(())
    }
    fn perform(
        &mut self,
        c: &mut Display,
        index: usize,
        press: Option<(&InputReceipt, u32)>,
    ) -> Result<()> {
        let Some(button) = self.view.buttons.get(index) else {
            return Ok(());
        };
        let bounds = button.bounds;
        let op = button.op.clone();
        self.dirty = true;
        self.state.focus = Some(index);
        let owner = &self.state.data.live.owner;
        if let Some(action) = &button.action {
            action.clicked()?;
        }
        self.state.typing = None;
        self.state.editing_path = None;
        match op {
            Op::Path(k) => {
                self.state.editing_path = Some(k);
                self.state.message = "Type an absolute path, then Apply".into();
            }
            Op::Number(key, spin) => {
                if let Some((_, x)) = press {
                    for panel in [SpinButtonPanel::Down, SpinButtonPanel::Up] {
                        if let Some([start, _, width, _]) = button.panel(panel)
                            && (start..start + width).contains(&x)
                        {
                            return self.step_number(key, &spin, panel == SpinButtonPanel::Up);
                        }
                    }
                }
                self.state.typing = Some((key, String::new()));
                let (low, high) = spin.range();
                self.state.message = format!("Enter {low}–{high}, then Apply");
            }
            Op::Toggle(key, check) => {
                check.button().clicked()?;
                self.state.draft.insert(key, V::Bool(check.is_active()));
                self.state.message = "Apply to save this change".into();
            }
            Op::Page(page) => self.state.navigate(page),
            Op::Device(path) => {
                self.state.device = Some(path);
                self.state.message.clear()
            }
            Op::Adjust(key, val) => {
                self.state.draft.insert(key, val);
                self.state.message = "Apply to save this change".into()
            }
            Op::Edit(key, val) => {
                let settings = &self.state.data.settings;
                if settings.owner.is_empty() || settings.locked.contains(&key) {
                    return Ok(());
                }
                // Multiple key and pointer events can arrive before the next frame.
                let val = val.map(|shown| match self.state.draft.get(&key) {
                    Some(v) => number_like(v.clone(), Some(&shown), self.saver),
                    None => shown,
                });
                self.client.send(
                    owner,
                    Action::Edit(self.state.data.settings.clone(), key.clone(), val),
                )?;
                self.state.draft.remove(&key);
                if key == THEMES {
                    self.state.preview = None
                }
                self.state.message = "Saving…".into()
            }
            Op::Preview(name) => {
                self.state.preview = None;
                if !name.is_empty() {
                    self.state.preview = Some(visual::Visual::new(
                        &name,
                        visual::Options::read(&self.state.data.settings.values),
                    )?);
                }
                self.state.message.clear()
            }
            Op::Profile(name) => self.client.send(
                owner,
                Action::Profile(
                    self.state.data.settings.clone(),
                    self.state.data.live.battery,
                    name,
                ),
            )?,
            Op::Presentation(check) => {
                check.button().clicked()?;
                self.client
                    .send(owner, Action::Presentation(check.is_active()))?;
            }
            Op::Slider(..) => {
                if let Some((receipt, x)) = press {
                    self.drag = Some((receipt.seat(), receipt.surface(), button.name.clone()));
                    self.slide(index, Some(x), None)?;
                }
            }
            Op::Launch(device) => {
                let mut cmd = Command::new(env::current_exe()?);
                cmd.arg("--power-settings");
                if let Some(id) = device {
                    cmd.arg("--device-id").arg(id);
                }
                let mut child = cmd.spawn()?;
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                self.dismiss(c)?
            }
            Op::Badge => {
                if let Some((receipt, _)) = press {
                    let t = c.configured(receipt.surface()).ok_or("Panel moved")?;
                    let [w, h] = t.geometry.logical;
                    let size = [w.min(350), h.saturating_sub(38).clamp(80, 420)];
                    self.popup =
                        Some(c.create_popup(&t, receipt, bounds.map(|v| v as i32), size)?);
                    self.view = View::default();
                    self.state.message.clear();
                }
            }
            Op::Scroll(delta) => self.scroll(delta),
            Op::Close => self.quit = true,
        }
        Ok(())
    }
    fn input(&mut self, c: &mut Display, e: Input) -> Result<()> {
        let active = self.popup.or(self.main);
        match e {
            Input::Enter {
                seat,
                surface,
                position,
            }
            | Input::Motion {
                seat,
                surface,
                position,
            } => {
                let [x, y] = Input::logical(position).map(|v| v as u32);
                self.pointer.insert(seat, (surface, x, y));
                if let Some((s, id, name)) = &self.drag
                    && seat == *s
                    && *id == surface
                    && let Some(index) = self.view.buttons.iter().position(|b| &b.name == name)
                {
                    self.slide(index, Some(x), None)?;
                }
            }
            Input::Leave { seat, .. } | Input::Removed(seat) => {
                self.pointer.remove(&seat);
                if self.drag.as_ref().is_some_and(|d| d.0 == seat) {
                    self.drag = None
                }
            }
            Input::Button {
                seat,
                button: 272,
                pressed: false,
                ..
            } => {
                if self.drag.as_ref().is_some_and(|d| d.0 == seat) {
                    self.drag = None
                }
            }
            Input::Button {
                seat,
                surface,
                pressed: true,
                button: 272,
                receipt: Some(r),
            } if Some(surface) == active => {
                if let Some(&(s, x, y)) = self.pointer.get(&seat) {
                    if s == surface {
                        if let Some(i) = self.view.hit(x, y) {
                            self.perform(c, i, Some((&r, x)))?
                        }
                    }
                }
            }
            Input::Axis {
                surface,
                axis: 0,
                value,
                ..
            } if Some(surface) == active && value != 0 => {
                let l = &self.state.data.live;
                if self.panel && self.popup.is_none() {
                    if l.brightness.is_some() {
                        self.client.send(&l.owner, Action::Step(value < 0))?
                    }
                } else {
                    self.scroll(value.signum())
                }
            }
            Input::PopupDone(id) if Some(id) == self.popup => self.dismiss(c)?,
            Input::Focus { surface, .. } if self.popup.is_some() => {
                if surface == self.popup || surface == self.main {
                    self.popup_focus = true
                } else if self.popup_focus {
                    self.dismiss(c)?
                }
            }
            Input::Key {
                surface,
                pressed: true,
                symbol: Some(key),
                ..
            } if Some(surface) == active
                || (self.popup.is_some() && Some(surface) == self.main) =>
            {
                if let Some(path) = self.state.editing_path.clone() {
                    self.dirty = true;
                    let value = self.state.draft.entry(path.clone()).or_insert_with(|| {
                        self.state
                            .data
                            .settings
                            .values
                            .get(&path)
                            .cloned()
                            .unwrap_or(V::String(String::new()))
                    });
                    if let V::String(text) = value {
                        match key.as_str() {
                            "BackSpace" => {
                                text.pop();
                            }
                            "Delete" => text.clear(),
                            "Return" | "Tab" => self.state.editing_path = None,
                            "Escape" => {
                                self.state.editing_path = None;
                                self.state.draft.remove(&path);
                            }
                            _ => {
                                if let Some(ch) =
                                    hex_power_management::manager::preferences::path_character(&key)
                                {
                                    if text.len() + ch.len_utf8() <= 4096 {
                                        text.push(ch)
                                    }
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                let key = key.strip_prefix("KP_").unwrap_or(&key);
                if let Some(i) = self.state.focus
                    && let Some(button) = self.view.buttons.get(i)
                {
                    if matches!(key, "Left" | "Right" | "Up" | "Down" | "Home" | "End")
                        && matches!(button.op, Op::Slider(..))
                    {
                        return self.slide(i, None, Some(key));
                    }
                    if let Op::Number(k, spin) = button.op.clone() {
                        if matches!(key, "Up" | "Down") {
                            return self.step_number(k, &spin, key == "Up");
                        }
                        if key == "Escape"
                            && (self.state.typing.is_some() || self.state.draft.contains_key(&k))
                        {
                            self.state.draft.remove(&k);
                            self.state.typing = None;
                            self.state.message.clear();
                            self.dirty = true;
                            return Ok(());
                        }
                        if key == "BackSpace"
                            || key.len() == 1 && key.as_bytes()[0].is_ascii_digit()
                        {
                            let (_, digits) = self
                                .state
                                .typing
                                .get_or_insert_with(|| (k.clone(), String::new()));
                            if key == "BackSpace" {
                                digits.pop();
                            } else if digits.len() < 10 {
                                digits.push_str(key)
                            }
                            self.state.draft.remove(&k);
                            if !digits.is_empty() {
                                spin.entry().set_text(digits)?;
                                spin.update()?;
                                self.state
                                    .draft
                                    .insert(k, V::U32(spin.value_as_int()? as u32));
                            }
                            self.dirty = true;
                            return Ok(());
                        }
                        if self.state.typing.take().is_some() && key == "Return" {
                            self.state.message = "Apply to save this change".into();
                            self.dirty = true;
                            return Ok(());
                        }
                    }
                }
                let n = self.view.buttons.len();
                match key {
                    "Escape" => {
                        if self.panel {
                            self.dismiss(c)?
                        } else {
                            self.quit = true
                        }
                    }
                    "Page_Down" => self.scroll(self.view.visible as i32),
                    "Page_Up" => self.scroll(-(self.view.visible as i32)),
                    "Tab" | "Down" | "ISO_Left_Tab" | "Up" if n > 0 => {
                        let back = matches!(key, "ISO_Left_Tab" | "Up");
                        self.state.focus =
                            Some(self.state.focus.map_or(if back { n - 1 } else { 0 }, |i| {
                                if back { (i + n - 1) % n } else { (i + 1) % n }
                            }));
                        self.dirty = true;
                    }
                    "Return" | "space" => {
                        if let Some(i) = self.state.focus {
                            self.perform(c, i, None)?
                        }
                    }
                    _ => (),
                }
            }
            _ => (),
        }
        Ok(())
    }
    fn draw(
        &mut self,
        c: &mut Display,
        painter: &mut Painter,
        status: Option<&Path>,
    ) -> Result<()> {
        let Some(t) = self.popup.or(self.main).and_then(|s| c.configured(s)) else {
            return Ok(());
        };
        let size = t.geometry.logical;
        let badge = self.panel && self.popup.is_none();
        let mut view = if badge {
            self.state.badge(size)
        } else if self.panel {
            self.state.menu(size, self.pending.map(|p| p.1))?
        } else {
            self.state.settings(size, self.saver)?
        };
        if self.state.top > view.rows.saturating_sub(view.visible) {
            self.state.top = view.rows.saturating_sub(view.visible);
            view = if self.panel {
                self.state.menu(size, self.pending.map(|p| p.1))?
            } else {
                self.state.settings(size, self.saver)?
            };
        }
        // A hotplug or resize can insert rows ahead of the focused control.
        // Never transfer a keyboard action to its new numeric neighbor.
        self.state.focus = self
            .state
            .focus
            .and_then(|i| self.view.buttons.get(i))
            .and_then(|old| view.buttons.iter().position(|b| b.name == old.name));
        if self.state.focus.is_none() {
            self.state.typing = None;
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|(_, _, name)| !view.buttons.iter().any(|b| &b.name == name))
        {
            self.drag = None;
        }
        let mut frame = view.paint(painter, &t, self.state.focus, badge)?;
        if let (Some([x, y, w, h]), Some(visual)) = (view.preview_area, &mut self.state.preview) {
            let g = &t.geometry;
            let px = |n: u32| ((u64::from(n) * u64::from(g.scale_120) + 60) / 120) as u32;
            let (x0, y0) = (px(x), px(y));
            let width = px((x + w).min(size[0])).saturating_sub(x0);
            let height = px((y + h).min(size[1])).saturating_sub(y0);
            if width > 0 && height > 0 {
                visual.advance();
                let pixels = visual.frame(width, height)?;
                for row in 0..height {
                    for col in 0..width {
                        let [a, b] = g.buffer_point(x0 + col, y0 + row)?;
                        frame.pixels_mut()[(b * g.pixels[0] + a) as usize] =
                            pixels[(row * width + col) as usize];
                    }
                }
            }
        }
        if badge {
            c.set_overlay_input(
                &t,
                &view.buttons.iter().map(|b| b.bounds).collect::<Vec<_>>(),
            )?
        }
        if let Err(e) = c.present(&t, frame.pixels()) {
            if e.kind() == io::ErrorKind::WouldBlock {
                return Ok(());
            }
            return Err(e.into());
        }
        if !self.token.is_empty() && !self.panel {
            c.activate_toplevel(t.surface, &std::mem::take(&mut self.token))?;
        }
        if let Some(path) = status {
            let mut controls: BTreeMap<_, _> = view
                .buttons
                .iter()
                .map(|b| (b.name.clone(), b.bounds))
                .collect();
            let mut values = BTreeMap::new();
            for b in &view.buttons {
                match &b.op {
                    Op::Number(k, spin) => {
                        values.insert(&b.name, json!(spin.value_as_int()?));
                        for (prefix, panel) in [
                            ("less", SpinButtonPanel::Down),
                            ("more", SpinButtonPanel::Up),
                        ] {
                            if let Some(r) = b.panel(panel) {
                                controls.insert(format!("{prefix}-{k}"), r);
                            }
                        }
                    }
                    Op::Slider(_, scale) => {
                        values.insert(&b.name, json!(scale.value()));
                    }
                    Op::Toggle(_, check) | Op::Presentation(check) => {
                        values.insert(&b.name, json!(check.is_active()));
                    }
                    _ => (),
                }
            }
            let kinds: BTreeMap<_, _> = view.buttons.iter().map(|b| (&b.name, b.kind())).collect();
            let labels: Vec<_> = view
                .labels
                .iter()
                .map(|p| &p.label)
                .chain(view.buttons.iter().map(|c| &c.title))
                .collect();
            let pos = c.popup(t.surface).map(|p| p.position);
            let info = json!({
                "backend":"wayland", "page":self.state.page,"device":self.state.device,
                "popup":pos,"output":t.output,"size":size,"scale":t.geometry.scale_120,
                "controls":controls,"labels":labels,"widgets":kinds,"values":values,
                "focus":self.state.focus.and_then(|i|view.buttons.get(i)).map(|b|&b.name),"preview":self.state.preview.is_some(),
                "rows":view.rows,"top":self.state.top,
            });
            fs::write(path, serde_json::to_vec(&info)?)?;
        }
        self.view = view;
        self.dirty = false;
        Ok(())
    }
}

pub(super) fn run(
    role: &str,
    target: Option<String>,
    duration: Option<Duration>,
    status: Option<&Path>,
) -> Result<()> {
    let Some(endpoint) = Endpoint::open(role, &target)? else {
        return Ok(());
    };
    let panel = role == "panel";
    let saver = role == "saver-settings";
    let timeout = Duration::from_secs(3);
    let mut c = if panel {
        Display::connect_environment(timeout)?
    } else {
        Display::connect_application(timeout)?
    };
    let main = if panel {
        None
    } else {
        let (title, id) = if saver {
            ("Screensaver and lock", "org.hexface.ScreensaverSettings")
        } else {
            ("Power management", "org.hexface.PowerSettings")
        };
        Some(c.create_toplevel(title, id, [740, 550])?)
    };
    let mut host = Host {
        panel,
        saver,
        main,
        current: None,
        output: if panel { target.clone() } else { None },
        popup: None,
        popup_focus: false,
        view: View::default(),
        state: State::new(saver, if panel { None } else { target }),
        client: Client::start(true, saver)?,
        pointer: BTreeMap::new(),
        dirty: true,
        quit: false,
        token: env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default(),
        drag: None,
        pending: None,
    };
    let mut painter = Painter::default();
    painter.set_colors([0x182d4b, 0xa82059, 0xffffff]);
    let began = Instant::now();
    let mut last = began;
    while !host.quit && duration.is_none_or(|d| began.elapsed() < d) {
        if let Some((id, token)) = endpoint.receive() {
            if panel {
                if id.is_some() {
                    host.output = id
                }
            } else {
                host.token = token;
                if id.is_some() && !saver {
                    host.state.navigate("Devices");
                    host.state.device = id;
                    if !host.state.data.live.owner.is_empty() {
                        host.state.check_device()
                    }
                }
            }
            host.dirty = true;
        }
        for event in c.poll()? {
            match event {
                Event::Closed(id) if Some(id) == host.main && !panel => host.quit = true,
                Event::Closed(id) if Some(id) == host.main => {
                    host.dismiss(&mut c)?;
                    host.current = None;
                    host.main = None;
                }
                Event::Closed(id) if Some(id) == host.popup => host.dismiss(&mut c)?,
                Event::Configure(_) | Event::Color(_) | Event::Removed(_) => host.dirty = true,
                Event::Input(e) => {
                    if let Err(e) = host.input(&mut c, e) {
                        host.state.message = e.to_string();
                        host.dirty = true
                    }
                }
                _ => (),
            }
        }
        if panel {
            host.output(&mut c)?
        }
        let updates: Vec<_> = host.client.updates().collect();
        for (snap, msg) in updates {
            if snap != host.state.data || msg.is_some() {
                if panel
                    && (snap.live.owner != host.state.data.live.owner
                        || snap.live.brightness.map(|v| v.1)
                            != host.state.data.live.brightness.map(|v| v.1))
                {
                    host.dismiss(&mut c)?
                }
                if snap.settings != host.state.data.settings
                    || snap.live.owner != host.state.data.live.owner
                {
                    host.drag = None;
                }
                host.state.update(snap, msg);
                host.dirty = true;
            }
        }
        if let Some((time, n)) = host.pending {
            if time.elapsed() >= Duration::from_millis(100) {
                host.pending = None;
                if let Err(e) = host
                    .client
                    .send(&host.state.data.live.owner, Action::Slide(n))
                {
                    host.state.message = e.to_string();
                    host.dirty = true
                }
            }
        }
        if host.state.preview.is_some() && last.elapsed() >= Duration::from_millis(100) {
            host.dirty = true
        }
        if host.dirty && !host.quit {
            host.draw(&mut c, &mut painter, status)?;
            last = Instant::now()
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    c.shutdown();
    Ok(())
}

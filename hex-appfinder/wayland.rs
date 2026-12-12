//! Native xdg-shell frontend. The SDK owns seat serials, surface lifetime,
//! output transforms and color declarations. No XID or DISPLAY is required.
use super::{
    Policy, Request, Result, Service,
    catalog::{ALL, Catalog, Worker},
    cli::Options,
    search, storage,
};
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        policy::file_uri,
        selection::Rect,
        wayland_color,
        wayland_scene::{PaintItem, Painter},
    },
    session_host::launcher::launch,
    surface::RgbaPixel,
    uri_launcher::DesktopDirectories,
    wayland::{
        Client, Configure, Event,
        input::{InputEvent as Input, InputReceipt},
    },
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

const ROW: u32 = 36;
const START: u32 = 58;

struct Press {
    seat: InputReceipt,
    origin: [f64; 2],
    id: String,
}
struct Window {
    id: u32,
    expanded: bool,
    text: String,
    rows: Vec<String>,
    cursor: Option<usize>,
    top: usize,
    pointer: BTreeMap<u32, [f64; 2]>,
    press: Option<Press>,
    popup: Option<u32>,
    dirty: bool,
    error: String,
    token: String,
    drags: u64,
    focus: bool,
    last_click: Option<(String, Instant)>,
}

fn view_count(t: &Configure) -> usize {
    ((t.geometry.logical[1].saturating_sub(START + ROW)) / ROW).clamp(1, 100) as usize
}
fn item(y: u32, width: u32, label: String, selected: bool) -> PaintItem {
    PaintItem {
        bounds: Rect {
            x: 4.,
            y: f64::from(y),
            width: f64::from(width.saturating_sub(8).max(1)),
            height: f64::from(ROW),
        },
        label,
        selected,
        enabled: true,
        marker: None,
    }
}

fn character(s: &str) -> Option<char> {
    if s.chars().count() == 1 {
        return s.chars().next();
    }
    Some(match s {
        "space" => ' ',
        "period" => '.',
        "comma" => ',',
        "minus" => '-',
        "underscore" => '_',
        "slash" => '/',
        "backslash" => '\\',
        "colon" => ':',
        "semicolon" => ';',
        "quotedbl" => '"',
        "apostrophe" => '\'',
        "equal" => '=',
        "plus" => '+',
        "dollar" => '$',
        "asciitilde" => '~',
        "exclam" => '!',
        "question" => '?',
        "numbersign" => '#',
        "percent" => '%',
        "at" => '@',
        "ampersand" => '&',
        "parenleft" => '(',
        "parenright" => ')',
        "bar" => '|',
        "asterisk" => '*',
        "bracketleft" => '[',
        "bracketright" => ']',
        _ => char::from_u32(u32::from_str_radix(s.strip_prefix('U')?, 16).ok()?)?,
    })
}
impl Window {
    fn new(c: &mut Client, r: Request) -> Result<Self> {
        let id = c.create_toplevel(
            if r.expanded {
                "Applications"
            } else {
                "Run Program"
            },
            "org.hexface.Appfinder",
            if r.expanded { [620, 470] } else { [560, 190] },
        )?;
        Ok(Self {
            id,
            expanded: r.expanded,
            text: String::new(),
            rows: vec![],
            cursor: None,
            top: 0,
            pointer: BTreeMap::new(),
            press: None,
            popup: None,
            dirty: true,
            error: String::new(),
            token: r.startup_id,
            drags: 0,
            focus: false,
            last_click: None,
        })
    }
    fn dismiss(&mut self, c: &mut Client) -> Result<()> {
        if let Some(id) = self.popup.take() {
            c.retire_surface(id)?;
        }
        self.dirty = true;
        Ok(())
    }
    fn update(&mut self, m: &Catalog) {
        let previous = self.cursor.and_then(|i| self.rows.get(i).cloned());
        self.rows = if self.expanded {
            m.results(ALL, &self.text)
        } else if self.text.is_empty() || m.prefs.disable_completion {
            vec![]
        } else {
            let q = search::Query::new(&self.text, false);
            m.suggestions
                .iter()
                .filter(|s| q.matches(s))
                .take(64)
                .cloned()
                .collect()
        };
        self.cursor = previous
            .and_then(|key| self.rows.iter().position(|s| *s == key))
            .or_else(|| {
                (self.expanded && !self.text.is_empty() && !self.rows.is_empty()).then_some(0)
            });
        self.top = 0;
        self.dirty = true;
    }
    fn paint(&mut self, c: &mut Client, p: &mut Painter, m: &Catalog) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let Some(t) = c.configured(self.id) else {
            return Ok(());
        };
        let popup = self.popup.and_then(|id| c.configured(id));
        let [w, h] = t.geometry.logical;
        let count = popup.as_ref().map_or_else(
            || view_count(&t),
            |t| (t.geometry.logical[1] / ROW).max(1) as usize,
        );
        let index = self.cursor.unwrap_or(0);
        self.top = self.top.min(index).max((index + 1).saturating_sub(count));
        let mut frame = wayland_color::render(
            &t,
            RgbaPixel::new(247, 249, 252, 255),
            None,
            ImageStyle::None,
        )?;
        let prompt = if self.expanded { "Find" } else { "Run" };
        let mode = if self.expanded { "Run ↥" } else { "Find ↧" };
        let mut items = vec![item(
            8,
            w.saturating_sub(93),
            format!(
                "{prompt}    {}{}",
                self.text,
                if self.focus { "│" } else { "" }
            ),
            self.focus,
        )];
        let mut toggle = item(8, 90, mode.into(), false);
        toggle.bounds.x = f64::from(w.saturating_sub(88));
        items.push(toggle);
        let mut choices = vec![];
        for (j, key) in self.rows.iter().enumerate().skip(self.top).take(count) {
            let title = m
                .items
                .get(key)
                .filter(|_| self.expanded)
                .map(|i| i.entry.name.as_str())
                .unwrap_or(key);
            let y = (j - self.top) as u32 * ROW;
            choices.push(item(
                y,
                popup.as_ref().map_or(w, |v| v.geometry.logical[0]),
                title.chars().take(160).collect(),
                self.cursor == Some(j),
            ));
        }
        if let Some(menu) = popup {
            let mut layer = wayland_color::render(
                &menu,
                RgbaPixel::new(255, 255, 255, 255),
                None,
                ImageStyle::None,
            )?;
            p.paint(&menu, &mut layer, &choices, true)?;
            c.present(&menu, layer.pixels())?;
        } else {
            for mut choice in choices {
                choice.bounds.y += f64::from(START);
                items.push(choice);
            }
        }
        if h > START + ROW {
            let hint = if !self.error.is_empty() {
                self.error.as_str()
            } else if self.expanded {
                "↑ ↓ Select    Enter Launch    F2 Edit    Esc Close"
            } else {
                "Tab Complete    ↓ Suggestions    Enter Run    Esc Close"
            };
            items.push(item(h - ROW, w, hint.chars().take(120).collect(), false));
        }
        p.paint(&t, &mut frame, &items, true)?;
        c.present(&t, frame.pixels())?;
        if !self.token.is_empty() {
            c.activate_toplevel(self.id, &std::mem::take(&mut self.token))?;
        }
        self.dirty = false;
        Ok(())
    }
    fn complete(&mut self, c: &mut Client) -> Result<()> {
        if let Some(value) = self.rows.get(self.cursor.unwrap_or(0)) {
            self.text = value.clone();
            self.cursor = None;
            self.rows.clear();
        }
        self.dismiss(c)
    }
    fn key(
        &mut self,
        c: &mut Client,
        m: &Catalog,
        s: &str,
        r: Option<&InputReceipt>,
    ) -> Result<Outcome> {
        self.error.clear();
        self.dirty = true;
        match s {
            "Escape" if self.popup.is_some() => self.dismiss(c)?,
            "Escape" => return Ok(Outcome::Close),
            "F2" if self.expanded => return Ok(Outcome::Launch(true)),
            "Return" | "KP_Enter"
                if self.popup.is_some() || (!self.expanded && self.cursor.is_some()) =>
            {
                self.complete(c)?
            }
            "Return" | "KP_Enter" => return Ok(Outcome::Launch(false)),
            "Tab" if !self.expanded => self.complete(c)?,
            "Up" if self.cursor.is_none() && self.expanded => {
                self.expanded = false;
                self.update(m);
            }
            "Down" if !self.expanded && self.rows.is_empty() => {
                self.expanded = true;
                self.update(m);
            }
            "Up" | "Down" | "Tab" if !self.rows.is_empty() => {
                if !self.expanded && self.popup.is_none() {
                    if let (Some(t), Some(r)) = (c.configured(self.id), r) {
                        let width = t.geometry.logical[0].saturating_sub(12).max(1);
                        self.popup = c
                            .create_popup(
                                &t,
                                r,
                                [1, 43, 1, 1],
                                [width, ROW * self.rows.len().min(5) as u32],
                            )
                            .ok();
                    }
                }
                self.cursor = Some(match self.cursor {
                    Some(i) if s == "Up" => i.saturating_sub(1),
                    Some(i) => (i + 1).min(self.rows.len() - 1),
                    None => 0,
                });
            }
            _ => {
                if s == "BackSpace" {
                    self.text.pop();
                } else if let Some(ch) = character(s)
                    .filter(|v| !v.is_control() && self.text.len() + v.len_utf8() <= 4096)
                {
                    self.text.push(ch);
                } else {
                    return Ok(Outcome::Stay);
                }
                self.dismiss(c)?;
                self.cursor = None;
                self.update(m);
            }
        }
        Ok(Outcome::Stay)
    }
    fn input(&mut self, c: &mut Client, m: &Catalog, e: &Input) -> Result<Outcome> {
        match e {
            Input::Focus { surface, .. } => {
                self.focus =
                    *surface == Some(self.id) || self.popup.is_some() && *surface == self.popup;
                self.dirty = true;
            }
            Input::Key {
                surface,
                symbol: Some(s),
                pressed: true,
                receipt,
                ..
            } if *surface == self.id || Some(*surface) == self.popup => {
                return self.key(c, m, s, receipt.as_ref());
            }
            Input::Enter {
                surface,
                seat,
                position,
            }
            | Input::Motion {
                surface,
                seat,
                position,
            } if *surface == self.id || Some(*surface) == self.popup => {
                let pos = Input::logical(*position);
                self.pointer.insert(*seat, pos);
                if let Some(press) = &self.press {
                    if press.seat.seat() == *seat
                        && (pos[0] - press.origin[0]).hypot(pos[1] - press.origin[1]) > 6.0
                    {
                        if let Some(i) = m.items.get(&press.id) {
                            let uri = format!("{}\r\n", file_uri(&i.entry.path)?);
                            let mime = BTreeMap::from([("text/uri-list".into(), uri.into_bytes())]);
                            let result = c.start_drag(&press.seat, mime);
                            self.press = None;
                            result?;
                            self.drags += 1;
                        }
                    }
                }
            }
            Input::Button {
                surface,
                seat,
                button: 272,
                pressed,
                receipt,
            } if *surface == self.id || Some(*surface) == self.popup => {
                let Some(t) = c.configured(*surface) else {
                    return Ok(Outcome::Stay);
                };
                let Some(&point) = self.pointer.get(seat) else {
                    return Ok(Outcome::Stay);
                };
                let popup = Some(*surface) == self.popup;
                // Do not reuse an earlier press after releasing over a margin or the footer.
                let released = if !pressed { self.press.take() } else { None };
                if !popup && point[1] < f64::from(START) {
                    if *pressed && point[0] >= f64::from(t.geometry.logical[0].saturating_sub(88)) {
                        self.dismiss(c)?;
                        self.expanded = !self.expanded;
                        self.cursor = None;
                        self.update(m);
                    }
                    return Ok(Outcome::Stay);
                }
                let index = self.top
                    + ((point[1] as u32).saturating_sub(if popup { 0 } else { START }) / ROW)
                        as usize;
                if !popup && (self.popup.is_some() || index >= self.top + view_count(&t)) {
                    return Ok(Outcome::Stay);
                }
                let Some(key) = self.rows.get(index).cloned() else {
                    return Ok(Outcome::Stay);
                };
                if *pressed {
                    self.cursor = Some(index);
                    self.dirty = true;
                    if self.expanded {
                        self.press = receipt.clone().map(|seat| Press {
                            seat,
                            origin: point,
                            id: key,
                        });
                    } else {
                        self.complete(c)?;
                    }
                } else if released
                    .is_some_and(|press| press.id == key && press.seat.seat() == *seat)
                {
                    let double = self.last_click.as_ref().is_some_and(|(k, when)| {
                        k == &key && when.elapsed() < Duration::from_millis(450)
                    });
                    self.last_click = Some((key, Instant::now()));
                    if double || m.prefs.single {
                        return Ok(Outcome::Launch(false));
                    }
                }
            }
            Input::Removed(seat) => {
                self.pointer.remove(seat);
                self.press = None;
            }
            Input::PopupDone(id) if self.popup == Some(*id) => {
                self.dismiss(c)?;
            }
            _ => (),
        }
        Ok(Outcome::Stay)
    }
}
enum Outcome {
    Stay,
    Close,
    Launch(bool),
}

struct Host {
    windows: Vec<Window>,
    client: Client,
    settings: Option<crate::xfconf::XfconfChannel>,
    painter: Painter,
    worker: Worker,
    model: Arc<Catalog>,
    next_check: Instant,
}
impl Host {
    fn open(&mut self, r: Request) -> Result<()> {
        let policy = Policy::read(&mut self.settings);
        if policy.enabled && policy.single && !self.windows.is_empty() {
            if r.toggle {
                if let Some(win) = self.windows.pop() {
                    self.client.retire_surface(win.id)?;
                }
            } else if let Some(win) = self.windows.last_mut() {
                win.token = r.startup_id;
                win.dirty = true;
            }
            return Ok(());
        }
        if self.windows.len() >= 32 {
            return Err("Too many application finder windows".into());
        }
        let mut w = Window::new(&mut self.client, r)?;
        w.update(&self.model);
        self.windows.push(w);
        Ok(())
    }
    fn activate(&mut self, i: usize, edit: bool, receipt: Option<&InputReceipt>) -> Result<bool> {
        let w = &self.windows[i];
        let id = w.cursor.and_then(|n| w.rows.get(n)).filter(|_| w.expanded);
        let mut save = self.model.prefs.save_history;
        let mut cmd = if let Some(id) = id {
            let fresh = self
                .worker
                .validate()?
                .recv_timeout(Duration::from_secs(3))?;
            let current = fresh.items.get(id).ok_or("Application was removed")?;
            if self
                .model
                .items
                .get(id)
                .is_none_or(|item| item.entry != current.entry)
            {
                return Err("Application changed. Select it again.".into());
            }
            if edit {
                // This external editor has no xdg-foreign parent option. Pass
                // only the URI and the compositor's one-use activation token.
                let mut cmd = Command::new("exo-desktop-item-edit");
                cmd.arg(file_uri(&current.entry.path)?);
                cmd
            } else {
                launch::desktop_command(&current.entry, None)?
            }
        } else {
            if edit || w.text.trim().is_empty() {
                return Ok(false);
            }
            let command = match self
                .model
                .prefs
                .actions
                .resolve_for_launch(&w.text, &mut save)?
            {
                Some((cmd, keep)) => {
                    save &= keep;
                    cmd
                }
                None if w.expanded => return Ok(false),
                None => w.text.clone(),
            };
            launch::run_command(&command, &|key| match key {
                "DISPLAY" | "DESKTOP_STARTUP_ID" | "XDG_ACTIVATION_TOKEN" => None,
                _ => std::env::var(key).ok(),
            })?
        };
        cmd.env_remove("DISPLAY")
            .env_remove("DESKTOP_STARTUP_ID")
            .env_remove("XDG_ACTIVATION_TOKEN");
        if let Some(receipt) = receipt {
            if let Some(token) = self.client.launch_token(receipt)? {
                cmd.env("XDG_ACTIVATION_TOKEN", token);
            }
        }
        let mut child = cmd.spawn()?;
        let _ = std::thread::Builder::new()
            .name("finder-launch".into())
            .spawn(move || {
                let _ = child.wait();
            });
        if !edit {
            let saved = match id {
                Some(id) => storage::record(id, search::now()),
                None => storage::save_command(&w.text, save),
            };
            if let Err(e) = saved {
                eprintln!("Could not save launch: {e}");
            }
        }
        Ok(!edit)
    }
    fn tick(&mut self) -> Result<()> {
        if let Some(model) = self
            .worker
            .snapshot()
            .filter(|m| !Arc::ptr_eq(m, &self.model))
        {
            self.model = model;
            for w in &mut self.windows {
                w.update(&self.model);
                if w.rows.is_empty() && w.popup.is_some() {
                    w.dismiss(&mut self.client)?;
                }
            }
        }
        for event in self.client.poll()? {
            match event {
                Event::Closed(id) => self.windows.retain(|w| w.id != id),
                Event::Configure(_) | Event::Color(_) | Event::Removed(_) => {
                    for w in &mut self.windows {
                        w.dirty = true;
                    }
                }
                Event::Input(e) => {
                    for i in (0..self.windows.len()).rev() {
                        let outcome = self.windows[i].input(&mut self.client, &self.model, &e);
                        let close = match outcome {
                            Ok(Outcome::Stay) => continue,
                            Ok(Outcome::Close) => Ok(true),
                            Ok(Outcome::Launch(edit)) => {
                                let receipt = match &e {
                                    Input::Key { receipt, .. } | Input::Button { receipt, .. } => {
                                        receipt.as_ref()
                                    }
                                    _ => None,
                                };
                                self.activate(i, edit, receipt)
                            }
                            Err(e) => Err(e),
                        };
                        match close {
                            Ok(true) => self.client.retire_surface(self.windows.remove(i).id)?,
                            Err(e) => {
                                self.windows[i].error = e.to_string();
                                self.windows[i].dirty = true;
                            }
                            _ => (),
                        }
                    }
                }
                _ => (),
            }
        }
        for w in &mut self.windows {
            w.paint(&mut self.client, &mut self.painter, &self.model)?;
        }
        Ok(())
    }
    fn status(&self) -> Result<Vec<u8>> {
        let c = &self.client;
        let windows=self.windows.iter().map(|w|{
            let t=c.configured(w.id);
            json!({"id":w.id,"expanded":w.expanded,"focus":w.focus,"query":w.text,"rows":w.rows.len(),
                "selected":w.cursor,"popup":w.popup,"drags":w.drags,"error":w.error,
                "output":t.as_ref().map(|t|t.output),"scale_120":t.as_ref().map(|t|t.geometry.scale_120),
                "pixels":t.as_ref().map(|t|t.geometry.pixels)})
        }).collect::<Vec<_>>();
        Ok(serde_json::to_vec(
            &json!({"backend":"wayland","windows":windows,"working_space":"sRGB","conversion":"compositor",
            "unified_color":c.color_status().unified_available(),"popup":c.popup_supported(),"drag":c.data_supported(),
            "activation":c.globals().iter().any(|g|g.interface=="xdg_activation_v1"),"external_editor_parent":false,
            "keyboard":c.seats().iter().any(|s|s.keymap_ready),"external_accessibility_bridge":false}),
        )?)
    }
}

pub(super) fn run(
    opts: Options,
    request: Request,
    mut service: Option<Service>,
    display: String,
) -> Result<()> {
    let option = |key: &str| {
        opts.host
            .chunks_exact(2)
            .rev()
            .find(|p| p[0] == key)
            .map(|p| p[1].clone())
    };
    let deadline = option("--duration")
        .and_then(|s| s.parse().ok())
        .map(|s| Instant::now() + Duration::from_secs(s));
    let path = option("--status-file").map(PathBuf::from);
    let mut host = Host {
        client: Client::connect_application(Duration::from_secs(2))?,
        settings: None,
        windows: vec![],
        painter: Painter::default(),
        worker: Worker::start(DesktopDirectories::from_environment())?,
        model: Arc::new(Catalog::default()),
        next_check: Instant::now(),
    };
    if !opts.daemon {
        host.open(request)?;
    }
    let mut previous = vec![];
    loop {
        if let Some(s) = &mut service {
            if !s.poll(&display, |r| host.open(r))? {
                break;
            }
        }
        host.tick()?;
        if let Some(path) = &path {
            let state = host.status()?;
            if previous != state {
                crate::display_scaling::replace_private_file(path, &state)?;
                previous = state;
            }
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        if host.windows.is_empty() {
            if service.is_none() {
                break;
            }
            if Instant::now() >= host.next_check {
                if !Policy::read(&mut host.settings).enabled {
                    break;
                }
                host.next_check = Instant::now() + Duration::from_secs(1);
            }
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    host.client.shutdown();
    Ok(())
}

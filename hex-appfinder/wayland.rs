//! Native xdg-shell frontend. The SDK owns seat serials, surface lifetime,
//! output transforms and color declarations. No XID or DISPLAY is required.
use super::{
    Policy, Request, Result, Service,
    catalog::{ALL, Catalog, Worker},
    cli::Options,
    search, storage,
};
use crate::{
    Label, ListBox, OffscreenWindow, OwnedWidget, ScaleFactor, SearchEntry, ToggleButton,
    entry::{EntryCursorMovement, EntryDeleteType, EntryIconPosition},
    hex_desktop::{backdrop::ImageStyle, policy::file_uri, wayland_color, wayland_scene::blit},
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
    search: SearchEntry,
    field: OffscreenWindow,
    toggle: ToggleButton,
    rows: Vec<String>,
    cursor: Option<usize>,
    top: usize,
    pointer: hexface_display::pointer::SeatPointers,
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
// Per-surface logical coordinates. HexTk rasterizes the controls at the
// configured density. The desktop blitter applies the output transform once.
fn header(width: u32) -> (u32, u32) {
    let toggle = 82.min(width / 3);
    (
        width.saturating_sub(toggle + 18).max(1),
        width.saturating_sub(toggle + 6),
    )
}
fn render_control(
    ticket: &Configure,
    frame: &mut wayland_color::WorkingFrame,
    control: OwnedWidget,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<()> {
    let layer = OffscreenWindow::new()?;
    control
        .widget_state()
        .set_size_request(width.max(1) as i32, height.max(1) as i32)?;
    layer.set_child(Some(&control))?;
    layer.widget().show_all()?;
    layer.render_at_scale(ScaleFactor::new(ticket.geometry.scale_120, 120)?)?;
    let pixels = layer.get_pixbuf()?.ok_or("Empty App Finder control")?;
    layer.set_child(None)?;
    layer.widget().destroy();
    blit(ticket, frame, &pixels, [x as f64, y as f64])?;
    Ok(())
}

pub(crate) fn character(s: &str) -> Option<char> {
    if s.chars().count() == 1 {
        return s.chars().next();
    }
    // XKB supplies named keysyms (including accented letters) and Uxxxx
    // values for characters without a dedicated keysym.
    use hex_toolkit::keysym::{keyval_from_name, keyval_to_unicode};
    keyval_to_unicode(keyval_from_name(s))
        .or_else(|| char::from_u32(u32::from_str_radix(s.strip_prefix('U')?, 16).ok()?))
}
impl Window {
    fn new(c: &mut Client, r: Request) -> Result<Self> {
        let start = Instant::now();
        let search = SearchEntry::new(move || start.elapsed().as_nanos() as u64)?;
        let field = OffscreenWindow::new()?;
        field.set_child(Some(&OwnedWidget::new(search.clone())))?;
        field.widget().show_all()?;
        let toggle = ToggleButton::new(if r.expanded { "Run" } else { "Find" });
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
            search,
            field,
            toggle,
            rows: vec![],
            cursor: None,
            top: 0,
            pointer: hexface_display::pointer::SeatPointers::default(),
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
        let text = self.query();
        let previous = self.cursor.and_then(|i| self.rows.get(i).cloned());
        self.rows = if self.expanded {
            m.results(ALL, &text)
        } else if text.is_empty() || m.prefs.disable_completion {
            vec![]
        } else {
            let q = search::Query::new(&text, false);
            m.suggestions
                .iter()
                .filter(|s| q.matches(s))
                .take(64)
                .cloned()
                .collect()
        };
        self.cursor = previous
            .and_then(|key| self.rows.iter().position(|s| *s == key))
            .or_else(|| (self.expanded && !text.is_empty() && !self.rows.is_empty()).then_some(0));
        self.top = 0;
        self.dirty = true;
    }
    fn query(&self) -> String {
        self.search.entry().editable().text()
    }

    fn paint_rows(
        &self,
        t: &Configure,
        frame: &mut wayland_color::WorkingFrame,
        m: &Catalog,
        y: u32,
        count: usize,
    ) -> Result<()> {
        let list = ListBox::new();
        let width = t.geometry.logical[0].saturating_sub(8).max(1);
        for (j, key) in self.rows.iter().enumerate().skip(self.top).take(count) {
            let title = m
                .items
                .get(key)
                .filter(|_| self.expanded)
                .map(|i| i.entry.name.as_str())
                .unwrap_or_else(|| key.strip_prefix("/cmd:").unwrap_or(key));
            let label = Label::new(title);
            label.set_single_line_mode(true)?;
            label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
            label.set_xalign(0.)?;
            let row = list.insert(OwnedWidget::new(label), -1)?;
            row.widget().set_size_request(-1, ROW as i32)?;
            if self.cursor == Some(j) {
                list.select_row(Some(&row))?;
            }
        }
        if !list.rows().is_empty() {
            render_control(
                t,
                frame,
                OwnedWidget::new(list),
                4,
                y,
                width,
                count as u32 * ROW,
            )?;
        }
        Ok(())
    }

    fn paint(&mut self, c: &mut Client, m: &Catalog) -> Result<()> {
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
            |p| (p.geometry.logical[1] / ROW).max(1) as usize,
        );
        if let Some(index) = self.cursor {
            self.top = self.top.min(index).max((index + 1).saturating_sub(count));
        }
        self.top = self.top.min(self.rows.len().saturating_sub(count));
        let mut frame = wayland_color::render(
            &t,
            RgbaPixel::new(247, 249, 252, 255),
            None,
            ImageStyle::None,
        )?;
        let (width, x) = header(w);
        self.search
            .entry()
            .set_placeholder_text(Some(if self.expanded {
                "Find an application"
            } else {
                "Run a command"
            }))?;
        self.search
            .widget()
            .set_size_request(width as i32, ROW as i32)?;
        // Grabbing focus normally selects the whole entry. A repaint must
        // preserve the native edit selection and insertion point.
        if self.focus != self.search.widget().is_focus() {
            if self.focus {
                self.search.entry().grab_focus_without_selecting()?;
            } else {
                self.field.window().set_focus(None)?;
            }
        }
        self.field
            .render_at_scale(ScaleFactor::new(t.geometry.scale_120, 120)?)?;
        let pixels = self
            .field
            .get_pixbuf()?
            .ok_or("Empty native search field")?;
        blit(&t, &mut frame, &pixels, [6., 8.])?;
        self.toggle.set_active(!self.expanded)?;
        self.toggle
            .button()
            .set_label(if self.expanded { "Run" } else { "Find" })?;
        render_control(
            &t,
            &mut frame,
            OwnedWidget::new(self.toggle.clone()),
            x,
            8,
            w.saturating_sub(x + 6),
            ROW,
        )?;
        if let Some(menu) = popup {
            let mut layer = wayland_color::render(
                &menu,
                RgbaPixel::new(255, 255, 255, 255),
                None,
                ImageStyle::None,
            )?;
            self.paint_rows(&menu, &mut layer, m, 0, count)?;
            c.present(&menu, layer.pixels())?;
        } else if self.popup.is_none() {
            self.paint_rows(&t, &mut frame, m, START, count)?;
        }
        if h > START + ROW {
            let hint = if !self.error.is_empty() {
                self.error.as_str()
            } else if self.expanded {
                "↑ ↓ Select    Enter Launch    F2 Edit    Esc Close"
            } else {
                "Tab Complete    ↓ Suggestions    Enter Run    Esc Close"
            };
            let label = Label::new(hint);
            label.set_single_line_mode(true)?;
            label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
            render_control(
                &t,
                &mut frame,
                OwnedWidget::new(label),
                4,
                h - ROW,
                w.saturating_sub(8),
                ROW,
            )?;
        }
        c.present(&t, frame.pixels())?;
        if !self.token.is_empty() {
            c.activate_toplevel(self.id, &std::mem::take(&mut self.token))?;
        }
        self.dirty = false;
        Ok(())
    }
    fn field_click(&mut self, c: &mut Client, m: &Catalog, x: i32, y: i32) -> Result<()> {
        self.dismiss(c)?;
        let entry = self.search.entry();
        if entry.get_icon_at_pos(x, y)? == Some(EntryIconPosition::Secondary) {
            self.search.clear()?;
            self.cursor = None;
            self.update(m);
        } else {
            let layout = entry.get_layout()?;
            let target = f64::from(x - entry.get_layout_offsets()?.0);
            let text = self.query();
            let closest = text
                .char_indices()
                .map(|(b, _)| b)
                .chain([text.len()])
                .enumerate()
                .filter_map(|(i, b)| {
                    layout
                        .line_cursor_positions(b)
                        .ok()
                        .map(|p| (i, (p.strong_x - target).abs()))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((index, _)) = closest {
                entry.editable().set_position(Some(index));
            }
        }
        Ok(())
    }
    fn complete(&mut self, c: &mut Client) -> Result<()> {
        if let Some(value) = self.rows.get(self.cursor.unwrap_or(0)) {
            self.search.entry().set_text(value)?;
            self.search.entry().editable().set_position(None);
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
        modifiers: u32,
        r: Option<&InputReceipt>,
    ) -> Result<Outcome> {
        self.error.clear();
        self.dirty = true;
        if modifiers & 4 != 0 && matches!(s, "a" | "A" | "l" | "L") {
            self.dismiss(c)?;
            self.search.entry().editable().select_region(0, None);
            return Ok(Outcome::Stay);
        }
        match s {
            "Escape" if self.popup.is_some() => {
                self.dismiss(c)?;
                self.cursor = None;
            }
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
                let entry = self.search.entry();
                match s {
                    "Left" | "Right" | "Home" | "End" => {
                        let step = match s {
                            "Left" => EntryCursorMovement::Backward,
                            "Right" => EntryCursorMovement::Forward,
                            "Home" => EntryCursorMovement::Start,
                            _ => EntryCursorMovement::End,
                        };
                        entry.move_cursor(step, modifiers & 1 != 0)?;
                        return Ok(Outcome::Stay);
                    }
                    "BackSpace" => entry.backspace()?,
                    "Delete" => entry.delete_from_cursor(EntryDeleteType::Characters, 1)?,
                    _ => {
                        if modifiers & (4 | 8 | 64) != 0 {
                            return Ok(Outcome::Stay);
                        }
                        let Some(ch) = character(s).filter(|ch| {
                            !ch.is_control() && self.query().len() + ch.len_utf8() <= 4096
                        }) else {
                            return Ok(Outcome::Stay);
                        };
                        entry.editable().delete_selection()?;
                        entry.insert_at_cursor(&ch.to_string())?;
                    }
                }
                self.dismiss(c)?;
                self.press = None;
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
                modifiers,
                pressed: true,
                receipt,
                ..
            } if *surface == self.id || Some(*surface) == self.popup => {
                return self.key(c, m, s, *modifiers, receipt.as_ref());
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
                let pos = self.pointer.update(*seat, *surface, *position);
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
                let Some(point) = self.pointer.position(*seat) else {
                    return Ok(Outcome::Stay);
                };
                let popup = Some(*surface) == self.popup;
                // Do not reuse an earlier press after releasing over a margin or the footer.
                let released = if !pressed { self.press.take() } else { None };
                if !popup && point[1] < f64::from(START) {
                    let (width, x) = header(t.geometry.logical[0]);
                    if !pressed || !(8.0..(8 + ROW) as f64).contains(&point[1]) {
                        return Ok(Outcome::Stay);
                    }
                    if (6.0..f64::from(width + 6)).contains(&point[0]) {
                        self.field_click(c, m, point[0] as i32 - 6, point[1] as i32 - 8)?;
                    } else if (x as f64..t.geometry.logical[0].saturating_sub(6) as f64)
                        .contains(&point[0])
                    {
                        self.toggle.button().clicked()?;
                        self.dismiss(c)?;
                        self.expanded = !self.toggle.is_active();
                        self.cursor = None;
                        self.update(m);
                    }
                    return Ok(Outcome::Stay);
                }
                if point[0] < 4.
                    || point[0] >= f64::from(t.geometry.logical[0].saturating_sub(4))
                    || point[1] < 0.
                {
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
            Input::Axis {
                surface,
                axis: 0,
                value,
                ..
            } if *surface == self.popup.unwrap_or(self.id) && *value != 0 => {
                if let Some(t) = c.configured(*surface) {
                    let count = if self.popup.is_some() {
                        (t.geometry.logical[1] / ROW).max(1) as usize
                    } else {
                        view_count(&t)
                    };
                    self.top = self
                        .top
                        .saturating_add_signed(value.signum() as isize * 3)
                        .min(self.rows.len().saturating_sub(count));
                    if let Some(i) = self.cursor {
                        self.cursor = Some(i.clamp(self.top, self.top + count - 1));
                    }
                    self.dirty = true;
                }
            }
            Input::Removed(seat) => {
                self.pointer.remove(*seat);
                self.press = None;
            }
            Input::PopupDone(id) if self.popup == Some(*id) => {
                self.cursor = None;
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

#[path = "activation.rs"]
mod activation;
struct Host {
    activation: activation::Activation,
    windows: Vec<Window>,
    client: Client,
    settings: Option<crate::xfconf::XfconfChannel>,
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
        let text = w.query();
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
            if edit || text.trim().is_empty() {
                return Ok(false);
            }
            let command = match self
                .model
                .prefs
                .actions
                .resolve_for_launch(&text, &mut save)?
            {
                Some((cmd, keep)) => {
                    save &= keep;
                    cmd
                }
                None if w.expanded => return Ok(false),
                None => text.clone(),
            };
            launch::run_command(&command, &|key| match key {
                "DISPLAY" | "DESKTOP_STARTUP_ID" | "XDG_ACTIVATION_TOKEN" => None,
                _ => std::env::var(key).ok(),
            })?
        };
        self.activation
            .launch(&mut self.client, w.id, receipt, &mut cmd)?;
        if !edit {
            let saved = match id {
                Some(id) => storage::record(id, search::now()),
                None => storage::save_command(&text, save),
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
            w.paint(&mut self.client, &self.model)?;
        }
        Ok(())
    }
    fn status(&self) -> Result<Vec<u8>> {
        let c = &self.client;
        let windows=self.windows.iter().map(|w|{
            let t=c.configured(w.id);
            json!({"id":w.id,"expanded":w.expanded,"focus":w.focus,"query":w.query(),"caret":w.search.entry().editable().get_position(),"rows":w.rows.len(),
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
        activation: activation::Activation::default(),
        client: Client::connect_application(Duration::from_secs(2))?,
        settings: None,
        windows: vec![],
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
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL);
    }
    host.client.shutdown();
    Ok(())
}

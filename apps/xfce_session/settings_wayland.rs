//! Settings on a native xdg-shell surface. The search, category and module list
//! use the installed HexTk controls. Coordinates stay logical until the final blit.
use super::Result;
use crate::{
    ComboBoxText, Label, ListBox, OffscreenWindow, OwnedWidget, ScaleFactor, SearchEntry,
    entry::{EntryCursorMovement, EntryDeleteType, EntryIconPosition},
    hex_desktop::{backdrop::ImageStyle, selection::Rect, wayland_color, wayland_scene},
    settings_catalog::{SettingsAction, SettingsCatalog, SettingsLaunch, SettingsModule},
    surface::RgbaPixel,
    uri_launcher::DesktopDirectories,
    wayland::{
        Client, Configure, Event,
        input::{InputEvent as Input, InputReceipt},
    },
};
use hexface_core::utils::launch::{self, Startup, Watch};
use serde_json::json;
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Search,
    Category,
    Modules,
}
const ROW: u32 = 36;
const START: u32 = 54;
const FOOT: u32 = 38;

fn reason(module: &SettingsModule) -> Option<&str> {
    if let Some(e) = module.unavailable.as_deref() {
        return Some(e);
    }
    match &module.launch {
        SettingsLaunch::Native(role)
            if !matches!(role.as_str(), "power-settings" | "saver-settings") =>
        {
            Some("Requires X11. Use an X11 session to open this module.")
        }
        _ => None,
    }
}
fn layout(t: &Configure) -> (u32, u32, usize) {
    let [w, h] = t.geometry.logical;
    let choice = (w * 2 / 5).min(184);
    let count = (h.saturating_sub(START + FOOT) / ROW).clamp(1, 100);
    (
        w.saturating_sub(choice + 22).max(1),
        choice.max(1),
        count as usize,
    )
}
struct Dashboard {
    id: u32,
    dirs: DesktopDirectories,
    catalog: SettingsCatalog,
    search: SearchEntry,
    field: OffscreenWindow,
    category: ComboBoxText,
    categories: Vec<String>,
    expanded: bool,
    matches: Vec<usize>,
    cursor: Option<usize>,
    top: usize,
    focus: Focus,
    pointer: hexface_display::pointer::SeatPointers,
    press: Option<(u32, String)>,
    notice: String,
    dirty: bool,
    watches: Vec<(String, Watch)>,
    launches: u64,
    token: String,
    last_read: Instant,
}
impl Dashboard {
    fn new(c: &mut Client) -> Result<Self> {
        let dirs = DesktopDirectories::from_environment();
        let start = Instant::now();
        let search = SearchEntry::new(move || start.elapsed().as_nanos() as u64)?;
        search
            .entry()
            .set_placeholder_text(Some("Search settings"))?;
        search
            .widget()
            .get_accessible()?
            .set_name(Some("Search settings"));
        let field = OffscreenWindow::new()?;
        field.set_child(Some(&OwnedWidget::new(search.clone())))?;
        field.widget().show_all()?;
        let category = ComboBoxText::new()?;
        category
            .widget()
            .get_accessible()?
            .set_name(Some("Category"));
        let id = c.create_toplevel("Desktop Settings", "org.hexface.Settings", [700, 530])?;
        let mut d = Self {
            id,
            dirs,
            catalog: SettingsCatalog { modules: vec![] },
            search,
            field,
            category,
            categories: vec![],
            expanded: false,
            matches: vec![],
            cursor: None,
            top: 0,
            focus: Focus::Search,
            pointer: hexface_display::pointer::SeatPointers::default(),
            press: None,
            notice: String::new(),
            dirty: true,
            watches: vec![],
            launches: 0,
            token: std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default(),
            last_read: start,
        };
        d.refresh()?;
        Ok(d)
    }
    fn selected(&self) -> Option<&SettingsModule> {
        self.matches
            .get(self.cursor?)
            .map(|i| &self.catalog.modules[*i])
    }
    fn filter(&mut self) -> Result<()> {
        let q = self.search.entry().get_text()?;
        let category = self.category.get_active_id().unwrap_or_default();
        self.matches = self
            .catalog
            .modules
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.matches(&q, &category).then_some(i))
            .collect();
        self.cursor = (!self.matches.is_empty()).then_some(0);
        self.top = 0;
        self.notice.clear();
        self.press = None;
        self.dirty = true;
        Ok(())
    }
    fn refresh(&mut self) -> Result<()> {
        self.last_read = Instant::now();
        let mut next = match SettingsCatalog::discover(&self.dirs) {
            Ok(next) => next,
            Err(e) => {
                self.notice = format!("Cannot refresh settings. {e}");
                self.dirty = true;
                return Ok(());
            }
        };
        // Keep working choices visible above modules that require another backend.
        next.modules.sort_by_key(|m| reason(m).is_some());
        if self.catalog == next {
            return Ok(());
        }
        let old = self.selected().cloned();
        let category = self.category.get_active_id();
        self.catalog = next;
        self.categories = std::iter::once(String::new())
            .chain(self.catalog.categories())
            .collect();
        self.category.remove_all();
        for name in &self.categories {
            self.category.append(
                Some(name),
                if name.is_empty() {
                    "All categories"
                } else {
                    name
                },
            )?;
        }
        self.category.set_active(Some(
            self.categories
                .iter()
                .position(|n| Some(n) == category.as_ref())
                .unwrap_or(0),
        ))?;
        self.filter()?;
        if let Some(old) = old {
            // Never silently substitute a neighbour for a removed or changed launcher.
            self.cursor = self
                .matches
                .iter()
                .position(|i| self.catalog.modules[*i] == old);
            if self.cursor.is_none() {
                self.notice = "Module changed or was removed. Select another row.".into();
            }
        }
        Ok(())
    }
    fn activate(&mut self, c: &mut Client, receipt: Option<&InputReceipt>) -> Result<()> {
        self.focus = Focus::Modules;
        self.dirty = true;
        let Some(module) = self.selected().cloned() else {
            return Ok(());
        };
        let fresh = SettingsCatalog::discover(&self.dirs)?;
        let action = fresh.resolve(&module)?;
        if let Some(reason) = reason(&module) {
            return Err(reason.into());
        }
        let token = match receipt {
            Some(r) => c.launch_token(r)?,
            None => None,
        };
        let children = match action {
            SettingsAction::Native(role) => {
                let mut cmd =
                    Command::new(std::env::current_exe()?.with_file_name("hextk-desktop-session"));
                cmd.arg(format!("--{role}"))
                    .env("XDG_SESSION_TYPE", "wayland");
                vec![launch::spawn(&mut cmd, Startup::Wayland { token }, None)?]
            }
            SettingsAction::Desktop(plan) => crate::panel_applications::watch_wayland(plan, token)?,
        };
        self.watches.extend(
            children
                .into_iter()
                .map(|child| (module.name.clone(), child)),
        );
        self.launches += 1;
        self.notice = format!("Requested {}", module.name);
        Ok(())
    }
    fn check_children(&mut self) {
        self.watches.retain(|(name, watch)| {
            match watch.completion.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                Ok(Ok(status)) if status.success() => return false,
                Ok(Ok(status)) => {
                    self.notice = format!("{name} failed ({status}). Check its installation.")
                }
                _ => self.notice = format!("Could not verify {name}. Check its installation."),
            }
            self.dirty = true;
            false
        });
    }
    fn key(
        &mut self,
        c: &mut Client,
        key: &str,
        mods: u32,
        receipt: Option<&InputReceipt>,
    ) -> Result<bool> {
        self.dirty = true;
        let back = mods & 1 != 0 || key == "ISO_Left_Tab";
        let enter = matches!(key, "Return" | "KP_Enter");
        if key == "Escape" {
            if self.expanded {
                self.expanded = false;
            } else if !self.search.entry().get_text()?.is_empty() {
                self.search.clear()?;
                self.focus = Focus::Search;
                self.filter()?;
            } else {
                return Ok(true);
            }
        } else if matches!(key, "Tab" | "ISO_Left_Tab") {
            self.expanded = false;
            self.focus = match (self.focus, back) {
                (Focus::Search, false) | (Focus::Modules, true) => Focus::Category,
                (Focus::Category, false) | (Focus::Search, true) => Focus::Modules,
                _ => Focus::Search,
            };
        } else if self.focus == Focus::Category && (enter || key == "space") {
            self.expanded = !self.expanded;
        } else if enter {
            self.activate(c, receipt)?;
        } else if self.focus == Focus::Category
            && matches!(key, "Left" | "Right" | "Up" | "Down" | "Home" | "End")
        {
            let current = self.category.active().unwrap_or(0);
            let index = move_index(Some(current), self.categories.len(), key, 1);
            self.category.set_active(index)?;
            self.filter()?;
        } else if matches!(key, "Up" | "Down" | "Page_Up" | "Page_Down")
            || self.focus == Focus::Modules && matches!(key, "Home" | "End")
        {
            let page = c.configured(self.id).map_or(1, |t| layout(&t).2);
            self.cursor = move_index(
                if self.focus == Focus::Search {
                    None
                } else {
                    self.cursor
                },
                self.matches.len(),
                key,
                page,
            );
            self.focus = Focus::Modules;
            self.expanded = false;
            self.notice.clear();
        } else {
            let e = self.search.entry();
            match key {
                "a" | "A" if mods & 4 != 0 => e.editable().select_region(0, None),
                "Left" | "Right" | "Home" | "End" => {
                    e.move_cursor(
                        match key {
                            "Home" => EntryCursorMovement::Start,
                            "End" => EntryCursorMovement::End,
                            "Left" => EntryCursorMovement::Backward,
                            _ => EntryCursorMovement::Forward,
                        },
                        back,
                    )?;
                }
                "BackSpace" => e.backspace()?,
                "Delete" => e.delete_from_cursor(EntryDeleteType::Characters, 1)?,
                _ => {
                    if mods & (4 | 8 | 64) != 0 {
                        return Ok(false);
                    }
                    let Some(ch) =
                        super::finder::wayland::character(key).filter(|ch| !ch.is_control())
                    else {
                        return Ok(false);
                    };
                    if e.get_text()?.len() + ch.len_utf8() > 4096 {
                        return Ok(false);
                    }
                    e.editable().delete_selection()?;
                    e.insert_at_cursor(&ch.to_string())?;
                }
            }
            self.focus = Focus::Search;
            self.expanded = false;
            self.filter()?;
        }
        Ok(false)
    }
    fn input(&mut self, c: &mut Client, event: Input) -> Result<bool> {
        match event {
            Input::Focus { surface, .. } => {
                if surface != Some(self.id) {
                    self.press = None;
                }
                self.dirty = true;
            }
            Input::Key {
                surface,
                pressed: true,
                symbol: Some(key),
                modifiers,
                receipt,
                ..
            } if surface == self.id => {
                return self.key(c, &key, modifiers, receipt.as_ref());
            }
            Input::Enter {
                seat,
                surface,
                position,
            }
            | Input::Motion {
                seat,
                surface,
                position,
            } if surface == self.id => {
                self.pointer.update(seat, surface, position);
            }
            Input::Leave { seat, .. } | Input::Removed(seat) => {
                self.pointer.remove(seat);
                self.press = None;
            }
            Input::Axis {
                surface,
                axis: 0,
                value,
                ..
            } if surface == self.id && value != 0 => {
                self.focus = if self.expanded {
                    Focus::Category
                } else {
                    Focus::Modules
                };
                self.key(c, if value > 0 { "Down" } else { "Up" }, 0, None)?;
            }
            Input::Button {
                seat,
                surface,
                button: 272,
                pressed,
                receipt,
            } if surface == self.id => {
                let previous = self.press.take();
                let Some(t) = c.configured(self.id) else {
                    return Ok(false);
                };
                let (sw, _, count) = layout(&t);
                let Some([x, y]) = self.pointer.position(seat) else {
                    return Ok(false);
                };
                if x < 6. || x >= f64::from(t.geometry.logical[0].saturating_sub(6)) || y < 6. {
                    return Ok(false);
                }
                self.dirty = true;
                if y < f64::from(START) {
                    if pressed && x < f64::from(sw + 8) {
                        self.focus = Focus::Search;
                        self.expanded = false;
                        let e = self.search.entry();
                        if e.get_icon_at_pos(x as i32 - 8, y as i32 - 8)?
                            == Some(EntryIconPosition::Secondary)
                        {
                            self.search.clear()?;
                            self.filter()?;
                        } else {
                            let layout = e.get_layout()?;
                            let offset = x - 8. - f64::from(e.get_layout_offsets()?.0);
                            let text = e.get_text()?;
                            let pos = text
                                .char_indices()
                                .map(|(i, _)| i)
                                .chain([text.len()])
                                .enumerate()
                                .filter_map(|(i, b)| {
                                    layout
                                        .line_cursor_positions(b)
                                        .ok()
                                        .map(|p| (i, (p.strong_x - offset).abs()))
                                })
                                .min_by(|a, b| a.1.total_cmp(&b.1));
                            if let Some((index, _)) = pos {
                                e.editable().set_position(Some(index));
                            }
                        }
                    } else if pressed && x >= f64::from(sw + 14) {
                        self.focus = Focus::Category;
                        self.expanded = !self.expanded;
                    }
                    return Ok(false);
                }
                let offset = (y as usize - START as usize) / ROW as usize;
                if offset >= count {
                    return Ok(false);
                }
                if self.expanded {
                    if pressed && self.top + offset < self.categories.len() {
                        self.category.set_active(Some(self.top + offset))?;
                        self.expanded = false;
                        self.filter()?;
                    }
                } else {
                    let index = self.top + offset;
                    let Some(&i) = self.matches.get(index) else {
                        return Ok(false);
                    };
                    let row = (seat, self.catalog.modules[i].id.clone());
                    if pressed {
                        self.focus = Focus::Modules;
                        self.notice.clear();
                        self.cursor = Some(index);
                        self.press = Some(row);
                    } else if previous == Some(row) && self.cursor == Some(index) {
                        self.activate(c, receipt.as_ref())?;
                    }
                }
            }
            _ => (),
        }
        Ok(false)
    }
    fn paint(&mut self, c: &mut Client, status: Option<&Path>) -> Result<()> {
        let Some(t) = c.configured(self.id) else {
            return Ok(());
        };
        let [w, h] = t.geometry.logical;
        let (sw, cw, count) = layout(&t);
        let width = w.saturating_sub(16).max(1);
        let (cursor, len) = if self.expanded {
            (self.category.active(), self.categories.len())
        } else {
            (self.cursor, self.matches.len())
        };
        if let Some(i) = cursor {
            self.top = self.top.min(i).max((i + 1).saturating_sub(count));
        }
        self.top = self.top.min(len.saturating_sub(count));
        let mut frame = wayland_color::render(
            &t,
            RgbaPixel::new(246, 248, 251, 255),
            None,
            ImageStyle::None,
        )?;
        self.search
            .widget()
            .set_size_request(sw as i32, ROW as i32)?;
        if (self.focus == Focus::Search) != self.search.widget().is_focus() {
            if self.focus == Focus::Search {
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
            .ok_or("Search field did not render")?;
        wayland_scene::blit_slot(&t, &mut frame, &pixels, [8, 8, sw, ROW])?;
        wayland_scene::render_widget(
            &t,
            &mut frame,
            &OwnedWidget::new(self.category.clone()),
            [sw + 14, 8, cw, ROW],
            false,
        )?;
        if let Some(i) = cursor {
            wayland_scene::fill(
                &t,
                &mut frame,
                Rect {
                    x: 8.,
                    y: f64::from(START + ROW * (i - self.top) as u32),
                    width: f64::from(width),
                    height: f64::from(ROW),
                },
                RgbaPixel::new(219, 233, 252, 255),
            )?;
        }
        let list = ListBox::new();
        for i in self.top..(self.top + count).min(len) {
            let text = if self.expanded {
                if i == 0 {
                    "All categories".into()
                } else {
                    self.categories[i].clone()
                }
            } else {
                let m = &self.catalog.modules[self.matches[i]];
                if reason(m).is_some() {
                    format!("{}  ·  Unavailable", m.name)
                } else if m.comment.is_empty() {
                    m.name.clone()
                } else {
                    format!("{}  —  {}", m.name, m.comment)
                }
            };
            let label = line(&text)?;
            let row = list.insert(OwnedWidget::new(label), -1)?;
            row.widget().set_size_request(-1, ROW as i32)?;
            if cursor == Some(i) {
                list.select_row(Some(&row))?;
            }
        }
        if len == 0 {
            wayland_scene::render_widget(
                &t,
                &mut frame,
                &OwnedWidget::new(line(
                    "No matching settings. Clear the search or choose another category.",
                )?),
                [8, START, width, ROW],
                false,
            )?;
        } else {
            wayland_scene::render_widget(
                &t,
                &mut frame,
                &OwnedWidget::new(list),
                [8, START, width, ROW * count.min(len) as u32],
                false,
            )?;
        }
        // Keep keyboard focus distinct from the remembered module selection.
        let (x, y, width_focus) = match self.focus {
            Focus::Search => (8, 8, sw),
            Focus::Category => (sw + 14, 8, cw),
            Focus::Modules => (
                8,
                START + ROW * cursor.unwrap_or(self.top).saturating_sub(self.top) as u32,
                width,
            ),
        };
        wayland_scene::fill(
            &t,
            &mut frame,
            Rect {
                x: f64::from(x - 4),
                y: f64::from(y),
                width: 3.,
                height: f64::from(ROW),
            },
            RgbaPixel::new(28, 94, 177, 255),
        )?;
        let message = if !self.notice.is_empty() {
            self.notice.as_str()
        } else if self.expanded {
            "Choose a category with arrows or click a row."
        } else {
            self.selected()
                .and_then(reason)
                .unwrap_or("Tab moves focus    ↑ ↓ Select    Enter opens    Esc clears or closes")
        }
        .to_owned();
        if h >= START + ROW + FOOT {
            wayland_scene::render_widget(
                &t,
                &mut frame,
                &OwnedWidget::new(line(&message)?),
                [8, h - FOOT, width, ROW],
                false,
            )?;
        }
        c.present(&t, frame.pixels())?;
        if !self.token.is_empty() {
            c.activate_toplevel(self.id, &std::mem::take(&mut self.token))?;
        }
        if let Some(path) = status {
            let report = json!({"role":"settings-manager","backend":"wayland","size":[w,h],"scale":t.geometry.scale_120,
                "query":self.search.entry().get_text()?,"category":self.category.get_active_id(),"categories":self.categories,"expanded":self.expanded,
                "focus":format!("{:?}",self.focus),"focus_bounds":[x,y,width_focus,ROW],"count":self.matches.len(),"top":self.top,"selected":self.selected().map(|m|&m.id),
                "message":message,"launches":self.launches,"visible":self.matches.iter().skip(self.top).take(count).map(|i|{let m=&self.catalog.modules[*i];json!({"id":m.id,"name":m.name,"unavailable":reason(m)})}).collect::<Vec<_>>()});
            std::fs::write(path, serde_json::to_vec(&report)?)?;
        }
        self.dirty = false;
        Ok(())
    }
}
fn line(text: &str) -> Result<Label> {
    let label = Label::new(text);
    label.set_single_line_mode(true)?;
    label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
    label.set_xalign(0.)?;
    Ok(label)
}
fn move_index(current: Option<usize>, len: usize, key: &str, page: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match (key, current) {
        ("Home", _) => 0,
        ("End", _) | ("Up", None) => last,
        (_, None) => 0,
        ("Up" | "Left", Some(i)) => i.saturating_sub(1),
        ("Page_Up", Some(i)) => i.saturating_sub(page),
        ("Page_Down", Some(i)) => (i + page).min(last),
        (_, Some(i)) => (i + 1).min(last),
    })
}
pub(super) fn run(duration: Option<Duration>, status: Option<&Path>) -> Result<()> {
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let mut app = Dashboard::new(&mut client)?;
    let started = Instant::now();
    while duration.is_none_or(|d| started.elapsed() < d) {
        for event in client.poll()? {
            match event {
                Event::Closed(id) if id == app.id => return Ok(()),
                Event::Configure(_) | Event::Color(_) | Event::Removed(_) => {
                    app.press = None;
                    app.dirty = true;
                }
                Event::Input(event) => match app.input(&mut client, event) {
                    Ok(true) => return Ok(()),
                    Ok(false) => (),
                    Err(e) => {
                        app.notice = e.to_string();
                        app.dirty = true;
                    }
                },
                _ => (),
            }
        }
        if app.last_read.elapsed() >= Duration::from_secs(1) {
            app.refresh()?;
        }
        app.check_children();
        if app.dirty {
            app.paint(&mut client, status)?;
        }
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL);
    }
    Ok(())
}

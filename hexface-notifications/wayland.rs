//! A non-focusing layer per output. The compositor owns the usable area,
//! fractional scale and device color conversion. One shared notice revision
//! controls all copies, including buttons held down during a replacement.
use super::*;
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        selection::Rect,
        wayland_color::{self, WorkingFrame},
        wayland_scene::{PaintItem, Painter, render_widget},
    },
    surface::RgbaPixel,
    wayland::{Client, Configure, Event, input::InputEvent as Input},
};
use serde_json::json;
use std::{path::Path, sync::Arc};

fn action_button(
    caption: &str,
    action: Option<String>,
    ticket: Ticket,
    sender: &Sender<Command>,
) -> Result<Button> {
    let button = Button::new(caption);
    button.widget().set_name(Some("notification-action"))?;
    button.widget().get_accessible()?.set_name(Some(caption));
    let sender = sender.clone();
    button.connect_clicked(move |_| {
        let _ = sender.send(match &action {
            Some(id) => Command::Action(ticket, id.clone()),
            None => Command::Close(ticket, REASON_DISMISSED),
        });
    })?;
    Ok(button)
}

#[derive(Clone)]
struct Target {
    button: Option<Button>,
    rect: PixelRect,
    ticket: Ticket,
    action: Option<String>,
}
struct View {
    surface: u32,
    frame: Option<Configure>,
    targets: Vec<Target>,
    dirty: bool,
}
struct Entry {
    notice: Notice,
    life: lifetime::Life,
    pin: Option<u32>,
    opacity: u8,
    slide: u32,
    icons: BTreeMap<u32, Option<Arc<crate::image::ImagePixels>>>,
}
#[derive(Default)]
struct Scene {
    views: BTreeMap<u32, View>,
    pointers: BTreeMap<u32, (u32, (i64, i64))>,
    pressed: BTreeMap<u32, (u32, Target)>,
    entries: Vec<Entry>,
    painter: Painter,
    style: content::Appearance,
    commits: u64,
    assets: Assets,
    keyboard: Option<Keyboard>,
    request: Option<Ticket>,
    last_output: Option<u32>,
}
struct Assets {
    theme: crate::icon_theme::IconTheme,
    theme_name: String,
    palette: [u32; 4],
    next: Instant,
    dirs: DesktopDirectories,
    settings: Option<crate::xfconf::Channel>,
}
impl Default for Assets {
    fn default() -> Self {
        Self {
            theme: crate::icon_theme::IconTheme::new(),
            theme_name: String::new(),
            palette: [0xf8fafc, 0x162434, 0xdae6f4, 0x162434],
            next: Instant::now(),
            dirs: DesktopDirectories::from_environment(),
            settings: crate::xfconf::Channel::shared("xsettings").ok(),
        }
    }
}
impl Assets {
    fn update(&mut self, style: &content::Appearance, now: Instant) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + Duration::from_secs(1);
        let name = match self.settings.as_ref().map(|c| c.get("/Net/IconThemeName")) {
            Some(Ok(Some(crate::xfconf::XfconfValue::String(s)))) => s,
            Some(Err(_)) if !self.theme_name.is_empty() => self.theme_name.clone(),
            _ => std::env::var("XDG_ICON_THEME").unwrap_or_else(|_| "hicolor".into()),
        };
        let mut changed = false;
        if self.theme_name != name {
            self.theme_name = name;
            let _ = self.theme.set_custom_theme(Some(&self.theme_name));
            changed = true;
        }
        let colors = theme::palette(&style.theme, &self.dirs)
            .map(|s| u32::from_str_radix(&s, 16).unwrap_or_default());
        changed |= colors != self.palette;
        self.palette = colors;
        changed || self.theme.rescan_if_needed().unwrap_or(false)
    }
    fn lookup(
        &self,
        name: &str,
        scale: crate::ScaleFactor,
    ) -> Option<Arc<crate::image::ImagePixels>> {
        if name.is_empty() {
            return None;
        }
        let path = crate::uri_launcher::file_uri_path(name)
            .or_else(|| Path::new(name).is_absolute().then(|| PathBuf::from(name)))
            .or_else(|| {
                let edge = crate::density_resources::physical_edge(ICON_EDGE, scale).ok()?;
                self.theme
                    .lookup_icon(name, edge, Default::default())
                    .ok()??
                    .get_filename()
            })?;
        if !path.is_file() {
            return None;
        }
        let options = crate::png::PngDecodeOptions {
            unmarked_profile: Some(crate::color::RgbProfile::Srgb),
            max_decoded_bytes: 16 * 1024 * 1024,
            ..Default::default()
        };
        crate::density_resources::file_asset_with_options(&path, ICON_EDGE, scale, options)
            .ok()
            .map(|a| a.0)
    }
    fn icon(&self, n: &Notice, units: u32) -> Option<Arc<crate::image::ImagePixels>> {
        let scale = crate::ScaleFactor::new(units, 120).ok()?;
        let raw = |image: &NotificationImageData| raw_image(image).ok()?.pixels();
        n.image
            .as_ref()
            .and_then(raw)
            .or_else(|| self.lookup(n.hints.image_path.as_deref()?, scale))
            .or_else(|| self.lookup(&n.icon, scale))
            .or_else(|| n.hints.icon_data.as_ref().and_then(raw))
            .or_else(|| {
                let id = n.hints.desktop.as_deref()?.trim_end_matches(".desktop");
                let name = DesktopAppRegistry::new(&self.dirs)
                    .applications()
                    .into_iter()
                    .find(|app| app.id.trim_end_matches(".desktop") == id)?
                    .icon?;
                self.lookup(&name, scale)
            })
    }
}
fn rect(x: i64, y: i64, width: u32, height: u32) -> Result<PixelRect> {
    Ok(PixelRect::new(x, y, width, height)?)
}
fn label(r: PixelRect, text: String, selected: bool) -> PaintItem {
    PaintItem {
        bounds: Rect {
            x: r.x() as f64,
            y: r.y() as f64,
            width: r.width() as f64,
            height: r.height() as f64,
        },
        label: text,
        selected,
        enabled: true,
        marker: None,
    }
}
// Transform both endpoints once. Painted pixels and input remain in the same
// logical box on reflected, rotated and fractionally scaled outputs.
fn pixels(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    r: PixelRect,
    mut op: impl FnMut(u32, u32, u32) -> u32,
) -> Result<()> {
    let g = &ticket.geometry;
    let scale = |v: i64| ((v.max(0) as u64 * u64::from(g.scale_120) + 60) / 120) as u32;
    let mut dimensions = g.pixels;
    if g.transform % 2 == 1 {
        dimensions.swap(0, 1);
    }
    let (x0, y0) = (scale(r.x()), scale(r.y()));
    let (x1, y1) = (
        scale(r.right()).min(dimensions[0]),
        scale(r.bottom()).min(dimensions[1]),
    );
    for y in y0..y1 {
        for x in x0..x1 {
            let [bx, by] = g.buffer_point(x, y)?;
            let px = &mut frame.pixels_mut()[(by * g.pixels[0] + bx) as usize];
            *px = op(
                *px,
                (x - x0) * 65536 / (x1 - x0),
                (y - y0) * 65536 / (y1 - y0),
            );
        }
    }
    Ok(())
}
fn paint_icon(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    r: PixelRect,
    image: &crate::image::ImagePixels,
) -> Result<()> {
    use crate::color::{ProfiledColor, RgbProfile};
    let d = image.dimensions();
    pixels(ticket, frame, r, |old, u, v| {
        let Some(p) = image.surface().pixel(
            (u as u64 * d.width() as u64 / 65536) as u32,
            (v as u64 * d.height() as u64 / 65536) as u32,
        ) else {
            return old;
        };
        let bg = RgbaPixel::new((old >> 16) as u8, (old >> 8) as u8, old as u8, 255);
        let out = ProfiledColor::from_pixel(p, image.profile())
            .source_over(
                ProfiledColor::from_pixel(bg, RgbProfile::Srgb),
                RgbProfile::Srgb,
            )
            .color
            .to_pixel();
        u32::from_be_bytes([255, out.red, out.green, out.blue])
    })
}
fn actions(n: &Notice, style: &content::Appearance) -> Vec<(Option<String>, String)> {
    let mut actions = vec![];
    if n.hints.value.is_none() {
        for (id, caption) in n.actions.iter().take_while(|a| !a.0.is_empty()) {
            actions.push((
                Some(id.clone()),
                style.action_label(actions.len(), id, caption),
            ));
        }
    }
    actions.push((None, "Dismiss".into()));
    actions
}
fn paint_entry(
    sender: &Sender<Command>,
    painter: &mut Painter,
    t: &Configure,
    frame: &mut WorkingFrame,
    e: &mut Entry,
    assets: &Assets,
    style: &content::Appearance,
    output: &mut placement::Output,
    targets: &mut Vec<Target>,
    regions: &mut Vec<[u32; 4]>,
) -> Result<()> {
    let n = &e.notice;
    let units = t.geometry.scale_120;
    if e.icons.len() >= 4 && !e.icons.contains_key(&units) {
        e.icons.clear()
    }
    let icon = e
        .icons
        .entry(units)
        .or_insert_with(|| assets.icon(n, units));
    let (summary, body) = style.visible(n, icon.is_some());
    let body = content::sanitize(body).0;
    let actions = actions(n, style);
    let width = style.width.max(180) as u32;
    let text_lines = body.lines().take(6).collect::<Vec<_>>();
    let top = 40 + 22 * text_lines.len() as u32 + if n.hints.value.is_some() { 18 } else { 0 };
    let top = top.max(if icon.is_some() { 68 } else { 40 });
    let Some(home) = output.allocate((width, top + 36 * actions.len() as u32 + 8), style.layout)
    else {
        return Ok(());
    };
    let right = style.layout.slide_right(false);
    let dx = i64::from(e.slide) * (i64::from(home.width()) + BUBBLE_GAP) / 1000;
    let shifted = home.translated(if right { dx } else { -dx }, 0)?;
    let Some(b) = shifted.intersection(output.bounds) else {
        return Ok(());
    };
    if b.width() < 26 || b.height() < 30 {
        return Ok(());
    }
    regions.push([b.x() as u32, b.y() as u32, b.width(), b.height()]);
    targets.push(Target {
        button: None,
        ticket: n.ticket,
        rect: b,
        action: None,
    });
    pixels(t, frame, b, |_, _, _| 0xff000000 | assets.palette[0])?;
    let mut inset = 0;
    if let Some(image) = icon.as_ref()
        && b.width() >= 112
        && b.height() >= 64
    {
        let d = image.dimensions();
        let edge = d.width().max(d.height());
        let w = (d.width() * 48 / edge).max(1);
        let h = (d.height() * 48 / edge).max(1);
        paint_icon(
            t,
            frame,
            rect(
                b.x() + 8 + i64::from((48 - w) / 2),
                b.y() + 8 + i64::from((48 - h) / 2),
                w,
                h,
            )?,
            image,
        )?;
        inset = 56;
    }
    let mut items = Vec::new();
    let mut line = |at: i64, name: &str| {
        if !name.is_empty() && at + 22 <= i64::from(b.height()) {
            items.push(label(
                rect(b.x() + inset, b.y() + at, b.width() - inset as u32, 22)?,
                name.chars().take(160).collect(),
                false,
            ));
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    line(8, summary)?;
    for (i, text) in text_lines.iter().enumerate() {
        line(32 + i as i64 * 22, text)?;
    }
    let provider = theme::provider_for(assets.palette.map(|c| format!("{c:06x}")))?;
    if let Some(v) = n.hints.value
        && top <= b.height()
    {
        let bar = content::gauge(v, &provider)?;
        render_widget(
            t,
            frame,
            &bar,
            [
                b.x() as u32 + 8,
                b.y() as u32 + top - 16,
                b.width() - 16,
                12,
            ],
            false,
        )?;
    }
    for (i, (action, caption)) in actions.into_iter().enumerate() {
        let at = top + i as u32 * 36;
        if at + 32 > b.height() {
            break;
        }
        let r = rect(b.x() + 8, b.y() + i64::from(at), b.width() - 16, 32)?;
        let button = action_button(&caption, action.clone(), n.ticket, sender)?;
        content::apply(&button.widget(), &provider)?;
        render_widget(
            t,
            frame,
            &OwnedWidget::new(button.clone()),
            [r.x() as u32, r.y() as u32, r.width(), r.height()],
            false,
        )?;
        targets.push(Target {
            button: Some(button),
            ticket: n.ticket,
            rect: r,
            action,
        });
    }
    painter.paint(t, frame, &items, true)?;
    if e.opacity != 255 {
        pixels(t, frame, b, |old, _, _| {
            u32::from_be_bytes(
                old.to_be_bytes()
                    .map(|c| (u16::from(c) * u16::from(e.opacity) / 255) as u8),
            )
        })?;
    }
    Ok(())
}
// A user-requested XDG window owns keyboard navigation. Layer surfaces
// never take focus or expand their input region to the whole screen.
struct Keyboard {
    surface: u32,
    ticket: Ticket,
    choices: Vec<Button>,
    cursor: usize,
    dirty: bool,
    done: bool,
}
impl Keyboard {
    fn key(&mut self, key: &str) {
        if self.done {
            return;
        }
        let count = self.choices.len();
        match key {
            "Tab" | "Down" | "Right" => self.cursor = (self.cursor + 1) % count,
            "ISO_Left_Tab" | "Up" | "Left" => self.cursor = (self.cursor + count - 1) % count,
            "Home" => self.cursor = 0,
            "End" => self.cursor = count - 1,
            "Return" | "KP_Enter" | "space" | "Escape" => {
                let index = if key == "Escape" {
                    count - 1
                } else {
                    self.cursor
                };
                if let Err(error) = self.choices[index].clicked() {
                    eprintln!("Could not activate notification button: {error}");
                    return;
                }
                self.done = true;
            }
            _ => return,
        }
        self.dirty = true;
    }
    fn draw(&mut self, client: &mut Client, painter: &mut Painter) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let Some(t) = client.configured(self.surface) else {
            return Ok(());
        };
        let [w, h] = t.geometry.logical;
        let mut frame = wayland_color::render(
            &t,
            RgbaPixel::new(248, 250, 252, 255),
            None,
            ImageStyle::Zoomed,
        )?;
        let slots = (h.saturating_sub(42) / 36).max(1) as usize;
        let start = (self.cursor + 1).saturating_sub(slots);
        let items = vec![label(
            rect(0, 0, w, 32)?,
            "Choose an action · Esc to dismiss".into(),
            false,
        )];
        for (i, button) in self.choices.iter().enumerate().skip(start).take(slots) {
            let focused = i == self.cursor;
            let colors = if focused {
                ["f8fafc", "172b40", "1864b4", "ffffff"]
            } else {
                ["f8fafc", "172b40", "dae6f4", "172b40"]
            };
            let provider = theme::provider_for(colors.map(str::to_string))?;
            content::apply(&button.widget(), &provider)?;
            render_widget(
                &t,
                &mut frame,
                &OwnedWidget::new(button.clone()),
                [0, 36 + (i - start) as u32 * 36, w, 32],
                focused,
            )?;
            button
                .widget()
                .get_style_context()?
                .remove_css_provider(&provider);
        }
        painter.set_colors([0x172b40, 0x1864b4, 0xffffff]);
        painter.paint(&t, &mut frame, &items, true)?;
        let color = client.color_receipt(&t)?;
        match client.present_color(&t, &color, frame.pixels()) {
            Ok(()) => self.dirty = false,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
}
impl Scene {
    fn update_keyboard(&mut self, client: &mut Client, host: &NotificationHost) -> Result<()> {
        if self.keyboard.as_ref().is_some_and(|k| {
            k.done
                || self.request.is_some()
                || !self.entries.iter().any(|e| e.notice.ticket == k.ticket)
        }) && let Some(k) = self.keyboard.take()
        {
            client.retire_surface(k.surface)?
        }
        if let Some(ticket) = self.request.take()
            && let Some(e) = self.entries.iter().find(|e| e.notice.ticket == ticket)
        {
            let choices = actions(&e.notice, &self.style)
                .into_iter()
                .map(|(action, caption)| action_button(&caption, action, ticket, &host.sender))
                .collect::<Result<Vec<_>>>()?;
            if let Ok(surface) = client.create_toplevel(
                "Notification actions",
                "org.hexface.Notifications",
                [380, 48 + 36 * choices.len().min(8) as u32],
            ) {
                self.keyboard = Some(Keyboard {
                    surface,
                    ticket,
                    choices,
                    cursor: 0,
                    dirty: true,
                    done: false,
                })
            }
        }
        if let Some(k) = self.keyboard.as_mut()
            && let Err(err) = k.draw(client, &mut self.painter)
        {
            eprintln!("Notification keyboard window unavailable: {err}");
            k.done = true;
        }
        Ok(())
    }

    fn dirty(&mut self) {
        for v in self.views.values_mut() {
            v.dirty = true;
        }
    }
    fn drop_surface(&mut self, surface: u32) {
        self.views.retain(|_, v| v.surface != surface);
        self.pointers.retain(|_, v| v.0 != surface);
        self.pressed.retain(|_, v| v.0 != surface);
        self.dirty();
    }
    fn hit(&self, seat: u32, surface: u32) -> Option<&Target> {
        let (focused, pos) = self.pointers.get(&seat)?;
        if *focused != surface {
            return None;
        }
        self.views
            .values()
            .find(|v| v.surface == surface)?
            .targets
            .iter()
            .rev()
            .find(|h| placement::contains(h.rect, *pos))
    }
    fn input(&mut self, event: Input, host: &NotificationHost) {
        match event {
            Input::Motion {
                seat,
                surface,
                position,
            }
            | Input::Enter {
                seat,
                surface,
                position,
            } => {
                let [x, y] = Input::logical(position).map(|f| f.floor() as i64);
                self.pointers.insert(seat, (surface, (x, y)));
                if let Some((output, _)) = self.views.iter().find(|(_, v)| v.surface == surface) {
                    self.last_output = Some(*output)
                }
            }
            Input::Removed(seat) | Input::Leave { seat, .. } => {
                self.pointers.remove(&seat);
                self.pressed.remove(&seat);
            }
            Input::Button {
                seat,
                surface,
                button: 0x110,
                pressed,
                ..
            } => {
                let armed = self.pressed.remove(&seat);
                let Some(hit) = self.hit(seat, surface).cloned() else {
                    return;
                };
                if pressed {
                    self.pressed.insert(seat, (surface, hit));
                } else if armed.as_ref().is_some_and(|(s, t)| {
                    *s == surface
                        && t.ticket == hit.ticket
                        && t.rect == hit.rect
                        && t.action == hit.action
                }) {
                    if let Some(button) = hit.button {
                        if let Err(error) = button.clicked() {
                            eprintln!("Could not activate notification button: {error}");
                        }
                    } else {
                        let _ = host
                            .sender
                            .send(Command::Close(hit.ticket, REASON_DISMISSED));
                    }
                }
            }
            _ => (),
        }
    }
    fn tick(&mut self, client: &mut Client, host: &NotificationHost) -> Result<()> {
        for e in client.poll()? {
            if let Some(k) = self.keyboard.as_mut() {
                match &e {
                    Event::Input(Input::Key {
                        surface,
                        pressed: true,
                        symbol: Some(key),
                        ..
                    }) if *surface == k.surface => {
                        k.key(key);
                        continue;
                    }
                    Event::Closed(id) if *id == k.surface => {
                        k.done = true;
                        continue;
                    }
                    Event::Color(_) | Event::Configure(_) => k.dirty = true,
                    _ => (),
                }
            }
            match e {
                Event::Configure(t) if client.is_current(&t) => {
                    if let Some(v) = self
                        .views
                        .get_mut(&t.output)
                        .filter(|v| v.surface == t.surface)
                    {
                        v.targets.clear();
                        self.pressed.retain(|_, p| p.0 != v.surface);
                        v.frame = Some(t);
                        v.dirty = true;
                    }
                }
                Event::Removed(id) => {
                    if let Some(v) = self.views.get(&id) {
                        self.drop_surface(v.surface);
                    }
                }
                Event::Closed(surface) => self.drop_surface(surface),
                Event::Output(_) | Event::Color(_) => self.dirty(),
                Event::Input(event) => self.input(event, host),
                _ => (),
            }
        }
        let now = Instant::now();
        let mut changed = false;
        for event in host.receiver.try_iter().take(16) {
            changed = true;
            match event {
                UiEvent::Notify(notice) => {
                    let _ = host.sender.send(Command::Consumed);
                    let next = Entry {
                        icons: Default::default(),
                        life: lifetime::Life::new(notice.timeout, now),
                        notice,
                        pin: None,
                        opacity: 255,
                        slide: 0,
                    };
                    if let Some(w) = self
                        .entries
                        .iter_mut()
                        .find(|w| w.notice.id == next.notice.id)
                    {
                        *w = Entry { pin: w.pin, ..next };
                    } else {
                        self.entries.push(next)
                    }
                }
                UiEvent::Appearance(style) => {
                    if style.layout.target != self.style.layout.target {
                        for w in &mut self.entries {
                            w.pin = None;
                        }
                    }
                    if let Some(k) = self.keyboard.as_mut()
                        && let Some(e) = self.entries.iter().find(|e| e.notice.ticket == k.ticket)
                    {
                        k.choices = actions(&e.notice, &style)
                            .into_iter()
                            .map(|(action, caption)| {
                                action_button(&caption, action, k.ticket, &host.sender)
                            })
                            .collect::<Result<Vec<_>>>()?;
                        k.cursor = k.cursor.min(k.choices.len() - 1);
                        k.dirty = true;
                    }
                    self.assets.next = now;
                    self.style = style;
                }
                UiEvent::Closed(id) => self.entries.retain(|w| w.notice.id != id),
                UiEvent::Focus(ticket) => self.request = Some(ticket),
            }
            self.dirty();
        }
        if changed {
            host.access.update(
                self.entries.iter().map(|e| &e.notice),
                &self.style,
                &host.sender,
            )
        }
        self.update_keyboard(client, host)?;
        if self.entries.is_empty() {
            for v in std::mem::take(&mut self.views).into_values() {
                client.retire_surface(v.surface)?;
            }
            self.pointers.clear();
            self.pressed.clear();
            return Ok(());
        }
        if self.assets.update(&self.style, now) {
            for e in &mut self.entries {
                e.icons.clear()
            }
            self.dirty();
        }
        let [_, fg, button, caption] = self.assets.palette;
        self.painter.set_colors([fg, button, caption]);
        let outputs = client
            .outputs()
            .into_iter()
            .filter(|o| o.complete)
            .collect::<Vec<_>>();
        let Some(first) = outputs.first() else {
            return Ok(());
        };
        let hovered = self
            .pointers
            .iter()
            .filter_map(|(seat, (surface, _))| {
                self.hit(*seat, *surface).map(|target| target.ticket)
            })
            .collect::<Vec<_>>();
        // Layer-shell has no global pointer query. Prefer an output with a
        // current seat enter, then the stable first output on this connection.
        let active = self
            .views
            .iter()
            .find(|(_, v)| self.pointers.values().any(|p| p.0 == v.surface))
            .map(|(id, _)| *id)
            .or(self.last_output)
            .filter(|id| outputs.iter().any(|o| o.global == *id))
            .unwrap_or(first.global);
        let mut dirty = false;
        let style = &self.style;
        let mut selected = Vec::new();
        for w in &mut self.entries {
            let pin = w.pin.get_or_insert(active);
            if !outputs.iter().any(|o| o.global == *pin) {
                *pin = first.global;
            }
            let frame = w.life.frame(
                now,
                Some(
                    hovered.contains(&w.notice.ticket)
                        || self
                            .keyboard
                            .as_ref()
                            .is_some_and(|k| k.ticket == w.notice.ticket),
                ),
                style.opacity,
                style.layout.fade,
                style.layout.slide,
            );
            match frame {
                lifetime::Frame::Close => {
                    let _ = host
                        .sender
                        .send(Command::Close(w.notice.ticket, REASON_EXPIRED));
                }
                lifetime::Frame::AwaitRemoval => (),
                lifetime::Frame::Display { opacity, slide } => {
                    let next = (
                        (opacity * 255.).round() as u8,
                        (slide * 1000.).round() as u32,
                    );
                    dirty |= (w.opacity, w.slide) != next;
                    (w.opacity, w.slide) = next;
                }
            }
            selected.push(match style.layout.target {
                placement::Target::All => None,
                placement::Target::Primary => Some(first.global),
                placement::Target::Active => Some(*pin),
            });
        }
        if dirty {
            self.dirty();
        }
        for output in outputs {
            if !selected
                .iter()
                .any(|v| v.is_none_or(|s| s == output.global))
            {
                if let Some(v) = self.views.remove(&output.global) {
                    client.retire_surface(v.surface)?;
                    self.drop_surface(v.surface);
                }
                continue;
            }
            let v = match self.views.entry(output.global) {
                std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
                std::collections::btree_map::Entry::Vacant(v) => v.insert(View {
                    surface: client.create_overlay(output.global, "hexface-notifications")?,
                    frame: None,
                    targets: Vec::new(),
                    dirty: true,
                }),
            };
            let Some(t) = v.frame.as_ref().filter(|t| v.dirty && client.is_current(t)) else {
                continue;
            };
            let receipt = client.color_receipt(t)?;
            let Some(mut area) = placement::Output::layer(output.name, t.geometry.logical) else {
                continue;
            };
            let mut frame =
                wayland_color::render(t, RgbaPixel::TRANSPARENT, None, ImageStyle::Zoomed)?;
            let mut targets = Vec::new();
            let mut regions = Vec::new();
            for (e, pin) in self.entries.iter_mut().zip(&selected) {
                if pin.is_some_and(|s| s != output.global) {
                    continue;
                }
                paint_entry(
                    &host.sender,
                    &mut self.painter,
                    t,
                    &mut frame,
                    e,
                    &self.assets,
                    &self.style,
                    &mut area,
                    &mut targets,
                    &mut regions,
                )?;
            }
            client.set_overlay_input(t, &regions)?;
            match client.present_color(t, &receipt, frame.pixels()) {
                Ok(()) => {
                    self.commits += 1;
                    v.targets = targets;
                    v.dirty = false;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn status(&self, client: &Client) -> serde_json::Value {
        json!({"backend":"wayland","display_dependency":false,"commits":self.commits,"keyboard_focus":self.keyboard.as_ref().map(|k|k.surface),"keyboard_selection":self.keyboard.as_ref().map(|k|k.cursor),"device_color_owner":"compositor","color_management":client.color_status().unified_available(),
            "surfaces":self.views.iter().filter_map(|(output,v)|{
                let t=v.frame.as_ref().filter(|t|client.is_current(t))?;
                Some(json!({"output":output,"surface":v.surface,"generation":t.generation,"scale_120":t.geometry.scale_120,"logical_size":t.geometry.logical,"targets":v.targets.iter().map(|h|json!({"notice":h.ticket.0,"revision":h.ticket.1,"action":h.action.is_some(),"bounds":[h.rect.x(),h.rect.y(),h.rect.width(),h.rect.height()]})).collect::<Vec<_>>()}))
            }).collect::<Vec<_>>()})
    }
}
pub(in crate::session_host) fn run(args: &[String]) -> Result<()> {
    let option = |key: &str| {
        args.chunks_exact(2)
            .find(|a| a[0] == key)
            .map(|a| a[1].as_str())
    };
    let duration = option("--duration")
        .map(str::parse::<u64>)
        .transpose()?
        .map(Duration::from_secs);
    let status = option("--status-file").map(Path::new);
    // Admit the compositor and all mandatory protocols before claiming the
    // public service. A refused socket must leave another provider untouched.
    let mut client = Client::connect_environment(Duration::from_secs(2))?;
    let mut scene = Scene::default();
    let _shutdown = notification_service::signals::Guard::install()?;
    let host = NotificationHost::new("wayland-notifications", args == ["--activate"])?;
    let start = Instant::now();
    let mut previous = Vec::new();
    while !host.finished()
        && !notification_service::signals::pending()
        && duration.is_none_or(|d| start.elapsed() < d)
    {
        scene.tick(&mut client, &host)?;
        if let Some(path) = status {
            let bytes = serde_json::to_vec(&scene.status(&client))?;
            if bytes != previous {
                crate::display_scaling::replace_private_file(path, &bytes)?;
                previous = bytes;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    client.shutdown();
    Ok(())
}

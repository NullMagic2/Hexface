//! A non-focusing layer per output. The compositor owns the usable area,
//! fractional scale and device color conversion. One shared notice revision
//! controls all copies, including buttons held down during a replacement.
use super::*;
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        selection::Rect,
        wayland_color::{self, WorkingFrame},
        wayland_scene::{PaintItem, Painter},
    },
    surface::RgbaPixel,
    wayland::{Client, Configure, Event, input::InputEvent as Input},
};
use serde_json::json;
use std::{path::Path, sync::Arc};

#[derive(Clone, PartialEq)]
struct Target {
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
    icon: Option<Arc<crate::image::ImagePixels>>,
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
}
fn icon(n: &Notice) -> Option<Arc<crate::image::ImagePixels>> {
    let raw = |image: &NotificationImageData| raw_image(image).ok()?.pixels();
    if let Some(image) = n.image.as_ref().and_then(raw) {
        return Some(image);
    }
    for path in [n.hints.image_path.as_deref(), Some(&n.icon)]
        .into_iter()
        .flatten()
    {
        let Some(p) = crate::uri_launcher::file_uri_path(path)
            .or_else(|| Path::new(path).is_absolute().then(|| PathBuf::from(path)))
        else {
            continue;
        };
        let options = crate::png::PngDecodeOptions {
            unmarked_profile: Some(crate::color::RgbProfile::Srgb),
            max_decoded_bytes: 16 * 1024 * 1024,
            ..Default::default()
        };
        if let Ok((image, _)) = crate::density_resources::file_asset_with_options(
            &p,
            ICON_EDGE,
            crate::ScaleFactor::new(2, 1).ok()?,
            options,
        ) {
            return Some(image);
        }
    }
    n.hints.icon_data.as_ref().and_then(raw)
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
fn paint_entry(
    painter: &mut Painter,
    t: &Configure,
    frame: &mut WorkingFrame,
    e: &Entry,
    style: &content::Appearance,
    output: &mut placement::Output,
    targets: &mut Vec<Target>,
    regions: &mut Vec<[u32; 4]>,
) -> Result<()> {
    let n = &e.notice;
    let (summary, body) = style.visible(n, e.icon.is_some());
    let body = content::sanitize(body).0;
    let mut actions = vec![];
    if n.hints.value.is_none() {
        for (id, caption) in n.actions.iter().take_while(|a| !a.0.is_empty()) {
            let name = if caption.is_empty() {
                if id == "default" { "Open" } else { id.as_str() }
            } else {
                caption.as_str()
            };
            actions.push((Some(id.clone()), name.chars().take(80).collect::<String>()));
        }
    }
    actions.push((None, "Dismiss".into()));
    let width = style.width.max(180) as u32;
    let text_lines = body.lines().take(6).collect::<Vec<_>>();
    let top = 40 + 22 * text_lines.len() as u32 + if n.hints.value.is_some() { 18 } else { 0 };
    let top = top.max(if e.icon.is_some() { 68 } else { 40 });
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
        ticket: n.ticket,
        rect: b,
        action: None,
    });
    pixels(t, frame, b, |_, _, _| 0xfff8fafc)?;
    let mut inset = 0;
    if let Some(image) = &e.icon
        && b.width() >= 112
        && b.height() >= 64
    {
        paint_icon(t, frame, rect(b.x() + 8, b.y() + 8, 48, 48)?, image)?;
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
    if let Some(v) = n.hints.value
        && top <= b.height()
    {
        let bar = rect(b.x() + 8, b.y() + i64::from(top) - 14, b.width() - 16, 8)?;
        pixels(t, frame, bar, |_, x, _| {
            if x * 100 < (v.clamp(0, 100) as u32) * 65536 {
                0xff185fa8
            } else {
                0xffd7e0ec
            }
        })?;
    }
    for (i, (action, caption)) in actions.into_iter().enumerate() {
        let at = top + i as u32 * 36;
        if at + 32 > b.height() {
            break;
        }
        let r = rect(b.x() + 8, b.y() + i64::from(at), b.width() - 16, 32)?;
        items.push(label(r, caption, true));
        targets.push(Target {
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
impl Scene {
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
                } else if armed
                    .as_ref()
                    .is_some_and(|(s, t)| *s == surface && *t == hit)
                {
                    let _ = host.sender.send(match hit.action {
                        Some(id) => Command::Action(hit.ticket, id),
                        None => Command::Close(hit.ticket, REASON_DISMISSED),
                    });
                }
            }
            _ => (),
        }
    }
    fn tick(&mut self, client: &mut Client, host: &NotificationHost) -> Result<()> {
        for e in client.poll()? {
            match e {
                Event::Configure(t) if client.is_current(&t) => {
                    if let Some(v) = self.views.get_mut(&t.output) {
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
        for event in host.receiver.try_iter().take(16) {
            match event {
                UiEvent::Notify(notice) => {
                    let _ = host.sender.send(Command::Consumed);
                    let next = Entry {
                        icon: icon(&notice),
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
                    self.style = style;
                }
                UiEvent::Closed(id) => self.entries.retain(|w| w.notice.id != id),
                UiEvent::Focus(_) => (), // Native overlays never take keyboard focus.
            }
            self.dirty();
        }
        if self.entries.is_empty() {
            for v in std::mem::take(&mut self.views).into_values() {
                client.retire_surface(v.surface)?;
            }
            self.pointers.clear();
            self.pressed.clear();
            return Ok(());
        }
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
            .map_or(first.global, |(id, _)| *id);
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
                Some(hovered.contains(&w.notice.ticket)),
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
            for (e, pin) in self.entries.iter().zip(&selected) {
                if pin.is_some_and(|s| s != output.global) {
                    continue;
                }
                paint_entry(
                    &mut self.painter,
                    t,
                    &mut frame,
                    e,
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
        json!({"backend":"wayland","display_dependency":false,"commits":self.commits,"keyboard_focus":"none","device_color_owner":"compositor","color_management":client.color_status().unified_available(),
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

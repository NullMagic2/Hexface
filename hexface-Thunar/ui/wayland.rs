//! Native xdg-shell window. Hit targets and pixels share logical coordinates.
use super::*;
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        selection::Rect,
        wayland_color,
        wayland_scene::{PaintItem, Painter, fill},
    },
    surface::RgbaPixel,
    wayland::{Client, Event, input::InputEvent as Input},
};
use std::time::Instant;
fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
    Rect {
        x: x.into(),
        y: y.into(),
        width: w.into(),
        height: h.into(),
    }
}
fn rgb(r: u8, g: u8, b: u8) -> RgbaPixel {
    RgbaPixel::new(r, g, b, 255)
}
struct Surface {
    view: View,
    painter: Painter,
    pointer: BTreeMap<u32, [f64; 2]>,
    press: BTreeMap<u32, usize>,
    paste: Option<crate::wayland::data_device::Transfer>,
    mods: u32,
}
impl Surface {
    fn new(view: View) -> Self {
        Self {
            view,
            painter: Painter::default(),
            pointer: BTreeMap::new(),
            press: BTreeMap::new(),
            paste: None,
            mods: 0,
        }
    }
    fn input(&mut self, input: Input, client: &mut Client) {
        let v = &mut self.view;
        match input {
            Input::Enter { seat, position, .. } | Input::Motion { seat, position, .. } => {
                self.pointer.insert(seat, Input::logical(position));
            }
            Input::Leave { seat, .. } | Input::Removed(seat) => {
                self.pointer.remove(&seat);
                self.press.remove(&seat);
            }
            Input::Button {
                seat,
                button: 272,
                pressed,
                ..
            } => {
                let target = self.pointer.get(&seat).and_then(|&[px, py]| {
                    v.controls.iter().position(|c| {
                        let [x, y, w, h] = c.bounds.map(f64::from);
                        px >= x && py >= y && px < x + w && py < y + h
                    })
                });
                if pressed {
                    if let Some(i) = target {
                        self.press.insert(seat, i);
                    }
                } else if let Some(i) = self.press.remove(&seat) {
                    if Some(i) == target {
                        self.paste = None;
                        v.handle(v.controls[i].cmd.clone(), self.mods);
                    }
                }
            }
            Input::Axis { axis: 0, value, .. } if value != 0 => v.handle(Cmd::Page(value > 0), 0),
            Input::Key {
                seat,
                modifiers,
                symbol,
                pressed,
                ..
            } => {
                self.mods = modifiers;
                if let Some(key) = symbol.filter(|_| pressed) {
                    if modifiers & 4 != 0 && key.eq_ignore_ascii_case("v") && v.editor.is_some() {
                        self.paste = client.selection_offer(seat).and_then(|offer| {
                            let mime = offer.mime_types.iter().find(|m| {
                                m.starts_with("text/plain") || m.as_str() == "text/uri-list"
                            })?;
                            client.receive_offer(&offer.receipt, mime).ok()
                        });
                    } else {
                        self.paste = None;
                        v.key(&key, modifiers)
                    }
                }
            }
            _ => (),
        }
    }
    fn paint(&mut self, client: &mut Client, id: u32) -> Result<()> {
        let Some(t) = client.configured(id) else {
            return Ok(());
        };
        let [w, h] = t.geometry.logical;
        self.view.scale = t.geometry.scale_120;
        self.view.layout(w, h);
        self.press.clear();
        let mut frame = wayland_color::render(&t, rgb(249, 250, 253), None, ImageStyle::None)?;
        let mut items = Vec::new();
        for c in &self.view.controls {
            let [x, y, width, height] = c.bounds;
            let b = rect(
                x,
                y,
                width.saturating_sub(1).max(1),
                height.saturating_sub(1).max(1),
            );
            let bg = if y < 32 {
                rgb(240, 221, 236)
            } else if y < 125 || c.name.starts_with("place-") {
                rgb(235, 241, 248)
            } else {
                rgb(255, 255, 255)
            };
            fill(&t, &mut frame, b, bg)?;
            let bounds = if let Some((edge, _)) = &c.preview {
                rect(
                    x,
                    y + *edge + 5,
                    width,
                    height.saturating_sub(*edge + 5).max(1),
                )
            } else {
                b
            };
            items.push(PaintItem {
                bounds,
                label: c.label.clone(),
                enabled: true,
                selected: c.active,
                marker: c.icon.filter(|_| c.preview.is_none()),
            });
        }
        self.painter.paint(&t, &mut frame, &items, true)?;
        for c in &self.view.controls {
            if let Some((edge, pixels)) = &c.preview {
                let [x, y, w, _] = c.bounds;
                crate::hex_desktop::wayland_scene::blit(
                    &t,
                    &mut frame,
                    pixels,
                    [(x + w.saturating_sub(*edge) / 2) as f64, (y + 3) as f64],
                )?;
            }
        }
        client.present(&t, frame.pixels())?;
        Ok(())
    }
    fn state(&self) -> serde_json::Value {
        let v = &self.view;
        let p = v.work.pane();
        let rows = p
            .order
            .iter()
            .skip(p.top)
            .take(v.capacity[v.work.tab().active])
            .map(|&i| display(&p.rows()[i].name))
            .collect::<Vec<_>>();
        serde_json::json!({"backend":"wayland","previews":v.controls.iter().filter(|c|c.preview.is_some()).count(),"path":display(p.path.as_os_str()),"rows":rows,"status":p.status(),"hidden":p.hidden,"selected":p.focus(),"tabs":v.work.tabs.len(),"panes":v.work.tab().panes.len(),"active":v.work.tab().active,"mode":format!("{:?}",p.layout.mode),"controls":v.controls.iter().map(|c|(c.name.clone(),c.bounds)).collect::<BTreeMap<_,_>>()})
    }
}
pub(super) fn run(view: View, duration: Option<u64>, status: Option<PathBuf>) -> Result<()> {
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let mut windows = BTreeMap::<u32, Surface>::new();
    let mut create = vec![view];
    let start = Instant::now();
    while !windows.is_empty() || !create.is_empty() {
        if duration.is_some_and(|s| start.elapsed().as_secs() >= s) {
            break;
        }
        let mut changed = false;
        for v in create.drain(..) {
            let id = client.create_toplevel("Hexface Thunar", "org.hexface.Thunar", [1060, 610])?;
            windows.insert(id, Surface::new(v));
        }
        for event in client.poll()? {
            match event {
                Event::Closed(s) => {
                    if windows.remove(&s).is_some() {
                        client.retire_surface(s)?;
                        changed = true;
                    }
                }
                Event::Configure(_) | Event::Color(_) | Event::Removed(_) => {
                    for window in windows.values_mut() {
                        window.view.dirty = true
                    }
                }
                Event::Input(input) => {
                    let id = match &input {
                        Input::Enter { surface, .. }
                        | Input::Motion { surface, .. }
                        | Input::Leave { surface, .. }
                        | Input::Button { surface, .. }
                        | Input::Axis { surface, .. }
                        | Input::Key { surface, .. } => Some(*surface),
                        _ => None,
                    };
                    if let Some(window) = id.and_then(|i| windows.get_mut(&i)) {
                        window.input(input, &mut client)
                    }
                }
                _ => (),
            }
        }
        let mut closed = vec![];
        for (&id, win) in &mut windows {
            if let Some(child) = win.view.child() {
                create.push(child)
            }
            if win.view.work.tabs.is_empty() {
                closed.push(id);
                continue;
            }
            if let Some(mut paste) = win.paste.take() {
                match paste.poll(&mut client) {
                    Ok(Some(bytes)) if win.view.editor.is_some() => {
                        if let Ok(text) = String::from_utf8(bytes) {
                            win.view.handle(Cmd::Insert(text), 0)
                        }
                    }
                    Ok(None) => win.paste = Some(paste),
                    _ => (),
                }
            }
            win.view.poll();
            if win.view.dirty {
                win.paint(&mut client, id)?;
                changed = true
            }
        }
        for id in closed {
            windows.remove(&id);
            client.retire_surface(id)?;
            changed = true
        }
        if let Some(path) = status.as_ref().filter(|_| changed) {
            let mut states = windows
                .iter()
                .map(|(&id, w)| {
                    let mut v = w.state();
                    v["scale"] =
                        serde_json::json!(client.configured(id).map(|c| c.geometry.scale_120));
                    v
                })
                .collect::<Vec<_>>();
            if let Some(mut report) = states.first().cloned() {
                report["windows"] = serde_json::Value::Array(std::mem::take(&mut states));
                fs::write(path, serde_json::to_vec(&report)?)?;
            }
        }
        std::thread::sleep(Duration::from_millis(16))
    }
    client.shutdown();
    Ok(())
}

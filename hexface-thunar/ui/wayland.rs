//! Native xdg-shell window. Hit targets and pixels share logical coordinates.
use super::*;
use crate::{
    hex_desktop::{backdrop::ImageStyle, wayland_color, wayland_scene::blit},
    surface::RgbaPixel,
    wayland::{Client, Event, input::InputEvent as Input},
};
use std::time::Instant;
fn rgb(r: u8, g: u8, b: u8) -> RgbaPixel {
    RgbaPixel::new(r, g, b, 255)
}
use crate::wayland::{
    data_device::{DataEvent, Transfer},
    input::InputReceipt,
};
struct Surface {
    receipt: Option<InputReceipt>,
    source: Option<u32>,
    deferred: Option<exchange::Files>,
    incoming: Option<(Transfer, String, exchange::Destination)>,
    mapped_title: String,
    view: View,
    pointer: hexface_display::pointer::SeatPointers,
    press: BTreeMap<u32, (String, Cmd)>,
    paste: Option<crate::wayland::data_device::Transfer>,
    mods: u32,
}
impl Surface {
    fn new(view: View) -> Self {
        Self {
            receipt: None,
            source: None,
            deferred: None,
            incoming: None,
            mapped_title: view.window_title(),
            view,
            pointer: hexface_display::pointer::SeatPointers::default(),
            press: BTreeMap::new(),
            paste: None,
            mods: 0,
        }
    }
    fn input(&mut self, input: Input, client: &mut Client) {
        let v = &mut self.view;
        match input {
            Input::Enter { seat, surface, position } | Input::Motion { seat, surface, position } => {
                let p = self.pointer.update(seat, surface, position);
                v.motion(p);
            }
            Input::Leave { seat, .. } | Input::Removed(seat) => {
                if v.cancel_pointer() | v.drag.take().is_some() | v.gesture.take().is_some() {
                    v.dirty = true
                }
                self.pointer.remove(seat);
                self.press.remove(&seat);
            }
            Input::Button {
                seat,
                button: button @ (273 | 274),
                pressed: true,
                ..
            } => {
                if let Some([x, y]) = self.pointer.position(seat) {
                    if let Some(i) = v.controls.iter().rposition(|c| {
                        let [a, b, w, h] = c.bounds.map(f64::from);
                        x >= a && y >= b && x < a + w && y < b + h
                    }) {
                        if button == 274 {
                            v.middle_click(i, self.mods)
                        } else {
                            v.context_point(i, [x as u32, y as u32])
                        }
                    }
                }
            }
            Input::Button {
                seat,
                button: 272,
                receipt,
                pressed,
                ..
            } => {
                let target = self.pointer.position(seat).and_then(|[px, py]| {
                    v.controls.iter().rposition(|c| {
                        let [x, y, w, h] = c.bounds.map(f64::from);
                        px >= x && py >= y && px < x + w && py < y + h
                    })
                });
                if pressed {
                    self.receipt = receipt;
                    if let Some(i) = target {
                        if let Some(p) = self.pointer.position(seat) {
                            v.begin_drag(i, p, self.mods)
                        }
                        self.press.insert(
                            seat,
                            (v.controls[i].name.clone(), v.controls[i].cmd.clone()),
                        );
                    }
                } else if v.release_drag(self.mods) {
                    self.press.remove(&seat);
                } else if let Some((name, cmd)) = self.press.remove(&seat) {
                    if target
                        .is_some_and(|i| v.controls[i].name == name && v.controls[i].cmd == cmd)
                    {
                        self.paste = None;
                        v.handle(cmd, self.mods);
                    }
                }
            }
            Input::Axis {
                seat, axis, value, ..
            } if value != 0 => v.scroll(
                self.pointer.position(seat).unwrap_or_default(),
                value > 0,
                axis == 1 || self.mods & 1 != 0,
            ),
            Input::Key {
                seat,
                modifiers,
                receipt,
                symbol,
                pressed,
                ..
            } => {
                self.mods = modifiers;
                v.input.mods = modifiers;
                if v.is_dragging() {
                    v.dirty = true;
                }
                if pressed {
                    self.receipt = receipt;
                }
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
    fn clipboard(&mut self, client: &mut Client) -> io::Result<()> {
        if let Some((mut transfer, mime, dest)) = self.incoming.take() {
            if let Some(bytes) = transfer.poll(client)? {
                self.view
                    .files
                    .paste(exchange::Files::decode(&mime, &bytes)?, dest)?;
                self.view.dirty = true;
            } else {
                self.incoming = Some((transfer, mime, dest))
            }
        }
        // Long moves can outlive the input serial. Only republish the
        // remaining cut list on fresh input while we still own this source.
        if self.deferred.is_some()
            && self
                .receipt
                .as_ref()
                .is_some_and(|r| client.input_current(r))
        {
            if matches!(self.view.files.clipboard, Some(Clipboard::Claim(..))) {
                self.deferred = None;
            } else if let Some(o) = self.deferred.take() {
                self.publish_remaining(client, o)?;
            }
        }
        let Some(cmd) = self.view.files.clipboard.take() else {
            return Ok(());
        };
        let receipt = self
            .receipt
            .as_ref()
            .ok_or_else(|| io::Error::other("Clipboard requires seat focus"))?;
        let (offer, items) = match cmd {
            Clipboard::Text(text) => {
                self.source = Some(client.set_selection(
                    receipt,
                    BTreeMap::from([
                        ("text/plain;charset=utf-8".into(), text.as_bytes().to_vec()),
                        ("text/plain".into(), text.into_bytes()),
                    ]),
                )?);
                self.view.files.owned = None;
                self.deferred = None;
                self.view.dirty = true;
                return Ok(());
            }
            Clipboard::Claim(o, g) => (o, g),
            Clipboard::Paste(dest) => {
                let offer = client
                    .selection_offer(receipt.seat())
                    .ok_or_else(|| io::Error::other("Clipboard is empty"))?;
                let mime = [exchange::COPIED, exchange::URIS]
                    .into_iter()
                    .find(|m| offer.mime_types.iter().any(|v| v == m))
                    .ok_or_else(|| io::Error::other("Clipboard contains no files"))?;
                let transfer = client.receive_offer(&offer.receipt, mime)?;
                self.incoming = Some((transfer, mime.into(), dest));
                return Ok(());
            }
            Clipboard::Update(o) => {
                if self.source.is_none() {
                    return Ok(());
                }
                if let Some((current, items)) = self.view.files.owned.as_mut() {
                    items.retain(|t| o.paths.contains(&t.path));
                    *current = o.clone();
                }
                self.view.dirty = true;
                if client.input_current(receipt) {
                    self.publish_remaining(client, o)?
                } else {
                    self.deferred = Some(o)
                }
                return Ok(());
            }
        };
        self.source = Some(client.set_selection(receipt, offer.encode()?)?);
        self.view.files.owned = Some((offer, items));
        self.view.dirty = true;
        Ok(())
    }
    fn publish_remaining(&mut self, client: &mut Client, o: exchange::Files) -> io::Result<()> {
        let Some(receipt) = self.receipt.as_ref() else {
            return Ok(());
        };
        let data = if o.paths.is_empty() {
            self.view.files.owned = None;
            BTreeMap::from([("text/plain".into(), vec![])])
        } else {
            o.encode()?
        };
        self.source = Some(client.set_selection(receipt, data)?);
        Ok(())
    }
    fn paint(&mut self, client: &mut Client, id: u32) -> Result<()> {
        let Some(t) = client.configured(id) else {
            return Ok(());
        };
        let [w, h] = t.geometry.logical;
        self.view.scale = t.geometry.scale_120;
        self.view.outputs = client.outputs().into_iter().map(|o| o.name).collect();
        self.view.layout(w, h);
        let mut frame = wayland_color::render(&t, rgb(255, 255, 255), None, ImageStyle::None)?;
        // The compositor owns the output transform. HexTk lays out and draws
        // exactly the same widget types as the X11 host at the requested scale.
        let pixels = native::raster(&self.view, w, h, t.geometry.scale_120)?;
        blit(&t, &mut frame, &pixels, [0., 0.])?;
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
            .take(v.capacity[v.focus_side])
            .map(|&i| display(&p.rows()[i].name))
            .collect::<Vec<_>>();
        serde_json::json!({"backend":"wayland","icons":v.controls.iter().filter(|c|c.graphic.is_some()).count(),"keyboard_focus":v.keyboard.and_then(|i| v.controls.get(i)).map(|c| &c.name),"previews":v.controls.iter().filter(|c|c.preview.is_some()).count(),"path":if let Some(f)=p.remote(){f.address.clone()}else if p.trash().is_some(){"trash:///".into()}else{display(p.path.as_os_str())},"rows":rows,"status":p.status(),"hidden":p.hidden,"selected":p.focus(),"tabs":v.work.tabs.len(),"panes":1+usize::from(v.other.is_some()),"active":v.focus_side,"divider":v.split_ratio,"mode":format!("{:?}",p.layout.mode),"controls":v.controls.iter().map(|c|(c.name.clone(),c.bounds)).collect::<BTreeMap<_,_>>()})
    }
}
pub(super) fn run(view: View, duration: Option<u64>, status: Option<PathBuf>) -> Result<()> {
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let mut windows = BTreeMap::<u32, Surface>::new();
    let mut create = vec![view];
    let start = Instant::now();
    let mut recovered = false;
    while !windows.is_empty() || !create.is_empty() {
        if duration.is_some_and(|s| start.elapsed().as_secs() >= s) {
            break;
        }
        let mut changed = false;
        for mut v in create.drain(..) {
            // xdg-shell owns placement. Only constrain the requested logical size.
            let areas = client
                .outputs()
                .into_iter()
                .filter_map(|o| {
                    let [x, y] = o.logical_position.unwrap_or_default();
                    let [w, h] = o.logical_size?;
                    Some([x, y, w as i32, h as i32])
                })
                .collect::<Vec<_>>();
            (_, v.initial_size) =
                hexface_thunar::integration::fit_window(v.origin, v.initial_size, &areas);
            v.origin = None;
            v.own_controls = true;
            let id =
                client.create_toplevel(&v.window_title(), "org.hexface.Thunar", v.initial_size)?;
            if !v.token.is_empty() {
                let _ = client.activate_toplevel(id, &std::mem::take(&mut v.token));
            }
            windows.insert(id, Surface::new(v));
        }
        let events = match client.poll() {
            Ok(events) => events,
            // A compositor may reuse a retired data-offer ID for a new toplevel.
            // Older system SDKs reject this across protocol families. Rebind once,
            // keeping the pane models and workers but discarding all serials.
            Err(e)
                if !recovered
                    && e.kind() == io::ErrorKind::InvalidData
                    && e.to_string() == "Invalid compositor handle identity/budget" =>
            {
                recovered = true;
                client.shutdown();
                client = Client::connect_application(Duration::from_secs(3))?;
                for (_, surface) in std::mem::take(&mut windows) {
                    let mut view = surface.view;
                    view.files.owned = None;
                    view.files.clipboard = None;
                    view.drag = None;
                    view.dirty = true;
                    view.work.pane_mut().message =
                        "Display reconnected. Copy files again to use the clipboard.".into();
                    create.push(view);
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        for event in events {
            match event {
                Event::Data(DataEvent::SourceCancelled(src)) => {
                    for win in windows.values_mut().filter(|w| w.source == Some(src)) {
                        win.source = None;
                        win.deferred = None;
                        win.view.files.owned = None;
                        if matches!(win.view.files.clipboard, Some(Clipboard::Update(_))) {
                            win.view.files.clipboard = None
                        }
                        win.view.dirty = true
                    }
                }
                Event::Closed(s) => {
                    if let Some(mut win) = windows.remove(&s) {
                        if win.view.files.progress_window() && files::transfers::busy() {
                            win.view.dirty = true;
                            create.push(win.view);
                        } else if let Some(child) = win.view.progress_child(true) {
                            create.push(child)
                        }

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
            if let Some(action) = win.view.window_action.take() {
                use crate::WindowControlRequest::*;
                use crate::wayland::desktop_protocols::ToplevelAction as Action;
                if action == Close {
                    if !win.view.files.progress_window() || !files::transfers::busy() {
                        if let Some(child) = win.view.progress_child(true) {
                            create.push(child)
                        }
                        closed.push(id);
                        continue;
                    }
                } else {
                    // The prebuilt SDK exposes state changes via compositor receipts.
                    // Only use the focused matching application, never a title alone.
                    let result = (|| -> io::Result<()> {
                        let mut matching = client.toplevels().into_iter().filter(|t| {
                            t.app_id == "org.hexface.Thunar"
                                && t.title == win.mapped_title
                                && t.states.contains(&2)
                        });
                        let Some(t) = matching.next().filter(|_| matching.next().is_none()) else {
                            return Err(io::Error::other("Use the compositor window controls"));
                        };
                        let act = match action {
                            Minimize => Action::Minimize,
                            _ if t.states.contains(&0) => Action::Unmaximize,
                            _ => Action::Maximize,
                        };
                        client.request_toplevel(&t.receipt, act, None)
                    })();
                    if let Err(e) = result {
                        win.view.work.pane_mut().message = e.to_string();
                    }
                }
            }
            if let Some(t) = client.toplevels().iter().find(|t| {
                t.app_id == "org.hexface.Thunar"
                    && t.title == win.mapped_title
                    && t.states.contains(&2)
            }) {
                let maximized = t.states.contains(&0);
                if win.view.maximized != maximized {
                    win.view.maximized = maximized;
                    win.view.dirty = true;
                }
            }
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
            if win.view.work.tabs.is_empty() {
                closed.push(id);
                continue;
            }
            if let Err(e) = win.clipboard(&mut client) {
                win.view.work.pane_mut().message = e.to_string();
                win.view.dirty = true
            }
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
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL)
    }
    client.shutdown();
    Ok(())
}

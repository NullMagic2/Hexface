//! Session state is data only. Only the session manager may relaunch applications.
use super::*;
use crate::wm_session::*;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Checkpoint {
    path: Option<PathBuf>,
    pub(super) book: SessionBook,
    received: HashSet<(Window, u32, u64)>,
}
impl Checkpoint {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        let mut state = Self::default();
        if let Some(path) = path {
            match SessionBook::load(&path) {
                Ok(book) => state.book = book,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => {
                    eprintln!("Retaining unreadable WM checkpoint: {e}");
                    return state;
                }
            }
            state.path = Some(path);
        }
        state
    }
}
impl Manager {
    fn identity(&self, id: Window) -> SessionIdentity {
        let text = |id: Window, p: Atom| -> String {
            self.conn
                .get_property(false, id, p, AtomEnum::ANY, 0, 4096)
                .ok()
                .and_then(|c| c.reply().ok())
                .filter(|v| v.format == 8 && v.bytes_after == 0)
                .and_then(|v| String::from_utf8(v.value).ok())
                .unwrap_or_default()
                .trim_end_matches('\0')
                .to_owned()
        };
        let mut client = text(id, self.a.SM_CLIENT_ID);
        if client.is_empty() {
            if let Some(&leader) = self.words(id, self.a.WM_CLIENT_LEADER).first() {
                client = text(leader, self.a.SM_CLIENT_ID);
            }
        }
        let class = text(id, AtomEnum::WM_CLASS.into());
        let (instance, class) = class.split_once('\0').unwrap_or(("", &class));
        let command = text(id, AtomEnum::WM_COMMAND.into());
        let mut title = text(id, self.a._NET_WM_NAME);
        if title.is_empty() {
            title = text(id, AtomEnum::WM_NAME.into())
        }
        SessionIdentity {
            client_id: (!client.is_empty()).then_some(client),
            role: text(id, self.a.WM_WINDOW_ROLE),
            instance: instance.into(),
            class: class.into(),
            title,
            command: if command.is_empty() {
                vec![]
            } else {
                command.split('\0').map(str::to_owned).collect()
            },
        }
    }
    fn capture(&self) -> Result<SessionBook> {
        let mut windows = Vec::new();
        for &id in &self.order {
            let c = self.clients[&id];
            let identity = self.identity(id);
            if !identity.valid() {
                continue;
            }
            let normal = c.normal.map_or(c.bounds, |r| r.client);
            let o = self.output(center(normal));
            let max = c.layout == Some(Layout::Maximize);
            windows.push(SessionWindow {
                identity,
                normal,
                output: format!("{},{}", o.bounds.x(), o.bounds.y()),
                output_bounds: o.bounds,
                scale: o.scale,
                workspace: c.desktop,
                horizontal: max,
                vertical: max,
                fullscreen: c.fullscreen,
                minimized: c.hidden,
                shaded: false,
                above: false,
                below: false,
                snap: c.layout,
            });
        }
        let mut book = SessionBook::new(windows)?;
        book.current = self.desktop;
        Ok(book)
    }
    pub(super) fn restore_client(&mut self, id: Window) -> Result<()> {
        let identity = self.identity(id);
        let Some(w) = self.session.book.claim(&identity) else {
            return Ok(());
        };
        let outputs = self
            .outputs
            .iter()
            .map(|o| {
                (
                    format!("{},{}", o.bounds.x(), o.bounds.y()),
                    o.bounds,
                    o.scale,
                )
            })
            .collect::<Vec<_>>();
        let Some((i, b)) = restore_geometry(&w, &outputs) else {
            return Ok(());
        };
        let o = self.outputs[i];
        let c = self.clients.get_mut(&id).ok_or("Client disappeared")?;
        c.desktop = w.workspace.min(self.count - 1);
        c.hidden = w.minimized;
        let visible = !c.hidden && c.desktop == self.desktop;
        let frame = c.frame;
        self.place(id, fit(b, o.area))?;
        if let Some(layout) = w
            .snap
            .or((w.horizontal && w.vertical).then_some(Layout::Maximize))
        {
            self.snap(id, Some(layout), layout.region(o.area)?)?;
        }
        if w.fullscreen {
            self.set_fullscreen(id, true)?;
        }
        if visible {
            self.conn.map_window(frame)?;
        } else {
            self.conn.unmap_window(frame)?;
        }
        Ok(())
    }
    fn transfer(&mut self, id: Window, op: u32, nonce: u32) -> Result<usize> {
        let x = self.displays.as_mut().ok_or("No WM property connection")?;
        let window = x.peer_window(id)?;
        let mut transfer = read_transfer(x, window)?;
        if transfer.nonce != nonce {
            return Err("Invalid layout receipt".into());
        }
        let key = (id, nonce, transfer.generation);
        if !self.session.received.contains(&key) {
            if self.session.received.len() >= 1024 {
                return Err("Layout receipt limit".into());
            }
            if op == SNAPSHOT {
                transfer.book = Some(self.capture()?);
            } else {
                self.session.book = transfer.book.clone().unwrap_or_default();
                self.workspace(self.session.book.current.min(self.count - 1))?;
                for id in self.order.clone() {
                    self.restore_client(id)?;
                }
            }
            self.session.received.insert(key);
        }
        let x = self.displays.as_mut().ok_or("Disconnected WM")?;
        write_transfer(x, window, &transfer)?;
        // Complete the write on this connection before acknowledging on the event socket.
        read_transfer(x, window)?;
        Ok(transfer.book.map_or(0, |b| b.windows.len()))
    }
    pub(super) fn session_message(&mut self, [version, op, nonce, id, _]: [u32; 5]) -> Result<()> {
        if version != VERSION || nonce == 0 {
            return Ok(());
        }
        let result = match op {
            QUERY => Ok(self.session.book.windows.len()),
            SAVE => self.capture().and_then(|book| {
                book.save(
                    self.session
                        .path
                        .as_deref()
                        .ok_or("WM checkpoint unavailable")?,
                )?;
                Ok(book.windows.len())
            }),
            SNAPSHOT | RESTORE if id != 0 && id != self.root => self.transfer(id, op, nonce),
            _ => return Ok(()),
        };
        let (status, count) = match result {
            Ok(n) => (0, n as u32),
            Err(e) => {
                eprintln!("WM checkpoint: {e}");
                (1, 0)
            }
        };
        let reply = [VERSION, nonce, status, count, self.support];
        if matches!(op, SAVE | QUERY) {
            self.card(self.root, self.a._HEXFACE_WM_SESSION_RECEIPT, &reply)?;
        }
        if id != 0 {
            self.card(id, self.a._HEXFACE_WM_SESSION_RECEIPT, &reply)?;
        }
        Ok(())
    }
}

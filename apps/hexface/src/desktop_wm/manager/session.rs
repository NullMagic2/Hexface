//! Module: hexface.desktop_wm.session
//! Purpose: Connect session identities and durable checkpoints to live native WM policy.
//! Created: 2026-12-08
//! Architecture: Session records hold data only. Current capabilities, size constraints,
//! output density, workareas and group policy remain authoritative during restore.
use super::*;
use crate::wm_session::{SessionBook, SessionIdentity, SessionWindow};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct SessionState {
    pub(super) path: Option<PathBuf>,
    book: SessionBook,
    read_failed: bool,
    managed: bool,
    receipts: BTreeSet<(u32, u32, u64)>,
    pub(super) candidates: BTreeMap<u32, Instant>,
}

impl SessionState {
    pub(super) fn book_count(&self) -> usize {
        self.book.windows.len()
    }
}

impl DesktopWindowManager {
    pub fn set_session_path(&mut self, path: PathBuf) -> DesktopWmResult<()> {
        let (book, read_failed) = match SessionBook::load(&path) {
            Ok(b) => (b, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (SessionBook::default(), false),
            Err(e) => {
                eprintln!("Hexface retained invalid WM session file: {e}");
                (SessionBook::default(), true)
            }
        };
        self.session = SessionState {
            path: Some(path),
            book,
            read_failed,
            managed: false,
            receipts: BTreeSet::new(),
            candidates: BTreeMap::new(),
        };
        if self.clients.is_empty() {
            self.workspace = self.session.book.current.min(self.workspace_count - 1);
            self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
        }
        for id in self.mapping_order.clone() {
            let identity = match self.session_identity(id) {
                Ok(v) => v,
                Err(e) if !self.connection.is_closed() => {
                    eprintln!("Hexface session skipped disappearing client: {e}");
                    continue;
                }
                Err(e) => return Err(e),
            };
            let _ = self.session.book.claim(&identity);
        }
        Ok(())
    }

    pub fn prepare_managed_session(&mut self) -> DesktopWmResult<()> {
        self.session = SessionState {
            managed: true,
            ..Default::default()
        };
        Ok(())
    }

    fn arm_session_book(&mut self, book: SessionBook) -> DesktopWmResult<()> {
        self.session.book = book;
        self.session.managed = true;
        self.session.path = None;
        self.session.candidates.clear();
        if self.clients.is_empty() {
            self.workspace = self.session.book.current.min(self.workspace_count - 1);
            self.root_words(b"_NET_CURRENT_DESKTOP", b"CARDINAL", vec![self.workspace])?;
        }
        for id in self.mapping_order.clone() {
            if let Ok(identity) = self.session_identity(id) {
                let _ = self.session.book.claim(&identity);
            }
        }
        Ok(())
    }

    pub(super) fn session_bridge(&mut self, words: [u32; 5]) -> DesktopWmResult<()> {
        use crate::wm_session::*;
        if words[3] == 0 || words[2] == 0 {
            return Ok(());
        }
        let requestor = self.connection.peer_window(words[3])?;
        let result = (|| -> DesktopWmResult<WmTransfer> {
            let mut transfer = read_transfer(&mut self.connection, requestor)?;
            if transfer.nonce != words[2] {
                return Err("WM transfer nonce mismatch".into());
            }
            if !self
                .session
                .receipts
                .contains(&(words[3], words[2], transfer.generation))
            {
                if self.session.receipts.len() >= 1024 {
                    return Err("WM transfer receipt budget".into());
                }
                if words[1] == SNAPSHOT {
                    transfer.book = Some(self.capture_session_book()?);
                } else {
                    self.arm_session_book(transfer.book.clone().unwrap_or_default())?;
                }
                self.session
                    .receipts
                    .insert((words[3], words[2], transfer.generation));
            }
            write_transfer(&mut self.connection, requestor, &transfer)?;
            Ok(transfer)
        })();
        let (status, count) = match result {
            Ok(transfer) => (0, transfer.book.map_or(0, |b| b.windows.len()) as u32),
            Err(error) => {
                eprintln!("Hexface WM layout handoff: {error}");
                (1, 0)
            }
        };
        self.set_words(
            requestor,
            SESSION_RECEIPT,
            b"CARDINAL",
            &[VERSION, words[2], status, count, self.check.id()],
        )?;
        Ok(())
    }

    fn session_text(&mut self, window: X11PeerWindow, name: &[u8]) -> DesktopWmResult<Vec<u8>> {
        let atom = self.atom(name)?;
        let kind = self.atom(b"STRING")?;
        let p = self
            .connection
            .get_property(window, atom, Some(kind), 0, 4096, false)?;
        Ok(p.data
            .filter(|d| d.format() == 8 && p.bytes_after == 0 && p.property_type == Some(kind))
            .map(|d| d.encoded().to_vec())
            .unwrap_or_default())
    }

    fn session_identity(&mut self, id: u32) -> DesktopWmResult<SessionIdentity> {
        let w = self.clients[&id].window;
        let class = self.session_text(w, b"WM_CLASS")?;
        let fields = class.split(|b| *b == 0).collect::<Vec<_>>();
        let text = |v: &[u8]| String::from_utf8(v.to_vec()).unwrap_or_default();
        let instance = fields.first().map_or(String::new(), |v| text(v));
        let class = fields.get(1).map_or(String::new(), |v| text(v));
        let mut client = self.session_text(w, b"SM_CLIENT_ID")?;
        if client.is_empty() {
            if let Some(leader) = self
                .words(w, b"WM_CLIENT_LEADER", b"WINDOW")?
                .first()
                .copied()
                .filter(|id| *id != w.id())
            {
                if let Ok(p) = self.connection.peer_window(leader) {
                    client = self.session_text(p, b"SM_CLIENT_ID").unwrap_or_default();
                }
            }
        }
        let role = self.session_text(w, b"WM_WINDOW_ROLE")?;
        let command = self.session_text(w, b"WM_COMMAND")?;
        Ok(SessionIdentity {
            client_id: (!client.is_empty())
                .then(|| text(client.strip_suffix(&[0]).unwrap_or(&client))),
            role: text(role.strip_suffix(&[0]).unwrap_or(&role)),
            instance,
            class,
            title: self.clients[&id].title.clone(),
            command: if command.is_empty() {
                Vec::new()
            } else {
                command
                    .strip_suffix(&[0])
                    .unwrap_or(&command)
                    .split(|v| *v == 0)
                    .map(text)
                    .collect()
            },
        })
    }

    pub(super) fn save_session(&mut self, explicit: bool) -> DesktopWmResult<usize> {
        let Some(path) = self.session.path.clone() else {
            return Err("No WM session path configured".into());
        };
        if self.session.read_failed && !explicit {
            return Ok(0);
        }
        let book = self.capture_session_book()?;
        let count = book.windows.len();
        book.save(&path)?;
        self.session.read_failed = false;
        Ok(count)
    }

    fn capture_session_book(&mut self) -> DesktopWmResult<SessionBook> {
        let mut windows = Vec::new();
        for id in self.mapping_order.clone() {
            let c = &self.clients[&id];
            if c.dock || c.desktop {
                continue;
            }
            let identity = match self.session_identity(id) {
                Ok(v) => v,
                Err(e) if !self.connection.is_closed() => {
                    eprintln!("Hexface session skipped disappearing client: {e}");
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !identity.valid() {
                continue;
            }
            let c = &self.clients[&id];
            let output = self.output_for(c.normal);
            let state = |name: &[u8]| {
                self.atoms
                    .get(name)
                    .is_some_and(|a| c.states.contains(&a.id()))
            };
            windows.push(SessionWindow {
                identity,
                normal: c.snap_restore.map_or(c.normal, |s| s.client),
                output: output.name,
                output_bounds: output.bounds,
                scale: c.snap_restore.map_or(c.normal_scale, |s| s.scale),
                workspace: c.workspace,
                horizontal: c.horizontal,
                vertical: c.vertical,
                fullscreen: c.fullscreen,
                minimized: c.minimized,
                shaded: state(b"_NET_WM_STATE_SHADED"),
                above: state(b"_NET_WM_STATE_ABOVE"),
                below: state(b"_NET_WM_STATE_BELOW"),
                snap: self
                    .snapping
                    .placement(id)
                    .or(c.fullscreen_snap)
                    .and_then(|s| s.layout),
            });
        }
        let mut book = SessionBook::new(windows)?;
        book.current = self.workspace;
        Ok(book)
    }

    pub(super) fn restore_session_client(
        &mut self,
        id: u32,
        eligible: bool,
    ) -> DesktopWmResult<()> {
        if (self.session.path.is_none() && !self.session.managed)
            || self.clients[&id].dock
            || self.clients[&id].desktop
        {
            return Ok(());
        }
        if eligible {
            self.session
                .candidates
                .entry(id)
                .or_insert_with(Instant::now);
        }
        let identity = self.session_identity(id)?;
        let Some(saved) = self.session.book.claim(&identity) else {
            return Ok(());
        };
        self.session.candidates.remove(&id);
        if !eligible {
            return Ok(());
        }
        let outputs = self
            .outputs
            .iter()
            .map(|o| (o.name.clone(), o.bounds, o.scale))
            .collect::<Vec<_>>();
        let Some((index, wanted)) = crate::wm_session::restore_geometry(&saved, &outputs) else {
            return Ok(());
        };
        let output = self.outputs[index].clone();
        let extents = self.frame_extents(&output, self.clients[&id].decorated, false);
        let constraints = self.clients[&id].hints.snap_constraints();
        let Some(size) = crate::window_geometry::legal_size(
            constraints,
            DesktopSnapSize {
                width: wanted.width(),
                height: wanted.height(),
            },
            DesktopSnapSize {
                width: u32::from(u16::MAX).saturating_sub(extents.left + extents.right),
                height: u32::from(u16::MAX).saturating_sub(extents.top + extents.bottom),
            },
        ) else {
            return Ok(());
        };
        let bounds = extents.inner(crate::window_placement::keep_visible(
            extents.outer(rect(wanted.x(), wanted.y(), size.width, size.height)),
            self.area_for(&output),
        ));
        let shade = self.atom(b"_NET_WM_STATE_SHADED")?.id();
        let above = self.atom(b"_NET_WM_STATE_ABOVE")?.id();
        let below = self.atom(b"_NET_WM_STATE_BELOW")?.id();
        let c = self.clients.get_mut(&id).unwrap();
        c.bounds = bounds;
        c.normal = bounds;
        c.extents = extents;
        c.normal_scale = output.scale;
        c.scale = output.scale;
        c.output = output.name.clone();
        c.workspace = if saved.workspace == ALL_WORKSPACES {
            ALL_WORKSPACES
        } else {
            saved.workspace.min(self.workspace_count - 1)
        };
        c.minimized = saved.minimized && c.functions.minimize;
        c.horizontal = saved.horizontal && c.functions.maximize;
        c.vertical = saved.vertical && c.functions.maximize;
        c.fullscreen = saved.fullscreen && c.functions.maximize;
        c.fullscreen_monitors = None;
        for (atom, enabled) in [
            (shade, saved.shaded && c.decorated && !c.fullscreen),
            (above, saved.above),
            (below, saved.below),
        ] {
            if enabled {
                c.states.insert(atom);
            } else {
                c.states.remove(&atom);
            }
        }
        self.set_words(
            self.clients[&id].window,
            b"_NET_WM_DESKTOP",
            b"CARDINAL",
            &[self.clients[&id].workspace],
        )?;
        let horizontal = self.clients[&id].horizontal;
        let vertical = self.clients[&id].vertical;
        let fullscreen = self.clients[&id].fullscreen;
        {
            let c = self.clients.get_mut(&id).unwrap();
            c.horizontal = false;
            c.vertical = false;
            c.fullscreen = false;
        }
        if let Some(layout) = saved.snap {
            if self.clients[&id].functions.resize {
                let target = self.layout_target(
                    id,
                    layout,
                    DesktopSnapPoint {
                        x: output.bounds.x(),
                        y: output.bounds.y(),
                    },
                )?;
                self.set_snap_placement(id, target, &output);
                if fullscreen {
                    self.clients.get_mut(&id).unwrap().fullscreen_snap = Some(target);
                    self.snapping.clear(id);
                }
            }
        }
        {
            let c = self.clients.get_mut(&id).unwrap();
            c.horizontal = horizontal;
            c.vertical = vertical;
            c.fullscreen = fullscreen;
        }

        Ok(())
    }
    pub(super) fn retry_session_identity(&mut self, id: u32, atom: u32) -> DesktopWmResult<bool> {
        if !self
            .session
            .candidates
            .get(&id)
            .is_some_and(|time| time.elapsed() < Duration::from_secs(3))
        {
            return Ok(false);
        }
        for name in [
            b"SM_CLIENT_ID".as_slice(),
            b"WM_CLIENT_LEADER",
            b"WM_CLASS",
            b"WM_WINDOW_ROLE",
            b"WM_COMMAND",
        ] {
            if atom == self.atom(name)?.id() {
                self.restore_session_client(id, true)?;
                self.rebuild_relationships(false)?;
                self.arrange(id)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

//! Opt-in CLIPBOARD_MANAGER. The manager owns a control window. HexTk's
//! selection worker continues to serve the saved offer and pump INCR independently.
use super::*;
use hextk::{
    MainContext,
    selection_data::SelectionFormat,
    x11::*,
    x11_selection::{X11SelectionOperation as Op, X11SelectionReply as Reply, *},
};
use std::sync::Arc;
const MAX_TARGETS: u32 = 128;
const TOTAL: usize = 8 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(5);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Persistence {
    X11SaveTargets,
    WaylandRequiresCompositor,
}
pub fn capability(wayland: bool) -> Persistence {
    if wayland {
        Persistence::WaylandRequiresCompositor
    } else {
        Persistence::X11SaveTargets
    }
}
fn error(e: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{e:?}"))
}
fn connection(display: &str) -> Result<(X11Connection, X11Window), X11Error> {
    let mut x = X11Connection::connect(
        X11Display::parse(display)?,
        hextk::toolkit_init::xauthority_cookie(display).as_ref(),
        Duration::from_secs(2),
    )?;
    let (w, _) = x.create_window(
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        },
        X11EventMask::PROPERTY_CHANGED,
    )?;
    Ok((x, w))
}
fn atom(x: &mut X11Connection, name: &str) -> io::Result<X11Atom> {
    x.intern_atom(
        &X11AtomName::new(name.as_bytes().to_vec()).map_err(error)?,
        false,
    )
    .map_err(error)?
    .ok_or_else(|| invalid("missing X atom"))
}
struct Worker(X11SelectionWorker);
impl Worker {
    fn new(display: &str) -> io::Result<Self> {
        let display = display.to_owned();
        Ok(Self(
            X11SelectionWorker::with_factory(move || {
                let (x, w) = connection(&display)?;
                X11SelectionSession::new(x, w)
            })
            .map_err(error)?,
        ))
    }
    fn run(&self, op: Op) -> io::Result<Reply> {
        MainContext::new()
            .wait_future(
                self.0.submit(op).map_err(error)?,
                BUDGET + Duration::from_secs(2),
            )
            .map_err(error)?
            .map_err(error)
    }
    fn time(&self) -> io::Result<u32> {
        match self.run(Op::ServerTime)? {
            Reply::ServerTime(t) if t != 0 => Ok(t),
            _ => Err(invalid("X server time")),
        }
    }
    fn intern(&self, name: &[u8]) -> io::Result<X11Atom> {
        match self.run(Op::InternAtom(
            X11AtomName::new(name.to_vec()).map_err(error)?,
        ))? {
            Reply::Atom(a) => Ok(a),
            _ => Err(invalid("atom reply")),
        }
    }
    fn read(
        &self,
        target: X11Atom,
        time_ms: u32,
        deadline: Instant,
    ) -> io::Result<X11SelectionValue> {
        let selection = self.intern(b"CLIPBOARD")?;
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        match self.run(Op::Read {
            selection,
            target,
            time_ms,
            timeout,
        })? {
            Reply::Value(v) => Ok(v),
            _ => Err(invalid("selection reply")),
        }
    }
    fn claim(&self, offer: X11SelectionOffer, time_ms: u32) -> io::Result<()> {
        let selection = self.intern(b"CLIPBOARD")?;
        match self.run(Op::Claim {
            selection,
            offer: Arc::new(offer),
            time_ms,
        })? {
            Reply::Claimed(report) if report.confirmed => Ok(()),
            _ => Err(invalid("selection claim refused")),
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.run(Op::Close);
    }
}
pub struct Manager {
    display: String,
    x: X11Connection,
    window: X11Window,
    worker: Worker,
    manager: X11Atom,
    clipboard: X11Atom,
    targets: X11Atom,
    timestamp: X11Atom,
    save: X11Atom,
    atoms: X11Atom,
    integer: X11Atom,
    since: u32,
    last_collection: Instant,
}
impl Manager {
    pub fn start_x11(display: &str) -> io::Result<Self> {
        let (mut x, window) = connection(display).map_err(error)?;
        let manager = atom(&mut x, "CLIPBOARD_MANAGER")?;
        let worker = Worker::new(display)?;
        let since = worker.time()?;
        if x.get_selection_owner(manager)
            .map_err(error)?
            .window
            .is_some()
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        x.set_selection_owner(manager, Some(window), since)
            .map_err(error)?;
        let mut service = Self {
            display: display.to_owned(),
            manager,
            clipboard: atom(&mut x, "CLIPBOARD")?,
            targets: atom(&mut x, "TARGETS")?,
            timestamp: atom(&mut x, "TIMESTAMP")?,
            save: atom(&mut x, "SAVE_TARGETS")?,
            atoms: atom(&mut x, "ATOM")?,
            integer: atom(&mut x, "INTEGER")?,
            since,
            x,
            window,
            worker,
            last_collection: Instant::now(),
        };
        service.verify()?;
        Ok(service)
    }
    fn verify(&mut self) -> io::Result<()> {
        if self
            .x
            .get_selection_owner(self.manager)
            .map_err(error)?
            .window
            .map(|w| w.id())
            != Some(self.window.id())
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }
    fn current(&mut self) -> io::Result<X11PeerWindow> {
        self.x
            .get_selection_owner(self.clipboard)
            .map_err(error)?
            .window
            .ok_or(io::ErrorKind::NotFound.into())
    }
    fn collect(
        &mut self,
        peer: X11PeerWindow,
        property: Option<X11Atom>,
        requested: u32,
    ) -> io::Result<()> {
        // Use a fresh requestor for each transfer. An abandoned INCR sender
        // can continue writing to the old window until it observes destruction.
        let candidate = Worker::new(&self.display)?;
        let deadline = Instant::now() + BUDGET;
        // Preserve the request timestamp. A later ownership change must
        // cause the server to reject this claim, even on a reused window.
        let time = if requested == 0 {
            candidate.time()?
        } else {
            requested
        };
        let source = self.current()?;
        let mut list = None;
        if let Some(p) = property {
            let reply = self
                .x
                .get_property(peer, p, None, 0, MAX_TARGETS, false)
                .map_err(error)?;
            if reply.property_type.is_some() {
                if reply.property_type != Some(self.atoms)
                    || reply.format != 32
                    || reply.bytes_after != 0
                {
                    return Err(invalid("invalid SAVE_TARGETS list"));
                }
                list = Some(
                    reply
                        .data
                        .ok_or_else(|| invalid("absent target list"))?
                        .encoded()
                        .to_vec(),
                );
            }
        }
        let raw = match list {
            Some(raw) => raw,
            None => {
                let v = candidate.read(candidate.intern(b"TARGETS")?, time, deadline)?;
                if v.property_type.id() != self.atoms.id() || v.format != 32 {
                    return Err(invalid("TARGETS type"));
                }
                v.bytes
            }
        };
        if raw.len() > MAX_TARGETS as usize * 4 || raw.len() % 4 != 0 {
            return Err(invalid("TARGETS size"));
        }
        let mut saved = Vec::new();
        let mut total = 0;
        for bytes in raw.chunks_exact(4) {
            let id = u32::from_le_bytes(bytes.try_into().unwrap());
            if saved
                .iter()
                .any(|v: &X11SelectionLargeTarget| v.target.id() == id)
            {
                continue;
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let Reply::AtomName(name) = candidate.run(Op::AtomNameId(id))? else {
                return Err(invalid("missing target name"));
            };
            if matches!(
                name.as_bytes(),
                b"TARGETS"
                    | b"TIMESTAMP"
                    | b"TARGET_SIZES"
                    | b"MULTIPLE"
                    | b"INCR"
                    | b"SAVE_TARGETS"
                    | b"DELETE"
                    | b"INSERT_PROPERTY"
                    | b"INSERT_SELECTION"
                    | b"PIXMAP"
                    | b"BITMAP"
                    | b"WINDOW"
                    | b"COLORMAP"
                    | b"DRAWABLE"
                    | b"NULL"
            ) {
                continue;
            }
            let target = candidate.intern(name.as_bytes())?;
            if self.current()? != source {
                return Err(invalid("clipboard owner changed"));
            }
            let v = candidate.read(target, time, deadline)?;
            total += v.bytes.len();
            if total > TOTAL {
                return Err(invalid("clipboard aggregate limit"));
            }
            let format = match v.format {
                8 => SelectionFormat::Bits8,
                16 => SelectionFormat::Bits16,
                32 => SelectionFormat::Bits32,
                _ => return Err(invalid("selection format")),
            };
            saved.push(X11SelectionLargeTarget {
                target,
                property_type: v.property_type,
                data: X11SelectionPayload::new(format, &v.bytes).map_err(error)?,
            });
        }
        if saved.is_empty() || self.current()? != source || Instant::now() >= deadline {
            return Err(invalid("clipboard transfer incomplete"));
        }
        self.verify()?;
        candidate.claim(X11SelectionOffer::new_large(saved).map_err(error)?, time)?;
        self.worker = candidate;
        Ok(())
    }
    fn answer(&mut self, r: X11SelectionRequestEvent) -> io::Result<()> {
        let peer = self.x.peer_window(r.requestor_window).map_err(error)?;
        let p = self
            .x
            .observed_atom(r.property.unwrap_or(r.target))
            .map_err(error)?;
        let success = if r.target == self.save.id() {
            self.collect(peer, r.property.map(|_| p), r.time_ms).is_ok()
        } else {
            let data = if r.target == self.targets.id() {
                Some((
                    self.atoms,
                    vec![self.targets.id(), self.timestamp.id(), self.save.id()],
                ))
            } else if r.target == self.timestamp.id() {
                Some((self.integer, vec![self.since]))
            } else {
                None
            };
            if let Some((kind, words)) = data {
                self.x
                    .change_peer_property(
                        peer,
                        p,
                        kind,
                        &X11PropertyData::from_words(words).map_err(error)?,
                    )
                    .is_ok()
            } else {
                false
            }
        };
        self.x
            .send_selection_notify(
                peer,
                X11SelectionNotifyEvent {
                    time_ms: r.time_ms,
                    requestor_window: r.requestor_window,
                    selection: r.selection,
                    target: r.target,
                    property: success.then_some(p.id()),
                },
            )
            .map_err(error)?;
        Ok(())
    }
    /// Pump on a dedicated thread. False means a new manager took ownership.
    pub fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        if self.last_collection.elapsed() >= Duration::from_millis(200) {
            self.worker.run(Op::Sends)?;
            self.last_collection = Instant::now()
        }
        if let Some(X11ServerMessage::Event(event)) = self.x.poll_message(timeout).map_err(error)? {
            if !event.synthetic {
                match event.kind {
                    X11EventKind::SelectionCleared { selection, .. }
                        if selection == self.manager.id() =>
                    {
                        return Ok(false);
                    }
                    X11EventKind::SelectionRequested(r)
                        if r.selection == self.manager.id()
                            && r.owner_window == self.window.id() =>
                    {
                        self.answer(r)?
                    }
                    _ => (),
                }
            }
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests;

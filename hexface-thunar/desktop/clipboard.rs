//! Module: hexface.hex_desktop.clipboard
//! Purpose: Publish source file formats and qualify native clipboard paste receipts.
//! Created: 2026-12-10
//! Architecture: Installed SDK clipboard/selection services own transport; this module owns
//! immutable local entries, owner fences, bounded asynchronous reads and cut lifetime.
use super::{file_actions::Target, transfers};
use crate::{
    application::ApplicationRuntime,
    clipboard::{Clipboard, ClipboardGet, ClipboardOwner, ClipboardRuntime, X11ClipboardBackend},
    gdk_desktop::GdkNativeDisplay,
    selection_data::{SelectionData, SelectionFormat, SelectionTarget},
    x11::{X11AtomName, X11DesktopOperation, X11DesktopResult},
    x11_worker::{X11Operation as Op, X11OperationResult as R, X11Worker},
};
use std::{
    cell::Cell,
    future::Future,
    io,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};
pub const COPIED: &str = "x-special/gnome-copied-files";
pub const URI_LIST: &str = "text/uri-list";
pub const UTF8: &str = "UTF8_STRING";
pub const MAX_BYTES: usize = 1024 * 1024;
pub const NATIVE_TIMEOUT: Duration = Duration::from_millis(750);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub cut: bool,
    pub uris: Vec<String>,
}
pub fn parse(bytes: &[u8]) -> io::Result<Contents> {
    if bytes.len() > MAX_BYTES || bytes.contains(&0) {
        return Err(bad("Clipboard byte bound/NUL"));
    }
    let text = std::str::from_utf8(bytes).map_err(bad)?;
    let (prefix, list) = text
        .split_once('\n')
        .ok_or_else(|| bad("Missing copied-files header"))?;
    let cut = if prefix.eq_ignore_ascii_case("cut") {
        true
    } else if prefix.eq_ignore_ascii_case("copy") {
        false
    } else {
        return Err(bad("Unsupported copied-files header"));
    };
    let uris = super::dnd::decode_uris(list.as_bytes())?;
    Ok(Contents { cut, uris })
}
#[derive(Clone, Debug)]
pub struct Offer {
    pub contents: Contents,
    pub targets: Vec<Target>,
}
impl Offer {
    pub fn new(targets: Vec<Target>, cut: bool) -> io::Result<Self> {
        if targets.is_empty() || targets.len() > transfers::MAX_FILES {
            return Err(bad("Clipboard selection bound"));
        }
        let o = Self {
            contents: Contents {
                cut,
                uris: targets.iter().map(|t| t.uri.clone()).collect(),
            },
            targets,
        };
        o.current()?;
        parse(&o.representation(COPIED)?)?;
        for target in [URI_LIST, UTF8] {
            if o.representation(target)?.len() > MAX_BYTES {
                return Err(bad("Clipboard representation bound"));
            }
        }
        Ok(o)
    }
    pub fn current(&self) -> io::Result<()> {
        for t in &self.targets {
            transfers::entry_current(t, self.contents.cut)?;
        }
        Ok(())
    }
    pub fn representation(&self, target: &str) -> io::Result<Vec<u8>> {
        match target {
            COPIED => Ok(format!(
                "{}\n{}",
                if self.contents.cut { "cut" } else { "copy" },
                self.contents.uris.join("\n")
            )
            .into_bytes()),
            URI_LIST => Ok(format!("{}\r\n", self.contents.uris.join("\r\n")).into_bytes()),
            UTF8 => Ok(self
                .targets
                .iter()
                .map(|t| {
                    t.path
                        .as_ref()
                        .and_then(|p| p.to_str())
                        .ok_or_else(|| bad("Clipboard text encoding"))
                })
                .collect::<io::Result<Vec<_>>>()?
                .join("\n")
                .into_bytes()),
            _ => Err(bad("Unsupported clipboard target")),
        }
    }
}
/// The best format for copied files among those offered.
fn file_target(offered: &[SelectionTarget]) -> Option<SelectionTarget> {
    [COPIED, URI_LIST]
        .into_iter()
        .find_map(|name| offered.iter().find(|target| target.name() == name))
        .cloned()
}

pub async fn owner(worker: &X11Worker) -> io::Result<Option<u32>> {
    let op = Op::Desktop(X11DesktopOperation::SelectionOwner {
        name: X11AtomName::new(b"CLIPBOARD".to_vec()).map_err(bad)?,
    });
    match worker
        .submit(op)
        .map_err(|e| bad(e.error))?
        .await
        .map_err(bad)?
    {
        R::Desktop(X11DesktopResult::SelectionOwner(o)) => Ok(o.map(|w| w.id())),
        _ => Err(bad("Clipboard owner reply")),
    }
}
#[derive(Clone, Debug)]
pub struct Paste {
    pub owner: u32,
    pub contents: Contents,
    pub owned: Option<Vec<Target>>,
}
enum Finished {
    Probe(Option<u32>, bool),
    Claim(u32, Offer, ClipboardOwner),
    Read(u32, Contents),
    Clear,
}
type Pending = Pin<Box<dyn Future<Output = io::Result<Finished>>>>;
pub struct Runtime {
    clipboard: Option<Clipboard>,
    worker: X11Worker,
    selection_worker: Option<crate::x11_selection::X11SelectionWorker>,
    observed_owner: Rc<Cell<Option<u32>>>,
    pending: Option<Pending>,
    started: Instant,
    last_probe: Instant,
    pub owner: Option<u32>,
    pub can_paste: bool,
    owned: Option<(u32, Offer)>,
    pub error: Option<String>,
    provider: Option<ClipboardOwner>,
    probe: bool,
}
impl Runtime {
    pub fn new(runtime: &ApplicationRuntime, display: &GdkNativeDisplay) -> Self {
        // Keep an owned receive handle so a UI timeout also retires the native transfer.
        // Dropping the SDK ClipboardFuture alone does not cancel its submitted Read.
        let selection_worker = (|| {
            let address = crate::x11::X11Display::parse(display.get_name()).ok()?;
            let cookie = crate::toolkit_init::xauthority_cookie(display.get_name());
            crate::x11_selection::X11SelectionWorker::with_factory(move || {
                let mut c =
                    crate::x11::X11Connection::connect(address, cookie.as_ref(), NATIVE_TIMEOUT)?;
                let (w, _) = c.create_window(
                    crate::x11::X11WindowGeometry {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    },
                    crate::x11::X11EventMask::PROPERTY_CHANGED,
                )?;
                crate::x11_selection::X11SelectionSession::new(c, w)
            })
            .ok()
        })();
        let clipboard = selection_worker.as_ref().and_then(|worker| {
            let backend =
                X11ClipboardBackend::new(runtime.context(), worker.clone(), Rc::new(|| 0));
            ClipboardRuntime::new(runtime.context(), Rc::new(backend))
                .get_default(&display.identity())
                .ok()
        });
        Self {
            clipboard,
            selection_worker,
            worker: display.worker(),
            observed_owner: Rc::new(Cell::new(None)),
            pending: None,
            started: Instant::now(),
            last_probe: Instant::now() - Duration::from_secs(1),
            owner: None,
            can_paste: false,
            owned: None,
            error: None,
            provider: None,
            probe: false,
        }
    }
    pub fn available(&self) -> bool {
        self.clipboard.is_some() && (self.pending.is_none() || self.probe)
    }
    fn start(&mut self, f: Pending) -> io::Result<()> {
        if self.pending.is_some() && !self.probe {
            return Err(bad("Clipboard request in progress"));
        }
        if self.pending.is_some() {
            self.abort_receive();
            self.pending = None;
        }
        self.probe = false;
        self.started = Instant::now();
        self.pending = Some(f);
        self.error = None;
        Ok(())
    }
    pub fn offer(&mut self, offer: Offer) -> io::Result<()> {
        let c = self
            .clipboard
            .clone()
            .ok_or_else(|| bad("Clipboard transport unavailable"))?;
        let worker = self.worker.clone();
        self.start(Box::pin(async move {
            offer.current()?;
            let handle = ClipboardOwner::new(offer.clone());
            let provider = offer.clone();
            let get: ClipboardGet = Rc::new(move |c, t, _| {
                provider
                    .current()
                    .map_err(|e| crate::ToolkitError::message(crate::ErrorDomain::Native, crate::ErrorKind::InvalidText, format!("clipboard: codec: {e}")))?;
                let bytes = provider
                    .representation(t.name())
                    .map_err(|e| crate::ToolkitError::message(crate::ErrorDomain::Native, crate::ErrorKind::InvalidText, format!("clipboard: codec: {e}")))?;
                let mut d = SelectionData::new(c.get_selection(), t.clone());
                d.set(t.clone(), SelectionFormat::Bits8, &bytes);
                Ok(d)
            });
            let targets = [URI_LIST, COPIED, UTF8]
                .into_iter()
                .map(SelectionTarget::new)
                .collect::<Result<Vec<_>, _>>()
                .map_err(bad)?;
            if !c
                .set_with_owner(targets, get, None, &handle)
                .await
                .map_err(bad)?
            {
                return Err(bad("Clipboard claim refused"));
            }
            // File cuts are deliberately not offered to a clipboard manager for persistence.
            let o = owner(&worker)
                .await?
                .ok_or_else(|| bad("Clipboard claim lost"))?;
            if !c.request_owner().await.map_err(bad)?.is_some_and(|h| {
                h.downcast_ref::<Offer>()
                    .is_some_and(|v| v.contents == offer.contents)
            }) {
                return Err(bad("Clipboard claim lost"));
            }
            Ok(Finished::Claim(o, offer, handle))
        }))
    }
    pub fn paste(&mut self) -> io::Result<()> {
        let c = self
            .clipboard
            .clone()
            .ok_or_else(|| bad("Clipboard unavailable"))?;
        let worker = self.worker.clone();
        self.start(Box::pin(async move {
            let o = owner(&worker)
                .await?
                .ok_or_else(|| bad("Clipboard has no owner"))?;
            let offered = c.request_targets().await.map_err(bad)?;
            let target = file_target(&offered).ok_or_else(|| bad("No files were copied"))?;
            let d = c.request_contents(target.clone()).await.map_err(bad)?;
            if d.format() != Some(SelectionFormat::Bits8) || d.data_type() != Some(&target) {
                return Err(bad("Malformed copied-files selection type"));
            }
            let bytes = d.data().ok_or_else(|| bad("Empty clipboard selection"))?;
            let contents = match target.name() {
                URI_LIST => Contents {
                    cut: false,
                    uris: super::dnd::decode_uris(bytes)?,
                },
                _ => parse(bytes)?,
            };
            if owner(&worker).await? != Some(o) {
                return Err(bad("Clipboard owner changed during paste"));
            }
            Ok(Finished::Read(o, contents))
        }))
    }
    pub fn consume_cut(&mut self, paste: &Paste) -> io::Result<()> {
        if !paste.contents.cut
            || !self
                .owned
                .as_ref()
                .is_some_and(|(o, v)| *o == paste.owner && v.contents == paste.contents)
        {
            return Ok(());
        }
        let c = self
            .clipboard
            .clone()
            .ok_or_else(|| bad("Clipboard unavailable"))?;
        let worker = self.worker.clone();
        let expected = paste.owner;
        self.start(Box::pin(async move {
            if owner(&worker).await? == Some(expected) {
                c.clear().await.map_err(bad)?;
            }
            Ok(Finished::Clear)
        }))
    }
    pub fn cut(&self, t: &Target) -> bool {
        self.owned.as_ref().is_some_and(|(owner, o)| {
            Some(*owner) == self.owner
                && o.contents.cut
                && o.targets
                    .iter()
                    .any(|a| a.uri == t.uri && a.stamp == t.stamp)
        })
    }
    fn abort_receive(&self) {
        if let Some(worker) = &self.selection_worker {
            let _ = worker.submit(crate::x11_selection::X11SelectionOperation::CancelReceive);
        }
    }
    pub fn cancel(&mut self) {
        self.pending = None;
        self.abort_receive();
        self.last_probe = Instant::now() - Duration::from_secs(1);
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        self.owned = None;
        self.provider = None;
        self.clipboard = None;
        self.selection_worker = None;
        self.can_paste = false;
    }
    pub fn tick(&mut self) -> Option<io::Result<Paste>> {
        if self.owner != self.observed_owner.get() {
            self.owner = self.observed_owner.get();
            self.can_paste = false;
            if self
                .owned
                .as_ref()
                .is_some_and(|(o, _)| Some(*o) != self.owner)
            {
                self.owned = None;
                self.provider = None;
            }
        }
        if self.pending.is_some() && self.started.elapsed() > REQUEST_TIMEOUT {
            self.pending = None;
            self.abort_receive();
            self.last_probe = Instant::now();
            self.error = Some("Clipboard request timed out".into());
            return Some(Err(bad(self.error.as_ref().unwrap())));
        }
        let ready = self.pending.as_mut().and_then(|f| {
            match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(r) => Some(r),
                Poll::Pending => None,
            }
        });
        if let Some(r) = ready {
            self.pending = None;
            self.last_probe = Instant::now();
            match r {
                Ok(Finished::Probe(owner, can_paste)) => {
                    self.owner = owner;
                    self.can_paste = can_paste;
                    if self.owned.as_ref().is_some_and(|(o, _)| Some(*o) != owner) {
                        self.owned = None;
                        self.provider = None;
                    }
                }
                Ok(Finished::Claim(owner, offer, provider)) => {
                    self.provider = Some(provider);
                    self.owner = Some(owner);
                    self.observed_owner.set(Some(owner));
                    self.can_paste = true;
                    self.owned = Some((owner, offer));
                }
                Ok(Finished::Read(owner, contents)) => {
                    let owned = self
                        .owned
                        .as_ref()
                        .filter(|(o, v)| *o == owner && v.contents == contents)
                        .map(|(_, v)| v.targets.clone());
                    return Some(Ok(Paste {
                        owner,
                        contents,
                        owned,
                    }));
                }
                Ok(Finished::Clear) => {
                    self.owned = None;
                    self.provider = None;
                    self.can_paste = false;
                    self.owner = None;
                    self.observed_owner.set(None);
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    return Some(Err(e));
                }
            }
        }
        if self.pending.is_none() && self.last_probe.elapsed() > PROBE_INTERVAL {
            if let Some(c) = self.clipboard.clone() {
                let worker = self.worker.clone();
                let old = self.owner;
                let observed = self.observed_owner.clone();
                let prior_error = self.error.clone();
                let _ = self.start(Box::pin(async move {
                    let o = owner(&worker).await?;
                    observed.set(o);
                    if o != old {
                        c.owner_change_default();
                    }
                    let targets = if o.is_some() {
                        c.request_targets().await.map_err(bad)?
                    } else {
                        vec![]
                    };
                    if owner(&worker).await? != o {
                        return Err(bad("Clipboard owner changed during target query"));
                    }
                    Ok(Finished::Probe(o, file_target(&targets).is_some()))
                }));
                self.probe = true;
                self.error = prior_error;
            }
        }
        None
    }
}

//! Per-process instance and session state. Native frontends stay on their owning thread.
use super::*;
use crate::clipboard::Clipboard;
use hexface_thunar::{
    integration::{self, Options, Request},
    service::{self, Service, Start},
};
use std::{
    collections::VecDeque,
    task::{Context, Waker},
};

const CLIPBOARD_CHECK: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Host {
    service: Option<Service>,
    snapshots: BTreeMap<u64, serde_json::Value>,
    requests: VecDeque<Request>,
    restore: bool,
    quit: bool,
    next: u64,
    /// Every window up to this registration has to close.
    closing: u64,
    /// Selections given to the clipboard, and whether each is still there.
    copied: Vec<(Clipboard, Rc<Cell<bool>>)>,
    asked: Option<Instant>,
}
thread_local! {static HOST:RefCell<Host>=RefCell::new(Host::default());}
pub(super) struct Registration(pub(super) u64);
impl Registration {
    pub fn new() -> Self {
        HOST.with_borrow_mut(|h| {
            h.next += 1;
            Self(h.next)
        })
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        files::storage::forget(self.0);
        let _ = HOST.try_with(|h| {
            h.borrow_mut().snapshots.remove(&self.0);
        });
    }
}
/// Remembers a selection. The flag turns false when another program copies something.
pub(super) fn copied(clipboard: Clipboard, current: Rc<Cell<bool>>) {
    HOST.with_borrow_mut(|h| h.copied.push((clipboard, current)));
}
/// Wayland tells that another program copied something only to those who ask for the owner.
pub(super) fn follow_clipboard() {
    HOST.with_borrow_mut(|h| {
        h.copied.retain(|(_, flag)| flag.get());
        if h.asked.is_some_and(|last| last.elapsed() < CLIPBOARD_CHECK) {
            return;
        }
        h.asked = Some(Instant::now());
        for (clipboard, _) in &h.copied {
            let _ = clipboard
                .request_owner()
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
        }
    });
}
/// Whether this process still has to answer programs that paste, although its windows are
/// closed. It gives the file service away, so the next window gets a process of its own.
pub(crate) fn serves_clipboard() -> bool {
    follow_clipboard();
    HOST.with_borrow_mut(|h| {
        h.copied.retain(|(_, flag)| flag.get());
        if h.copied.is_empty() || h.quit {
            return false;
        }
        h.service = None;
        true
    })
}
/// Closes the windows that are open now. The file service stays.
pub(super) fn close_all() {
    HOST.with_borrow_mut(|h| h.closing = h.next);
}

pub fn launch(o: Options, trash: bool) -> Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let request = Request {
        paths: o.paths.clone(),
        action: if trash {
            "bin"
        } else if o.bulk {
            "bulk"
        } else {
            "open"
        }
        .into(),
        token: std::env::var("XDG_ACTIVATION_TOKEN")
            .or_else(|_| std::env::var("DESKTOP_STARTUP_ID"))
            .unwrap_or_default(),
        hidden: o.hidden,
        window: o.window,
        destination: None,
    };
    let Start::Local(service) = service::start(&o, &request, home.clone())? else {
        return Ok(());
    };
    files::storage::init(service.is_some());
    let mut state = Host {
        service,
        restore: o.restore,
        ..Default::default()
    };
    if !request.paths.is_empty() {
        state.requests.push_back(request)
    }
    let start = Instant::now();
    let limit = o
        .host
        .chunks_exact(2)
        .find(|p| p[0] == "--duration")
        .map(|p| p[1].parse::<u64>())
        .transpose()?;
    loop {
        while !state.restore && state.requests.is_empty() && !state.quit {
            if !o.daemon || limit.is_some_and(|s| start.elapsed().as_secs() >= s) {
                return Ok(());
            }
            let Some(service) = state.service.as_mut() else {
                return Ok(());
            };
            state.requests.extend(service.poll(|| Ok(()))?);
            if state.requests.is_empty()
                && let Some(path) = files::storage::wake(&home)
            {
                state.requests.push_back(Request {
                    action: "open".into(),
                    paths: vec![path],
                    ..Default::default()
                });
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if state.quit || state.requests.front().is_some_and(|r| r.action == "quit") {
            return Ok(());
        }
        HOST.with(|h| h.replace(state));
        let mut host = o.host.clone();
        host.extend(["--files".into(), uri(&home)?]);
        let outcome = run_host(host.into_iter(), None);
        state = HOST.with(|h| h.take());
        outcome?;
        if !o.daemon || state.quit || limit.is_some() {
            return Ok(());
        }
    }
}
fn tabs(r: &Request, home: &Path, prefs: &Path) -> io::Result<Vec<Tab>> {
    let mut tabs = vec![];
    let mut groups = if matches!(
        r.action.as_str(),
        "copy" | "move" | "link" | "trash" | "bin" | "empty" | "prefs" | "file" | "folder"
    ) {
        vec![(
            r.destination
                .clone()
                .or_else(|| {
                    r.paths
                        .first()
                        .cloned()
                        .filter(|_| matches!(r.action.as_str(), "file" | "folder"))
                })
                .unwrap_or_else(|| home.into()),
            vec![],
        )]
    } else {
        r.groups()?
    };
    if groups.is_empty() {
        groups.push((home.into(), vec![]))
    }
    for (dir, names) in groups {
        let mut p = Pane::new(
            dir,
            r.hidden || names.iter().any(|s| s.to_string_lossy().starts_with('.')),
            prefs.into(),
        )?;
        p.reveal_names = names;
        tabs.push(Tab::single(p))
    }
    Ok(tabs)
}
impl View {
    pub(super) fn initial(
        path: PathBuf,
        hidden: bool,
        home: PathBuf,
        prefs: PathBuf,
    ) -> io::Result<Self> {
        if HOST.with_borrow_mut(|h| std::mem::take(&mut h.restore)) {
            let mut windows = VecDeque::new();
            let saved_dir = std::env::var_os("HEXFACE_WAYLAND_RESTORE")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| prefs.clone());
            for saved in integration::restore(&saved_dir)? {
                let mut work = saved.work;
                let mut v = Self::new(work.tabs.remove(0), home.clone(), prefs.clone());
                v.work.tabs.append(&mut work.tabs);
                v.work.active = work.active;
                v.other = saved.right;
                v.split_ratio = saved.ratio;
                let mut focus = saved.focus;
                // Legacy snapshots kept split panes inside individual tabs.
                for (i, t) in v.work.tabs.iter_mut().enumerate() {
                    if t.panes.len() == 2 {
                        let page = Tab::single(t.panes.remove(1));
                        if let Some(right) = &mut v.other {
                            if i == v.work.active {
                                right.active = right.tabs.len()
                            }
                            right.tabs.push(page)
                        } else {
                            v.other = Some(Workspace::new(page))
                        }
                        if i == v.work.active {
                            focus = t.active
                        }
                        t.active = 0;
                    }
                }
                v.focus_book(focus);
                v.side = saved.sidebar as u8;
                v.initial_size = saved.size;
                v.origin = saved.origin;
                v.sidebar_width = saved.sidebar_width.or(v.sidebar_width);
                windows.push_back(v)
            }
            let mut first = windows
                .pop_front()
                .ok_or_else(|| io::Error::other("No saved windows"))?;
            first.additional = windows;
            return Ok(first);
        }
        let r = HOST
            .with_borrow_mut(|h| h.requests.pop_front())
            .unwrap_or(Request {
                paths: vec![path],
                action: "open".into(),
                hidden,
                ..Default::default()
            });
        Self::requested(r, home, prefs)
    }
    fn requested(r: Request, home: PathBuf, prefs: PathBuf) -> io::Result<Self> {
        let mut all = tabs(&r, &home, &prefs)?;
        let mut view = Self::new(all.remove(0), home, prefs);
        view.work.tabs.extend(all);
        view.token = r.token.clone();
        if !matches!(r.action.as_str(), "open" | "items" | "folders") {
            view.remote(r)?
        }
        Ok(view)
    }
    pub(super) fn host_poll(&mut self) -> io::Result<()> {
        let mut incoming = vec![];
        let mut snap = integration::snapshot_books(
            self.book(0).unwrap(),
            self.book(1),
            self.focus_side,
            self.split_ratio,
            self.size,
            self.side.into(),
        )?;
        HOST.with_borrow_mut(|h| {
            snap["origin"] = serde_json::json!(self.origin);
            snap["sidebar_width"] = serde_json::json!(self.sidebar_width);
            if h.snapshots.get(&self.registration.0) != Some(&snap) {
                h.snapshots.insert(self.registration.0, snap);
                #[cfg(feature = "native-wayland")]
                if let Some(dir) = std::env::var_os("HEXFACE_WAYLAND_WINDOWS")
                    .map(PathBuf::from)
                    .filter(|d| d.is_absolute() && d.is_dir())
                {
                    let dir = dir.join(format!("thunar-{}", std::process::id()));
                    if let Err(e) = integration::save(&dir, &h.snapshots) {
                        eprintln!("Native window checkpoint: {e}")
                    }
                }
            }
            if let Some(service) = &mut h.service {
                match service.poll(|| integration::save(&self.prefs, &h.snapshots)) {
                    Ok(requests) => h.requests.extend(requests),
                    Err(e) => {
                        self.work.pane_mut().message = format!("File service disconnected: {e}");
                        self.dirty = true;
                        h.service = None
                    }
                }
            }
            while let Some(r) = h.requests.pop_front() {
                if r.action == "quit" {
                    h.quit = true;
                    break;
                }
                incoming.push(r)
            }
            if h.quit {
                self.work.tabs.clear()
            } else if self.registration.0 <= h.closing {
                self.window_action = Some(crate::WindowControlRequest::Close);
            }
        });
        if self.work.tabs.is_empty() {
            return Ok(());
        }
        for r in incoming {
            // One path can vanish between validation and dispatch. Keep
            // processing the other requests received during this poll.
            let result = if r.action == "open"
                && !r.window
                && r.token.is_empty()
                && !self.files.showing()
                && self.editor.is_none()
            {
                tabs(&r, &self.home, &self.prefs).map(|tabs| {
                    self.work.active = self.work.tabs.len();
                    self.work.tabs.extend(tabs);
                    self.dirty = true
                })
            } else {
                Self::requested(r, self.home.clone(), self.prefs.clone())
                    .map(|view| self.additional.push_back(view))
            };
            if let Err(e) = result {
                self.work.pane_mut().message = e.to_string();
                self.dirty = true
            }
        }
        Ok(())
    }
}

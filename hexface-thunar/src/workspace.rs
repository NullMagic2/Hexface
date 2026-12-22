//! Every pane owns its in-flight requests. Moving a tab transfers the receivers with it.
use super::*;
use crate::{
    navigation::{Task, search},
    view::{Layout, Selection},
};
use std::{
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};
#[derive(Clone, Debug)]
pub enum Route {
    Trash,
    Open(PathBuf),
    Network(String, bool),
    Reveal(PathBuf),
    Go(Action),
    Watch,
}
struct Snapshot {
    browser: Browser,
    layout: Layout,
    order: Vec<usize>,
}
// A bounded collection of first-visible identities, owned by this notebook pane.
#[derive(Clone)]
struct Position {
    remote: Option<String>,
    path: PathBuf,
    mode: view::Mode,
    first: Option<(OsString, Option<(u64, u64)>)>,
    top: usize,
    left: u32,
}
#[derive(Clone)]
pub(crate) struct Resume {
    pub top: usize,
    pub left: u32,
    pub first: Option<OsString>,
    pub mode: view::Mode,
    pub remote: Option<String>,
}
pub struct Pane {
    pub retry: Option<String>,
    pub uploads: Vec<jobs::Target>,
    pub left: u32,
    positions: Vec<Position>,
    pub(crate) resume: Option<Resume>,
    before_search: Option<(Selection, usize, u32, Layout)>,
    pub reveal_names: Vec<OsString>,
    pub path: PathBuf,
    pub hidden: bool,
    pub layout: Layout,
    pub selection: Selection,
    pub order: Vec<usize>,
    pub top: usize,
    pub trash_cursor: Option<PathBuf>,
    pub message: String,
    pub query: Option<String>,
    pub reveal_focus: bool,
    prefs: PathBuf,
    browser: Option<Browser>,
    loading: Option<(Route, Task<Snapshot>)>,
    checked: Instant,
    results: Vec<Entry>,
    searching: Option<Task<Vec<Entry>>>,
}
impl Pane {
    pub fn new(path: PathBuf, hidden: bool, prefs: PathBuf) -> io::Result<Self> {
        let mut p = Self {
            retry: None,
            uploads: vec![],
            reveal_names: vec![],
            path: path.clone(),
            hidden,
            prefs,
            browser: None,
            loading: None,
            checked: Instant::now(),
            layout: Layout::default(),
            selection: Selection::default(),
            order: vec![],
            top: 0,
            left: 0,
            resume: None,
            positions: vec![],
            before_search: None,
            trash_cursor: None,
            message: String::new(),
            query: None,
            results: vec![],
            searching: None,
            reveal_focus: false,
        };
        p.route(Route::Open(path))?;
        Ok(p)
    }
    pub fn duplicate(&self) -> io::Result<Self> {
        if let Some((r, _)) = &self.loading {
            if !matches!(r, Route::Watch) {
                let mut copy = Self::new(self.path.clone(), self.hidden, self.prefs.clone())?;
                if matches!(r, Route::Trash | Route::Network(..)) {
                    copy.route(r.clone())?
                }
                copy.resume = self.resume.clone();
                copy.uploads = self.uploads.clone();
                return Ok(copy);
            }
        }
        Ok(Self {
            retry: self.retry.clone(),
            uploads: self.uploads.clone(),
            reveal_names: self.reveal_names.clone(),
            path: self.path.clone(),
            hidden: self.hidden,
            prefs: self.prefs.clone(),
            browser: self.browser.clone(),
            loading: None,
            checked: Instant::now(),
            layout: self.layout.clone(),
            selection: if self.query.is_none() {
                self.selection.clone()
            } else {
                Selection::default()
            },
            order: self
                .browser
                .as_ref()
                .map(|b| self.layout.order(&b.folder.entries))
                .unwrap_or_default(),
            trash_cursor: self.trash_cursor.clone(),
            top: if self.query.is_some() { 0 } else { self.top },
            left: self.left,
            resume: self.resume.clone(),
            positions: self.positions.clone(),
            before_search: None,
            message: String::new(),
            query: None,
            results: vec![],
            searching: None,
            reveal_focus: false,
        })
    }
    pub fn unreadable(&self) -> usize {
        self.browser.as_ref().map_or(0, |b| b.folder.skipped)
    }
    pub fn rows(&self) -> &[Entry] {
        if self.query.is_some() {
            &self.results
        } else {
            self.browser
                .as_ref()
                .map_or(&[], |b| b.folder.entries.as_slice())
        }
    }
    pub fn remote(&self) -> Option<&remote::Folder> {
        self.browser.as_ref()?.remote.as_deref()
    }
    fn address(&self) -> Option<String> {
        self.browser.as_ref().and_then(Browser::address)
    }
    pub fn refresh_network(&mut self, listing: &remote::Folder) {
        if self.remote().is_none_or(|f| f.address != listing.address) {
            return;
        }
        if let Some(b) = self.browser.as_mut() {
            let folder = Browser::network_rows(&self.path, listing);
            self.selection.reconcile(&b.folder.entries, &folder.entries);
            b.selected = folder
                .entries
                .iter()
                .position(|e| Some(&e.name) == self.selection.focus.as_ref());
            self.order = self.layout.order(&folder.entries);
            b.remote = Some(Arc::new(listing.clone()));
            b.folder = Arc::new(folder);
        }
    }
    pub fn in_trash(&self) -> bool {
        self.trash().is_some() || matches!(self.loading, Some((Route::Trash, _)))
    }
    pub fn trash(&self) -> Option<&TrashListing> {
        self.browser.as_ref()?.trash.as_deref()
    }
    pub fn can_navigate(&self, action: Action) -> bool {
        if self.trash().is_some()
            && !matches!(action, Action::Back | Action::Forward | Action::Refresh)
        {
            return false;
        }
        if self.pending() {
            return false;
        }
        self.browser.as_ref().is_some_and(|b| match action {
            Action::Back => b.can_back(),
            Action::Forward => b.can_forward(),
            Action::Up => self.remote().map_or_else(
                || self.path.parent().is_some(),
                |f| remote::ancestors(&f.address).len() > 1,
            ),
            Action::Hidden if self.remote().is_some() => false,
            _ => true,
        })
    }
    pub fn pending(&self) -> bool {
        self.loading
            .as_ref()
            .is_some_and(|(r, _)| !matches!(r, Route::Watch))
    }
    pub fn searching(&self) -> bool {
        self.searching.is_some()
    }
    pub fn route(&mut self, route: Route) -> io::Result<()> {
        if let Route::Network(address, _) = &route {
            remote::validate(address)?
        }
        if self.remote().is_some() && matches!(route, Route::Watch) {
            return Ok(());
        }
        let prior_address = self.address();
        let old = self.browser.as_ref().map(|b| b.folder.clone());
        let mut previous = self.browser.clone();
        let hidden = self.hidden;
        let config = self.prefs.clone();
        let request = route.clone();
        let current_layout = self.layout.clone();
        let prior_path = self.path.clone();
        let task = Task::once(move |stop| {
            let browser = match request {
                Route::Network(ref address, connect) => {
                    let mut browser =
                        match previous.take() {
                            Some(b) => b,
                            None => Browser::open_until(&prior_path, hidden, false, stop).or_else(
                                |_| Browser::open_until(Path::new("/"), hidden, false, stop),
                            )?,
                        };
                    browser.network(address.clone(), connect, stop)?;
                    browser
                }
                Route::Trash => {
                    let mut browser = match previous.take() {
                        Some(browser) => browser,
                        None => Browser::open_until(&prior_path, hidden, false, stop)?,
                    };
                    browser.open_trash(stop)?;
                    browser
                }
                Route::Open(ref path) | Route::Reveal(ref path) => {
                    if let Some(mut b) = previous.take() {
                        b.visit(path, matches!(request, Route::Reveal(_)), stop)?;
                        b
                    } else {
                        match Browser::open_until(path, hidden, false, stop) {
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                                let ancestor =
                                    path.ancestors().skip(1).find(|a| a.is_dir()).ok_or(e)?;
                                Browser::open_until(ancestor, hidden, false, stop)?
                            }
                            r => r?,
                        }
                    }
                }
                Route::Go(_) | Route::Watch => {
                    let mut b = previous.ok_or_else(|| io::Error::other("No open folder"))?;
                    let action = if let Route::Go(a) = request {
                        a
                    } else {
                        Action::Refresh
                    };
                    if let Err(e) = b.navigate_until(action, stop) {
                        if !matches!(request, Route::Watch)
                            || !matches!(
                                e.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            )
                        {
                            return Err(e);
                        }
                        let ancestor = prior_path
                            .ancestors()
                            .skip(1)
                            .find(|d| d.is_dir())
                            .ok_or(e)?;
                        b.visit(ancestor, false, stop)?;
                    }
                    b
                }
            };
            check_running(stop)?;
            let layout = if browser.remote.is_some()
                || prior_address.is_none()
                    && browser.folder.path == prior_path
                    && matches!(request, Route::Go(_) | Route::Watch)
            {
                current_layout
            } else {
                Layout::load(&config, &browser.folder.path)
            };
            let order = if matches!(request, Route::Watch) && old.as_ref() == Some(&browser.folder)
            {
                Vec::new()
            } else {
                layout.order(&browser.folder.entries)
            };
            Ok(Snapshot {
                browser,
                layout,
                order,
            })
        })?;
        if !matches!(route, Route::Watch) {
            self.retry = None;
            self.message.clear();
            self.stop_search();
        }
        self.loading = Some((route, task));
        Ok(())
    }
    fn remember(&mut self) {
        if self.browser.is_none() || self.trash().is_some() || self.query.is_some() {
            return;
        }
        let mode = self.layout.mode;
        let remote = self.address();
        self.positions
            .retain(|v| v.remote != remote || v.path != self.path || v.mode != mode);
        if self.positions.len() >= 128 {
            self.positions.remove(0);
        }
        let first = self.order.get(self.top).map(|&j| {
            let e = &self.rows()[j];
            (e.name.clone(), e.identity)
        });
        self.positions.push(Position {
            remote,
            path: self.path.clone(),
            mode,
            first,
            top: self.top,
            left: self.left,
        });
    }
    fn restore_position(&mut self) {
        let remote = self.address();
        let pos = self
            .positions
            .iter()
            .find(|v| v.remote == remote && v.path == self.path && v.mode == self.layout.mode);
        self.left = pos.map_or(0, |v| v.left);
        self.top = pos.map_or(0, |v| {
            if v.top == 0 {
                return 0;
            }
            let index = v.first.as_ref().and_then(|(name, id)| {
                self.order
                    .iter()
                    .position(|&j| self.rows()[j].name == *name)
                    .or_else(|| {
                        id.and_then(|id| {
                            self.order
                                .iter()
                                .position(|&j| self.rows()[j].identity == Some(id))
                        })
                    })
            });
            index
                .unwrap_or(v.top)
                .min(self.order.len().saturating_sub(1))
        });
    }
    pub fn change_mode(&mut self, mode: view::Mode) {
        if self.layout.mode != mode {
            self.remember();
            self.layout.mode = mode;
            if self.query.is_none() {
                self.restore_position()
            } else {
                self.top = 0;
                self.left = 0;
            }
        }
    }
    fn commit(&mut self, r: Route, mut s: Snapshot) -> bool {
        let same = self.address() == s.browser.address()
            && self.path == s.browser.folder.path
            && self.browser.is_some()
            && self.trash().is_some() == s.browser.trash.is_some();
        if let Some(list) = s.browser.trash.as_deref() {
            if same
                && matches!(r, Route::Watch)
                && self.trash().is_some_and(|old| {
                    old.errors == list.errors
                        && old.items.len() == list.items.len()
                        && old.items.iter().zip(&list.items).all(|(a, b)| {
                            a.item.path == b.item.path
                                && a.item.stamp == b.item.stamp
                                && a.original == b.original
                                && a.deleted == b.deleted
                        })
                })
            {
                return false;
            }
            if !same {
                self.remember();
                self.top = 0;
            }
            if !same
                || !list
                    .items
                    .iter()
                    .any(|item| Some(&item.item.path) == self.trash_cursor.as_ref())
            {
                self.trash_cursor = None
            }
            if self.top >= list.items.len() {
                self.top = 0;
            }
            self.path = s.browser.folder.path.clone();
            self.browser = Some(s.browser);
            self.order.clear();
            self.selection = Selection::default();
            return true;
        }
        self.trash_cursor = None;
        if same
            && matches!(r, Route::Watch)
            && self
                .browser
                .as_ref()
                .is_some_and(|b| b.folder == s.browser.folder)
        {
            return false;
        }
        self.remember();
        if same
            && matches!(
                r,
                Route::Watch | Route::Go(Action::Refresh | Action::Hidden)
            )
        {
            if let Some(old) = &self.browser {
                self.selection
                    .reconcile(&old.folder.entries, &s.browser.folder.entries);
            }
            let focus = s
                .browser
                .folder
                .entries
                .iter()
                .position(|e| Some(&e.name) == self.selection.focus.as_ref());
            s.browser.selected = focus;
        } else {
            self.top = 0;
            self.selection = Selection::default();
            if let Some(i) = s
                .browser
                .selected
                .and_then(|i| s.order.iter().position(|&j| j == i))
            {
                self.selection
                    .pick(&s.browser.folder.entries, &s.order, i, false, false);
            }
        }
        if !self.reveal_names.is_empty() {
            let wanted = std::mem::take(&mut self.reveal_names)
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>();
            for (index, &j) in s.order.iter().enumerate() {
                if wanted.contains(&s.browser.folder.entries[j].name) {
                    self.selection
                        .pick(&s.browser.folder.entries, &s.order, index, false, true);
                }
            }
            if self.selection.names.len() != wanted.len() {
                self.message = "Some requested items are unavailable".into()
            }
        }
        self.reveal_focus = self.selection.focus.is_some()
            && !matches!(
                r,
                Route::Watch | Route::Go(Action::Refresh | Action::Back | Action::Forward)
            );
        self.path = s.browser.folder.path.clone();
        self.hidden = s.browser.hidden;
        self.browser = Some(s.browser);
        self.layout = s.layout;
        self.order = s.order;
        if let Some(Resume {
            top,
            left,
            first,
            mode,
            remote,
        }) = self.resume.take()
            && remote == self.address()
        {
            self.layout.mode = mode;
            self.positions.push(Position {
                remote,
                path: self.path.clone(),
                mode,
                first: first.map(|n| (n, None)),
                top,
                left,
            });
        }
        self.restore_position();
        true
    }
    pub fn poll(&mut self) -> io::Result<bool> {
        let mut changed = false;
        if let Some((r, t)) = &self.loading {
            let r = r.clone();
            let result = match t.rx.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Empty) => None,
                Err(_) => Some(Err(io::Error::other("Folder reader stopped"))),
            };
            if let Some(v) = result {
                self.loading = None;
                self.checked = Instant::now();
                if v.is_err() {
                    self.retry = match &r {
                        Route::Network(addr, _) => Some(addr.clone()),
                        Route::Go(Action::Refresh) => self.address(),
                        Route::Go(Action::Enter(i)) => self
                            .remote()
                            .and_then(|f| f.entries.get(*i))
                            .map(|e| e.uri.clone()),
                        _ => None,
                    };
                }
                changed = self.commit(r, v?);
            }
        }
        if let Some(t) = &self.searching {
            let mut done = false;
            for _ in 0..8 {
                match t.rx.try_recv() {
                    Ok(Ok(chunk)) => {
                        self.results.extend(chunk);
                        changed = true
                    }
                    Ok(Err(e)) => {
                        self.message = e.to_string();
                        done = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(_) => {
                        done = true;
                        break;
                    }
                }
            }
            if done {
                self.searching = None;
                changed = true;
            }
            if changed {
                self.order = self.layout.order(&self.results);
            }
        }
        if self.loading.is_none()
            && self.remote().is_none()
            && self.browser.is_some()
            && self.checked.elapsed() > Duration::from_millis(1200)
        {
            if self.query.is_none() {
                self.route(Route::Watch)?;
            } else if self.path.is_dir() {
                self.checked = Instant::now();
            } else {
                self.stop_search();
                self.route(Route::Watch)?;
            }
        }
        Ok(changed)
    }
    pub fn pick(&mut self, index: usize, shift: bool, toggle: bool) {
        if self.query.is_some() {
            self.selection
                .pick(&self.results, &self.order, index, shift, toggle)
        } else if let Some(b) = &mut self.browser {
            self.selection
                .pick(&b.folder.entries, &self.order, index, shift, toggle);
            if let Some(&j) = self.order.get(index) {
                b.select(j)
            }
        }
    }
    pub fn focus(&self) -> Option<usize> {
        let name = self.selection.focus.as_ref()?;
        self.order
            .iter()
            .position(|&i| &self.rows()[i].name == name)
    }
    pub fn activate(&mut self, index: usize, show_parent: bool) -> io::Result<()> {
        let Some(&i) = self.order.get(index) else {
            return Ok(());
        };
        let e = &self.rows()[i];
        let p = self.path.join(&e.name);
        if self.remote().is_some() && e.directory {
            self.route(Route::Go(Action::Enter(i)))
        } else if self.remote().is_some() {
            self.pick(index, false, false);
            Ok(())
        } else if show_parent || self.query.is_some() {
            self.route(Route::Reveal(p))
        } else if e.directory {
            self.route(Route::Go(Action::Enter(i)))
        } else {
            self.pick(index, false, false);
            Ok(())
        }
    }
    pub fn find(&mut self, text: String) -> io::Result<()> {
        if self.remote().is_some() {
            return Err(io::Error::other("Search requires a local folder"));
        }
        self.stop_search();
        if text.is_empty() {
            return Ok(());
        }
        self.loading = None;
        self.searching = Some(search(self.path.clone(), text.clone(), self.hidden)?);
        self.before_search = Some((
            std::mem::take(&mut self.selection),
            self.top,
            self.left,
            self.layout.clone(),
        ));
        self.left = 0;
        self.query = Some(text);
        self.top = 0;
        self.selection = Selection::default();
        self.order.clear();
        self.message.clear();
        Ok(())
    }
    pub fn cancel_search(&mut self) {
        if self.searching.take().is_some() {
            self.message = format!("Search stopped · {} results", self.order.len());
        }
    }
    pub fn stop_search(&mut self) {
        if self.query.take().is_some() {
            self.message.clear();
            self.top = 0;
            self.searching = None;
            self.results.clear();
            if let Some((selection, top, left, layout)) = self.before_search.take() {
                self.selection = selection;
                self.top = top;
                self.left = left;
                self.layout = layout;
                self.reveal_focus = false;
            }
            self.order = self.layout.order(self.rows());
        }
    }
    pub fn select_pattern(&mut self, pattern: Option<&str>) {
        let mut s = std::mem::take(&mut self.selection);
        if let Some(p) = pattern {
            s.pattern(self.rows(), p)
        } else {
            s.invert(self.rows())
        }
        self.selection = s;
        self.reveal_focus = true;
    }
    /// Forgets the saved view of this folder and shows it as a new one.
    pub fn forget_view(&mut self) -> io::Result<()> {
        view::Layout::forget(&self.prefs, &self.path)?;
        self.layout = view::Layout::load(&self.prefs, &self.path);
        self.order = self.layout.order(self.rows());
        self.reveal_focus = true;
        Ok(())
    }
    pub fn save_view(&mut self) -> io::Result<()> {
        if !self.pending() {
            self.loading = None;
        }
        self.order = self.layout.order(self.rows());
        self.reveal_focus = true;
        if self.query.is_some() || self.remote().is_some() {
            Ok(())
        } else {
            self.layout.save(&self.prefs, &self.path)
        }
    }
    pub fn status(&self) -> String {
        if !self.message.is_empty() {
            return self.message.clone();
        }
        if self.pending() {
            return "Reading folder…".into();
        }
        if let Some(list) = self.trash() {
            return format!(
                "Trash · {} items{}",
                list.items.len(),
                if list.errors.is_empty() {
                    String::new()
                } else {
                    format!(" · {} unreadable", list.errors.len())
                }
            );
        }
        let mut status = format!("{} items", self.order.len());
        if let Some(q) = &self.query {
            status = format!(
                "{} “{}” · {status}",
                if self.searching() {
                    "Searching"
                } else {
                    "Results for"
                },
                q
            )
        }
        if !self.selection.names.is_empty() {
            let bytes = self
                .rows()
                .iter()
                .filter(|e| self.selection.names.contains(&e.name))
                .filter_map(|e| e.size)
                .map(u128::from)
                .sum::<u128>();
            status += &format!(
                "  ·  {} selected  ·  {} bytes",
                self.selection.names.len(),
                bytes
            );
            if self.selection.names.len() == 1 {
                if let Some(n) = self.selection.names.iter().next() {
                    status += &format!("  ·  {}", display(n));
                }
            }
        }
        if let Some(b) = &self.browser {
            if b.folder.skipped != 0 {
                status += &format!(" · {} unreadable", b.folder.skipped)
            }
        }
        status
    }
}

pub struct Tab {
    pub panes: Vec<Pane>,
    pub active: usize,
}
impl Tab {
    pub fn single(pane: Pane) -> Self {
        Self {
            panes: vec![pane],
            active: 0,
        }
    }
    pub fn pane(&self) -> &Pane {
        &self.panes[self.active]
    }
    pub fn pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.active]
    }
    pub fn split(&mut self) -> io::Result<()> {
        if self.panes.len() == 1 {
            self.panes.push(self.pane().duplicate()?);
            self.active = 1
        } else {
            self.panes.remove(self.active);
            self.active = 0
        }
        Ok(())
    }
}
pub struct Workspace {
    pub tabs: Vec<Tab>,
    pub active: usize,
}
impl Workspace {
    pub fn new(tab: Tab) -> Self {
        Self {
            tabs: vec![tab],
            active: 0,
        }
    }
    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    pub fn pane(&self) -> &Pane {
        self.tab().pane()
    }
    pub fn pane_mut(&mut self) -> &mut Pane {
        self.tab_mut().pane_mut()
    }
    pub fn add(&mut self) -> io::Result<()> {
        let tab = Tab::single(self.pane().duplicate()?);
        self.active += 1;
        self.tabs.insert(self.active, tab);
        Ok(())
    }
    pub fn reorder(&mut self, to: usize) {
        if to < self.tabs.len() {
            self.tabs.swap(self.active, to);
            self.active = to
        }
    }
    pub fn take(&mut self) -> Tab {
        let t = self.tabs.remove(self.active);
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        t
    }
}

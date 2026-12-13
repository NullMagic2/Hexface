//! The inventory is shared. Prompts and file selections stay with their owning window.
use super::*;
use crate::xfconf::{Channel, Setting, XfconfChannel};
use hexface_thunar::{
    media::{self, FLAGS, HANDLERS, Kind, Policy, Suggestion},
    remote,
    volumes::{
        self, Inventory, Operation, Provider, Volume,
        system::{self, System},
    },
};
use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

type Update = (u64, Vec<Volume>, Option<String>);
#[derive(Default)]
struct Hub {
    source: Option<Task<Update>>,
    inventory: Inventory,
    problem: Option<String>,
    busy: BTreeSet<u64>,
    policies: Option<Channel>,
    primary: bool,
    disks_ready: bool,
    probing: Option<(Volume, Task<(Volume, Suggestion)>)>,
    ready: Option<(Volume, Suggestion)>,
    waiting: Vec<Volume>,
}
thread_local! {static HUB:RefCell<Hub>=RefCell::new(Hub::default());}
fn policy(c: &Channel, v: Option<&Volume>) -> Policy {
    let key = |field: &str| {
        if let Some(v) = v {
            let individual = format!("{}/{field}", v.profile());
            if c.get(&individual).ok().flatten().is_some() {
                return individual;
            }
        }
        format!("/media/default/{field}")
    };
    Policy::read(
        |field| match c.get(&key(field)) {
            Ok(None) => Policy::default_flag(field),
            Ok(Some(value)) => bool::decode(&value).unwrap_or(false),
            Err(_) => false,
        },
        |field| c.get_or(&key(field), String::new()).unwrap_or_default(),
    )
}
impl Hub {
    fn tick(&mut self) {
        if self.source.is_none() {
            self.source = system::monitor().ok()
        }
        if let Some(source) = &self.source {
            while let Ok(update) = source.rx.try_recv() {
                if let Ok((seq, rows, error)) = update {
                    // An unavailable service is not an unplug notification. Retain
                    // last known disks until the next authoritative snapshot.
                    let mut rows = rows;
                    if error.is_some() {
                        rows.extend(
                            self.inventory
                                .rows
                                .iter()
                                .filter(|v| v.owner != "udev")
                                .cloned(),
                        );
                    }
                    self.problem = error;
                    self.inventory.reconcile(seq, rows);
                    if self.problem.is_none() && !self.disks_ready {
                        // A first successful snapshot, including after an outage, is a
                        // baseline. Never automount drives just because UDisks restarted.
                        self.inventory.added.retain(|v| v.owner == "udev");
                    }
                    self.disks_ready = self.problem.is_none();
                    self.waiting.retain(|v| {
                        if let Some(n) = self.inventory.rows.iter().find(|n| v.same(n)) {
                            if !n.roots.is_empty() {
                                self.inventory.added.push_back(n.clone());
                                return false;
                            }
                            return true;
                        }
                        false
                    });
                }
            }
        }
        if self
            .probing
            .as_ref()
            .is_some_and(|(v, _)| !self.inventory.rows.iter().any(|n| v.same(n)))
        {
            self.probing = None;
        }
        if let Some((_, task)) = &self.probing
            && let Ok(result) = task.rx.try_recv()
        {
            self.probing = None;
            match result {
                Ok((_, Suggestion::None)) => (),
                Ok(pair) => self.ready = Some(pair),
                Err(e) => notify(format!("Media action failed · {e}")),
            }
        }
        if let Some((v, _)) = &self.ready
            && !self.inventory.rows.iter().any(|n| v.same(n))
        {
            self.ready = None;
        }
        if !self.primary || self.probing.is_some() || self.ready.is_some() {
            return;
        }
        let Some(c) = self.policies.as_ref().filter(|c| c.ready()) else {
            return;
        };
        while let Some(v) = self.inventory.next_event() {
            let p = policy(c, Some(&v));
            if !p.enabled(&v) {
                continue;
            }
            if v.filesystem
                && v.roots.is_empty()
                && !p.needs_mount(&v)
                && !v.kinds.iter().any(|k| p.commands.contains_key(k))
            {
                self.waiting.push(v);
                continue;
            }
            let expected = v.clone();
            let probe = Task::once(move |stop| {
                let mut provider = System::automatic();
                let v = if p.needs_mount(&v) {
                    volumes::mount(&mut provider, &v, stop)?
                } else {
                    volumes::current(&mut provider, &v)?
                };
                let action = media::choose(&v, &p)?;
                if !v.matches(&provider.list()?) {
                    return Err(err("Device changed during classification"));
                }
                Ok((v, action))
            });
            match probe {
                Ok(task) => self.probing = Some((expected, task)),
                Err(e) => notify(e.to_string()),
            }
            break;
        }
    }
}
pub fn init(primary: bool) {
    HUB.with_borrow_mut(|h| {
        h.primary = primary;
        h.policies = Channel::shared("hexface-thunar").ok();
        h.tick()
    });
}
pub fn forget(id: u64) {
    let _ = HUB.try_with(|h| {
        h.borrow_mut().busy.remove(&id);
    });
}
pub fn wake(home: &Path) -> Option<PathBuf> {
    HUB.with_borrow_mut(|h| {
        h.tick();
        let (v, action) = h.ready.as_ref()?;
        if matches!(action, Suggestion::Browse) {
            let root = v.mounted().ok()?.to_owned();
            h.ready = None;
            Some(root)
        } else {
            Some(home.into())
        }
    })
}
fn notify(message: String) {
    let _ = std::thread::Builder::new()
        .name("thunar-notice".into())
        .spawn(move || {
            let _ = Command::new("/usr/bin/notify-send")
                .args([
                    "--app-name=Hexface Thunar",
                    "--",
                    "Removable media",
                    &message,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}
#[derive(Default)]
pub struct Storage {
    pub volumes: Vec<Volume>,
    pub problem: Option<String>,
    selected: Option<Volume>,
    policy: Policy,
    profile: String,
    pub(super) pending: Option<Volume>,
    pub(super) progress: Option<String>,
    pub(super) remote: Option<remote::Folder>,
    failed: Option<String>,
    pub(super) offer: Option<(Volume, Suggestion)>,
}
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Action {
    List,
    Open(usize),
    Eject(usize),
    Menu(usize),
    Send(usize),
    Remove(Operation),
    Defaults,
    Personal,
    Toggle(usize),
    Command(Kind),
    Accept,
    Retry(bool),
    Enter(usize),
    Back,
}
pub enum Page {
    Devices,
    Device,
    Settings,
    Offer,
    Connect,
}
pub enum ResultPage {
    Open(Volume),
    Send(Volume, Destination, Vec<Target>),
    Removed(String),
    Auto(Volume, Suggestion),
    Network(remote::Folder),
    Failed(String, String),
    Saved,
    Launched,
}
fn control(label: &str, a: Action) -> Control {
    op(label, Op::Storage(a))
}
impl Storage {
    pub(in super::super) fn last_server(&self) -> Option<&str> {
        self.remote.as_ref().map(|f| f.address.as_str())
    }
    fn select(&self, i: usize) -> io::Result<Volume> {
        self.volumes
            .get(i)
            .cloned()
            .ok_or_else(|| err("Device disappeared"))
    }
    pub fn panel(&self, page: &Page, rows: &mut Vec<Vec<Control>>) -> &'static str {
        use self::Action::*;
        match page {
            Page::Devices => {
                rows.push(vec![control("Media settings", Defaults)]);
                if self.problem.is_some() {
                    rows.push(vec![info(
                        "Volume service unavailable. Check UDisks2 and the system bus.",
                    )])
                }
                if self.volumes.is_empty() {
                    rows.push(vec![info("No managed devices")])
                }
                for (i, v) in self.volumes.iter().enumerate() {
                    rows.push(vec![
                        control(&v.label, Menu(i)),
                        if v.filesystem {
                            control(
                                if v.roots.is_empty() {
                                    "Mount and open"
                                } else {
                                    "Open"
                                },
                                Open(i),
                            )
                        } else {
                            info("Device settings")
                        },
                    ]);
                }
                "Devices"
            }
            Page::Device => {
                if let Some(v) = &self.selected {
                    rows.push(vec![info(&v.label)]);
                    for p in &v.roots {
                        rows.push(vec![info(&display(p.as_os_str()))])
                    }
                    if v.filesystem
                        && let Some(i) = self.volumes.iter().position(|n| v.same(n))
                    {
                        rows.push(vec![control(
                            if v.roots.is_empty() {
                                "Mount and open"
                            } else {
                                "Open folder"
                            },
                            Open(i),
                        )]);
                        if v.removable && !v.readonly {
                            rows.push(vec![control("Copy selection here", Send(i))])
                        }
                        if !v.roots.is_empty() {
                            rows.push(vec![control("Unmount", Remove(Operation::Unmount))])
                        }
                    }
                    if v.eject {
                        rows.push(vec![control(
                            "Unmount all volumes and eject",
                            Remove(Operation::Eject),
                        )])
                    }
                    if v.stop {
                        rows.push(vec![control(
                            "Unmount all volumes and power off",
                            Remove(Operation::Stop),
                        )])
                    }
                    if v.removable {
                        rows.push(vec![control("Settings for this device", Personal)])
                    }
                }
                "Device"
            }
            Page::Settings => {
                rows.push(vec![info(
                    self.selected
                        .as_ref()
                        .map_or("Defaults for new devices", |v| v.label.as_str()),
                )]);
                for (i, (name, on)) in [
                    ("Mount automatically", self.policy.mount),
                    ("Open mounted folders", self.policy.browse),
                    ("Offer to run software", self.policy.autorun),
                ]
                .into_iter()
                .enumerate()
                {
                    rows.push(vec![control(
                        &format!("{} · {name}", if on { "On" } else { "Off" }),
                        Toggle(i),
                    )])
                }
                rows.push(vec![info(
                    "Commands · leave blank to disable · %d device · %m folder · %u URI",
                )]);
                for k in HANDLERS {
                    let cmd = self.policy.commands.get(&k).map_or("Off", String::as_str);
                    rows.push(vec![control(&format!("{} · {cmd}", k.label()), Command(k))])
                }
                "Removable media"
            }
            Page::Offer => {
                if let Some((v, offer)) = &self.offer {
                    rows.push(vec![info(&v.label)]);
                    match offer {
                        Suggestion::Run(t) => {
                            rows.push(vec![info("This program comes from removable media. Only run it if you trust it.")]);
                            rows.push(vec![info(&display(t.path.as_os_str()))])
                        }
                        Suggestion::Handler(k, cmd) => {
                            rows.push(vec![info(&format!("{} · {cmd}", k.label()))])
                        }
                        _ => (),
                    }
                    rows.push(vec![
                        control("Allow once", Accept),
                        button("file-decline", "Decline", Cmd::File(Op::Dismiss), false),
                    ])
                }
                "Confirm media action"
            }
            Page::Connect => {
                if let Some(error) = &self.failed {
                    rows.push(vec![info(error)])
                }
                rows.push(vec![
                    control("Connect with GIO", Retry(true)),
                    control("Retry listing", Retry(false)),
                ]);
                "Network access"
            }
        }
    }
}
fn save(key: String, value: String, boolean: bool) -> io::Result<Reply> {
    let mut c = XfconfChannel::connect_session("hexface-thunar").map_err(volumes::bad)?;
    if c.is_locked(&key).map_err(volumes::bad)? {
        return Err(err("This media setting is locked by the administrator"));
    }
    if boolean {
        c.set_typed(&key, value == "true")
    } else {
        c.set_typed(&key, value)
    }
    .map_err(volumes::bad)?;
    Ok(Reply::Storage(ResultPage::Saved))
}
fn launch(v: &Volume, offer: Suggestion, stop: &AtomicBool) -> io::Result<Reply> {
    let mut provider = System::default();
    if !v.matches(&provider.list()?) {
        return Err(err("The device was removed or changed"));
    }
    let mut cmd = match offer {
        Suggestion::Handler(_, s) => {
            let argv = media::arguments(v, &hexface_core::shortcuts::command_argv(&s)?)?;
            let mut c = Command::new(&argv[0]);
            c.args(&argv[1..]);
            c
        }
        Suggestion::Run(t) => {
            t.check()?;
            if t.path.parent() != Some(v.mounted()?) {
                return Err(err("Program moved"));
            }
            let mut c = Command::new(&t.path);
            c.current_dir(v.mounted()?);
            c
        }
        _ => return Err(err("No pending action")),
    };
    if stop.load(std::sync::atomic::Ordering::Acquire) {
        return Err(err("Cancelled"));
    }
    let mut child = cmd.stdin(Stdio::null()).spawn()?;
    std::thread::spawn(move || {
        if let Ok(status) = child.wait()
            && !status.success()
        {
            notify(format!("Media program failed · {status}"))
        }
    });
    Ok(Reply::Storage(ResultPage::Launched))
}
impl View {
    pub fn network(
        &mut self,
        address: String,
        previous: Option<String>,
        connect: bool,
    ) -> io::Result<()> {
        remote::validate(&address)?;
        self.files.start(Task::once(move |stop| {
            let outcome = match remote::read(address.clone(), previous.clone(), connect, stop) {
                Ok(folder) => ResultPage::Network(folder),
                Err(e) => ResultPage::Failed(address, format!("{e}")),
            };
            Ok(Reply::Storage(outcome))
        })?);
        Ok(())
    }
    pub fn save_command(&mut self, k: Kind, text: String) -> io::Result<()> {
        if !text.trim().is_empty() {
            media::validate(&hexface_core::shortcuts::command_argv(&text)?)?
        }
        let key = format!("{}/{}", self.files.storage.profile, k.key());
        self.files.start(Task::once(move |_| {
            save(key, text.trim().to_string(), false)
        })?);
        Ok(())
    }
    pub fn storage_action(&mut self, a: Action) -> io::Result<()> {
        use self::Action::*;
        let f = &mut self.files;
        let state = &mut f.storage;
        match a {
            List => f.show(Sheet::Storage(Page::Devices)),
            Eject(i) => {
                let v = state.select(i)?;
                let op = if v.eject {
                    Operation::Eject
                } else if v.removable && v.stop {
                    Operation::Stop
                } else {
                    Operation::Unmount
                };
                state.selected = Some(v);
                return self.storage_action(Remove(op));
            }
            Menu(i) => {
                state.selected = Some(state.select(i)?);
                f.show(Sheet::Storage(Page::Device))
            }
            Defaults | Personal => {
                if a == Defaults {
                    state.selected = None
                }
                state.profile = state
                    .selected
                    .as_ref()
                    .map(Volume::profile)
                    .unwrap_or_else(|| "/media/default".into());
                state.policy = HUB
                    .with_borrow(|h| {
                        h.policies
                            .as_ref()
                            .filter(|c| c.ready())
                            .map(|c| policy(c, state.selected.as_ref()))
                    })
                    .ok_or_else(|| err("Media settings service unavailable"))?;
                f.show(Sheet::Storage(Page::Settings))
            }
            Toggle(i) => {
                let value = ![
                    state.policy.mount,
                    state.policy.browse,
                    state.policy.autorun,
                ][i];
                let key = format!("{}/{}", state.profile, FLAGS[i]);
                f.start(Task::once(move |_| save(key, value.to_string(), true))?)
            }
            Command(k) => {
                let text = state.policy.commands.get(&k).cloned().unwrap_or_default();
                self.edit_extra(Form::Media(k), text)
            }
            Open(i) | Send(i) => {
                let v = state.select(i)?;
                let items = if matches!(a, Send(_)) {
                    Some(self.capture(false)?.0)
                } else {
                    None
                };
                self.files.storage.progress = Some(format!("Mounting {}…", v.label));
                self.files.storage.pending = Some(v.clone());
                self.files.start(Task::once(move |stop| {
                    let mut p = System::default();
                    let result = if let Some(items) = items {
                        let (mounted, dest) = volumes::send_to(&mut p, &v, &items, stop)?;
                        ResultPage::Send(mounted, dest, items)
                    } else {
                        ResultPage::Open(volumes::mount(&mut p, &v, stop)?)
                    };
                    Ok(Reply::Storage(result))
                })?)
            }
            Remove(op) => {
                let v = state
                    .selected
                    .clone()
                    .ok_or_else(|| err("Device no longer available"))?;
                let busy = f.busy() || HUB.with_borrow(|h| !h.busy.is_empty());
                if busy {
                    return Err(err("Finish or cancel file jobs before removing devices"));
                }
                f.storage.progress = Some(format!("Removing {}…", v.label));
                f.start(Task::once(move |stop| {
                    volumes::remove(&mut System::default(), &v, op, busy, stop)?;
                    let verb = match op {
                        Operation::Eject => "Ejected",
                        Operation::Stop => "Powered off",
                        _ => "Unmounted",
                    };
                    Ok(Reply::Storage(ResultPage::Removed(format!(
                        "{verb} · {}",
                        v.label
                    ))))
                })?)
            }
            Accept => {
                let (v, offer) = state
                    .offer
                    .take()
                    .ok_or_else(|| err("This offer expired"))?;
                let enabled = HUB.with_borrow(|h| {
                    h.policies.as_ref().filter(|c| c.ready()).is_some_and(|c| {
                        let p = policy(c, Some(&v));
                        match &offer {
                            Suggestion::Run(_) => p.autorun,
                            Suggestion::Handler(k, cmd) => p.commands.get(k) == Some(cmd),
                            _ => false,
                        }
                    })
                });
                if !enabled || !v.matches(&state.volumes) {
                    return Err(err("Media or settings changed. Action cancelled."));
                }
                state.pending = Some(v.clone());
                f.start(Task::once(move |stop| launch(&v, offer, stop))?)
            }
            Enter(_) | Retry(_) | Back => {
                let folder = state
                    .remote
                    .as_ref()
                    .ok_or_else(|| err("Remote location unavailable"))?;
                let (address, previous) = match a {
                    Enter(i) => (
                        folder
                            .entries
                            .get(i)
                            .filter(|e| e.directory)
                            .ok_or_else(|| err("Missing folder"))?
                            .uri
                            .clone(),
                        Some(folder.address.clone()),
                    ),
                    Back => (
                        folder
                            .previous
                            .clone()
                            .ok_or_else(|| err("No previous folder"))?,
                        None,
                    ),
                    _ => (folder.address.clone(), folder.previous.clone()),
                };
                self.network(address, previous, a == Retry(true))?
            }
        }
        Ok(())
    }
    pub fn storage_reply(&mut self, result: ResultPage) -> io::Result<()> {
        let f = &mut self.files;
        match result {
            ResultPage::Network(folder) => {
                f.storage.remote = Some(folder);
                f.return_to_network(None)
            }
            ResultPage::Failed(address, why) => {
                let previous = f
                    .storage
                    .remote
                    .as_ref()
                    .map(|r| r.address.clone())
                    .filter(|p| p != &address);
                f.storage.remote = Some(remote::Folder {
                    address,
                    entries: vec![],
                    previous,
                });
                f.storage.failed = Some(why);
                f.show(Sheet::Storage(Page::Connect))
            }
            ResultPage::Open(v) => self
                .work
                .pane_mut()
                .route(Route::Open(v.mounted()?.into()))?,
            ResultPage::Send(v, dest, items) => {
                if !f.storage.volumes.iter().any(|n| v.same(n) && !n.readonly) {
                    return Err(err("Device changed during transfer setup"));
                }
                dest.check(&items)?;
                f.submit(Job::Drop(items, dest, DropAction::Copy))?
            }
            ResultPage::Removed(message) => {
                self.work.pane_mut().message = message.clone();
                notify(message)
            }
            ResultPage::Saved => self.work.pane_mut().message = "Media preference saved".into(),
            ResultPage::Launched => self.work.pane_mut().message = "Media command started".into(),
            ResultPage::Auto(v, suggestion) => {
                if !f.storage.volumes.iter().any(|n| v.same(n)) {
                    return Ok(());
                }
                match suggestion {
                    Suggestion::None => (),
                    Suggestion::Browse => {
                        let root = v.mounted()?;
                        if !self
                            .work
                            .tabs
                            .iter()
                            .any(|t| t.panes.iter().any(|p| p.path == root))
                        {
                            let pane = Pane::new(root.into(), false, self.prefs.clone())?;
                            self.work.tabs.push(Tab::single(pane));
                            self.work.active = self.work.tabs.len() - 1;
                        }
                    }
                    action => {
                        f.storage.offer = Some((v, action));
                        f.show(Sheet::Storage(Page::Offer))
                    }
                }
            }
        }
        Ok(())
    }
    pub fn poll_storage(&mut self) -> io::Result<()> {
        let f = &mut self.files;
        let (change, addition) = HUB.with_borrow_mut(|h| {
            h.tick();
            if f.busy() {
                h.busy.insert(self.registration.0);
            } else {
                h.busy.remove(&self.registration.0);
            }
            let change = (h.inventory.rows != f.storage.volumes || h.problem != f.storage.problem)
                .then(|| (h.inventory.rows.clone(), h.problem.clone()));
            let extra = if !f.showing() && self.editor.is_none() && !f.busy() && self.drag.is_none()
            {
                h.ready.take()
            } else {
                None
            };
            (change, extra)
        });
        if let Some((rows, issue)) = change {
            self.dirty = true;
            let state = &mut f.storage;
            let retired: Vec<_> = state
                .volumes
                .iter()
                .flat_map(|v| {
                    v.roots
                        .iter()
                        .filter(|p| !rows.iter().any(|n| n.same(v) && n.roots.contains(p)))
                })
                .cloned()
                .collect();
            if !retired.is_empty() {
                // A vanished mount may expose a writable directory underneath
                // the same path. Never retarget a pending drag or drop there.
                self.drag = None;
                if matches!(&f.sheet,Some(Sheet::Drop(_,dest)) if retired.iter().any(|root|dest.path.starts_with(root)))
                {
                    f.sheet = None;
                    self.work.pane_mut().message = "Device removed. Drop cancelled.".into();
                }
                for pane in self
                    .work
                    .tabs
                    .iter_mut()
                    .chain(self.other.iter_mut().flat_map(|w| w.tabs.iter_mut()))
                    .flat_map(|t| t.panes.iter_mut())
                {
                    if retired.iter().any(|root| pane.path.starts_with(root)) {
                        *pane = Pane::new(self.home.clone(), pane.hidden, self.prefs.clone())?;
                        pane.message = "The mounted location is no longer available".into()
                    }
                }
                self.tree = Tree::default();
                self.follow = None;
            }
            let gone = |v: &Volume| !rows.iter().any(|n| n.same(v));
            if state.pending.as_ref().is_some_and(gone)
                || state.offer.as_ref().is_some_and(|(v, _)| !v.matches(&rows))
            {
                state.progress = None;
                state.pending = None;
                state.offer = None;
                f.task = None;
                f.sheet = None;
                self.work.pane_mut().message = "Device changed. Pending action cancelled.".into()
            }
            if let Some(s) = &state.selected {
                state.selected = rows.iter().find(|n| s.same(n)).cloned();
                if state.selected.is_none()
                    && matches!(f.sheet, Some(Sheet::Storage(Page::Device | Page::Settings)))
                {
                    f.sheet = None
                }
            }
            state.volumes = rows;
            state.problem = issue;
            self.refresh_places()
        }
        if let Some((v, suggestion)) = addition {
            self.storage_reply(ResultPage::Auto(v, suggestion))?;
            self.dirty = true;
        }
        Ok(())
    }
}

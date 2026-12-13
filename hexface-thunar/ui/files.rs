//! Window-scoped file commands shared by the widget and native surface hosts.
use super::scene::{button, row};
use super::*;
#[path = "extra.rs"]
mod extra;
#[path = "network.rs"]
mod network;
#[path = "storage.rs"]
pub(super) mod storage;
use hexface_thunar::extensions::{self, ActionDef, Providers};
use hexface_thunar::{
    exchange::{Destination, DropAction, Files as Offer},
    jobs::trash::{Bin, Trashed},
};
pub(super) enum Clipboard {
    Text(String),
    Claim(Offer, Vec<Target>),
    Paste(Destination),
    Update(Offer),
}

use hexface_thunar::{
    activation::{self, Chooser, Plan, Prompt, Properties},
    jobs::{self, Access, Choice, Job, Queue, Target},
};
use std::{collections::VecDeque, io::Read};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    Network(network::Input),
    Media(hexface_thunar::media::Kind),
    Rule,
    Name(usize),
    Shortcut,
    File,
    Folder,
    Template,
    Rename,
    Link,
    Copy,
    Move,
    Mode,
    Group,
}
impl Form {
    pub fn label(self) -> &'static str {
        match self {
            Self::Network(input) => input.label(),
            Self::Media(k) => k.label(),
            Self::Rule => "Rename rule",
            Self::Name(_) => "New name",
            Self::Shortcut => "Reload key",
            Self::File => "New file",
            Self::Folder => "New folder",
            Self::Template => "Template copy",
            Self::Rename => "Rename",
            Self::Link => "Link name",
            Self::Copy => "Copy into",
            Self::Move => "Move into",
            Self::Mode => "Mode (e.g. 7-5)",
            Self::Group => "Group ID",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Network(network::Action),
    Storage(storage::Action),
    Bulk,
    Rules,
    Rule(usize),
    Order(usize, bool),
    Commit(bool),
    Preferences,
    Compact,
    Previews,
    Context,
    Action(usize),
    Wallpaper(usize),
    Copy(bool),
    Paste(bool),
    Trash,
    Bin,
    Restore(usize),
    Erase,
    Empty,
    Confirm,
    Drop(DropAction),
    Menu,
    Dismiss,
    Open(bool),
    Info,
    Edit(Form),
    Apply,
    Recursive,
    Launch(usize),
    Remember,
    Run,
    Display,
    Editor,
    Jobs,
    Pause,
    Cancel,
    Clear,
    Resolve(Choice),
    Repeat,
    Undo,
    Redo,
    More(bool),
    Next,
}
enum Sheet {
    Network(network::Page),
    Storage(storage::Page),
    Batch,
    Preferences,
    Rules,
    Context,
    Bin(Bin, Vec<Trashed>, Vec<String>),
    Confirm(String, Job),
    Drop(Vec<Target>, Destination),
    Menu,
    Loading,
    Info(Properties),
    Apps(Chooser),
    Run(Prompt),
    Text(Vec<String>),
    Jobs,
}
enum Reply {
    Network(Option<hexface_thunar::remote::Folder>, String),
    Storage(storage::ResultPage),
    Context(Providers, Vec<ActionDef>, Vec<String>),
    Bin(Bin, Vec<Trashed>, Vec<String>),
    Plan(Plan),
    Info(Properties),
    Message(String),
    Text(Vec<String>),
}
#[derive(Default)]
pub(super) struct Files {
    network: network::Network,
    pub storage: storage::Storage,
    extra: extra::Extra,
    pub clipboard: Option<Clipboard>,
    pub owned: Option<(Offer, Vec<Target>)>,
    refresh: Option<Bin>,
    bin: Option<Bin>,
    sheet: Option<Sheet>,
    waiting: VecDeque<Sheet>,
    task: Option<Task<Reply>>,
    items: Vec<Target>,
    access: Access,
    remember: bool,
    queue: Queue,
    repeat: bool,
    log: Vec<String>,
    scroll: usize,
    page: usize,
    progress: String,
    conflict: Option<PathBuf>,
    pending: Vec<String>,
}
fn err(text: &str) -> io::Error {
    io::Error::other(text)
}
fn op(label: &str, action: Op) -> Control {
    button(&format!("file-{action:?}"), label, Cmd::File(action), false)
}
fn info(label: &str) -> Control {
    button("file-line", label, Cmd::None, false)
}
impl Files {
    pub fn poll_indicator(&mut self, home: &Path) -> bool {
        if self
            .extra
            .watch
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return false;
        }
        self.extra.watch = Some(Instant::now());
        let full = Bin::current(home)
            .ok()
            .and_then(|b| fs::read_dir(b.path().join("files")).ok())
            .is_some_and(|mut entries| entries.next().is_some());
        std::mem::replace(&mut self.extra.full, full) != full
    }
    pub fn indicator(&self) -> bool {
        self.extra.full
    }
    pub fn busy(&self) -> bool {
        self.network.writing || self.queue.active()
    }
    pub fn showing(&self) -> bool {
        self.sheet.is_some()
    }
    fn show(&mut self, sheet: Sheet) {
        self.scroll = 0;
        self.sheet = Some(sheet)
    }
    fn next(&mut self) {
        self.scroll = 0;
        self.remember = false;
        self.sheet = self.waiting.pop_front();
        if self.sheet.is_none() && !self.pending.is_empty() {
            let log = std::mem::take(&mut self.pending);
            self.show(Sheet::Text(log))
        }
    }
    fn start(&mut self, task: Task<Reply>) {
        self.task = Some(task);
        self.show(Sheet::Loading)
    }
    fn browse(&mut self, bin: Bin) -> io::Result<()> {
        self.start(Task::once(move |stop| {
            let (rows, errors) = bin.list(stop)?;
            Ok(Reply::Bin(bin, rows, errors))
        })?);
        Ok(())
    }
    pub fn paste(&mut self, offer: Offer, dest: Destination) -> io::Result<()> {
        let guards = self
            .owned
            .as_ref()
            .filter(|(o, _)| o == &offer)
            .map(|(_, g)| g.clone())
            .unwrap_or_default();
        self.submit(Job::Paste(offer, dest, guards))
    }
    pub fn drop_files(
        &mut self,
        items: Vec<Target>,
        dest: Destination,
        action: DropAction,
    ) -> io::Result<()> {
        dest.check(&items)?;
        if action == DropAction::Ask {
            self.show(Sheet::Drop(items, dest));
            Ok(())
        } else {
            self.submit(Job::Drop(items, dest, action))
        }
    }
    fn submit(&mut self, job: Job) -> io::Result<()> {
        self.queue.submit(job)?;
        self.sheet = None;
        self.progress = "Queued".into();
        Ok(())
    }
    pub fn title(&self) -> &'static str {
        if self.conflict.is_some() {
            "Conflict"
        } else {
            "File"
        }
    }
    pub fn status(&self) -> String {
        if self.busy() {
            format!("{} · ", self.progress)
        } else {
            String::new()
        }
    }
    pub fn panel(&mut self, w: u32, h: u32) -> Option<Vec<Control>> {
        let dialog = self.sheet.as_ref()?;
        let mut rows: Vec<Vec<Control>> = vec![];
        let title = match dialog {
            Sheet::Network(page) => self.network_panel(page, &mut rows),
            Sheet::Storage(page) => self.storage.panel(page, &mut rows),
            Sheet::Batch => {
                self.extra.plan(&mut rows);
                "Bulk rename"
            }
            Sheet::Preferences => {
                self.extra.preferences(&mut rows);
                "Preferences"
            }
            Sheet::Rules => {
                self.extra.rules(&mut rows);
                "Rename rules"
            }
            Sheet::Context => {
                self.extra.context(&mut rows);
                for (i, v) in self.storage.volumes.iter().enumerate() {
                    if v.removable && v.filesystem && !v.readonly {
                        rows.push(vec![op(
                            &format!("Send to {}", v.label),
                            Op::Storage(storage::Action::Send(i)),
                        )])
                    }
                }
                "Selection actions"
            }
            Sheet::Drop(items, dest) => {
                rows.push(vec![info(&format!(
                    "{} items into {}",
                    items.len(),
                    display(dest.path.as_os_str())
                ))]);
                rows.push(vec![
                    op("Copy here", Op::Drop(DropAction::Copy)),
                    op("Move here", Op::Drop(DropAction::Move)),
                    op("Link here", Op::Drop(DropAction::Link)),
                ]);
                "Choose drop action"
            }
            Sheet::Confirm(title, job) => {
                rows.push(vec![info(title)]);
                let (action, paths): (_, Vec<_>) = match job {
                    Job::Restore(t, _) => ("Create folders and restore", vec![&t.original]),
                    Job::Delete(ts) => ("Delete permanently", ts.iter().map(|t| &t.path).collect()),
                    Job::Empty(ts) => (
                        "Empty permanently",
                        ts.iter().map(|t| &t.original).collect(),
                    ),
                    _ => return None,
                };
                rows.push(vec![op(
                    &format!("{} · {} items", action, paths.len()),
                    Op::Confirm,
                )]);
                for path in paths {
                    rows.push(vec![info(&display(path.as_os_str()))]);
                }
                "Confirm scope"
            }
            Sheet::Bin(bin, items, errors) => {
                rows.push(vec![info(&display(bin.path().as_os_str()))]);
                if items.is_empty() {
                    rows.push(vec![info("No recoverable items")]);
                } else {
                    rows.push(vec![op(
                        &format!("Empty Trash… ({} items)", items.len()),
                        Op::Empty,
                    )]);
                }
                for line in errors {
                    rows.push(vec![info(line)])
                }
                for (i, t) in items.iter().enumerate() {
                    rows.push(vec![info(&display(t.original.as_os_str()))]);
                    rows.push(vec![
                        info(&format!("Deleted {}", t.deleted.replace('T', " "))),
                        op("Restore", Op::Restore(i)),
                    ]);
                }
                "Trash on this volume"
            }
            Sheet::Menu => {
                rows.extend([
                    vec![
                        op("Open selected", Op::Open(false)),
                        op("Open with…", Op::Open(true)),
                        op("Properties", Op::Info),
                    ],
                    vec![
                        op("New file", Op::Edit(Form::File)),
                        op("New folder", Op::Edit(Form::Folder)),
                        op("Use as template", Op::Edit(Form::Template)),
                    ],
                    vec![
                        op("Rename", Op::Edit(Form::Rename)),
                        op("Create link", Op::Edit(Form::Link)),
                        op("Copy into…", Op::Edit(Form::Copy)),
                        op("Move into…", Op::Edit(Form::Move)),
                    ],
                    vec![
                        op("Cut", Op::Copy(true)),
                        op("Copy", Op::Copy(false)),
                        op("Paste", Op::Paste(false)),
                        op("Paste into folder", Op::Paste(true)),
                    ],
                    vec![
                        op("Move to Trash", Op::Trash),
                        op("Browse Trash", Op::Bin),
                        op("Delete permanently…", Op::Erase),
                    ],
                    vec![
                        op("Undo", Op::Undo),
                        op("Redo", Op::Redo),
                        op("Jobs", Op::Jobs),
                    ],
                    vec![
                        op("Bulk rename", Op::Bulk),
                        op("Actions", Op::Context),
                        op("Preferences", Op::Preferences),
                    ],
                    vec![
                        op("Devices", Op::Storage(storage::Action::List)),
                        op("Media settings", Op::Storage(storage::Action::Defaults)),
                    ],
                ]);
                "File actions"
            }
            Sheet::Loading if self.network.writing => {
                rows.push(vec![info("Waiting for the server…")]);
                "Network operation"
            }
            Sheet::Loading if self.storage.progress.is_some() => {
                rows.push(vec![info(
                    self.storage.progress.as_deref().unwrap_or_default(),
                )]);
                "Device operation"
            }
            Sheet::Loading => {
                rows.push(vec![info("Working…")]);
                "Reading selection"
            }
            Sheet::Text(lines) => {
                for line in lines {
                    rows.push(vec![info(line)])
                }
                "Details"
            }
            Sheet::Info(data) => {
                rows.push(vec![info(&format!(
                    "{} items · {} bytes · {} unreadable",
                    data.count, data.bytes, data.skipped
                ))]);
                for line in &data.lines {
                    rows.push(vec![info(line)])
                }
                let a = self.access;
                rows.push(vec![info(&format!(
                    "Mode {:03o} · mixed {:03o} · mask {:03o} · group {}",
                    (data.mode & !a.mask) | a.bits,
                    data.mixed & !a.mask,
                    a.mask,
                    a.group.map_or("unchanged".into(), |g| g.to_string())
                ))]);
                rows.push(vec![
                    op("Edit mode", Op::Edit(Form::Mode)),
                    op("Set group", Op::Edit(Form::Group)),
                ]);
                rows.push(vec![
                    op(
                        if a.recursive {
                            "✓ Include contents"
                        } else {
                            "Include contents"
                        },
                        Op::Recursive,
                    ),
                    op("Apply changes", Op::Apply),
                ]);
                "Properties and permissions"
            }
            Sheet::Apps(choice) => {
                rows.push(vec![info(&format!(
                    "{} · {} selected",
                    choice.mime,
                    choice.items.len()
                ))]);
                if choice.handlers.is_empty() {
                    rows.push(vec![info("No compatible application registered")])
                }
                rows.push(vec![op(
                    if self.remember {
                        "✓ Save as default"
                    } else {
                        "Open once · click to save as default"
                    },
                    Op::Remember,
                )]);
                for (i, app) in choice.handlers.iter().enumerate() {
                    rows.push(vec![op(
                        &format!("{}  ·  {}", app.name, app.id),
                        Op::Launch(i),
                    )])
                }
                "Open with"
            }
            Sheet::Run(prompt) => {
                rows.push(vec![info(&display(prompt.item.path.as_os_str()))]);
                rows.push(vec![info(if prompt.trusted {
                    "Marked trusted. Confirm before running."
                } else {
                    "Untrusted file. Run only if you trust its source."
                })]);
                rows.push(vec![
                    op("View text", Op::Display),
                    op("Open in editor", Op::Editor),
                ]);
                rows.push(vec![
                    op(
                        if prompt.desktop {
                            "Run launcher"
                        } else {
                            "Run program"
                        },
                        Op::Run,
                    ),
                    op("Skip", Op::Next),
                ]);
                "Confirm execution"
            }
            Sheet::Jobs => {
                let state = self.queue.progress();
                if let Some(conflict) = state.conflict {
                    rows.push(vec![info(&format!(
                        "Already exists · {}",
                        display(conflict.path.as_os_str())
                    ))]);
                    rows.push(vec![
                        op("Skip", Op::Resolve(Choice::Skip)),
                        op("Keep both", Op::Resolve(Choice::Rename)),
                    ]);
                    if conflict.replace {
                        rows.push(vec![op(
                            "Replace permanently (cannot undo)",
                            Op::Resolve(Choice::Replace),
                        )])
                    }
                    rows.push(vec![
                        op(
                            if self.repeat {
                                "✓ Apply to all"
                            } else {
                                "Apply to all"
                            },
                            Op::Repeat,
                        ),
                        op("Cancel job", Op::Cancel),
                    ]);
                } else if self.busy() {
                    rows.push(vec![info(&self.progress)]);
                    rows.push(vec![info(&display(state.current.as_os_str()))]);
                    rows.push(vec![
                        op(
                            if self.queue.paused() {
                                "Resume"
                            } else {
                                "Pause"
                            },
                            Op::Pause,
                        ),
                        op("Cancel job", Op::Cancel),
                        op("Clear queue", Op::Clear),
                    ]);
                } else if self.log.is_empty() {
                    rows.push(vec![info("No jobs in this window")])
                }
                for line in &self.log {
                    rows.push(vec![info(line)])
                }
                "File jobs"
            }
        };
        let mut out = vec![];
        self.page = (h.saturating_sub(42) / 36).clamp(1, 18) as usize;
        if self.scroll >= rows.len() {
            self.scroll = 0
        }
        let mut bar = vec![info(title)];
        if rows.len() > self.page {
            bar.extend([op("Previous", Op::More(false)), op("Next", Op::More(true))])
        }
        bar.push(op(
            if matches!(dialog, Sheet::Jobs) {
                "Hide"
            } else {
                "Cancel"
            },
            Op::Dismiss,
        ));
        row(&mut out, [0, 0, w, 38], bar);
        for (i, line) in rows
            .into_iter()
            .skip(self.scroll)
            .take(self.page)
            .enumerate()
        {
            row(&mut out, [0, 40 + 36 * i as u32, w, 36], line)
        }
        Some(out)
    }
}
impl View {
    fn capture(&self, partial: bool) -> io::Result<(Vec<Target>, Vec<String>)> {
        Self::capture_pane(self.work.pane(), partial)
    }
    pub(super) fn capture_pane(p: &Pane, partial: bool) -> io::Result<(Vec<Target>, Vec<String>)> {
        let mut errors = vec![];
        let mut items = vec![];
        for &i in &p.order {
            let e = &p.rows()[i];
            if !p.selection.names.contains(&e.name) {
                continue;
            }
            let path = p.path.join(&e.name);
            match Target::new(&path) {
                Ok(t) if Some((t.stamp.dev, t.stamp.ino)) == e.identity => items.push(t),
                _ => errors.push(format!("{} is missing or changed", path.display())),
            }
        }
        if items.is_empty() || (!partial && !errors.is_empty()) {
            return Err(io::Error::other(
                errors
                    .first()
                    .cloned()
                    .unwrap_or("Select an item first".into()),
            ));
        }
        Ok((items, errors))
    }
    fn file_form(&mut self, form: Form) -> io::Result<()> {
        let p = self.work.pane();
        let mut text = String::new();
        if !matches!(form, Form::File | Form::Folder | Form::Mode | Form::Group) {
            self.files.items = self.capture(false)?.0;
            let target = &self.files.items[0];
            if !matches!(form, Form::Copy | Form::Move) && self.files.items.len() != 1 {
                return Err(err("Choose exactly one item"));
            }
            if matches!(form, Form::Copy | Form::Move) {
                let dest = self
                    .other
                    .as_ref()
                    .map_or(&p.path, |work| &work.pane().path);
                text = dest.to_str().map(String::from).unwrap_or(uri(dest)?);
            } else if form == Form::Rename {
                text = if target.path.symlink_metadata()?.is_dir() {
                    target.path.file_name()
                } else {
                    target.path.file_stem()
                }
                .and_then(OsStr::to_str)
                .ok_or_else(|| err("Enter a new name for this item"))?
                .into();
            } else if form == Form::Link {
                text = format!("Link to {}", caption(&target.path))
            }
        }
        if form == Form::Mode {
            text = "---".into()
        }
        self.files.sheet = None;
        self.editor = Some(Editor {
            kind: Edit::File(form),
            caret: text.len(),
            text,
            anchor: Some(0),
            pending: None,
            choices: vec![],
            cursor: 0,
        });
        Ok(())
    }
    pub(super) fn file_accept(&mut self, form: Form, text: String) -> io::Result<()> {
        let p = self.work.pane();
        let items = &self.files.items;
        let source = || {
            items
                .first()
                .cloned()
                .ok_or_else(|| err("Selection changed"))
        };
        let job = match form {
            Form::Network(input) => {
                if let Err(e) = self.network_input(input, text) {
                    self.files.return_to_network(Some(e.to_string()))
                }
                return Ok(());
            }
            Form::Media(k) => return self.save_command(k, text),
            Form::Name(_) | Form::Rule | Form::Shortcut => return self.accept_extra(form, text),
            Form::File | Form::Folder => Job::Create {
                path: jobs::child(&p.path, text.as_ref())?,
                folder: form == Form::Folder,
            },
            Form::Template => Job::Template(source()?, jobs::child(&p.path, text.as_ref())?),
            Form::Rename => {
                let src = source()?;
                let mut name = OsString::from(&text);
                if text.is_empty() {
                    return Err(err("Name cannot be empty"));
                }
                if !src.path.symlink_metadata()?.is_dir() {
                    if let Some(ext) = src.path.extension() {
                        name.push(".");
                        name.push(ext)
                    }
                }
                let dest = jobs::child(src.path.parent().ok_or_else(|| err("No parent"))?, &name)?;
                Job::Rename(src, dest)
            }
            Form::Link => Job::Link(source()?, jobs::child(&p.path, text.as_ref())?),
            Form::Move | Form::Copy => Job::Transfer {
                items: items.clone(),
                directory: local_path(&p.path, text.as_ref())?,
                moving: form == Form::Move,
            },
            Form::Mode | Form::Group => {
                if form == Form::Group {
                    let g = text
                        .parse::<u32>()
                        .map_err(|_| err("Enter a numeric group ID"))?;
                    if g == u32::MAX {
                        return Err(err("Invalid group ID"));
                    }
                    self.files.access.group = Some(g)
                } else {
                    if text.len() != 3 {
                        return Err(err("Use three octal digits or - to preserve a class"));
                    }
                    let (mut mask, mut bits) = (0, 0);
                    for ch in text.chars() {
                        mask *= 8;
                        bits *= 8;
                        if ch != '-' {
                            mask += 7;
                            bits += ch.to_digit(8).ok_or_else(|| err("Use 0–7 or -"))?
                        }
                    }
                    self.files.access.mask = mask;
                    self.files.access.bits = bits;
                }
                return self.inspect();
            }
        };
        self.files.submit(job)
    }
    fn inspect(&mut self) -> io::Result<()> {
        let items = self.files.items.clone();
        let dir = self.prefs.clone();
        self.files.start(Task::once(move |stop| {
            let mut data = activation::properties(&items, stop)?;
            data.lines
                .extend(Providers::discover(&dir.join("providers")).properties);
            if items.len() == 1 {
                data.lines
                    .extend(extensions::extra_properties(&items[0]).unwrap_or_default())
            }
            Ok(Reply::Info(data))
        })?);
        Ok(())
    }
    pub(super) fn operation(&mut self, action: Op) -> io::Result<()> {
        let files = &mut self.files;
        match action {
            Op::Network(a) => {
                if let Err(e) = self.network_action(a) {
                    self.files.return_to_network(Some(e.to_string()))
                }
                return Ok(());
            }
            Op::Storage(a) => return self.storage_action(a),
            Op::Bulk
            | Op::Rules
            | Op::Rule(_)
            | Op::Order(..)
            | Op::Commit(_)
            | Op::Preferences
            | Op::Compact
            | Op::Previews
            | Op::Context
            | Op::Action(_)
            | Op::Wallpaper(_) => return self.extended(action),
            Op::Edit(form @ (Form::Rule | Form::Name(_) | Form::Shortcut)) => {
                return self.extra_form(form);
            }
            Op::Copy(cut) => {
                let items = self.capture(false)?.0;
                let offer = Offer {
                    paths: items.iter().map(|t| t.path.clone()).collect(),
                    cut,
                };
                self.files.clipboard = Some(Clipboard::Claim(offer, items));
                self.files.sheet = None;
            }
            Op::Paste(selected) => {
                let path = if selected {
                    let items = self.capture(false)?.0;
                    if items.len() != 1 {
                        return Err(err("Select one folder"));
                    }
                    items[0].path.clone()
                } else {
                    self.work.pane().path.clone()
                };
                self.files.sheet = None;
                self.files.clipboard = Some(Clipboard::Paste(Destination::new(&path)?))
            }
            Op::Drop(action) => {
                if let Some(Sheet::Drop(items, dest)) = files.sheet.take() {
                    files.drop_files(items, dest, action)?
                }
            }
            Op::Trash => {
                let items = self.capture(false)?.0;
                let bin = Bin::current(&self.work.pane().path)?;
                self.files.submit(Job::Trash(items, bin))?
            }
            Op::Bin if files.extra.empty => files.browse(Bin::current(&self.work.pane().path)?)?,
            Op::Bin => {
                files.sheet = None;
                self.work.pane_mut().route(Route::Trash)?
            }
            Op::Restore(i) => {
                let row = if let Some(Sheet::Bin(bin, rows, _)) = &files.sheet {
                    files.bin = Some(bin.clone());
                    rows.get(i)
                } else {
                    self.work.pane().trash().and_then(|list| list.items.get(i))
                };
                {
                    let row = row.ok_or_else(|| err("Trash changed"))?.clone();
                    let missing = !row.original.parent().is_some_and(Path::is_dir);
                    let job = Job::Restore(row, missing);
                    if missing {
                        files.show(Sheet::Confirm(
                            "The original folder is missing. Recreate it?".into(),
                            job,
                        ))
                    } else {
                        files.submit(job)?
                    }
                }
            }
            Op::Empty => {
                let selection = if let Some(Sheet::Bin(bin, rows, _)) = &files.sheet {
                    files.bin = Some(bin.clone());
                    Some((bin, rows))
                } else {
                    self.work
                        .pane()
                        .trash()
                        .map(|list| (&list.bin, &list.items))
                };
                if let Some((bin, rows)) = selection {
                    files.show(Sheet::Confirm(
                        format!(
                            "Cannot undo. Permanently empty listed items in {}",
                            display(bin.path().as_os_str())
                        ),
                        Job::Empty(rows.clone()),
                    ))
                }
            }
            Op::Erase => {
                let items = self.capture(false)?.0;
                self.files.show(Sheet::Confirm(
                    "Cannot undo. Delete these items and their contents without using Trash?"
                        .into(),
                    Job::Delete(items),
                ))
            }
            Op::Confirm => {
                if let Some(Sheet::Confirm(_, job)) = files.sheet.take() {
                    files.submit(job)?
                }
            }
            Op::Menu => files.show(Sheet::Menu),
            Op::Dismiss => {
                files.network.confirmation = None;
                if std::mem::take(&mut files.network.writing) {
                    files.task = None;
                    files.return_to_network(Some(
                        "Cancelled locally. Reload to check what the server completed.".into(),
                    ));
                    return Ok(());
                }
                files.storage.progress = None;
                files.storage.pending = None;
                files.storage.offer = None;
                files.task = None;
                files.sheet = None;
                files.waiting.clear();
                files.remember = false;
                files.pending.clear()
            }
            Op::More(next) => {
                files.scroll = if next {
                    files.scroll + files.page
                } else {
                    files.scroll.saturating_sub(files.page)
                }
            }
            Op::Next => files.next(),
            Op::Edit(form) => return self.file_form(form),
            Op::Open(ask) => {
                let (items, errors) = self.capture(true)?;
                self.files.pending = errors;
                self.files.start(Task::once(move |stop| {
                    Ok(Reply::Plan(activation::activate(items, ask, stop)?))
                })?);
            }
            Op::Info => {
                self.files.items = self.capture(false)?.0;
                self.files.access = Access::default();
                return self.inspect();
            }
            Op::Recursive => files.access.recursive = !files.access.recursive,
            Op::Apply => {
                if files.access.group.is_none() && files.access.mask == 0 {
                    return Err(err("No permission changes requested"));
                }
                files.submit(Job::Permissions(files.items.clone(), files.access))?
            }
            Op::Remember => files.remember = !files.remember,
            Op::Launch(i) => {
                let Some(Sheet::Apps(choice)) = files.sheet.take() else {
                    return Ok(());
                };
                let remember = files.remember;
                files.start(Task::once(move |stop| {
                    if stop.load(std::sync::atomic::Ordering::Acquire) {
                        return Err(err("Cancelled"));
                    }
                    Ok(Reply::Message(format!(
                        "Opened {} items",
                        choice.choose(i, remember)?
                    )))
                })?);
            }
            Op::Run | Op::Display | Op::Editor => {
                let Some(Sheet::Run(prompt)) = files.sheet.take() else {
                    return Ok(());
                };
                files.start(Task::once(move |stop| {
                    prompt.item.check()?;
                    if stop.load(std::sync::atomic::Ordering::Acquire) {
                        return Err(err("Cancelled"));
                    }
                    if action == Op::Run {
                        prompt.run()?;
                        return Ok(Reply::Message("Started application".into()));
                    }
                    if action == Op::Editor {
                        let mut plan = Plan::default();
                        plan.choices
                            .push(activation::chooser("text/plain".into(), vec![prompt.item]));
                        return Ok(Reply::Plan(plan));
                    }
                    let mut bytes = vec![];
                    fs::File::open(prompt.item.path)?
                        .take(32768)
                        .read_to_end(&mut bytes)?;
                    Ok(Reply::Text(
                        String::from_utf8_lossy(&bytes)
                            .lines()
                            .take(512)
                            .map(|s| display(s.as_ref()))
                            .collect(),
                    ))
                })?);
            }
            Op::Jobs => files.show(Sheet::Jobs),
            Op::Pause => files.queue.pause(!files.queue.paused()),
            Op::Cancel => files.queue.cancel(),
            Op::Clear => files.queue.cancel_queued(),
            Op::Repeat => files.repeat = !files.repeat,
            Op::Resolve(choice) => {
                files.queue.decide(choice, files.repeat);
                files.repeat = false;
                files.sheet = None
            }
            Op::Undo => files.submit(Job::Undo)?,
            Op::Redo => files.submit(Job::Redo)?,
        }
        Ok(())
    }
    pub(super) fn poll_files(&mut self) -> io::Result<()> {
        let f = &mut self.files;
        if let Some(done) = f.task.as_ref().and_then(|task| match task.rx.try_recv() {
            Ok(v) => Some(v),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err(err("File action interrupted"))),
        }) {
            f.task = None;
            f.network.writing = false;
            f.storage.progress = None;
            f.storage.pending = None;
            f.sheet = None;
            self.dirty = true;
            let reply = match done {
                Ok(reply) => reply,
                Err(e) => {
                    f.pending.push(e.to_string());
                    f.next();
                    return Ok(());
                }
            };
            match reply {
                Reply::Network(next, notice) => {
                    if let Some(folder) = next {
                        f.storage.remote = Some(folder)
                    }
                    f.return_to_network(Some(notice))
                }
                Reply::Storage(result) => return self.storage_reply(result),
                Reply::Context(providers, actions, outputs) => {
                    f.extra.providers = providers;
                    f.extra.actions = actions;
                    f.extra.outputs = outputs;
                    f.show(Sheet::Context)
                }
                Reply::Bin(bin, rows, mut errors) => {
                    if std::mem::take(&mut f.extra.empty) && !rows.is_empty() {
                        f.bin = Some(bin);
                        f.show(Sheet::Confirm(
                            "Empty the listed items permanently?".into(),
                            Job::Empty(rows),
                        ));
                        return Ok(());
                    }
                    errors.append(&mut f.pending);
                    f.show(Sheet::Bin(bin, rows, errors))
                }
                Reply::Plan(plan) => {
                    for path in plan.folders {
                        let pane = Pane::new(path, self.work.pane().hidden, self.prefs.clone())?;
                        self.work.tabs.push(Tab::single(pane));
                        self.work.active = self.work.tabs.len() - 1;
                    }
                    f.pending.extend(plan.errors);
                    f.waiting.extend(plan.prompts.into_iter().map(Sheet::Run));
                    f.waiting.extend(plan.choices.into_iter().map(Sheet::Apps));
                    if plan.opened > 0 {
                        self.work.pane_mut().message = format!("Opened {} items", plan.opened)
                    }
                    f.next();
                }
                Reply::Info(data) => f.show(Sheet::Info(data)),
                Reply::Message(s) => {
                    self.work.pane_mut().message = s;
                    f.next()
                }
                Reply::Text(lines) => {
                    f.waiting.push_front(Sheet::Text(lines));
                    f.next()
                }
            }
        }
        if let Some(done) = f.queue.poll()? {
            self.dirty = true;
            f.repeat = false;
            let summary = done.message();
            if let Some(batch) = done.recovery {
                f.extra.batch = Some(batch);
                f.extra.failure = Some(summary.clone());
                f.show(Sheet::Batch)
            }
            if let Some((old, remaining)) = &done.cut {
                if old != remaining
                    && f.owned.as_ref().is_some_and(|(o, _)| o == old)
                    && f.clipboard.is_none()
                {
                    f.clipboard = Some(Clipboard::Update(remaining.clone()))
                }
            }
            if done.refresh_bin {
                f.refresh = f.bin.take();
                if !done.failures.is_empty() {
                    f.pending.extend(done.failures.iter().cloned())
                }
            }
            f.log.insert(0, summary.clone());
            f.log.splice(1..1, done.failures);
            f.log.truncate(100);
            let p = self.work.pane_mut();
            if !p.pending() && p.query.is_none() {
                if let Some(path) = done.completed.last().filter(|item| {
                    p.trash().is_none()
                        && item.parent() == Some(&p.path)
                        && item.symlink_metadata().is_ok()
                }) {
                    p.route(Route::Reveal(path.clone()))?;
                } else {
                    p.route(Route::Go(Action::Refresh))?
                }
            }
            p.message = summary;
        }
        if f.sheet.is_none() && self.editor.is_none() {
            if let Some(bin) = f.refresh.take() {
                f.browse(bin)?;
            }
        }
        let progress = f.queue.progress();
        let conflict = progress.conflict.as_ref().map(|c| c.path.clone());
        if conflict != f.conflict {
            self.dirty = true;
            f.conflict = conflict;
            if f.conflict.is_some() && self.editor.is_none() && f.sheet.is_none() {
                f.show(Sheet::Jobs)
            }
        }
        let label = format!(
            "{} · {} items · {} bytes · {} queued",
            if f.queue.paused() {
                "Paused"
            } else {
                "Working"
            },
            progress.items,
            progress.bytes,
            f.queue.queued()
        );
        if f.progress != label {
            f.progress = label;
            self.dirty = true
        }
        Ok(())
    }
}

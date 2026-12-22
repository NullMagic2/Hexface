//! Additional File sheets share the same focus and hit-testing model on both hosts.
use super::*;
use crate::uri_launcher::{DesktopAppRegistry, DesktopDirectories};
use hexface_thunar::{
    bulk::Batch,
    extensions::{self, ActionDef, Providers},
};
#[derive(Default)]
pub(super) struct Extra {
    pub batch: Option<Batch>,
    pub candidates: Vec<Target>,
    pub scan: Option<Task<Vec<Target>>>,
    pub selected: std::collections::BTreeSet<usize>,
    pub first: usize,
    pub problem: Option<String>,
    pub failure: Option<String>,
    pub providers: Providers,
    pub actions: Vec<ActionDef>,
    pub outputs: Vec<String>,

    pub full: bool,
    pub watch: Option<Instant>,
    pub empty: bool,
}
fn exists(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if name.starts_with('/') {
        return Path::new(name).is_file();
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|dir| dir.join(name).is_file())
}
fn providers(dir: &Path) -> Providers {
    let mut p = Providers::discover(&dir.join("providers"));
    let config = dir.parent().and_then(Path::parent).unwrap_or(dir);
    p.uca(
        &config.join("Thunar/uca.xml"),
        hexface_core::shortcuts::command_argv,
    );
    p
}
fn actions(dir: &Path, items: &[Target]) -> (Providers, Vec<ActionDef>) {
    let mut p = providers(dir);
    let mut result = vec![];
    for a in &p.actions {
        if a.matches(items) {
            if a.argv.first().is_some_and(|s| exists(s)) && a.expand(items).is_ok() {
                result.push(a.clone())
            } else {
                p.issues.push(format!("{} unavailable", a.name))
            }
        }
    }
    let dirs = DesktopDirectories::from_environment();
    let mut seen = std::collections::BTreeSet::new();
    for root in &dirs.data {
        let Ok(entries) = fs::read_dir(root.join("Thunar/sendto")) else {
            continue;
        };
        for e in entries.flatten().take(64) {
            let path = e.path();
            if path.extension() != Some(OsStr::new("desktop"))
                || !seen.insert(e.file_name())
                || !path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() < 65536)
            {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let field = |name: &str| raw.lines().find_map(|s| s.strip_prefix(name));
            let Some(label) = field("Name=") else {
                continue;
            };
            if field("Hidden=") == Some("true")
                || field("NoDisplay=") == Some("true")
                || field("Type=") != Some("Application")
            {
                continue;
            }
            let Some(command) = field("Exec=") else {
                continue;
            };
            let Ok(args) = hexface_core::shortcuts::command_argv(command) else {
                continue;
            };
            let Some(program) = args.first() else {
                continue;
            };
            if !exists(field("TryExec=").unwrap_or(program))
                || command.contains("thunar-sendto-email")
            {
                continue;
            }
            let Some(path) = path.to_str() else { continue };
            let action = ActionDef {
                name: format!("{SEND_PREFIX}{label}"),
                argv: vec![
                    "/usr/bin/gio".into(),
                    "launch".into(),
                    path.replace('%', "%%"),
                    "%F".into(),
                ],
                pattern: "*".into(),
                kinds: field("MimeType=")
                    .unwrap_or("")
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
            };
            if action.matches(items) {
                result.push(action)
            }
        }
    }
    if exists("/usr/bin/xdg-email")
        && DesktopAppRegistry::new(&dirs)
            .default_for_type("x-scheme-handler/mailto")
            .is_some()
        && items.iter().all(|i| i.path.is_file())
    {
        let mut argv = vec!["/usr/bin/xdg-email".into()];
        for item in items {
            if let Some(path) = item.path.to_str() {
                argv.extend(["--attach".into(), path.replace('%', "%%")])
            }
        }
        if argv.len() == 1 + items.len() * 2 {
            result.push(ActionDef {
                name: format!("{SEND_PREFIX}email"),
                argv,
                pattern: "*".into(),
                kinds: vec![],
            })
        }
    }
    (p, result)
}
impl Extra {
    pub fn plan(&self, rows: &mut Vec<Vec<Control>>) {
        let Some(batch) = &self.batch else { return };
        if let Some(reason) = &self.failure {
            rows.push(vec![info(reason)]);
            rows.push(vec![
                op("Retry", Op::Commit(false)),
                op("Roll back", Op::Commit(true)),
            ]);
        } else {
            rows.push(vec![
                op("Edit rule", Op::Edit(Form::Rule)),
                op("Rules", Op::Rules),
                if batch.ready() {
                    op("Apply rename", Op::Commit(false))
                } else {
                    info("Resolve conflicts or edit names")
                },
            ]);
            rows.push(vec![
                info(&format!("Rule · {}", batch.rule)),
                op("Add selected", Op::AddFiles),
            ]);
            if let Some(problem) = &self.problem {
                rows.push(vec![info(problem)])
            }
            if !self.candidates.is_empty() {
                rows.push(vec![
                    op("‹", Op::BrowseBatch(false)),
                    info("Drag more files into the table"),
                    op("›", Op::BrowseBatch(true)),
                ]);
                let shelf = self
                    .candidates
                    .iter()
                    .enumerate()
                    .skip(self.first)
                    .take(3)
                    .map(|(i, t)| {
                        let mut cell = op(&caption(&t.path), Op::Candidate(i));
                        cell.active = self.selected.contains(&i);
                        cell
                    })
                    .collect();
                rows.push(shelf);
            }
        }
        rows.push(vec![
            info("Original · drag to move"),
            info("New name · click to edit"),
            info("Status"),
            info("Order"),
        ]);
        for (i, row) in batch.rows.iter().enumerate() {
            if self.failure.is_some() {
                rows.push(vec![
                    info(&caption(&row.current.path)),
                    info(&caption(&row.proposed)),
                    info(row.conflict.as_deref().unwrap_or("Pending")),
                ]);
                continue;
            }
            let mut status = info(row.conflict.as_deref().unwrap_or("Ready"));
            status.name = format!("rename-status-{i}");
            status.active = row.conflict.is_some();
            rows.push(vec![
                op(&caption(&row.original), Op::Row(i)),
                op(&caption(&row.proposed), Op::Edit(Form::Name(i))),
                status,
                op("↑", Op::Order(i, false)),
                op("↓", Op::Order(i, true)),
            ]);
        }
    }
    pub fn rules(&self, rows: &mut Vec<Vec<Control>>) {
        for (i, rule) in RULES.iter().enumerate() {
            rows.push(vec![op(rule, Op::Rule(i))])
        }
        for (i, (name, _)) in self.providers.rules.iter().enumerate() {
            rows.push(vec![op(name, Op::Rule(RULES.len() + i))])
        }
    }
}
/// Starts the name of an action that sends files somewhere, as in Thunar's Send To menu.
const SEND_PREFIX: &str = "Send to ";

const RULES: [&str; 8] = [
    "number 1 3 File-",
    "lower",
    "upper",
    "title",
    "date",
    "insert 0 New-",
    "remove 0 1",
    "replace old=>new",
];
impl Files {
    /// The actions that send the selection somewhere, or all the others.
    pub(in super::super) fn action_rows(&self, sending: bool) -> Vec<Control> {
        let actions = self.extra.actions.iter().enumerate();
        actions
            .filter_map(|(i, a)| {
                let place = a.name.strip_prefix(SEND_PREFIX);
                (place.is_some() == sending)
                    .then(|| op(place.unwrap_or(&a.name), Op::Action(i)))
            })
            .collect()
    }

    pub(in super::super) fn wallpaper_rows(&self) -> Vec<Control> {
        let outputs = self.extra.outputs.iter().enumerate();
        outputs
            .map(|(i, n)| {
                let label = format!("Set wallpaper on {n} · workspace 1");
                op(&label, Op::Wallpaper(i))
            })
            .collect()
    }

    /// Stops waiting for a context menu that another command has replaced.
    pub(in super::super) fn forget_context(&mut self) {
        self.context = None;
    }
}

impl View {
    pub(super) fn edit_extra(&mut self, form: Form, text: String) {
        self.files.sheet = None;
        self.editor = Some(Editor {
            kind: Edit::File(form),
            caret: text.len(),
            text,
            anchor: Some(0),
            pending: None,
            choices: vec![],
            cursor: 0,
        })
    }
    pub(super) fn extra_form(&mut self, form: Form) -> io::Result<()> {
        let batch = || {
            self.files
                .extra
                .batch
                .as_ref()
                .ok_or_else(|| err("No rename preview"))
        };
        let text = match form {
            Form::Rule => batch()?.rule.clone(),
            Form::Name(i) => caption(
                &batch()?
                    .rows
                    .get(i)
                    .ok_or_else(|| err("Unknown row"))?
                    .proposed,
            ),
            Form::Shortcut(i) => self.settings.keys.0[i].clone(),
            _ => return Err(err("Unknown editor")),
        };
        self.edit_extra(form, text);
        Ok(())
    }
    pub(super) fn accept_extra(&mut self, form: Form, text: String) -> io::Result<()> {
        if let Form::Shortcut(i) = form {
            self.files.show(Sheet::Preferences);
            self.files.tab = 4;
            self.settings.swap = None;
            let key = text.trim().to_ascii_uppercase();
            if !hexface_thunar::chrome::Keys::valid(&key) {
                self.settings.notice = "Reserved or unsupported shortcut".into();
                return Ok(());
            }
            let mut keys = self.settings.keys.clone();
            if let Some(j) = keys.assign(i, &key) {
                self.settings.swap = Some((i, j, keys));
            } else if let Err(e) = self.settings.save_keys(keys) {
                self.settings.notice = e.to_string()
            }
            return Ok(());
        }
        let b = self
            .files
            .extra
            .batch
            .as_mut()
            .ok_or_else(|| err("No plan"))?;
        if let Form::Name(i) = form {
            b.edit(i, &text)?
        } else {
            b.preview(&text)
        }
        self.files.show(Sheet::Batch);
        Ok(())
    }
    fn bulk(&mut self, items: Vec<Target>) -> io::Result<()> {
        let mut b = Batch::new(items)?;
        b.preview(RULES[0]);
        let f = &mut self.files;
        f.extra.providers = providers(&self.prefs);
        f.extra.candidates.clear();
        f.extra.first = 0;
        f.extra.selected.clear();
        f.extra.problem = None;
        if let Some(parent) = b.rows[0].original.parent() {
            let skip: std::collections::BTreeSet<_> =
                b.rows.iter().map(|r| r.original.clone()).collect();
            let folder = parent.to_owned();
            f.extra.scan = Some(Task::once(move |stop| {
                let mut candidates = vec![];
                for entry in fs::read_dir(folder)?.flatten() {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let path = entry.path();
                    if !skip.contains(&path)
                        && !entry.file_name().to_string_lossy().starts_with('.')
                        && let Ok(target) = Target::new(&path)
                    {
                        candidates.push(target)
                    }
                }
                candidates.sort_by(|a, b| a.path.cmp(&b.path));
                Ok(candidates)
            })?);
        }
        f.extra.batch = Some(b);
        f.extra.failure = None;
        f.show(Sheet::Batch);
        Ok(())
    }
    /// Finds the actions that the File menu offers for the selection.
    pub(in super::super) fn gather_actions(&mut self) {
        self.files.extra.actions.clear();
        self.files.extra.outputs.clear();
        if let Ok((items, _)) = self.capture(false) {
            self.files.extra.actions = actions(&self.prefs, &items).1;
            self.files.items = items;
        }
    }
    pub(in super::super) fn context_at(&mut self, i: usize) {
        let Some([x, y, w, h]) = self.controls.get(i).map(|c| c.bounds) else {
            return;
        };
        self.context_point(i, [x + w / 2, y + h / 2])
    }
    pub(in super::super) fn context_point(&mut self, i: usize, anchor: [u32; 2]) {
        self.input.last = None;
        self.leave_item();
        if self.files.showing() || self.editor.is_some() {
            return;
        }
        self.context_anchor = Some(anchor);
        if self.chrome_context(i) {
            return;
        }
        if let Some(Cmd::Pick(s, n)) = self.controls.get(i).map(|v| v.cmd.clone()) {
            if self.book(s).is_none() {
                return;
            }
            self.focus_book(s);
            let p = self.work.pane_mut();
            if p.order
                .get(n)
                .is_some_and(|&j| !p.selection.names.contains(&p.rows()[j].name))
            {
                p.pick(n, false, false)
            }
            self.handle(Cmd::File(Op::Context), 0)
        } else if let Some(Cmd::Blank(side)) = self.controls.get(i).map(|c| c.cmd.clone()) {
            self.focus_book(side);
            self.work.pane_mut().selection = Default::default();
            self.handle(Cmd::Menu(Menu::Background), 0);
        }
    }
    pub(in super::super) fn drop_rename(&mut self, source: Op, index: usize) {
        let e = &mut self.files.extra;
        match source {
            Op::Row(i) => {
                if let Some(b) = e.batch.as_mut() {
                    b.reorder(i, index)
                }
            }
            Op::Candidate(i) => {
                e.selected.insert(i);
                self.handle(Cmd::File(Op::AddFiles), 0);
            }
            _ => (),
        }
        self.dirty = true;
    }
    pub(super) fn extended(&mut self, op: Op) -> io::Result<()> {
        match op {
            Op::Bulk if self.files.extra.failure.is_some() && self.files.extra.batch.is_some() => {
                self.files.show(Sheet::Batch)
            }
            Op::Bulk => {
                let mut child = Self::new(
                    Tab::single(self.work.pane().duplicate()?),
                    self.home.clone(),
                    self.prefs.clone(),
                );
                child.bulk(self.capture(false)?.0)?;
                child.files.batch_window = true;
                self.files.sheet = None;
                self.additional.push_back(child);
            }
            Op::Row(_) => (),
            Op::BrowseBatch(next) => {
                let e = &mut self.files.extra;
                if next && e.first + 3 < e.candidates.len() {
                    e.first += 3
                } else if !next {
                    e.first = e.first.saturating_sub(3)
                }
            }
            Op::Candidate(i) => {
                let set = &mut self.files.extra.selected;
                if !set.remove(&i) {
                    set.insert(i);
                }
            }
            Op::AddFiles => {
                let e = &mut self.files.extra;
                let items = e
                    .selected
                    .iter()
                    .filter_map(|i| e.candidates.get(*i).cloned())
                    .collect();
                if let Some(b) = &mut e.batch {
                    match b.append(items) {
                        Ok(()) => {
                            for &i in e.selected.iter().rev() {
                                e.candidates.remove(i);
                            }
                            e.selected.clear();
                            e.first = 0;
                            e.problem = None;
                        }
                        Err(err) => e.problem = Some(err.to_string()),
                    }
                }
            }
            Op::Rules => self.files.show(Sheet::Rules),
            Op::Rule(i) => {
                let e = &mut self.files.extra;
                let rule = if let Some(rule) = RULES.get(i) {
                    *rule
                } else {
                    e.providers
                        .rules
                        .get(i - RULES.len())
                        .ok_or_else(|| err("Missing rule"))?
                        .1
                        .as_str()
                };
                if let Some(batch) = e.batch.as_mut() {
                    batch.preview(rule)
                }
                self.files.show(Sheet::Batch)
            }
            Op::Order(i, down) => {
                if let Some(batch) = self.files.extra.batch.as_mut() {
                    batch.reorder(i, if down { i + 1 } else { i.saturating_sub(1) })
                }
            }
            Op::Commit(back) => {
                let b = self
                    .files
                    .extra
                    .batch
                    .as_ref()
                    .ok_or_else(|| err("No plan"))?
                    .clone();
                self.files.submit(Job::Batch(b, back))?;
                self.files.extra.batch = None;
            }
            Op::Preferences => {
                self.files.extra.providers = providers(&self.prefs);
                self.settings.check_local(&self.prefs);
                self.settings.check_policy();
                self.files.show(Sheet::Preferences)
            }
            Op::Swap(confirm) => {
                if let Some((_, _, keys)) = self.settings.swap.take()
                    && confirm
                {
                    if let Err(e) = self.settings.save_keys(keys) {
                        self.settings.notice = e.to_string()
                    }
                }
            }
            Op::Side(mode) => {
                if let Err(e) = self.settings.write("/side-pane", &mode.to_string()) {
                    self.settings.notice = e.to_string()
                } else {
                    // Apply the side only after the channel confirms the write.
                    self.settings.side_pending();
                }
            }
            Op::Previews | Op::Compact => {
                let (key, enabled) = if op == Op::Previews {
                    ("/previews", self.settings.previews)
                } else {
                    ("/compact-toolbar", self.settings.compact)
                };
                self.settings
                    .write(key, if enabled { "false" } else { "true" })?;
                self.files.sheet = None
            }
            Op::Context => {
                if self.work.pane().selection.names.is_empty() {
                    self.open_menu(Menu::Background);
                    return Ok(());
                }
                let items = self.capture(false)?.0;
                self.files.items = items.clone();
                let dir = self.prefs.clone();
                let outputs = self.outputs.clone();
                self.files.extra.actions.clear();
                self.files.extra.outputs.clear();
                let reader = Task::once(move |_| {
                    let (providers, actions) = actions(&dir, &items);
                    let wallpaper = items.len() == 1
                        && extensions::extra_properties(&items[0])
                            .is_ok_and(|lines| lines.iter().any(|l| l.starts_with("Image · ")))
                        && crate::xfconf::XfconfChannel::connect_session("xfce4-desktop").is_ok();
                    Ok(Reply::Context(
                        providers,
                        actions,
                        if wallpaper { outputs } else { vec![] },
                    ))
                })?;
                self.files.context = Some((Instant::now(), reader));
            }
            Op::Action(i) => {
                self.files
                    .extra
                    .actions
                    .get(i)
                    .ok_or_else(|| err("Action disappeared"))?
                    .run(&self.files.items)?;
                self.files.sheet = None;
            }
            Op::Wallpaper(i) => {
                let output = self
                    .files
                    .extra
                    .outputs
                    .get(i)
                    .ok_or_else(|| err("Output disappeared"))?;
                if !self.outputs.contains(output) {
                    return Err(err("Output disconnected"));
                }
                let key = extensions::wallpaper_key(output, 0)?;
                let item = self
                    .files
                    .items
                    .first()
                    .ok_or_else(|| err("Missing image"))?
                    .clone();
                self.files.start(Task::once(move |_| {
                    item.check()?;
                    let mut channel =
                        crate::xfconf::XfconfChannel::connect_session("xfce4-desktop")
                            .map_err(|e| io::Error::other(e.to_string()))?;
                    channel
                        .set_typed(
                            &key,
                            item.path
                                .to_str()
                                .ok_or_else(|| err("Invalid image path"))?
                                .to_owned(),
                        )
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    Ok(Reply::Message("Wallpaper updated".into()))
                })?)
            }
            _ => return Err(err("Unsupported action")),
        }
        Ok(())
    }
    pub(in super::super) fn remote(
        &mut self,
        r: hexface_thunar::integration::Request,
    ) -> io::Result<()> {
        let items = || {
            r.paths
                .iter()
                .map(|p| Target::new(p))
                .collect::<io::Result<Vec<_>>>()
        };
        match r.action.as_str() {
            "info" => {
                self.files.items = items()?;
                self.inspect()?
            }
            "bulk" => self.bulk(items()?)?,
            "prefs" => self.operation(Op::Preferences)?,
            "bin" | "empty" => {
                self.files.extra.empty = r.action == "empty";
                self.operation(Op::Bin)?
            }
            "trash" => {
                let mut bins = std::collections::BTreeMap::<PathBuf, (Bin, Vec<Target>)>::new();
                for t in items()? {
                    let bin = Bin::current(t.path.parent().ok_or_else(|| err("Invalid folder"))?)?;
                    bins.entry(bin.path().into())
                        .or_insert_with(|| (bin, vec![]))
                        .1
                        .push(t);
                }
                for (_, (bin, ts)) in bins {
                    self.files.submit(Job::Trash(ts, bin))?
                }
            }
            "erase" => self.files.show(Sheet::Confirm(
                "Delete these items permanently?".into(),
                Job::Delete(items()?),
            )),
            "copy" | "move" | "link" => {
                let dest = Destination::new(
                    r.destination
                        .as_deref()
                        .ok_or_else(|| err("No destination"))?,
                )?;
                self.files.drop_files(
                    items()?,
                    dest,
                    match r.action.as_str() {
                        "link" => DropAction::Link,
                        "move" => DropAction::Move,
                        _ => DropAction::Copy,
                    },
                )?
            }
            "rename" => {
                self.files.items = items()?;
                self.rename_editor()?;
            }
            "file" | "folder" => self.file_form(if r.action == "folder" {
                Form::Folder
            } else {
                Form::File
            })?,
            _ => return Err(err("Unknown file service operation")),
        }
        Ok(())
    }
}

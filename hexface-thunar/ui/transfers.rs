//! One native progress window per process. Each browser keeps its undo
//! journal. The registry keeps active workers alive after their owner exits.
use super::*;
use jobs::{Conflict, JobRow, Outcome, Verb};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
type Shared = Rc<RefCell<Queue>>;
#[derive(Default)]
struct Registry {
    lanes: Vec<Shared>,
    open: bool,
    history: VecDeque<(u64, String, Vec<String>)>,
}
thread_local! {static REGISTRY:RefCell<Registry>=RefCell::new(Registry::default());}

#[derive(Default)]
pub(super) struct Lane {
    queue: Shared,
    since: Option<Instant>,
}
fn record(id: u64, title: String, result: &Outcome) {
    REGISTRY.with_borrow_mut(|r| {
        r.history.push_front((
            id,
            format!("#{id}   {title}   ·   {}", result.message()),
            result.failures.clone(),
        ));
        r.history.truncate(48);
    });
}
fn tick(q: &Shared) -> io::Result<Option<Outcome>> {
    let mut lane = q.borrow_mut();
    let previous = lane.current_id();
    let done = lane.poll()?;
    if let Some(result) = &done {
        record(previous.unwrap_or(0), "Finished".into(), result)
    }
    Ok(done)
}
impl Lane {
    pub(super) fn submit(&mut self, job: Job) -> io::Result<()> {
        if !self.active() {
            self.since = Some(Instant::now())
        }
        self.queue.borrow_mut().submit(job)?;
        REGISTRY.with_borrow_mut(|r| {
            r.lanes.retain(|q| q.borrow().active());
            if !r.lanes.iter().any(|q| Rc::ptr_eq(q, &self.queue)) {
                r.lanes.push(self.queue.clone());
            }
        });
        Ok(())
    }
    pub(super) fn active(&self) -> bool {
        self.queue.borrow().active()
    }
    pub(super) fn poll(&self) -> io::Result<Option<Outcome>> {
        tick(&self.queue)
    }
    pub(super) fn queued(&self) -> usize {
        self.queue.borrow().queued()
    }
    pub(super) fn paused(&self) -> bool {
        self.queue.borrow().paused()
    }
    pub(super) fn progress(&self) -> jobs::Progress {
        self.queue.borrow().progress()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Action {
    Expand,
    Pause,
    Cancel,
    Repeat(u64),
    Decide(u64, Choice),
    /// The previous or next operation in the compact window.
    Step(bool),
    Details,
    Hide,
}
/// Height of the compact window without its details.
const COMPACT: u32 = 226;
const DETAIL_ROW: u32 = 36;
#[derive(Default)]
pub(super) struct Board {
    pub(super) window: bool,
    pub(super) request: bool,
    expanded: BTreeSet<u64>,
    repeat: BTreeSet<u64>,
    last: Option<Instant>,
    pub(super) pictures: BTreeMap<String, Target>,
    /// The operation the compact window shows, and whether its details are open.
    shown: Option<u64>,
    details: bool,
    hide: bool,
    /// Detail rows laid out last, and the window height last asked for.
    detail_rows: u32,
    asked: u32,
}
impl Drop for Board {
    fn drop(&mut self) {
        if self.window {
            let _ = REGISTRY.try_with(|r| r.borrow_mut().open = false);
        }
    }
}
fn lanes() -> Vec<Shared> {
    REGISTRY.with_borrow(|r| r.lanes.clone())
}
pub(in super::super) fn busy() -> bool {
    REGISTRY.with_borrow(|r| r.lanes.iter().any(|q| q.borrow().active()))
}
impl Board {
    fn act(&mut self, id: u64, action: Action) {
        match action {
            Action::Details => self.details = !self.details,
            Action::Hide => self.hide = true,
            Action::Step(forward) => {
                let ids: Vec<u64> = operations().iter().map(|j| j.id).collect();
                if let Some(i) = ids.iter().position(|&j| Some(j) == self.shown) {
                    let next = if forward { i + 1 } else { i + ids.len() - 1 };
                    self.shown = Some(ids[next % ids.len()]);
                }
            }
            _ => (),
        }
        if matches!(action, Action::Details | Action::Hide | Action::Step(_)) {
            return;
        }
        if action == Action::Expand {
            if !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            return;
        }
        for lane in lanes() {
            let mut q = lane.borrow_mut();
            match action {
                Action::Pause => q.pause_job(id),
                Action::Cancel => q.cancel_job(id),
                Action::Repeat(serial) | Action::Decide(serial, _)
                    if q.current_id() == Some(id)
                        && q.progress().conflict.is_some_and(|c| c.serial == serial) =>
                {
                    if let Action::Decide(_, choice) = action {
                        q.decide(choice, self.repeat.remove(&serial));
                    } else if !self.repeat.remove(&serial) {
                        self.repeat.insert(serial);
                    }
                }
                _ => (),
            }
        }
    }
    fn comparison(&mut self, rows: &mut Vec<Vec<Control>>, id: u64, c: &Conflict) {
        use self::Action::*;
        let action = |label: &str, a| op(label, Op::Transfer(id, a));
        rows.push(vec![info("Incoming"), info("Already in destination")]);
        let mut images = vec![];
        let mut meta = vec![];
        for (i, item) in [&c.source, &c.destination].into_iter().enumerate() {
            let s = &item.stamp;
            let mut cell = info(&caption(&item.path));
            cell.name = format!("comparison-{id}-{i}");
            cell.tip = Some(display(item.path.as_os_str()));
            self.pictures.insert(cell.name.clone(), item.clone());
            images.push(cell);
            meta.push(info(&format!(
                "{} bytes · {} UTC",
                s.size,
                hexface_thunar::view::utc(s.modified.0.max(0) as u64)
            )));
        }
        rows.push(images);
        rows.push(meta);
        let mut actions = vec![
            action("Skip", Decide(c.serial, Choice::Skip)),
            action("Rename · keep both", Decide(c.serial, Choice::Rename)),
        ];
        if c.replace {
            actions.push(action(
                "Replace permanently",
                Decide(c.serial, Choice::Replace),
            ))
        }
        rows.push(actions);
        rows.push(vec![
            action(
                if self.repeat.contains(&c.serial) {
                    "✓ Apply to all conflicts in this job"
                } else {
                    "□ Apply to all conflicts in this job"
                },
                Repeat(c.serial),
            ),
            action("Cancel job", Cancel),
        ]);
    }
    pub(super) fn rows(&mut self, rows: &mut Vec<Vec<Control>>) {
        self.pictures.clear();
        let mut all: Vec<_> = lanes()
            .into_iter()
            .flat_map(|q| q.borrow().rows())
            .collect();
        all.sort_by_key(|j| (j.progress.conflict.is_none(), j.id));
        for j in all {
            let id = j.id;
            let p = j.progress;
            let expanded = self.expanded.contains(&id);
            let state = if j.paused {
                "Paused"
            } else if p.conflict.is_some() {
                "Waiting"
            } else if j.running {
                "Running"
            } else {
                "Queued"
            };
            let action = |label: &str, a| op(label, Op::Transfer(id, a));
            rows.push(vec![
                action(
                    &format!(
                        "{} #{id}  {}  ·  {state}",
                        if expanded { "▾" } else { "▸" },
                        j.title
                    ),
                    Action::Expand,
                ),
                action(if j.paused { "Resume" } else { "Pause" }, Action::Pause),
                action("Cancel", Action::Cancel),
            ]);
            if j.running {
                let mut summary = info(&format!(
                    "{} items   ·   {} bytes   ·   {} KiB/s",
                    p.items,
                    p.bytes,
                    j.rate / 1024
                ));
                summary.kind = super::super::native::Kind::Progress;
                rows.push(vec![summary]);
                if expanded {
                    rows.push(vec![info(&display(p.current.as_os_str()))]);
                }
                if let Some(c) = p.conflict {
                    self.comparison(rows, id, &c)
                }
            }
        }
        REGISTRY.with_borrow(|r| {
            for (id, title, errors) in &r.history {
                rows.push(vec![op(
                    &format!(
                        "{} {title}",
                        if errors.is_empty() {
                            "✓"
                        } else {
                            "▸ Errors"
                        },
                    ),
                    Op::Transfer(*id, Action::Expand),
                )]);
                if self.expanded.contains(id) {
                    for line in errors {
                        rows.push(vec![info(line)])
                    }
                }
            }
        });
        if rows.is_empty() {
            rows.push(vec![info("No transfers")])
        }
    }
}
/// Every operation, running or waiting: one user command each, however many files it has.
fn operations() -> Vec<JobRow> {
    let mut all: Vec<_> = lanes()
        .into_iter()
        .flat_map(|q| q.borrow().rows())
        .collect();
    all.sort_by_key(|j| j.id);
    all
}
fn name(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|p| p.file_name().map_or_else(|| display(p.as_os_str()), |n| display(n)))
        .unwrap_or_default()
}
fn heading(j: &JobRow, lang: &locale::Locale) -> String {
    // A copy counts the files it found inside its folders; the rest count what was chosen.
    let n = match j.progress.total_files {
        0 => j.summary.count,
        files => files,
    };
    let files = if lang.pt {
        if n == 1 { "arquivo" } else { "arquivos" }
    } else if n == 1 {
        "file"
    } else {
        "files"
    };
    match (j.summary.verb, lang.pt) {
        (Verb::Copy, true) => format!("Copiando {n} {files}"),
        (Verb::Copy, false) => format!("Copying {n} {files}"),
        (Verb::Move, true) => format!("Movendo {n} {files}"),
        (Verb::Move, false) => format!("Moving {n} {files}"),
        (Verb::Trash, true) => format!("Movendo {n} {files} para a lixeira"),
        (Verb::Trash, false) => format!("Moving {n} {files} to Trash"),
        (Verb::Delete, true) => format!("Excluindo {n} {files}"),
        (Verb::Delete, false) => format!("Deleting {n} {files}"),
        (Verb::Other, _) => lang.caption(&j.title),
    }
}
fn duration(seconds: f64, lang: &locale::Locale) -> String {
    let s = seconds.ceil() as u64;
    let (n, unit) = if s < 60 {
        (s, "s")
    } else if s < 3600 {
        (s.div_ceil(60), "min")
    } else {
        (s.div_ceil(3600), "h")
    };
    if lang.pt {
        format!("{n} {unit} restantes")
    } else {
        format!("{n} {unit} left")
    }
}
/// The amount done, and the speed with the time left, or why it does not move.
fn figures(j: &JobRow, lang: &locale::Locale) -> (String, String) {
    let p = &j.progress;
    let of = if lang.pt { "de" } else { "of" };
    let done = if p.total_bytes > 0 {
        let size = |n: u64| lang.size(n as u128, false, false);
        format!("{} {of} {}", size(p.bytes), size(p.total_bytes))
    } else {
        let files = if lang.pt { "arquivos" } else { "files" };
        let at = p.started.saturating_sub(1).min(p.total_items);
        format!("{at} {of} {} {files}", p.total_items)
    };
    let state = if j.paused {
        Some(if lang.pt { "Pausado" } else { "Paused" })
    } else if p.conflict.is_some() {
        Some(if lang.pt { "Aguardando sua escolha" } else { "Waiting for your choice" })
    } else if !j.running {
        Some(if lang.pt { "Na fila" } else { "Queued" })
    } else {
        None
    };
    if let Some(state) = state {
        return (done, state.into());
    }
    let speed = if p.total_bytes > 0 {
        format!("{}/s", lang.size(j.rate as u128, false, false))
    } else {
        let rate = p.started.saturating_sub(1) as f64 / j.elapsed.max(0.1);
        let files = match (lang.pt, rate.round() as u64 == 1) {
            (true, true) => "arquivo/s",
            (true, false) => "arquivos/s",
            (false, true) => "file/s",
            (false, false) => "files/s",
        };
        format!("{rate:.0} {files}")
    };
    let f = p.fraction();
    if f < 0.01 || j.elapsed < 1. {
        return (done, speed);
    }
    let left = duration(j.elapsed * (1. - f) / f, lang);
    (done, format!("{speed} · {left}"))
}
fn placed(mut c: Control, bounds: [u32; 4]) -> Control {
    c.bounds = bounds;
    c
}
/// A plain shape behind other controls.
fn shape(name: &str, kind: native::Kind, bounds: [u32; 4]) -> Control {
    let mut c = placed(button(name, "", Cmd::None, false), bounds);
    c.kind = kind;
    c
}
/// Resolve clamped transfer progress and glint parameters via HexTk's `resolve_progress_chrome` (`FX11`).
fn transfer_progress_spec(j: &JobRow) -> hextk::ProgressChromeSpec {
    let theme = hextk::theme::current_theme();
    let effects = hextk::effects::current_effect_settings();
    let animate = native::transfer_bar_name(j.running, j.paused, j.progress.conflict.is_some())
        == "transfer-bar";
    hextk::resolve_progress_chrome(
        &theme,
        &effects,
        j.progress.fraction() as f32,
        animate.then_some(0.5),
        hextk::DEFAULT_CHROME_SCALE_MILLI,
    )
}
impl Board {
    /// The compact window: one operation at a time, ‹ and › between them, and the rest
    /// under Details.
    pub(super) fn compact(&mut self, w: u32, h: u32, lang: &locale::Locale) -> Vec<Control> {
        self.pictures.clear();
        let all = operations();
        if !all.iter().any(|j| Some(j.id) == self.shown) {
            self.shown = all.iter().find(|j| j.running).or(all.first()).map(|j| j.id);
        }
        let index = all.iter().position(|j| Some(j.id) == self.shown);
        let mut out = vec![];
        let (edge, right) = (24, w.saturating_sub(24));
        let action = |name: &str, label: &str, id: u64, a| {
            button(name, label, Cmd::File(Op::Transfer(id, a)), false)
        };
        match index.map(|i| (i, &all[i])) {
            Some((i, j)) => {
                let mut icon = button("transfer-icon", "", Cmd::None, false);
                icon.kind = native::Kind::Text;
                icon.artwork = Some((
                    match j.summary.verb {
                        Verb::Copy => "edit-copy",
                        Verb::Move => "edit-cut",
                        Verb::Trash => "user-trash-full",
                        Verb::Delete => "edit-delete",
                        Verb::Other => "system-run",
                    },
                    48,
                    false,
                ));
                out.push(placed(icon, [edge, 20, 48, 48]));
                let nav = if all.len() > 1 { 132 } else { 0 };
                let text = right.saturating_sub(edge + 60 + nav + 12);
                let mut title = info(&heading(j, lang));
                title.name = "transfer-title".into();
                out.push(placed(title, [edge + 60, 18, text, 28]));
                let place = match (&j.summary.from, &j.summary.to) {
                    (Some(_), Some(_)) => {
                        format!("{}  →  {}", name(&j.summary.from), name(&j.summary.to))
                    }
                    _ => name(&j.summary.from),
                };
                let mut path = info(&place);
                path.name = "transfer-place".into();
                out.push(placed(path, [edge + 60, 46, text, 22]));
                if nav > 0 {
                    let x = right - nav;
                    out.push(placed(action("transfer-prev", "‹", 0, Action::Step(false)), [x, 28, 32, 32]));
                    let mut count = info(&format!(
                        "{} {} {}",
                        i + 1,
                        if lang.pt { "de" } else { "of" },
                        all.len()
                    ));
                    count.name = "transfer-count".into();
                    out.push(placed(count, [x + 32, 28, 68, 32]));
                    out.push(placed(action("transfer-next", "›", 0, Action::Step(true)), [x + 100, 28, 32, 32]));
                }
                let progress_spec = transfer_progress_spec(j);
                let f = f64::from(progress_spec.fraction);
                let bar = right.saturating_sub(edge + 64);
                let mut progress = info(&format!("{f:.4}"));
                progress.kind = native::Kind::Progress;
                progress.name =
                    native::transfer_bar_name(j.running, j.paused, j.progress.conflict.is_some())
                        .into();
                out.push(placed(progress, [edge, 86, bar, 14]));
                let mut percent = info(&format!("{:.0}%", f * 100.));
                percent.name = "transfer-percent".into();
                percent.numeric = true;
                out.push(placed(percent, [right - 60, 80, 60, 26]));
                let (done, speed) = figures(j, lang);
                let mut done = info(&done);
                done.name = "transfer-figure".into();
                out.push(placed(done, [edge, 110, (right - edge) / 2, 22]));
                let mut speed = info(&speed);
                speed.name = "transfer-figure".into();
                speed.numeric = true;
                let half = edge + (right - edge) / 2;
                out.push(placed(speed, [half, 110, right - half, 22]));
                let mut details = action("transfer-details", "Details", 0, Action::Details);
                details.inline_icon = Some(if self.details { "pan-down-symbolic" } else { "pan-end-symbolic" });
                out.push(placed(details, [16, 166, 140, 40]));
                let mut pause = action("transfer-round", "", j.id, Action::Pause);
                pause.inline_icon = Some(if j.paused {
                    "media-playback-start-symbolic"
                } else {
                    "media-playback-pause-symbolic"
                });
                pause.tip = Some(lang.tr(if j.paused { "Resume" } else { "Pause" }).into());
                out.push(placed(pause, [right - 120 - 12 - 40 - 10 - 40, 166, 40, 40]));
                let mut cancel = action("transfer-round", "", j.id, Action::Cancel);
                cancel.inline_icon = Some("window-close-symbolic");
                cancel.tip = Some(lang.tr("Cancel").into());
                out.push(placed(cancel, [right - 120 - 12 - 40, 166, 40, 40]));
            }
            None => {
                let mut title = info("No transfers");
                title.name = "transfer-title".into();
                out.push(placed(title, [edge, 18, right - edge, 28]));
            }
        }
        out.push(shape("transfer-rule", native::Kind::Rule, [0, 148, w, 1]));
        let busy = busy();
        let finish = if busy {
            action("transfer-hide", "Hide", 0, Action::Hide)
        } else {
            button("transfer-hide", "Close", Cmd::File(Op::Dismiss), false)
        };
        out.push(placed(finish, [right - 120, 166, 120, 40]));
        // Details: the file at hand, a conflict's choices, and the finished operations.
        let mut rows = vec![];
        if let Some(j) = index.map(|i| &all[i]) {
            if j.running && !j.progress.current.as_os_str().is_empty() {
                rows.push(vec![info(&display(j.progress.current.as_os_str()))]);
            }
            if let Some(c) = &j.progress.conflict {
                self.comparison(&mut rows, j.id, c)
            }
        }
        let conflict = index.is_some_and(|i| all[i].progress.conflict.is_some());
        if self.details || conflict {
            REGISTRY.with_borrow(|r| {
                for (id, title, errors) in &r.history {
                    rows.push(vec![op(
                        &format!("{} {title}", if errors.is_empty() { "✓" } else { "▸ Errors" }),
                        Op::Transfer(*id, Action::Expand),
                    )]);
                    if self.expanded.contains(id) {
                        for line in errors {
                            rows.push(vec![info(line)])
                        }
                    }
                }
            });
            for c in rows.iter_mut().flatten().filter(|c| c.name == "file-line") {
                c.name = "transfer-line".into();
            }
            let room = (h.saturating_sub(COMPACT + 8) / DETAIL_ROW) as usize;
            for (i, line) in rows.iter().take(room).enumerate() {
                let y = COMPACT + 4 + DETAIL_ROW * i as u32;
                row(&mut out, [edge, y, right - edge, DETAIL_ROW], line.clone());
            }
            self.detail_rows = rows.len().clamp(3, 10) as u32;
        } else {
            self.detail_rows = 0;
        }
        out
    }
    /// The height the compact window wants: taller while its details are open.
    fn wanted(&self) -> u32 {
        match self.detail_rows {
            0 => COMPACT,
            n => COMPACT + 8 + DETAIL_ROW * n,
        }
    }
}
impl Files {
    pub(in super::super) fn progress_window(&self) -> bool {
        self.board.window
    }
    pub(in super::super) fn picture(&self, name: &str) -> Option<&Target> {
        self.board.pictures.get(name)
    }
    pub(super) fn transfer_action(&mut self, id: u64, a: Action) {
        self.board.act(id, a);
    }
}
impl View {
    pub(in super::super) fn progress_child(&mut self, closing: bool) -> Option<Self> {
        let f = &mut self.files;
        if f.board.window {
            return None;
        }
        let requested = std::mem::take(&mut f.board.request);
        if !requested
            && !(f.queue.active()
                && (closing
                    || f.conflict.is_some()
                    || f.queue.since.is_some_and(|t| t.elapsed().as_millis() > 650)))
        {
            return None;
        }
        if REGISTRY.with_borrow(|r| r.open) {
            return None;
        }
        let pane = Pane::new(self.home.clone(), false, self.prefs.clone()).ok()?;
        let mut child = View::new(Tab::single(pane), self.home.clone(), self.prefs.clone());
        child.initial_size = [580, COMPACT];
        child.files.board.window = true;
        child.files.show(Sheet::Jobs);
        REGISTRY.with_borrow_mut(|r| r.open = true);
        Some(child)
    }
    pub(in super::super) fn poll_progress(&mut self) {
        for q in lanes() {
            // Registry + this temporary handle, with no live browser owner.
            if Rc::strong_count(&q) == 2 && q.borrow().active() {
                if let Err(e) = tick(&q) {
                    self.work.pane_mut().message = e.to_string();
                }
            }
        }
        let b = &mut self.files.board;
        if std::mem::take(&mut b.hide) {
            self.iconify = true;
        }
        if b.window && b.asked != b.wanted() && self.size[1] > 0 {
            b.asked = b.wanted();
            self.resize = Some([self.size[0], b.asked]);
        }
        if b.last.is_none_or(|t| t.elapsed().as_millis() >= 180) {
            self.dirty = true;
            b.last = Some(Instant::now())
        }
        self.dirty |= self.previews.poll();
    }
}

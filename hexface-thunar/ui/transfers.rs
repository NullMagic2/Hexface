//! One native progress window per process. Each browser keeps its undo
//! journal. The registry keeps active workers alive after their owner exits.
use super::*;
use jobs::{Conflict, Outcome};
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
}
#[derive(Default)]
pub(super) struct Board {
    pub(super) window: bool,
    pub(super) request: bool,
    expanded: BTreeSet<u64>,
    repeat: BTreeSet<u64>,
    last: Option<Instant>,
    pub(super) pictures: BTreeMap<String, Target>,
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
        child.initial_size = [840, 506];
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
        if b.last.is_none_or(|t| t.elapsed().as_millis() >= 180) {
            self.dirty = true;
            b.last = Some(Instant::now())
        }
        self.dirty |= self.previews.poll();
    }
}

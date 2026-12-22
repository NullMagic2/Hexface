//! Trash is a location in each notebook, with a separate set of legal actions.
use super::*;
use hexface_thunar::jobs::{Stamp, trash::Trashed};
use scene::{button, row};
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Identity(PathBuf, Stamp);
impl Identity {
    fn of(item: &Trashed) -> Self {
        Self(item.item.path.clone(), item.item.stamp.clone())
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Command {
    pub side: usize,
    pub item: Option<Identity>,
    action: ActionKind,
}
#[derive(Debug, Clone, PartialEq, Eq)]
enum ActionKind {
    Select,
    Restore,
    Empty,
    Back,
}
fn command(side: usize, item: Option<Identity>, action: ActionKind) -> Cmd {
    Cmd::Trash(Command { side, item, action })
}
pub(super) fn grid(
    out: &mut Vec<Control>,
    p: &mut Pane,
    side: usize,
    active: bool,
    [x, y, w, h]: [u32; 4],
) -> usize {
    let list = p.trash().unwrap();
    let count = (h.saturating_sub(64) / 32).max(1) as usize;
    let prefix = if active { "" } else { "other-" };
    let actions = vec![
        button(
            &format!("{prefix}file-Dismiss"),
            "Back",
            if p.can_navigate(Action::Back) {
                command(side, None, ActionKind::Back)
            } else {
                Cmd::None
            },
            false,
        ),
        button(
            &format!("{prefix}file-Empty"),
            "Empty Trash…",
            if list.items.is_empty() {
                Cmd::None
            } else {
                command(side, None, ActionKind::Empty)
            },
            false,
        ),
    ];
    row(out, [x, y, w, 32], actions);
    let restore = w.min(250) / 3;
    let file_width = w - restore;
    let cells = [0, file_width / 4, file_width * 2 / 3, file_width, w];
    for (i, label) in ["Name", "Original path", "Deleted", ""].iter().enumerate() {
        let mut b = button(
            &format!("{prefix}trash-column-{i}"),
            label,
            Cmd::Focus(side),
            false,
        );
        b.toolbar = true;
        row(
            out,
            [x + cells[i], y + 32, cells[i + 1] - cells[i], 32],
            vec![b],
        );
    }
    for (i, t) in list.items.iter().enumerate().skip(p.top).take(count) {
        let selected = Some(&t.item.path) == p.trash_cursor.as_ref();
        let id = Identity::of(t);
        for (j, label) in [
            caption(&t.original),
            display(t.original.as_os_str()),
            t.deleted.replace('T', " "),
            "Restore".into(),
        ]
        .iter()
        .enumerate()
        {
            let (name, action) = if j == 3 {
                (format!("{prefix}file-Restore({i})"), ActionKind::Restore)
            } else {
                (format!("{prefix}trash-item-{i}-{j}"), ActionKind::Select)
            };
            let mut b = button(
                &name,
                label,
                command(side, Some(id.clone()), action),
                selected,
            );
            b.tip = Some(label.clone());
            if j == 0 {
                b.inline_icon = Some("text-x-generic")
            }
            row(
                out,
                [
                    x + cells[j],
                    y + 64 + (i - p.top) as u32 * 32,
                    cells[j + 1] - cells[j],
                    32,
                ],
                vec![b],
            );
        }
    }
    if list.items.is_empty() {
        row(
            out,
            [x, y + 64, w, 32],
            vec![button(
                "trash-empty",
                if list.errors.is_empty() {
                    "Trash is empty"
                } else {
                    "Unable to read some items"
                },
                Cmd::Focus(side),
                false,
            )],
        )
    }
    count
}
impl View {
    pub(super) fn trash_blocks(&self, c: &Cmd) -> bool {
        self.work.pane().in_trash()
            && matches!(
                c,
                Cmd::Bookmark
                    | Cmd::Start(Edit::Pattern | Edit::Search)
                    | Cmd::View(_)
                    | Cmd::Columns
                    | Cmd::Zoom(_)
                    | Cmd::ResetZoom
                    | Cmd::Sort(_)
                    | Cmd::First
                    | Cmd::All
                    | Cmd::Invert
                    | Cmd::File(
                        Op::Edit(
                            Form::Rename
                                | Form::Folder
                                | Form::File
                                | Form::Link
                                | Form::Copy
                                | Form::Move
                                | Form::Template
                                | Form::Mode
                                | Form::Group
                        ) | Op::Trash
                            | Op::Erase
                            | Op::Copy(_)
                            | Op::Paste(_)
                            | Op::Duplicate
                            | Op::LinkDesktop
                            | Op::Info
                            | Op::Open(_)
                            | Op::Context
                            | Op::Bulk
                    )
            )
    }
    /// The selected row of the Trash that the active pane shows.
    pub(super) fn trash_item(&self) -> Option<Identity> {
        let p = self.work.pane();
        let rows = &p.trash()?.items;
        let row = rows.iter().find(|r| Some(&r.item.path) == p.trash_cursor.as_ref())?;
        Some(Identity::of(row))
    }
    pub(super) fn trash_menu(&self, side: usize, item: &Option<Identity>) -> Vec<Control> {
        let mut choices = vec![];
        if item.is_some() {
            choices.push(button(
                "restore-selected",
                "Restore",
                command(side, item.clone(), ActionKind::Restore),
                false,
            ))
        }
        choices.push(button(
            "empty-trash",
            "Empty Trash…",
            command(side, None, ActionKind::Empty),
            false,
        ));
        choices
    }
    pub(super) fn trash_action(&mut self, c: Command) -> io::Result<()> {
        self.focus_book(c.side);
        let p = self.work.pane_mut();
        let Some(list) = p.trash() else { return Ok(()) };
        match c.action {
            ActionKind::Select | ActionKind::Restore => {
                let Some(id) = c.item else { return Ok(()) };
                let i = list
                    .items
                    .iter()
                    .position(|r| id == Identity::of(r))
                    .ok_or_else(|| io::Error::other("Trash changed"))?;
                p.trash_cursor = Some(id.0);
                if c.action == ActionKind::Restore {
                    self.operation(Op::Restore(i))?
                }
            }
            ActionKind::Empty if !list.items.is_empty() => self.operation(Op::Empty)?,
            ActionKind::Back if p.can_navigate(Action::Back) => p.route(Route::Go(Action::Back))?,
            _ => (),
        }
        Ok(())
    }
    pub(super) fn trash_key(&mut self, key: &str, shift: bool) -> bool {
        let side = self.focus_side;
        let p = self.work.pane_mut();
        let Some(list) = p.trash() else { return false };
        let item = list
            .items
            .iter()
            .position(|r| Some(&r.item.path) == p.trash_cursor.as_ref());
        let id = item.map(|i| Identity::of(&list.items[i]));
        match key {
            "Menu" | "F10" if shift || key == "Menu" => {
                let row = self.controls.iter().position(
                    |c| matches!(&c.cmd, Cmd::Trash(t) if t.side == side && t.item == id),
                );
                match row.filter(|_| id.is_some()) {
                    Some(row) => self.context_at(row),
                    None => self.handle(Cmd::Menu(Menu::Trash(side, id)), 0),
                }
            }
            "Return" | "KP_Enter" if id.is_some() => {
                self.handle(command(side, id, ActionKind::Restore), 0)
            }
            "Down" | "Up" | "Home" | "End" if !list.items.is_empty() => {
                let last = list.items.len() - 1;
                let i = match key {
                    "Home" => 0,
                    "End" => last,
                    "Down" => item.map_or(p.top, |i| (i + 1).min(last)),
                    _ => item.map_or(p.top, |i| i.saturating_sub(1)),
                };
                p.trash_cursor = Some(list.items[i].item.path.clone());
                p.top = p
                    .top
                    .min(i)
                    .max((i + 1).saturating_sub(self.capacity[side].max(1)));
                self.dirty = true;
            }
            _ => return false,
        }
        true
    }
}

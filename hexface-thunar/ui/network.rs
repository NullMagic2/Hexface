//! Network commands share the file sheets on both backends. An action captures
//! its source before showing a confirmation and never replays on a reload.
use super::*;
use hexface_thunar::remote::{self, Change, Entry};
#[derive(Default)]
pub(super) struct Network {
    pub confirmation: Option<Change>,
    pub notice: Option<String>,
    pub writing: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    NewFile,
    NewFolder,
    Rename(usize),
    Upload,
    Download(usize),
}
impl Input {
    pub fn label(self) -> &'static str {
        match self {
            Self::NewFile => "New file",
            Self::NewFolder => "New folder",
            Self::Rename(_) => "Rename",
            Self::Upload => "Local file path",
            Self::Download(_) => "Save locally as",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Folder,
    Item(usize),
    Edit(Input),
    UploadSelected,
    Delete(usize),
    Replace(usize),
    Confirm,
}
pub enum Page {
    Listing,
    Item(usize),
    Confirm,
}
fn button_for(name: &str, a: Action) -> Control {
    op(name, Op::Network(a))
}
impl Files {
    fn folder(&self) -> io::Result<&remote::Folder> {
        self.storage
            .remote
            .as_ref()
            .ok_or_else(|| err("Open a network folder first"))
    }
    fn entry(&self, i: usize) -> io::Result<&Entry> {
        self.folder()?
            .entries
            .get(i)
            .ok_or_else(|| err("Remote item unavailable"))
    }
    pub(super) fn network_panel(&self, page: &Page, rows: &mut Vec<Vec<Control>>) -> &'static str {
        use self::Action::*;
        let Ok(folder) = self.folder() else {
            return "Network folder unavailable";
        };
        rows.push(vec![info(&folder.address)]);
        match page {
            Page::Listing => {
                if let Some(notice) = &self.network.notice {
                    rows.push(vec![button("network-status", notice, Cmd::None, false)])
                }
                let mut bar = vec![];
                if folder.previous.is_some() {
                    bar.push(op("Back", Op::Storage(storage::Action::Back)))
                }
                bar.push(op("Reload", Op::Storage(storage::Action::Retry(false))));
                bar.push(button_for("New folder", Edit(Input::NewFolder)));
                bar.push(button_for("New file", Edit(Input::NewFile)));
                rows.push(bar);
                rows.push(vec![
                    button_for("Upload selected", UploadSelected),
                    button_for("Upload file…", Edit(Input::Upload)),
                ]);
                for (i, item) in folder.entries.iter().enumerate() {
                    if item.directory {
                        rows.push(vec![
                            op(
                                &format!("▸ {}", item.name),
                                Op::Storage(storage::Action::Enter(i)),
                            ),
                            button_for(&format!("Actions · {}", item.name), Item(i)),
                        ])
                    } else {
                        rows.push(vec![button_for(&item.name, Item(i))])
                    }
                }
                "Network folder"
            }
            Page::Item(i) => {
                if let Ok(entry) = self.entry(*i) {
                    rows.push(vec![info(&entry.name)]);
                    if entry.regular {
                        rows.push(vec![button_for("Download…", Edit(Input::Download(*i)))]);
                        if entry.etag().is_some() {
                            rows.push(vec![button_for("Replace with selected file…", Replace(*i))])
                        }
                    }
                    rows.push(vec![
                        button_for("Rename…", Edit(Input::Rename(*i))),
                        button_for("Delete…", Delete(*i)),
                    ]);
                }
                rows.push(vec![button_for("Back to folder", Folder)]);
                "Network item"
            }
            Page::Confirm => {
                let label = match &self.network.confirmation {
                    Some(Change::Delete(entry)) => {
                        rows.push(vec![info(&format!(
                            "Delete {} permanently? This bypasses Trash.",
                            entry.name
                        ))]);
                        "Delete permanently"
                    }
                    Some(Change::Replace(entry, local)) => {
                        rows.push(vec![info(&format!(
                            "Replace {} with the contents of this local file?",
                            entry.name
                        ))]);
                        rows.push(vec![info(&display(local.path.as_os_str()))]);
                        "Replace permanently"
                    }
                    Some(Change::Upload(items)) => {
                        rows.push(vec![info(&format!(
                            "Upload {} file(s)? Existing names are protected.",
                            items.len()
                        ))]);
                        for item in items {
                            rows.push(vec![info(&display(item.path.as_os_str()))])
                        }
                        "Upload"
                    }
                    _ => return "Action expired",
                };
                rows.push(vec![
                    button_for("Back to folder", Folder),
                    button_for(label, Confirm),
                ]);
                "Confirm network change"
            }
        }
    }
    pub(in super::super) fn return_to_network(&mut self, notice: Option<String>) {
        self.network.confirmation = None;
        self.network.notice = notice;
        self.show(Sheet::Network(Page::Listing))
    }
    fn confirm_network(&mut self, change: Change) {
        self.network.confirmation = Some(change);
        self.show(Sheet::Network(Page::Confirm))
    }
    fn change(&mut self, change: Change) -> io::Result<()> {
        let folder = self.folder()?.clone();
        let task = Task::once(move |stop| {
            let result = folder.apply(&change, stop);
            let notice = match result {
                Ok(s) => s,
                Err(e) => format!("Network operation failed · {e}"),
            };
            let refreshed = remote::read(folder.address, folder.previous, false, stop);
            let (next, message) = match refreshed {
                Ok(f) => (Some(f), notice),
                Err(e) => (
                    None,
                    format!("{notice} · Reload failed, listing may be stale · {e}"),
                ),
            };
            Ok(Reply::Network(next, message))
        })?;
        self.network.writing = true;
        self.start(task);
        Ok(())
    }
}
impl View {
    pub(in super::super) fn network_actions(&mut self, item: Option<usize>) -> io::Result<()> {
        let folder = self
            .work
            .pane()
            .remote()
            .ok_or_else(|| err("No network folder"))?;
        self.files.storage.remote = Some(folder.clone());
        self.files.return_to_network(None);
        if let Some(i) = item {
            self.files.show(Sheet::Network(Page::Item(i)))
        }
        Ok(())
    }
    pub(in super::super) fn network_blocks(&self, c: &Cmd) -> bool {
        let Some(folder) = self.work.pane().remote() else {
            return false;
        };
        if remote::is_virtual(&folder.address)
            && matches!(
                c,
                Cmd::NetworkActions
                    | Cmd::File(
                        Op::Menu
                            | Op::Edit(Form::Folder | Form::File | Form::Rename)
                            | Op::Network(_)
                    )
            )
        {
            return true;
        }
        match c {
            Cmd::Bookmark | Cmd::Start(Edit::Search) => true,
            Cmd::File(op) => matches!(
                op,
                Op::Copy(_)
                    | Op::Paste(_)
                    | Op::Duplicate
                    | Op::LinkDesktop
                    | Op::Erase
                    | Op::Trash
                    | Op::Bulk
                    | Op::Info
                    | Op::Action(_)
                    | Op::Wallpaper(_)
                    | Op::Drop(_)
                    | Op::AddFiles
            ),
            _ => false,
        }
    }
    pub(super) fn network_input(&mut self, input: Input, text: String) -> io::Result<()> {
        let change = match input {
            Input::NewFile => Change::NewFile(text),
            Input::NewFolder => Change::NewFolder(text),
            Input::Rename(i) => Change::Rename(self.files.entry(i)?.clone(), text),
            Input::Download(i) => Change::Download(
                self.files.entry(i)?.clone(),
                Destination::new(&self.work.pane().path)?,
                text,
            ),
            Input::Upload => {
                let path = local_path(&self.work.pane().path, text.as_ref())?;
                self.files
                    .confirm_network(Change::Upload(vec![Target::new(&path)?]));
                return Ok(());
            }
        };
        self.files.change(change)
    }
    pub(super) fn network_action(&mut self, a: Action) -> io::Result<()> {
        use self::Action::*;
        match a {
            Folder => self.files.return_to_network(None),
            Item(i) => self.files.show(Sheet::Network(Page::Item(i))),
            Edit(input) => {
                let text = match input {
                    Input::Rename(i) | Input::Download(i) => self.files.entry(i)?.name.clone(),
                    _ => String::new(),
                };
                self.edit_extra(Form::Network(input), text)
            }
            UploadSelected => {
                let items = self.work.pane().uploads.clone();
                if items.is_empty() {
                    return Err(err("Select a local file before opening the network folder"));
                }
                self.files.confirm_network(Change::Upload(items))
            }
            Delete(i) => self
                .files
                .confirm_network(Change::Delete(self.files.entry(i)?.clone())),
            Replace(i) => {
                let mut items = self.work.pane().uploads.clone();
                if items.len() != 1 {
                    return Err(err(
                        "Select exactly one local file before opening the network folder",
                    ));
                }
                self.files.confirm_network(Change::Replace(
                    self.files.entry(i)?.clone(),
                    items.remove(0),
                ))
            }
            Confirm => {
                let change = self
                    .files
                    .network
                    .confirmation
                    .take()
                    .ok_or_else(|| err("Action expired"))?;
                self.files.change(change)?
            }
        }
        Ok(())
    }
}

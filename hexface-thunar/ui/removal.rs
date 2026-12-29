//! Module: hexface_thunar.ui.removal
//! Purpose: Ask before files go to the Trash or are deleted, for windows and desktop icons.
//! Created: 2026-12-22
//! Architecture: A window keeps the waiting job and shows the question as its own dialog. The
//! desktop has no file window, so the session executable runs here with the icons' addresses:
//! it asks, and moves them to the Trash or deletes them. Both use the file jobs of a window.
use super::{locale::Locale, *};
use crate::{
    dialog::{DialogWindow, ResponseId},
    hex_desktop::{
        icon_policy,
        removal::{BUILT_IN, Removal},
    },
};
use hexface_thunar::jobs::{Job, Queue, Target, trash::Bin};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(5);

/// A job that starts when the user agrees.
pub(super) struct Question {
    text: String,
    action: &'static str,
    job: Option<Job>,
    shown: bool,
}

impl Question {
    pub fn trash(items: Vec<Target>, bin: Bin, lang: &Locale) -> Self {
        Self {
            text: lang.trash_question(&names(&items)),
            action: "Move to Trash",
            job: Some(Job::Trash(items, bin)),
            shown: false,
        }
    }

    pub fn delete(items: Vec<Target>, lang: &Locale) -> Self {
        Self {
            text: lang.delete_question(&names(&items)),
            action: "Delete permanently",
            job: Some(Job::Delete(items)),
            shown: false,
        }
    }

    pub fn agreed(self) -> Option<Job> {
        self.job
    }

    /// Its text and the name of its action, once.
    pub fn present(&mut self) -> Option<(String, &'static str)> {
        (!std::mem::replace(&mut self.shown, true)).then(|| (self.text.clone(), self.action))
    }
}

fn names(items: &[Target]) -> Vec<String> {
    let name = |t: &Target| t.path.file_name().map(display).unwrap_or_default();
    items.iter().map(name).collect()
}

/// Items share a job when they share a Trash.
pub(super) fn trash_jobs(items: Vec<Target>) -> io::Result<Vec<Job>> {
    let mut bins = BTreeMap::<PathBuf, (Bin, Vec<Target>)>::new();
    for item in items {
        let folder = item
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid folder"))?;
        let bin = Bin::current(folder)?;
        bins.entry(bin.path().into())
            .or_insert_with(|| (bin, vec![]))
            .1
            .push(item);
    }
    Ok(bins
        .into_values()
        .map(|(bin, items)| Job::Trash(items, bin))
        .collect())
}

/// What a dialog is for.
#[derive(Clone, Copy)]
pub(super) enum Purpose {
    /// Asks before doing what its button says.
    Ask(&'static str),
    /// Only tells what happened, under this title.
    Tell(&'static str),
}

/// Splits a combined prompt into its bold headline and optional explanatory body.
fn split_question(text: &str) -> (&str, Option<&str>) {
    if let Some((head, rest)) = text.split_once('\n') {
        (head.trim(), Some(rest.trim()).filter(|s| !s.is_empty()))
    } else if let Some(index) = text.find("? ") {
        let (head, rest) = text.split_at(index + 1);
        (head.trim(), Some(rest.trim()).filter(|s| !s.is_empty()))
    } else {
        (text.trim(), None)
    }
}

/// Shows a question or a message. Enter agrees, Escape does not.
pub(super) fn ask(
    app: &App,
    parent: Option<&Window>,
    lang: &Locale,
    (text, purpose): (&str, Purpose),
    answer: impl Fn(bool) + 'static,
) -> Result<()> {
    let (title, action, tone, heading, detail) = match purpose {
        Purpose::Ask(action) => {
            let (head, body) = split_question(text);
            let tone = if action == "Delete permanently" {
                window_kit::DialogTone::Danger
            } else {
                window_kit::DialogTone::Warning
            };
            (lang.tr(action), Some(action), tone, head, body)
        }
        Purpose::Tell(title) => {
            let translated = lang.tr(title);
            (
                translated,
                None,
                window_kit::DialogTone::Danger,
                translated,
                Some(text),
            )
        }
    };
    let dialog =
        DialogWindow::with_environment(Some(title), false, &app.runtime.window_environment())?;
    let window = dialog.window();
    window.widget().set_name(Some("hexface-thunar-question"))?;
    if let Some(parent) = parent {
        window.set_transient_for(Some(parent))?;
        window.set_destroy_with_parent(true);
    }
    let content = dialog.get_content_area();
    let message = window_kit::dialog_message(tone, heading, detail)?;
    content.pack_start(OwnedWidget::new(message), true, true, 0)?;
    let decline = if action.is_some() { "Cancel" } else { "Close" };
    window_kit::dialog_button(&dialog, lang.tr(decline), ResponseId::CANCEL, action.is_none())?;
    let mut usual = ResponseId::CANCEL;
    if let Some(action) = action {
        window_kit::dialog_button(&dialog, lang.tr(action), ResponseId::ACCEPT, true)?;
        usual = ResponseId::ACCEPT;
    }
    dialog.set_default_response(usual)?;
    let open = Cell::new(true);
    dialog.connect_response(move |(dialog, response)| {
        if open.replace(false) {
            dialog.window().widget().destroy();
            answer(*response == ResponseId::ACCEPT);
        }
    });
    window_kit::question(&dialog)?;
    // A dialog closes when its last owner goes, so its window keeps it.
    let held = RefCell::new(Some(dialog.clone()));
    window.widget().connect_changed(move |change| {
        if matches!(change, crate::widget::WidgetChange::Destroyed) {
            held.take();
        }
    })?;
    window.widget().show_all()?;
    settings_access::prepare_controls(&window)?;
    settings_access::install(
        &app.session_application.main_loop(),
        &window,
        &app.display,
        &app.runtime.context(),
    )?;
    if let Some(button) = dialog.get_widget_for_response(usual) {
        button.widget_state().grab_focus()?;
    }
    app.dialogs.borrow_mut().push(window);
    Ok(())
}

fn targets(addresses: &[String]) -> io::Result<Vec<Target>> {
    addresses
        .iter()
        .map(|address| Target::new(&local_path(Path::new("/"), address.as_ref())?))
        .collect()
}

/// Runs the jobs to their end and lists what failed.
fn work(jobs: Vec<Job>) -> io::Result<Vec<String>> {
    let mut queue = Queue::default();
    let mut failures = vec![];
    for job in jobs {
        queue.submit(job)?;
    }
    while queue.active() {
        match queue.poll()? {
            Some(done) => failures.extend(done.failures),
            None => std::thread::sleep(POLL),
        }
    }
    Ok(failures)
}

fn failures(result: io::Result<Vec<String>>) -> Option<String> {
    let lines = result.unwrap_or_else(|e| vec![e.to_string()]);
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Separates the built-in icons, by name and label, from the addresses of files.
fn built_in(addresses: &[String]) -> (Vec<(&'static str, &'static str)>, Vec<String>) {
    let (icons, files): (Vec<_>, Vec<_>) = addresses
        .iter()
        .cloned()
        .partition(|a| a.starts_with(BUILT_IN));
    let known = |name: &&(&str, &str)| icons.iter().any(|i| i[BUILT_IN.len()..] == *name.0);
    (
        icon_policy::BUILT_IN
            .iter()
            .filter(known)
            .copied()
            .collect(),
        files,
    )
}

/// Takes built-in icons off the desktop, which follows their settings.
fn hide(icons: &[(&str, &str)]) -> io::Result<()> {
    if icons.is_empty() {
        return Ok(());
    }
    let error = |e: crate::xfconf::XfconfError| io::Error::other(e.to_string());
    let mut channel =
        crate::xfconf::XfconfChannel::connect_session("xfce4-desktop").map_err(error)?;
    for (name, _) in icons {
        let setting = format!("{}{name}", icon_policy::SHOWN);
        channel.set_typed(&setting, false).map_err(error)?;
    }
    Ok(())
}

/// Asks about desktop icons, then removes their files and hides built-in ones.
pub(in super::super) fn remove(
    app: &Rc<App>,
    removal: Removal,
    addresses: &[String],
) -> Result<()> {
    let lang = Locale::current();
    let (icons, files) = built_in(addresses);
    let items = targets(&files)?;
    let mut text = vec![];
    if !items.is_empty() {
        let names = names(&items);
        text.push(match removal {
            Removal::Trash => lang.trash_question(&names),
            Removal::Erase => lang.delete_question(&names),
        });
    }
    if !icons.is_empty() {
        let labels: Vec<_> = icons.iter().map(|(_, label)| label.to_string()).collect();
        text.push(lang.icon_question(&labels));
    }
    let action = match removal {
        _ if items.is_empty() => "Delete",
        Removal::Trash => "Move to Trash",
        Removal::Erase => "Delete permanently",
    };
    let jobs = move |items: Vec<Target>| match removal {
        _ if items.is_empty() => Ok(vec![]),
        Removal::Trash => trash_jobs(items),
        Removal::Erase => Ok(vec![Job::Delete(items)]),
    };
    let waiting = Cell::new(Some(items));
    let weak = Rc::downgrade(app);
    ask(
        app,
        None,
        &lang,
        (&text.join("\n"), Purpose::Ask(action)),
        move |yes| {
            if yes
                && let Some(items) = waiting.take()
                && let result = hide(&icons).and_then(|()| jobs(items)).and_then(work)
                && let Some(text) = failures(result)
                && let Some(app) = weak.upgrade()
            {
                app.report(failed(&app, &text));
            }
        },
    )
}

fn failed(app: &Rc<App>, text: &str) -> Result<()> {
    let purpose = Purpose::Tell("Some items were not removed");
    ask(app, None, &Locale::current(), (text, purpose), |_| ())
}

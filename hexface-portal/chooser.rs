//! Module: hexface.portal.chooser
//! Purpose: Ask the user which monitors an application may see.
//! Created: 2026-12-22
//! Architecture: This window is its own process. It prints one line for each chosen monitor and
//! one more to remember the choice; printing nothing means the user refused. The service, which
//! started it, acts on the answer.
use super::Result;
use crate::{
    capture::{Output, Screen},
    session_host::window_kit::{
        Host, card, class, column, label, margins, note, pack, row, scrolled,
    },
    snappy::i18n::{self, Language, tr},
};
use hextk::{
    Button, CheckButton, EventControllerKey, OwnedWidget, RadioButton, Window,
    box_layout::BoxOrientation, context::MainLoop, header_bar::HeaderBar, switch::Switch,
    widget::WidgetChange, widget_box::WidgetBox,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

const WIDTH: i32 = 560;
const HEIGHT: [i32; 2] = [180, 720];
const BORDER: [i16; 4] = [22, 18, 22, 20];
const TICK_MS: u64 = 200;
const MONITOR: &str = "monitor ";
const REMEMBER: &str = "remember";
const ESCAPE: u32 = 0xff1b;
const STYLE: &str = r#"
.portal-heading { font-size: 18px; font-weight: bold; }
"#;

/// Reads the printed answer back into monitor names and whether to remember them.
pub(super) fn choice(printed: &str) -> (Vec<String>, bool) {
    let names = printed
        .lines()
        .filter_map(|line| line.strip_prefix(MONITOR))
        .map(Into::into)
        .collect();
    (names, printed.lines().any(|line| line == REMEMBER))
}

#[derive(Default)]
pub(super) struct Question {
    app: String,
    multiple: bool,
    remember: bool,
}

impl Question {
    pub fn parse(arguments: &[String]) -> Result<Self> {
        let mut question = Self::default();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--app" => question.app = arguments.next().ok_or("Missing application")?.clone(),
                "--multiple" => question.multiple = true,
                "--remember" => question.remember = true,
                _ => return Err(format!("Unknown option {argument}").into()),
            }
        }
        Ok(question)
    }
}

/// The name an application's own launcher gives it, in the user's language where it has one.
fn application_name(id: &str) -> Option<String> {
    if id.is_empty() || id.contains('/') {
        return None;
    }
    let folders =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let own = crate::snappy::files::data_folder();
    let text = std::iter::once(own)
        .chain(folders.split(':').map(PathBuf::from))
        .find_map(|folder| {
            let file = folder.join("applications").join(format!("{id}.desktop"));
            std::fs::read_to_string(file).ok()
        })?;
    let entry = text.split("\n[").next()?;
    let value = |key: &str| {
        let line = entry.lines().find_map(|line| line.strip_prefix(key))?;
        Some(line.trim().to_owned()).filter(|name| !name.is_empty())
    };
    let code = i18n::language().code().replace('-', "_");
    let short = code.split('_').next()?;
    value(&format!("Name[{code}]="))
        .or_else(|| value(&format!("Name[{short}]=")))
        .or_else(|| value("Name="))
}

enum Choice {
    One(RadioButton),
    Any(CheckButton),
}

impl Choice {
    fn is_on(&self) -> bool {
        match self {
            Self::One(button) => button.is_active(),
            Self::Any(button) => button.is_active(),
        }
    }
}

/// One line for each monitor; only one can be on unless the application asked for several.
fn monitors(question: &Question, outputs: &[Output]) -> Result<(OwnedWidget, Vec<Choice>)> {
    let list = card()?;
    let mut choices: Vec<Choice> = Vec::new();
    for output in outputs {
        let text = format!(
            "{} · {} × {}",
            output.name, output.pixels[0], output.pixels[1]
        );
        let line = WidgetBox::new(BoxOrientation::Horizontal, 0);
        line.widget().set_margins(margins([14, 11, 14, 11]))?;
        let choice = if question.multiple {
            let button = CheckButton::new(text);
            button.set_active(choices.is_empty())?;
            line.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
            Choice::Any(button)
        } else {
            let first = choices.first().and_then(|choice| match choice {
                Choice::One(button) => Some(button),
                Choice::Any(_) => None,
            });
            let button = RadioButton::new_with_label_from_widget(first, text)?;
            line.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
            Choice::One(button)
        };
        let row = hextk::list_box::ListBoxRow::new();
        row.set_activatable(false)?;
        row.set_child(Some(OwnedWidget::new(line)))?;
        list.insert(OwnedWidget::new(row), -1)?;
        choices.push(choice);
    }
    Ok((OwnedWidget::new(list), choices))
}

pub(super) fn run(question: &Question) -> Result<()> {
    i18n::set_language(Language::system());
    let outputs = Screen::connect()?.outputs()?;
    let host = Host::open()?;
    let main_loop = host.runtime.main_loop();
    let window = host.window("hexface-portal", "org.hexface.Portal", STYLE)?;
    let heading = match application_name(&question.app) {
        Some(name) => tr("{app} wants to see your screen.").replace("{app}", &name),
        None => tr("An application wants to see your screen.").into(),
    };
    let content = column(14);
    content.widget().set_margins(margins(BORDER))?;
    let words = column(4);
    let title = label(&heading)?;
    class(&title.widget(), "portal-heading")?;
    pack(&words, title)?;
    pack(
        &words,
        note(tr(
            "It sees everything on the monitor you share, until it stops or you close it.",
        ))?,
    )?;
    pack(&content, words)?;
    let (list, choices) = monitors(question, &outputs)?;
    content.pack_start(list, false, true, 0)?;
    let remember = Switch::new();
    if question.remember {
        let options = card()?;
        let title = tr("Remember this choice");
        remember.widget().get_accessible()?.set_name(Some(title));
        let about = note(tr("It won't ask again for the same monitor."))?;
        let trailing = Some(OwnedWidget::new(remember.clone()));
        options.insert(row(title, Some(&about), None, trailing)?, -1)?;
        pack(&content, options)?;
    }

    let answer = Rc::new(RefCell::new(String::new()));
    let cancel = Button::new(tr("Cancel"));
    let share = Button::new(tr("Share"));
    class(&share.widget(), "suggested-action")?;
    let done = main_loop.clone();
    cancel.connect_clicked(move |_| done.main_quit())?;
    let (done, given) = (main_loop.clone(), answer.clone());
    share.connect_clicked(move |_| {
        let mut lines = String::new();
        for (output, choice) in outputs.iter().zip(&choices) {
            if choice.is_on() {
                lines += &format!("{MONITOR}{}\n", output.name);
            }
        }
        if lines.is_empty() {
            return;
        }
        if remember.is_active() {
            lines += REMEMBER;
        }
        *given.borrow_mut() = lines;
        done.main_quit();
    })?;
    let buttons = WidgetBox::new(BoxOrientation::Horizontal, 8);
    buttons.pack_end(OwnedWidget::new(share), false, false, 0)?;
    buttons.pack_end(OwnedWidget::new(cancel), false, false, 0)?;
    pack(&content, buttons)?;

    let header = HeaderBar::new()?;
    header.set_title(Some(tr("Share your screen")))?;
    header.set_show_close_button(true);
    window.set_title(Some(tr("Share your screen")))?;
    window.set_titlebar(Some(&OwnedWidget::new(header)))?;
    window.set_resizable(false);
    window.set_default_size(WIDTH, -1)?;
    window.set_child(Some(&scrolled(content, HEIGHT)?))?;
    show(&window, &main_loop)?;
    print!("{}", answer.borrow());
    Ok(())
}

/// Shows the window until it is closed, answered or refused with Escape.
fn show(window: &Window, main_loop: &MainLoop) -> Result<()> {
    let quit = main_loop.clone();
    window.widget().connect_changed(move |change| {
        if matches!(change, WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    let keys = EventControllerKey::new(&window.widget())?;
    let quit = main_loop.clone();
    keys.connect_key_pressed(move |key| {
        let escape = key.keyval == ESCAPE;
        if escape {
            quit.main_quit();
        }
        escape
    });
    let watched = window.clone();
    main_loop.timeout_add(TICK_MS, move || {
        if let Some(error) = watched.take_native_error() {
            eprintln!("hexface-portal: {error}");
        }
        true
    })?;
    window.widget().show_all()?;
    if let Some(error) = window.take_native_error() {
        return Err(error.into());
    }
    main_loop.main()?;
    window.widget().destroy();
    Ok(())
}

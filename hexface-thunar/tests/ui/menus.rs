//! Module: hexface_thunar.tests.ui.menus
//! Purpose: Check the rows of every Thunar menu and what they need to be available.
//! Created: 2026-12-22
//! Architecture: The view lists the rows without a display, so these tests read them directly.
use super::*;
use std::time::Duration;

const SINGLE_FILE: usize = 1;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A view of a folder that holds the folder Box and the file note.txt, in that order.
fn view(name: &str) -> (View, Folder) {
    let root = std::env::temp_dir().join(format!("hexface-{name}-{}", std::process::id()));
    let shown = root.join("shown");
    fs::create_dir_all(shown.join("Box")).unwrap();
    fs::write(shown.join("note.txt"), b"text").unwrap();
    let prefs = root.join("prefs");
    let mut pane = Pane::new(shown, false, prefs.clone()).unwrap();
    let start = Instant::now();
    while pane.pending() {
        pane.poll().unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    let view = View::new(Tab::single(pane), root.clone(), prefs);
    (view, Folder(root))
}

/// The rows of a menu and of every submenu below it.
fn all_rows(view: &View, menu: &Menu) -> Vec<Control> {
    let mut rows = vec![];
    for row in view.menu_items(menu) {
        if let Cmd::Menu(submenu) = &row.cmd {
            rows.extend(all_rows(view, submenu));
        }
        rows.push(row);
    }
    rows
}

fn every_menu() -> Vec<Menu> {
    (0..menus::MENUS.len())
        .map(Menu::Main)
        .chain([Menu::Selection, Menu::Background, Menu::Toolbar])
        .collect()
}

fn available(view: &View, menu: &Menu, label: &str) -> bool {
    let rows = view.menu_items(menu);
    let row = rows
        .iter()
        .find(|row| menus::split_label(row).0 == view.settings.lang.caption(label))
        .unwrap_or_else(|| panic!("no row {label}"));
    row.cmd != Cmd::None
}

#[test]
fn every_menu_has_rows_and_no_loose_rule() {
    let (mut view, _folder) = view("menu-rows");
    view.work.pane_mut().pick(SINGLE_FILE, false, false);
    for menu in every_menu() {
        let rows = view.menu_items(&menu);
        let rule = |row: Option<&Control>| row.is_none_or(|r| r.kind == native::Kind::Rule);
        assert!(!rule(rows.first()) && !rule(rows.last()));
        assert!(!rows.windows(2).any(|w| rule(w.first()) && rule(w.last())));
        for row in rows.iter().filter(|row| !rule(Some(row))) {
            assert!(!menus::split_label(row).0.trim().is_empty(), "{}", row.name);
        }
    }
}

#[test]
fn a_set_of_choices_has_one_mark() {
    let (view, _folder) = view("menu-marks");
    for menu in [Menu::Views, Menu::DefaultViews, Menu::Location] {
        let rows = view.menu_items(&menu);
        assert!(rows.iter().all(|row| menus::exclusive(&row.cmd)));
        let marked = rows.iter().filter(|row| row.checked == Some(true));
        assert_eq!(marked.count(), 1);
    }
}

#[test]
fn rows_need_the_selection_that_they_act_on() {
    let (mut view, _folder) = view("menu-state");
    let edit = Menu::Main(1);
    for label in [
        "Cut",
        "Copy",
        "Move to Trash…",
        "Duplicate",
        "Clear selection",
    ] {
        assert!(!available(&view, &edit, label), "{label}");
    }
    assert!(available(&view, &edit, "Select all"));
    view.work.pane_mut().pick(SINGLE_FILE, false, false);
    for label in ["Cut", "Copy", "Move to Trash…", "Duplicate", "Create link…"] {
        assert!(available(&view, &edit, label), "{label}");
    }
    assert!(!available(&view, &edit, "Paste into folder"));
    view.work.pane_mut().pick(0, false, false);
    assert!(available(&view, &edit, "Paste into folder"));
    assert!(available(&view, &Menu::Selection, "Open in new tab"));
}

#[test]
fn portuguese_menus_have_portuguese_names() {
    let (mut view, _folder) = view("menu-names");
    view.work.pane_mut().pick(SINGLE_FILE, false, false);
    let mut names = |pt| {
        view.settings.lang.pt = pt;
        every_menu()
            .iter()
            .flat_map(|menu| all_rows(&view, menu))
            .filter(|row| row.kind != native::Kind::Rule)
            .map(|row| (row.name.clone(), menus::split_label(&row).0.to_string()))
            .collect::<Vec<_>>()
    };
    let (english, portuguese) = (names(false), names(true));
    assert_eq!(english.len(), portuguese.len());
    let same: Vec<_> = english
        .iter()
        .zip(&portuguese)
        // Zoom is the same word in both languages, and a bookmark keeps its own name.
        .filter(|(en, pt)| en == pt && en.1 != "Zoom" && !en.0.starts_with("mark-"))
        .collect();
    assert!(same.is_empty(), "{same:?}");
}

#[test]
fn keys_open_the_titles_that_they_underline() {
    let (mut view, _folder) = view("menu-keys");
    let alt = crate::accelerator::ACCEL_ALT;
    for pt in [false, true] {
        view.settings.lang.pt = pt;
        for (index, letter) in view.mnemonics().into_iter().enumerate() {
            assert_eq!(view.title_key(letter, alt), Some(index));
            assert_eq!(view.title_key(letter, 0), None);
            let title = view.settings.lang.tr(menus::MENUS[index].1).to_lowercase();
            assert!(title.contains(letter), "{title} {letter}");
        }
        assert_eq!(view.title_key("F10", 0), Some(0));
    }
}

#[test]
fn open_shows_one_folder_in_the_same_tab() {
    let (mut view, _folder) = view("menu-open");
    let pane = view.work.pane_mut();
    let folder = pane.path.join("Box");
    pane.pick(0, false, false);
    view.operation(Op::Open(false)).unwrap();
    let start = Instant::now();
    while view.work.pane().path != folder {
        view.work.pane_mut().poll().unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(view.work.tabs.len(), 1);
}

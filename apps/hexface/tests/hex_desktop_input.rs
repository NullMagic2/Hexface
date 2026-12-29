use hexface::hex_desktop::{
    file_actions::Target,
    icon_metadata::Stamp,
    input::{self, Action, Activation, Capabilities, Direction, Key, Registry, Search},
    selection::{Item, Mode, Rect, Selection},
};
use std::path::PathBuf;
fn items() -> Vec<Item> {
    vec![("a", 0, 0), ("b", 1, 0), ("c", 0, 1), ("d", 1, 1)]
        .into_iter()
        .map(|(id, row, col)| Item {
            id: id.into(),
            bounds: Rect {
                x: f64::from(col) * 100.,
                y: f64::from(row) * 100.,
                width: 80.,
                height: 80.,
            },
            order: (0, row, col),
        })
        .collect()
}
#[test]
fn source_accelerators_are_mode_specific_and_unimplemented_actions_never_become_available() {
    let r = Registry::new(None).unwrap();
    assert_eq!(r.resolve(2, 0xff0d, 0), Some(Key::Action(Action::Open)));
    assert_eq!(
        r.resolve(1, b'c' as u32, 4),
        Some(Key::Action(Action::Close))
    );
    assert_eq!(
        r.resolve(2, b'c' as u32, 4),
        Some(Key::Action(Action::Copy))
    );
    assert_eq!(r.resolve(0, 0xff0d, 0), None);
    assert_eq!(
        r.resolve(2, 0xffc7, 1),
        Some(Key::Action(Action::PrimaryMenu))
    );
    assert_eq!(
        r.resolve(2, 0xffc7, 5),
        Some(Key::Action(Action::SecondaryMenu))
    );
    assert_eq!(
        r.resolve(2, 0xff50, 8),
        Some(Key::Action(Action::HomeFolder))
    );
    assert_eq!(r.resolve(2, 0xff53, 5), Some(Key::Move(Direction::Right)));
    let caps = Capabilities {
        file_open: true,
        windows: true,
        ..Default::default()
    };
    assert!(input::available(Action::Open, 2, 2, caps));
    for action in [
        Action::Delete,
        Action::Trash,
        Action::Copy,
        Action::Rename,
        Action::Properties,
        Action::CreateFolder,
    ] {
        assert!(!input::available(action, 2, 1, caps));
    }
    let file_caps = Capabilities {
        file_operations: true,
        clipboard: true,
        paste: true,
        ..Default::default()
    };
    for action in [
        Action::Copy,
        Action::Cut,
        Action::Trash,
        Action::Delete,
        Action::Erase,
    ] {
        assert!(input::available(action, 2, 1, file_caps));
        assert!(!input::available(action, 1, 1, file_caps));
        assert!(!input::available(action, 2, 0, file_caps));
    }
    assert!(input::available(Action::Paste, 2, 0, file_caps));
    assert_eq!(r.resolve(2, 0xffff, 0), Some(Key::Action(Action::Trash)));
    assert_eq!(r.resolve(2, 0xffff, 1), Some(Key::Action(Action::Erase)));
    assert!(!input::available(Action::Open, 2, 0, caps));
    assert!(!input::available(
        Action::Open,
        2,
        1,
        Capabilities::default()
    ));
}
#[test]
fn bounded_source_accel_map_overrides_use_the_installed_sdk_scanner() {
    let bytes = br#"(gtk_accel_path "<Actions>/XfdesktopIconView/activate-3" "F8")"#;
    let r = Registry::new(Some(bytes)).unwrap();
    assert_eq!(r.resolve(2, 0xffc5, 0), Some(Key::Action(Action::Open)));
    assert_eq!(r.resolve(2, 0xff0d, 0), None);
    assert!(Registry::new(Some(&vec![b'x'; 256 * 1024 + 1])).is_err());
    assert!(Registry::new(Some(b"bad\0hidden")).is_err());
}
#[test]
fn keyboard_grid_traversal_home_end_ranges_and_control_toggle_keep_stable_ids() {
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.navigate(Direction::Down, 0);
    assert_eq!(s.cursor(), Some("a"));
    s.navigate(Direction::Down, 0);
    assert_eq!(s.ids(), vec!["b"]);
    s.navigate(Direction::Right, 4);
    assert_eq!(s.cursor(), Some("d"));
    assert!(s.selected("b") && s.selected("d"));
    s.navigate(Direction::Home, 1);
    assert_eq!(s.ids(), vec!["a", "c", "b", "d"]);
    s.toggle_cursor();
    assert!(!s.selected("a"));
    s.clear_selection();
    assert!(s.ids().is_empty());
    assert_eq!(s.cursor(), Some("a"));
    s.navigate(Direction::End, 0);
    assert_eq!(s.ids(), vec!["d"]);
    s.select_all();
    assert_eq!(s.ids().len(), 4);
    s.reconcile(Mode::Multiple, items()[..2].to_vec()).unwrap();
    assert!(s.cursor().is_none());
    s.navigate(Direction::Left, 0);
    assert_eq!(s.cursor(), Some("b"));
}
#[test]
fn typeahead_uses_committed_unicode_prefixes_exact_timeout_and_bounds() {
    let labels = vec![
        ("one".into(), "Éclair".into()),
        ("two".into(), "beta".into()),
        ("three".into(), "escape.txt".into()),
    ];
    let mut search = Search::default();
    assert_eq!(
        search.commit("é", 10, &labels).unwrap().as_deref(),
        Some("one")
    );
    assert_eq!(
        search.commit("cl", 500, &labels).unwrap().as_deref(),
        Some("one")
    );
    assert_eq!(
        search.commit("b", 2000, &labels).unwrap().as_deref(),
        Some("two")
    );
    search.expire(3500);
    assert_eq!(search.status()["query"], "");
    assert!(search.commit("\n", 3600, &labels).is_err());
    assert!(search.commit(&"x".repeat(129), 3600, &labels).is_err());
}
#[test]
fn single_double_click_receipts_suppress_repeats_moved_targets_and_cancelled_gestures() {
    let mut a = Activation::default();
    let ids = vec!["a".into(), "b".into()];
    assert!(a.release(true, 1, "a", ids.clone(), 1, 100).is_some());
    assert!(a.release(true, 2, "a", ids.clone(), 1, 150).is_none());
    assert!(a.release(true, 3, "a", ids.clone(), 1, 180).is_none());
    assert!(a.release(true, 1, "a", ids.clone(), 2, 200).is_none());
    assert!(a.release(true, 1, "a", ids.clone(), 2, 700).is_some());
    let mut a = Activation::default();
    assert!(a.release(false, 1, "a", ids.clone(), 1, 10).is_none());
    assert!(a.release(false, 2, "b", ids.clone(), 1, 20).is_none());
    assert!(a.release(false, 2, "a", ids.clone(), 2, 30).is_none());
    a.cancel();
    assert!(a.release(false, 2, "a", ids.clone(), 1, 40).is_none());
    assert!(a.release(false, 1, "a", ids.clone(), 3, 50).is_none());
    assert_eq!(a.release(false, 2, "a", ids.clone(), 3, 60), Some(ids));
}
#[test]
fn literal_file_receipts_reject_changed_paths_replacements_and_broken_links() {
    let root = std::env::temp_dir().join(format!(
        "hex-desktop-input-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let file = root.join("é space ' $(literal).txt");
    std::fs::write(&file, b"one").unwrap();
    let target = Target {
        id: 1,
        uri: hexface::hex_desktop::policy::file_uri(&file).unwrap(),
        path: Some(file.clone()),
        stamp: Stamp::at(&file),
        target: std::fs::metadata(&file).ok().map(|m| Stamp::of(&m)),
        directory: false,
    };
    target.current().unwrap();
    let mut wrong = target.clone();
    wrong.path = Some(PathBuf::from("/different/path"));
    assert!(wrong.current().is_err());
    std::fs::write(&file, b"changed").unwrap();
    assert!(target.current().is_err());
    std::fs::remove_file(file).unwrap();
    assert!(target.current().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_click_keeps_cursor_and_tab_wraps_without_range_selection() {
    let registry = Registry::new(None).unwrap();
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.choose("a", 0, false);
    s.press(1, 0, [260., 260.]);
    s.release(1, 0, [260., 260.]);
    assert!(s.ids().is_empty());
    assert_eq!(s.cursor(), Some("a"));
    for (symbol, mods, expected) in [(0xfe20, 1, "d"), (0xff09, 0, "a"), (0xff09, 1, "d")] {
        let Some(Key::Move(dir)) = registry.resolve(2, symbol, mods) else {
            panic!("Missing Tab binding")
        };
        s.navigate(dir, mods);
        assert_eq!(s.ids(), vec![expected]);
    }
    assert_eq!(registry.resolve(2, 0xff09, 4), None);
}

#[test]
fn only_a_single_selected_icon_gets_room_for_its_whole_name() {
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.choose("b", 0, false);
    s.unfold(120., 200.);
    let whole = s.painted("b").unwrap();
    assert_eq!((whole.y, whole.height), (80., 120.), "it moves up to fit");
    assert_eq!(s.selected_bounds().collect::<Vec<_>>(), vec![whole]);
    assert_eq!(s.bounds("b").unwrap().height, 80., "clicks use the cell");
    s.choose("a", 4, false);
    assert_eq!(s.alone(), None);
    assert_eq!(s.painted("b"), s.bounds("b"));
}

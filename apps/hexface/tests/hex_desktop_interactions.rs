use hexface::hex_desktop::{
    icon_grid::{Area, Cell},
    icon_positions::{self, Config, Document, Monitor, Position, Store, Worker},
    layout_assignment::{Assignments, Match},
    layout_migration as legacy,
    selection::{Item, Mode, Rect, Selection},
    window_icons::{Model, Window},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{Duration, Instant},
};
fn root() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "hex-desktop-interaction-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&p).unwrap();
    p
}
fn monitor(id: &str, x: i32) -> Monitor {
    Monitor {
        id: id.into(),
        display_name: id.into(),
        geometry: [x, 0, 800, 600],
    }
}
fn config(id: &str, x: i32) -> Config {
    Config {
        level: 0,
        monitors: BTreeMap::from([(id.into(), monitor(id, x))]),
        icons: BTreeMap::from([(
            "/desktop/a".into(),
            Position {
                cell: Cell { row: 2, col: 3 },
                last_seen: 0,
            },
        )]),
    }
}
#[test]
fn exclusive_layout_matching_prefers_identity_then_unique_geometry_and_defers_ambiguity() {
    let mut d = Document {
        configs: vec![config("old-left", 0), config("right", 800)],
    };
    let mut a = Assignments::default();
    assert_eq!(a.find(&d, &monitor("right", 0), 0), Match::Assigned(1));
    a.assign(&mut d, monitor("right", 0), 1).unwrap();
    assert_eq!(a.find(&d, &monitor("new-left", 0), 0), Match::Assigned(0));
    a.assign(&mut d, monitor("new-left", 0), 0).unwrap();
    assert!(a.assign(&mut d, monitor("third", 0), 0).is_err());
    a.retain(&BTreeSet::from(["new-left".into()]), &d);
    assert_eq!(a.live.len(), 1);
    let d = Document {
        configs: vec![config("a", 0), config("b", 0)],
    };
    let mut a = Assignments::default();
    assert_eq!(a.find(&d, &monitor("new", 0), 0), Match::Choose(vec![0, 1]));
    a.deferred.insert("new".into());
    assert_eq!(a.find(&d, &monitor("new", 0), 0), Match::Deferred);
    assert_eq!(d.configs[0].monitors.len(), 1);
    let d = Document {
        configs: vec![config("a", 0), config("b", 800)],
    };
    assert_eq!(
        Assignments::default().find(&d, &monitor("new", 800), 0),
        Match::Assigned(1)
    );
}
#[test]
fn legacy_rows_use_source_floating_slots_and_translate_negative_union_origins() {
    let total = Area {
        x: -800,
        y: 0,
        width: 1600,
        height: 600,
    };
    let left = Area {
        x: -800,
        y: 0,
        width: 800,
        height: 600,
    };
    let right = Area {
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    };
    assert_eq!(legacy::range(total, left, 48).unwrap(), [0, 0, 4, 6]);
    assert_eq!(legacy::range(total, right, 48).unwrap(), [0, 7, 4, 14]);
    let rows =
        legacy::parse(b"[/desktop/space name]\nrow=3\ncol=9\n[/desktop/out]\nrow=4\ncol=1\n")
            .unwrap();
    let c = legacy::import(&rows, [0, 7, 4, 14], monitor("right", 0), 1);
    assert_eq!(c.icons.len(), 1);
    assert_eq!(c.icons["/desktop/space name"].cell, Cell { row: 3, col: 2 });
    for bytes in [
        b"[a]\nrow=x\ncol=2\n".as_slice(),
        b"[a]\nrow=1\nrow=2\ncol=0",
        b"[a]\nrow=1\ncol=1\n[a]\nrow=2\ncol=2",
        b"not an rc",
    ] {
        assert!(legacy::parse(bytes).is_err());
    }
}
#[test]
fn legacy_margin_variant_newest_precedence_fallback_alias_and_original_bytes_are_preserved() {
    let r = root();
    let area = Area {
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    };
    let normal = r.join("icons.screen0-800x600.rc");
    let old = r.join("icons.screen0-784x584.rc");
    let a = b"[/desktop/a]\nrow=1\ncol=2\n";
    let b = b"[/desktop/b]\nrow=3\ncol=4\n";
    std::fs::write(&normal, a).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&old, b).unwrap();
    let (path, positions) = legacy::load(&r, 0, area).unwrap().unwrap();
    assert_eq!(path, old);
    assert!(positions.contains_key("/desktop/b"));
    assert_eq!(std::fs::read(&normal).unwrap(), a);
    assert_eq!(std::fs::read(&old).unwrap(), b);
    std::fs::remove_file(normal).unwrap();
    std::fs::remove_file(old).unwrap();
    std::fs::write(r.join("saved.rc"), a).unwrap();
    std::os::unix::fs::symlink("saved.rc", r.join("icons.screen.latest.rc")).unwrap();
    assert!(
        legacy::load(&r, 0, area)
            .unwrap()
            .unwrap()
            .1
            .contains_key("/desktop/a")
    );
    std::fs::remove_file(r.join("icons.screen.latest.rc")).unwrap();
    std::os::unix::fs::symlink("../foreign.rc", r.join("icons.screen.latest.rc")).unwrap();
    assert!(legacy::load(&r, 0, area).is_err());
    std::fs::remove_dir_all(r).unwrap();
}
fn update(w: &Worker) -> icon_positions::Update {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(u) = w.poll() {
            return u;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn invalid_yaml_backups_require_explicit_current_preimage_recovery() {
    let r = root();
    let p = r.join("icons.screen0.yaml");
    let bytes = b"configs: *broken-alias";
    std::fs::write(&p, bytes).unwrap();
    let mut worker = Worker::new(p.clone());
    let first = update(&worker);
    assert!(first.read_only);
    let backup = first.backup.unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), bytes);
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
    worker.recover();
    let recovered = update(&worker);
    assert!(!recovered.read_only);
    assert_eq!(Store::open(p.clone()).unwrap().1, Document::default());
    assert_eq!(std::fs::read(&backup).unwrap(), bytes);
    worker.shutdown();
    std::fs::write(&p, bytes).unwrap();
    let mut worker = Worker::new(p.clone());
    assert!(update(&worker).backup.is_some());
    std::fs::write(&p, b"foreign replacement").unwrap();
    worker.recover();
    assert!(update(&worker).read_only);
    assert_eq!(std::fs::read(&p).unwrap(), b"foreign replacement");
    worker.shutdown();
    std::fs::remove_dir_all(r).unwrap();
}
fn items() -> Vec<Item> {
    vec![
        Item {
            id: "a".into(),
            bounds: Rect {
                x: 0.,
                y: 0.,
                width: 50.,
                height: 50.,
            },
            order: (0, 0, 0),
        },
        Item {
            id: "b".into(),
            bounds: Rect {
                x: 0.,
                y: 60.,
                width: 50.,
                height: 50.,
            },
            order: (0, 1, 0),
        },
        Item {
            id: "c".into(),
            bounds: Rect {
                x: 60.,
                y: 0.,
                width: 50.,
                height: 50.,
            },
            order: (0, 0, 1),
        },
    ]
}
#[test]
fn pointer_ctrl_toggle_shift_anchor_and_source_row_major_ranges_have_stable_id_notifications() {
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.press(1, 0, [5., 5.]);
    s.release(1, 0, [5., 5.]);
    assert!(s.selected("a"));
    s.press(1, 4, [5., 65.]);
    s.release(1, 4, [5., 65.]);
    assert!(s.selected("a") && s.selected("b"));
    s.press(1, 4, [5., 5.]);
    assert!(s.selected("a"));
    s.release(1, 4, [5., 5.]);
    assert!(!s.selected("a"));
    s.press(1, 0, [5., 5.]);
    s.release(1, 0, [5., 5.]);
    s.press(1, 1, [5., 65.]);
    assert!(s.selected("a") && s.selected("c") && s.selected("b"));
    assert_eq!(s.status()["anchor"], "a");
    assert!(s.status()["notifications"].as_u64().unwrap() >= 4);
    let change = s.take_change().unwrap();
    assert_eq!(change.selected, vec!["a", "b", "c"]);
    assert!(s.take_change().is_none());
}
#[test]
fn rubber_band_expansion_shrink_and_additive_selection_never_become_icon_activation() {
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.press(1, 0, [5., 65.]);
    s.release(1, 0, [5., 65.]);
    s.press(1, 4, [120., 120.]);
    s.motion([0., 0.]);
    assert!(s.selected("a") && s.selected("b") && s.selected("c"));
    assert!(s.band().is_some());
    s.motion([65., 0.]);
    assert!(!s.selected("a") && s.selected("b") && s.selected("c"));
    s.release(1, 4, [65., 0.]);
    assert!(s.band().is_none());
    s.press(1, 0, [5., 65.]);
    s.motion([100., 100.]);
    assert_eq!(s.status()["gesture"], "icon-drag");
    assert!(s.band().is_none());
    s.cancel();
    assert!(s.status()["gesture"].is_null());
}
#[test]
fn item_loss_mode_replacement_menu_cancel_and_invalid_pointer_inputs_retire_gestures() {
    let mut s = Selection::default();
    s.reconcile(Mode::Multiple, items()).unwrap();
    s.press(1, 0, [5., 5.]);
    s.reconcile(Mode::Multiple, items()[1..].to_vec()).unwrap();
    assert!(!s.selected("a"));
    assert!(s.status()["gesture"].is_null());
    s.reconcile(Mode::Single, items()).unwrap();
    s.press(1, 0, [5., 5.]);
    s.release(1, 0, [5., 5.]);
    s.press(1, 4, [5., 65.]);
    s.release(1, 4, [5., 65.]);
    assert!(!s.selected("a") && s.selected("b"));
    s.press(1, 0, [120., 120.]);
    s.motion([0., 0.]);
    assert!(s.band().is_none());
    s.press(1, 0, [5., 5.]);
    s.cancel();
    s.release(1, 4, [5., 5.]);
    assert!(s.selected("a"));
    s.motion([f64::NAN, 0.]);
    s.reconcile(Mode::None, vec![]).unwrap();
    assert!(s.status()["selected"].as_array().unwrap().is_empty());
    let mut duplicate = items();
    duplicate.push(duplicate[0].clone());
    assert!(s.reconcile(Mode::Multiple, duplicate).is_err());
}
fn window(id: u32) -> Window {
    Window {
        id,
        title: format!("App{id}"),
        class: "Fixture".into(),
        pid: Some(id),
        workspace: Some(0),
        minimized: true,
        skip: false,
        bounds: hexface::geometry::PixelRect::new(20, 20, 100, 100).unwrap(),
        icon: vec![1, 1, 0xff1234ab],
    }
}
#[test]
fn minimized_window_visibility_requires_workspace_monitor_and_live_override_authority() {
    let mut model = Model::default();
    model.reconcile(vec![window(1)]).unwrap();
    let r = model.records[&1].clone();
    let left = hexface::geometry::PixelRect::new(0, 0, 800, 600).unwrap();
    let right = hexface::geometry::PixelRect::new(800, 0, 800, 600).unwrap();
    assert!(model.visible(&r, "left", left, Some(0)));
    assert!(!model.visible(&r, "left", left, Some(1)));
    assert!(!model.visible(&r, "right", right, Some(0)));
    assert!(!model.visible(&r, "left", left, None));
    let outputs = BTreeSet::from(["left".into(), "right".into()]);
    model.monitor_override(1, Some("right"), &outputs).unwrap();
    assert!(model.visible(&r, "right", right, Some(0)));
    assert!(!model.visible(&r, "left", left, Some(0)));
    model.outputs_changed(&BTreeSet::from(["left".into()]));
    assert!(model.visible(&r, "left", left, Some(0)));
    let mut pinned = window(1);
    pinned.workspace = None;
    model.reconcile(vec![pinned.clone()]).unwrap();
    assert!(model.visible(&model.records[&1], "left", left, Some(3)));
    pinned.skip = true;
    model.reconcile(vec![pinned.clone()]).unwrap();
    assert!(!model.visible(&model.records[&1], "left", left, Some(0)));
    pinned.skip = false;
    pinned.minimized = false;
    model.reconcile(vec![pinned]).unwrap();
    assert!(!model.visible(&model.records[&1], "left", left, Some(0)));
}
#[test]
fn window_receipts_retire_on_destroy_reuse_or_changed_targets_and_icon_words_are_bounded() {
    let mut model = Model::default();
    model.reconcile(vec![window(1)]).unwrap();
    let first = model.records[&1].clone();
    let mut changed = window(1);
    changed.title = "New title".into();
    model.reconcile(vec![changed]).unwrap();
    let area = hexface::geometry::PixelRect::new(0, 0, 800, 600).unwrap();
    assert!(!model.qualify(&first, "left", area, Some(0)));
    assert_eq!(model.records[&1].identity, first.identity);
    model.reconcile(vec![]).unwrap();
    model.reconcile(vec![window(1)]).unwrap();
    assert_ne!(model.records[&1].identity, first.identity);
    assert!(hexface::hex_desktop::window_icons::icon_pixels(&[1, 1, 0xff1234ab]).is_ok());
    for bad in [
        vec![],
        vec![1],
        vec![512, 512, 1],
        vec![u32::MAX, 4],
        vec![0, 1],
    ] {
        assert!(hexface::hex_desktop::window_icons::icon_pixels(&bad).is_err());
    }
}

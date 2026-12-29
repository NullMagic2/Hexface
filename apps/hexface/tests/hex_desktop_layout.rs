//! Module: hexface.tests.hex_desktop_layout
//! Purpose: Independent source-schema, transactional persistence and gravity/overflow goldens.
//! Created: 2026-12-09
use hexface::hex_desktop::{
    icon_grid::{Area, Cell, Grid, Metrics},
    icon_positions::{Config, Document, Fault, Monitor, Position, Screen, Store, Worker},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{Duration, Instant},
};
fn fixture() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "hex-desktop-layout-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&p).unwrap();
    p
}
fn document(row: u16) -> Document {
    Document {
        configs: vec![Config {
            level: 0,
            monitors: BTreeMap::from([(
                "DUMMY0".into(),
                Monitor {
                    id: "DUMMY0".into(),
                    display_name: "Display \"one\"".into(),
                    geometry: [-640, -100, 640, 480],
                },
            )]),
            icons: BTreeMap::from([
                (
                    "file:///desktop/a.desktop".into(),
                    Position {
                        cell: Cell { row, col: 2 },
                        last_seen: u64::MAX,
                    },
                ),
                (
                    "somefolder".into(),
                    Position {
                        cell: Cell { row: 8, col: 9 },
                        last_seen: 0,
                    },
                ),
            ]),
        }],
    }
}
#[test]
fn source_position_schema_round_trips_quoted_unicode_negative_geometry_and_u64_times() {
    let d = document(1);
    let bytes = d.encode().unwrap();
    assert_eq!(Document::parse(&bytes).unwrap(), d);
    let input = br#"# Same fields emitted by frozen xfdesktop 4.20.3 save_icons
---
configs:
- level: 0
  monitors:
  - id: 'DUMMY0'
    display_name: "Display \"one\""
    geometry: {x: -640, y: -100, width: 640, height: 480}
  icons:
    file:///desktop/a.desktop:
      row: 1
      col: 2
      last_seen: 18446744073709551615
    somefolder: {row: 8, col: 9}
...
"#;
    assert_eq!(Document::parse(input).unwrap(), d);
    assert_eq!(
        Document::parse(
            br#"{configs: [{level: 1, monitors: [], icons: {"space: quote": {row: 0, col: 0}}}]}"#
        )
        .unwrap()
        .configs[0]
            .icons
            .len(),
        1
    );
}
#[test]
fn malformed_yaml_duplicates_aliases_unknown_fields_and_invalid_indices_are_rejected() {
    for input in [
        "configs: []\nconfigs: []",
        "configs:\n- level: 0\n  level: 1\n",
        "configs: [{level: \"0\"}]",
        "configs: [{level: 2}]",
        "configs: [{level: 0, icons: {a: {row: -1, col: 0}}}]",
        "configs: [{level: 0, icons: {a: {row: 0}}}]",
        "configs: [{level: 0, icons: {a: {row: 0, col: 0, bad: 1}}}]",
        "configs: [{level: 0, monitors: [{id: a, display_name: A, geometry: {x: 0, y: 0, width: 0, height: 1}}]}]",
        "configs: *alias",
        "configs: &anchor []",
        "configs: []\n---\nconfigs: []",
        "unknown: []",
    ] {
        assert!(Document::parse(input.as_bytes()).is_err(), "{input}");
    }
    assert!(Document::parse(&vec![b'x'; 1024 * 1024 + 1]).is_err());
}
#[test]
fn write_failures_preserve_preimage_and_directory_sync_failure_reports_a_visible_commit() {
    let root = fixture();
    let path = root.join("icons.screen0.yaml");
    let (mut store, _) = Store::open(path.clone()).unwrap();
    store.save(&document(1), Fault::None).unwrap();
    let old = std::fs::read(&path).unwrap();
    for fault in [Fault::Open, Fault::Write, Fault::Sync, Fault::Rename] {
        assert!(store.save(&document(2), fault).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(Store::open(path.clone()).unwrap().1, document(1));
    }
    let result = store.save(&document(3), Fault::DirectorySync).unwrap();
    assert!(!result.durable);
    assert!(result.warning.unwrap().contains("committed"));
    assert_eq!(Store::open(path.clone()).unwrap().1, document(3));
    let result = store.save(&document(4), Fault::CommittedMetadata).unwrap();
    assert!(result.warning.unwrap().contains("reload before saving"));
    assert_eq!(Store::open(path).unwrap().1, document(4));
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn held_redirected_linked_and_concurrently_replaced_position_targets_are_refused() {
    let root = fixture();
    let path = root.join("icons.screen0.yaml");
    std::fs::write(&path, document(1).encode().unwrap()).unwrap();
    let (mut store, _) = Store::open(path.clone()).unwrap();
    let lock = root.join(".icons.screen0.yaml.hexface-lock");
    std::fs::write(&lock, b"held").unwrap();
    assert!(store.save(&document(2), Fault::None).is_err());
    assert_eq!(std::fs::read(&lock).unwrap(), b"held");
    std::fs::remove_file(lock).unwrap();
    std::fs::write(&path, document(3).encode().unwrap()).unwrap();
    assert!(store.save(&document(2), Fault::None).is_err());
    assert_eq!(Store::open(path.clone()).unwrap().1, document(3));
    std::fs::rename(&path, root.join("original")).unwrap();
    std::os::unix::fs::symlink(root.join("original"), &path).unwrap();
    assert!(Store::open(path.clone()).is_err());
    assert!(store.save(&document(2), Fault::None).is_err());
    std::fs::remove_file(&path).unwrap();
    std::fs::hard_link(root.join("original"), &path).unwrap();
    assert!(Store::open(path).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn writer_coalesces_latest_layout_flushes_shutdown_and_preserves_malformed_inputs_until_reload() {
    let root = fixture();
    let path = root.join("sub/icons.screen0.yaml");
    let mut worker = Worker::new(path.clone());
    let until = |w: &Worker| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(u) = w.poll() {
                break u;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(!until(&worker).read_only);
    for row in 0..10 {
        worker.submit(document(row)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(!path.exists());
    worker.shutdown();
    assert_eq!(Store::open(path.clone()).unwrap().1, document(9));
    std::fs::write(&path, b"bad: yaml").unwrap();
    let mut worker = Worker::new(path.clone());
    assert!(until(&worker).read_only);
    worker.submit(document(2)).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    assert!(until(&worker).error.is_some());
    assert_eq!(std::fs::read(&path).unwrap(), b"bad: yaml");
    std::fs::write(&path, document(4).encode().unwrap()).unwrap();
    worker.reload();
    assert_eq!(until(&worker).document, document(4));
    worker.shutdown();
    std::fs::remove_dir_all(root).unwrap();
}
fn metrics() -> Metrics {
    Metrics {
        icon: 40,
        label_height: 20,
        label_width: 68,
        spacing: 2,
        padding: 6,
    }
}
#[test]
fn every_source_gravity_matches_independent_column_and_row_major_goldens() {
    for gravity in 0..8 {
        let g = Grid::new(
            Area {
                x: -20,
                y: 40,
                width: 256,
                height: 176,
            },
            metrics(),
            gravity,
        )
        .unwrap()
        .unwrap();
        assert_eq!((g.rows, g.cols), (2, 3));
        let actual = g.cells();
        let base = if gravity & 1 == 0 {
            vec![(0, 0), (1, 0), (0, 1), (1, 1), (0, 2), (1, 2)]
        } else {
            vec![(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]
        };
        let expected = base
            .into_iter()
            .map(|(r, c)| Cell {
                row: if gravity & 4 != 0 { 1 - r } else { r },
                col: if gravity & 2 != 0 { 2 - c } else { c },
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}
#[test]
fn saved_cells_collisions_zero_slots_and_overflow_keep_unique_reachable_indices() {
    let g = Grid::new(
        Area {
            x: 0,
            y: 0,
            width: 256,
            height: 176,
        },
        metrics(),
        0,
    )
    .unwrap()
    .unwrap();
    let ids = (0..9).map(|n| format!("i{n}")).collect::<Vec<_>>();
    let saved = BTreeMap::from([
        ("i0".into(), Cell { row: 1, col: 2 }),
        ("i1".into(), Cell { row: 1, col: 2 }),
        ("i2".into(), Cell { row: 99, col: 99 }),
    ]);
    let plan = g.place(&ids, &saved).unwrap();
    assert!(plan["i0"].restored);
    assert!(!plan["i1"].restored);
    assert_eq!(
        plan.values()
            .map(|p| (p.page, p.cell))
            .collect::<BTreeSet<_>>()
            .len(),
        9
    );
    assert!(plan.values().any(|p| p.page == 1));
    for p in plan.values() {
        assert!(p.cell.row < g.rows && p.cell.col < g.cols);
        assert!(p.bounds.x >= 0 && p.bounds.x as u32 + p.bounds.width <= g.area.width);
    }
    assert!(
        Grid::new(
            Area {
                x: 0,
                y: 0,
                width: 0,
                height: 40
            },
            metrics(),
            0
        )
        .unwrap()
        .is_none()
    );
    let tiny = Grid::new(
        Area {
            x: 0,
            y: 0,
            width: 3,
            height: 2,
        },
        metrics(),
        0,
    )
    .unwrap()
    .unwrap();
    let plan = tiny.place(&ids, &BTreeMap::new()).unwrap();
    assert_eq!(tiny.capacity(), 1);
    assert!(plan.values().all(|p| p.cell == Cell { row: 0, col: 0 }));
    assert!(
        plan.values()
            .map(|p| p.bounds.y)
            .collect::<BTreeSet<_>>()
            .len()
            == 9
    );
}
#[test]
fn font_dimensions_workarea_offsets_and_exact_monitor_assignment_remain_independent() {
    let small = Grid::new(
        Area {
            x: 31,
            y: 47,
            width: 640,
            height: 400,
        },
        Metrics::source(32, 14).unwrap(),
        0,
    )
    .unwrap()
    .unwrap();
    let large = Grid::new(small.area, Metrics::source(32, 64).unwrap(), 0)
        .unwrap()
        .unwrap();
    assert!(large.rows < small.rows);
    for m in [
        Metrics {
            padding: u32::MAX,
            ..metrics()
        },
        Metrics {
            spacing: u32::MAX,
            ..metrics()
        },
        Metrics {
            label_height: u32::MAX,
            ..metrics()
        },
    ] {
        assert!(m.slot().is_err());
    }
    assert_eq!(small.area.x, 31);
    let mut d = document(1);
    assert_eq!(d.config("DUMMY0").unwrap(), Some(0));
    let mut ambiguous = d.configs[0].clone();
    ambiguous.level = 1;
    d.configs.push(ambiguous);
    assert!(d.config("DUMMY0").is_err());
    assert_eq!(d.config("new").unwrap(), None);
}

#[test]
fn xd56_shutdown_flushes_the_last_accepted_document_and_retired_writers_reject_new_work() {
    let root = fixture();
    let path = root.join("icons.screen0.yaml");
    let mut worker = Worker::new(path.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if worker.poll().is_some() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.submit(document(2)).unwrap();
    worker.submit(document(3)).unwrap();
    worker.shutdown();
    let result = worker.poll().unwrap();
    assert!(result.saved && result.error.is_none());
    assert_eq!(Store::open(path.clone()).unwrap().1, document(3));
    assert!(worker.submit(document(4)).is_err());
    worker.reload();
    worker.recover();
    worker.shutdown();
    assert_eq!(Store::open(path).unwrap().1, document(3));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn xd56_failed_final_flush_preserves_complete_data_and_a_fresh_worker_can_recover() {
    let root = fixture();
    let path = root.join("icons.screen0.yaml");
    Store::open(path.clone())
        .unwrap()
        .0
        .save(&document(1), Fault::None)
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut worker = Worker::new(path.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if worker.poll().is_some() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let lock = root.join(".icons.screen0.yaml.hexface-lock");
    std::fs::write(&lock, b"foreign writer").unwrap();
    worker.submit(document(2)).unwrap();
    worker.shutdown();
    let failed = worker.poll().unwrap();
    assert!(!failed.saved && failed.read_only && failed.error.is_some());
    assert_eq!(failed.document, document(1));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read(&lock).unwrap(), b"foreign writer");
    std::fs::remove_file(lock).unwrap();
    let mut recovered = Worker::new(path.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if recovered.poll().is_some() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    recovered.submit(document(2)).unwrap();
    recovered.shutdown();
    assert!(recovered.poll().unwrap().saved);
    assert_eq!(Store::open(path).unwrap().1, document(2));
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn shared_pixel_positions_map_to_the_nearest_cell_and_back() {
    let g = Grid::new(
        Area {
            x: 0,
            y: 32,
            width: 1920,
            height: 1016,
        },
        metrics(),
        0,
    )
    .unwrap()
    .unwrap();
    for cell in g.cells() {
        assert_eq!(g.cell_at(g.origin(cell)), cell);
        let [x, y] = g.origin(cell);
        assert_eq!(g.cell_at([x + 20, y + 20]), cell);
    }
    assert_eq!(g.cell_at([-500, -500]), Cell { row: 0, col: 0 });
    assert_eq!(
        g.cell_at([99_999, 99_999]),
        Cell {
            row: g.rows - 1,
            col: g.cols - 1
        }
    );
}

/// A saved list for one monitor.
fn listed(monitor: &str, size: [i32; 2], level: u8, icons: &[(&str, u16, u16)]) -> Config {
    Config {
        level,
        monitors: BTreeMap::from([(
            monitor.into(),
            Monitor {
                id: monitor.into(),
                display_name: monitor.into(),
                geometry: [0, 0, size[0], size[1]],
            },
        )]),
        icons: icons
            .iter()
            .map(|(key, row, col)| {
                let cell = Cell {
                    row: *row,
                    col: *col,
                };
                (key.to_string(), Position { cell, last_seen: 0 })
            })
            .collect(),
    }
}

fn screen(id: &str, size: [i32; 2], primary: bool) -> Screen {
    Screen {
        id: id.into(),
        size,
        primary,
    }
}

#[test]
fn icons_stay_in_place_when_the_monitor_has_another_name() {
    let mut doc = Document {
        configs: vec![
            listed(
                "HDMI-A-1",
                [3840, 2160],
                0,
                &[("home", 2, 0), ("trash", 5, 5)],
            ),
            listed(
                "HDMI-A-2",
                [1920, 1080],
                0,
                &[("documents", 5, 5), ("/a", 4, 7)],
            ),
        ],
    };
    let keys = ["home", "trash", "documents", "/a"];
    let cells = |doc: &Document, name: &str| {
        doc.cells(
            name,
            &[screen(name, [1920, 1080], true)],
            keys.map(|k| (k, vec![k])),
        )
    };
    let at = |row, col| Some(Cell { row, col });
    for name in ["HDMI-A-1", "HDMI-A-2", "DP-3"] {
        let shown = cells(&doc, name);
        assert_eq!(shown.get("home").copied(), at(2, 0), "{name}");
        assert_eq!(shown.get("/a").copied(), at(4, 7), "{name}");
    }
    // The list naming the screen has the contested cell.
    assert_eq!(cells(&doc, "HDMI-A-2").get("documents").copied(), at(5, 5));
    assert_eq!(cells(&doc, "HDMI-A-2").get("trash"), None);
    assert_eq!(cells(&doc, "HDMI-A-1").get("trash").copied(), at(5, 5));
    // A move in one login is where the other finds the icon.
    doc.keep(1, "home", "file:///home", Cell { row: 6, col: 8 });
    for name in ["HDMI-A-1", "HDMI-A-2"] {
        assert_eq!(cells(&doc, name).get("home").copied(), at(6, 8), "{name}");
    }
}

#[test]
fn a_renamed_second_monitor_keeps_its_own_icons() {
    let doc = Document {
        configs: vec![
            listed("eDP-1", [1920, 1200], 0, &[("home", 0, 0)]),
            listed("HDMI-A-1", [2560, 1440], 1, &[("/a", 0, 0)]),
        ],
    };
    let both = [
        screen("eDP-1", [1920, 1200], true),
        screen("HDMI-1", [2560, 1440], false),
    ];
    assert_eq!(doc.owner(&["home"], &both), Some("eDP-1"));
    assert_eq!(doc.owner(&["/a"], &both), Some("HDMI-1"));
    // Without that monitor its icons are on the one that is left.
    assert_eq!(doc.owner(&["/a"], &both[..1]), Some("eDP-1"));
    assert_eq!(doc.owner(&["/other"], &both), None);
}

#[test]
fn a_lock_left_by_a_dead_writer_does_not_stop_saving() {
    let root = fixture();
    let path = root.join("icons.screen0.yaml");
    let (mut store, _) = Store::open(path.clone()).unwrap();
    let lock = std::fs::File::create(root.join(".icons.screen0.yaml.hexface-lock")).unwrap();
    assert!(store.save(&document(1), Fault::None).is_err());
    lock.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    store.save(&document(1), Fault::None).unwrap();
    assert_eq!(Store::open(path).unwrap().1, document(1));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn arranged_icons_are_forgotten_in_the_lists_of_every_screen() {
    let mut doc = document(2);
    doc.configs.push(Config {
        level: 0,
        ..doc.configs[0].clone()
    });
    for index in 0..2 {
        for name in ["arranged", "hidden"] {
            let cell = Cell { row: 1, col: 1 };
            let position = Position { cell, last_seen: 0 };
            doc.configs[index].icons.insert(name.into(), position);
        }
    }
    doc.forget(&BTreeSet::from(["arranged".to_owned()]));
    for config in &doc.configs {
        assert!(!config.icons.contains_key("arranged"));
        assert!(config.icons.contains_key("hidden"));
    }
}

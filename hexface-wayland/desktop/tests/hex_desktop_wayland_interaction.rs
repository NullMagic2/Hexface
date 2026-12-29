//! Module: hexface.tests.hex_desktop_wayland_interaction
//! Purpose: Independently verify working native captions and filesystem completion authority.
//! Created: 2026-12-11
//! Architecture: Owned temporary files and public SDK CPU labels test bounded postconditions;
//! later native fixtures supply actual compositor input without mutating the host desktop.
use hexface::{
    hex_desktop::{
        self as desktop,
        selection::Rect,
        transfer_completion::{Witness, content_digest},
        wayland_menu::{Look, Row, Sheet, Style},
        wayland_scene::{PaintItem, Painter},
    },
    surface::RgbaPixel,
    wayland::{Configure, Geometry},
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hexface-native-interaction-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn directory(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn plan(
        &self,
        source: &[PathBuf],
        destination: &Path,
        action: desktop::dnd::Action,
    ) -> desktop::transfers::Plan {
        desktop::transfers::Plan::new(
            source
                .iter()
                .map(|p| {
                    desktop::transfers::capture(&desktop::policy::file_uri(p).unwrap()).unwrap()
                })
                .collect(),
            desktop::file_actions::Target::directory(destination.into()).unwrap(),
            action,
        )
        .unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn content_fingerprints_match_independent_sha256_and_bound_reads_and_cancellation() {
    let root = Root::new();
    let path = root.0.join("content");
    for bytes in [
        vec![],
        b"abc".to_vec(),
        (0..65).map(|n| n as u8).collect(),
        vec![b'x'; 65536 + 13],
    ] {
        fs::write(&path, &bytes).unwrap();
        let mut file = File::open(&path).unwrap();
        let digest = content_digest(&mut file, bytes.len() as u64, || true).unwrap();
        let oracle=Command::new("/usr/bin/python3").args(["-c","import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())"]).arg(&path).output().unwrap();
        assert!(oracle.status.success());
        assert_eq!(
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            String::from_utf8(oracle.stdout).unwrap().trim()
        );
    }
    let mut file = File::open(&path).unwrap();
    assert!(content_digest(&mut file, 1, || true).is_err());
    assert!(content_digest(&mut file, 65536 + 13, || false).is_err());
}

#[test]
fn admission_is_not_completion_and_same_length_corruption_cannot_finish_a_copy() {
    let root = Root::new();
    let source = root.0.join("literal $ name");
    fs::write(&source, b"original contents").unwrap();
    let destination = root.directory("dest");
    let plan = root.plan(&[source.clone()], &destination, desktop::dnd::Action::Copy);
    let mut witness = Witness::capture(plan, || true).unwrap();
    assert!(!witness.ready(|| true).unwrap());
    let target = destination.join(source.file_name().unwrap());
    fs::write(&target, b"different content").unwrap();
    assert!(!witness.ready(|| true).unwrap());
    fs::copy(&source, &target).unwrap();
    assert!(witness.ready(|| true).unwrap());
    assert!(source.exists());
}

#[test]
fn move_completion_keeps_immutable_preimage_and_refuses_modified_contents_with_restored_mtime() {
    let root = Root::new();
    let source = root.0.join("file");
    fs::write(&source, b"old").unwrap();
    let modified = fs::metadata(&source).unwrap().modified().unwrap();
    let destination = root.directory("dest");
    let mut witness = Witness::capture(
        root.plan(&[source.clone()], &destination, desktop::dnd::Action::Move),
        || true,
    )
    .unwrap();
    fs::write(&source, b"new").unwrap();
    File::open(&source)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    fs::rename(&source, destination.join("file")).unwrap();
    assert!(!witness.ready(|| true).unwrap());
}

#[test]
fn duplicate_basenames_late_collisions_and_hardlink_aliases_never_become_completed_copies() {
    let root = Root::new();
    let first = root.directory("first").join("file");
    let second = root.directory("second").join("file");
    fs::write(&first, b"same").unwrap();
    fs::write(&second, b"same").unwrap();
    let destination = root.directory("dest");
    assert!(
        Witness::capture(
            root.plan(
                &[first.clone(), second],
                &destination,
                desktop::dnd::Action::Copy
            ),
            || true
        )
        .is_err()
    );
    let mut witness = Witness::capture(
        root.plan(&[first.clone()], &destination, desktop::dnd::Action::Copy),
        || true,
    )
    .unwrap();
    fs::write(destination.join("file"), b"same").unwrap();
    assert!(witness.before_dispatch(|| true).is_err());
    fs::remove_file(destination.join("file")).unwrap();
    fs::hard_link(&first, destination.join("file")).unwrap();
    assert!(witness.ready(|| true).is_err());
}

#[test]
fn directory_churn_and_destination_replacement_retire_completion_authority() {
    let root = Root::new();
    let source = root.directory("tree");
    fs::write(source.join("old"), b"old").unwrap();
    let destination = root.directory("dest");
    let mut witness = Witness::capture(
        root.plan(&[source.clone()], &destination, desktop::dnd::Action::Copy),
        || true,
    )
    .unwrap();
    let target = destination.join("tree");
    fs::create_dir(&target).unwrap();
    fs::copy(source.join("old"), target.join("old")).unwrap();
    fs::write(source.join("new"), b"new").unwrap();
    assert!(witness.ready(|| true).is_err());
    fs::rename(&destination, root.0.join("retired-dest")).unwrap();
    fs::create_dir(&destination).unwrap();
    assert!(witness.ready(|| true).is_err());
}

#[test]
fn nested_move_and_literal_symlink_complete_on_a_default_worker_stack() {
    let root = Root::new();
    let source = root.directory("tree");
    let mut leaf = source.clone();
    for _ in 0..15 {
        leaf = leaf.join("d");
        fs::create_dir(&leaf).unwrap();
    }
    fs::write(leaf.join("file"), b"deep").unwrap();
    std::os::unix::fs::symlink("file", leaf.join("link")).unwrap();
    let destination = root.directory("dest");
    let plan = root.plan(&[source.clone()], &destination, desktop::dnd::Action::Move);
    std::thread::spawn(move || {
        let mut witness = Witness::capture(plan, || true).unwrap();
        fs::rename(source, destination.join("tree")).unwrap();
        assert!(witness.ready(|| true).unwrap());
    })
    .join()
    .unwrap();
}

#[test]
fn oversized_sparse_sources_and_cancelled_observers_are_refused_without_io_or_panics() {
    let root = Root::new();
    let source = root.0.join("sparse");
    File::create(&source)
        .unwrap()
        .set_len(8 * 1024 * 1024 * 1024 + 1)
        .unwrap();
    let destination = root.directory("dest");
    let plan = root.plan(&[source], &destination, desktop::dnd::Action::Copy);
    let result = std::panic::catch_unwind(|| Witness::capture(plan, || true));
    assert!(result.is_ok());
    assert!(result.unwrap().is_err());
    assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn native_menu_captions_are_real_scaled_sdk_label_pixels_in_every_buffer_transform() {
    let mut painter = Painter::default();
    for scale in [120, 150, 180, 210, 240] {
        for transform in 0..8 {
            let ticket = Configure {
                surface: 10,
                output: 20,
                generation: 1,
                serial: 1,
                geometry: Geometry::new([300, 64], scale, transform, true).unwrap(),
            };
            let mut frame = desktop::wayland_color::render(
                &ticket,
                RgbaPixel::new(245, 248, 252, 255),
                None,
                desktop::backdrop::ImageStyle::Zoomed,
            )
            .unwrap();
            painter
                .paint(
                    &ticket,
                    &mut frame,
                    &[PaintItem {
                        bounds: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 300.0,
                            height: 32.0,
                        },
                        label: "Applications & Settings".into(),
                        selected: false,
                        enabled: true,
                        marker: None,
                    }],
                    true,
                )
                .unwrap();
            let dark = frame
                .pixels()
                .iter()
                .filter(|p| (**p >> 16 & 255) < 150 && (**p >> 8 & 255) < 150 && (**p & 255) < 150)
                .count();
            assert!(
                dark > 50,
                "No readable caption ink at scale {scale}, transform {transform}"
            );
            assert!(frame.pixels().iter().all(|p| p >> 24 == 255));
        }
    }
}

fn sheet(looks: &[Look]) -> Sheet {
    let rows = looks.iter().map(|look| Row {
        look,
        enabled: true,
        submenu: false,
        selected: false,
    });
    Sheet::measure(&Style::new().unwrap(), rows).unwrap()
}

fn named(label: &str) -> Look {
    Look {
        label: label.into(),
        ..Default::default()
    }
}

#[test]
fn a_menu_has_the_size_of_its_rows_and_finds_the_row_at_a_height() {
    const MONITOR: [u32; 2] = [1920, 1080];
    let line = Look {
        separator: true,
        ..Default::default()
    };
    let looks = [named("Open"), line, named("A considerably longer row")];
    let menu = sheet(&looks);
    let [width, height] = menu.size(MONITOR);
    assert!(width > sheet(&looks[..1]).size(MONITOR)[0]);
    assert!(height > sheet(&looks[..1]).size(MONITOR)[1]);
    assert_eq!(menu.shown(0, height), 0..3);
    let found: Vec<_> = (0..height)
        .filter_map(|y| menu.row_at(0, height, f64::from(y)))
        .collect();
    assert!(found.is_sorted());
    assert_eq!((found.first(), found.last()), (Some(&0), Some(&2)));
    // The edges of the menu are no row, and a line is lower than a named row.
    assert_eq!(menu.row_at(0, height, 0.0), None);
    let size = |row| found.iter().filter(|r| **r == row).count();
    assert!(0 < size(1) && size(1) < size(0));
}

#[test]
fn a_menu_taller_than_the_monitor_scrolls_to_every_row() {
    const ROWS: usize = 60;
    const MONITOR: [u32; 2] = [800, 600];
    let looks: Vec<_> = (0..ROWS).map(|n| named(&format!("Row {n}"))).collect();
    let menu = sheet(&looks);
    let height = menu.size(MONITOR)[1];
    assert_eq!(height, MONITOR[1]);
    assert!(menu.shown(0, height).end < ROWS);
    let last = menu.last_offset(height);
    assert_eq!(menu.shown(last, height).end, ROWS);
    assert_eq!(menu.reveal(last, 0, height), 0);
    assert!((0..ROWS).all(|row| {
        menu.shown(menu.reveal(0, row, height), height)
            .contains(&row)
    }));
}

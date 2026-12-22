//! Independent drag policies, literal protocol plans and create-only filesystem fixtures.
use hexface::hex_desktop::{
    dnd::{self, Action as A, Destination as D},
    drop_io::{Fault, Stage, wire},
    icon_grid::{Area, Cell, Grid, Metrics},
    policy::file_uri,
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-drop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn uri_lists_are_bounded_literal_local_identities_and_refuse_alias_duplicates() {
    let f = Fixture::new();
    let p = f.0.join("é ' $(literal).txt");
    let uri = file_uri(&p).unwrap();
    assert_eq!(
        dnd::decode_uris(format!("# comment\r\n{uri}\r\n").as_bytes()).unwrap(),
        vec![uri.clone()]
    );
    assert_eq!(dnd::local_path(&uri).unwrap(), p);
    for b in [
        b"file:///x%00y".as_slice(),
        b"file:///x%0Ay",
        b"file:///a/../b",
        b"file://remote/a",
        b"https://host/a",
        b"file:///bad%",
        b"file:///a\nfile://localhost/a",
        b"\0",
        b"file:///a?query",
    ] {
        assert!(dnd::decode_uris(b).is_err(), "{b:?}");
    }
    assert!(dnd::decode_uris(&vec![b'x'; dnd::MAX_BYTES + 1]).is_err());
}
#[test]
fn negotiation_uses_offers_same_filesystem_parent_authority_and_separate_ask() {
    let f = Fixture::new();
    let a = f.0.join("src");
    let b = f.0.join("dst");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("file"), b"x").unwrap();
    let source = dnd::receipt(a.join("file")).unwrap();
    let p = dnd::negotiate(
        D::Directory(b.clone()),
        vec![source.clone()],
        &[A::Copy, A::Move, A::Link],
        Some(A::Copy),
    )
    .unwrap();
    assert_eq!(p.selected, A::Move);
    let mut different = source.clone();
    different.device ^= 1;
    let p = dnd::negotiate(
        D::Directory(b.clone()),
        vec![different],
        &[A::Copy, A::Move],
        Some(A::Move),
    )
    .unwrap();
    assert_eq!(p.selected, A::Copy);
    let mut locked = source.clone();
    locked.parent_writable = false;
    let p = dnd::negotiate(
        D::Directory(b.clone()),
        vec![locked.clone()],
        &[A::Copy, A::Move],
        Some(A::Move),
    )
    .unwrap();
    assert_eq!(p.allowed, vec![A::Copy]);
    assert!(dnd::negotiate(D::Trash, vec![locked], &[A::Move, A::Ask], None).is_err());
    let p = dnd::negotiate(
        D::Trash,
        vec![source.clone()],
        &[A::Copy, A::Link, A::Move, A::Ask],
        Some(A::Copy),
    )
    .unwrap();
    assert_eq!(p.selected, A::Ask);
    assert!(!p.allowed.contains(&A::Copy) && !p.allowed.contains(&A::Link));
    assert!(dnd::negotiate(D::Directory(a), vec![source.clone()], &[A::Move], None).is_err());
    assert!(
        dnd::negotiate(
            D::Directory(b.clone()),
            vec![dnd::receipt(b).unwrap()],
            &[A::Copy],
            None
        )
        .is_err()
    );
}
#[test]
fn group_placements_preserve_offsets_reject_collisions_and_keep_input_unchanged() {
    let grid = Grid::new(
        Area {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        Metrics::source(32, 14).unwrap(),
        0,
    )
    .unwrap()
    .unwrap();
    let item = |id, r, c| dnd::Icon {
        id,
        key: format!("/{id}"),
        uri: format!("file:///{id}"),
        cell: Cell { row: r, col: c },
        page: 0,
    };
    let selected = vec![item(1, 0, 0), item(2, 1, 0)];
    let before = selected.clone();
    let cell = |row, col| Cell { row, col };
    let place = |corner, others: &[dnd::Icon]| {
        dnd::placement(&selected, 1, &grid, corner, others).unwrap()
    };
    let [x, y] = grid.origin(cell(2, 2));
    // Anywhere near a cell counts as that cell, also in the gaps between them.
    for shift in [-20, 0, 20] {
        assert_eq!(
            place([x + shift, y - shift], &[]),
            BTreeMap::from([(1, cell(2, 2)), (2, cell(3, 2))])
        );
    }
    // Icons already there stay, and the dropped one takes the nearest free place.
    let crowded = place([x, y], &[item(3, 3, 2)]);
    assert_eq!(crowded[&1], cell(2, 2));
    assert_ne!(crowded[&2], cell(3, 2));
    let [left, top] = grid.origin(crowded[&2]);
    let [near, below] = grid.origin(cell(3, 2));
    let pitch = i64::from(grid.slot[0] + grid.gap[0]).max(i64::from(grid.slot[1] + grid.gap[1]));
    assert!(i64::from((left - near).abs() + (top - below).abs()) <= pitch);
    // A group let go beyond the edge still lands on the desktop.
    let edge = place(grid.origin(cell(grid.rows - 1, 0)), &[]);
    assert_eq!(edge[&1], cell(grid.rows - 1, 0));
    assert!(edge[&2].row < grid.rows && edge[&2] != edge[&1]);
    // No room at all is the one reason to refuse.
    let full: Vec<_> = grid
        .cells()
        .iter()
        .enumerate()
        .map(|(n, c)| item(n as u64 + 10, c.row, c.col))
        .collect();
    assert!(dnd::placement(&selected, 1, &grid, [x, y], &full).is_err());
    assert_eq!(selected, before);
    assert!(dnd::cell_at(&grid, [0.0, 0.0]).is_none());
    assert!(dnd::cell_at(&grid, [f64::NAN, 0.0]).is_none());
}
#[test]
fn create_only_streams_publish_complete_bytes_and_preserve_existing_names() {
    let f = Fixture::new();
    fs::write(f.0.join("name.txt"), b"original").unwrap();
    let mut s = Stage::prepare(&f.0, "name.txt").unwrap();
    assert_eq!(s.name, "name (1).txt");
    let data = vec![0x95; 200_000];
    let saved = s.write(&data, || true, Fault::None).unwrap();
    assert_eq!(fs::read(&saved.path).unwrap(), data);
    drop(s);
    assert_eq!(fs::read(f.0.join("name.txt")).unwrap(), b"original");
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2);
}
#[test]
fn stream_write_close_cancel_and_publication_failures_leave_no_partial_file() {
    for fault in [Fault::Write, Fault::Close, Fault::Publish] {
        let f = Fixture::new();
        let mut s = Stage::prepare(&f.0, "new").unwrap();
        assert!(s.write(b"payload", || true, fault).is_err());
        drop(s);
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
    }
    let f = Fixture::new();
    let mut s = Stage::prepare(&f.0, "new").unwrap();
    assert!(
        s.write(&vec![0; dnd::MAX_BYTES + 1], || true, Fault::None)
            .is_err()
    );
    assert!(s.write(b"x", || false, Fault::None).is_err());
    drop(s);
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
}
#[test]
fn direct_save_publication_refuses_replaced_parent_symlink_and_raced_collision() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let dir = f.0.join("dest");
    fs::create_dir(&dir).unwrap();
    let mut stage = Stage::prepare(&dir, "result").unwrap();
    let path = dnd::local_path(&stage.uri().unwrap()).unwrap();
    fs::write(&path, b"producer data").unwrap();
    fs::rename(&dir, f.0.join("old")).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(stage.publish(|| true, Fault::None).is_err());
    drop(stage);
    assert!(!dir.join("result").exists());
    let mut s = Stage::prepare(&dir, "result").unwrap();
    let path = dnd::local_path(&s.uri().unwrap()).unwrap();
    symlink(f.0.join("unrelated"), &path).unwrap();
    assert!(s.publish(|| true, Fault::None).is_err());
    drop(s);
    let mut s = Stage::prepare(&dir, "result").unwrap();
    fs::write(dnd::local_path(&s.uri().unwrap()).unwrap(), b"new").unwrap();
    fs::write(dir.join("result"), b"raced").unwrap();
    assert!(s.publish(|| true, Fault::None).is_err());
    drop(s);
    assert_eq!(fs::read(dir.join("result")).unwrap(), b"raced");
}
#[test]
fn transfer_wire_uses_exact_source_interfaces_arrays_literal_uris_and_startup_context() {
    let f = Fixture::new();
    let src = f.0.join("src");
    let dst = f.0.join("dst");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dst).unwrap();
    fs::write(src.join("literal ' $()"), b"x").unwrap();
    let s = dnd::receipt(src.join("literal ' $()")).unwrap();
    let p = dnd::negotiate(
        D::Directory(dst.clone()),
        vec![s.clone()],
        &[A::Copy, A::Move, A::Link],
        Some(A::Copy),
    )
    .unwrap();
    for (a, m) in [
        (A::Copy, "CopyTo"),
        (A::Move, "MoveInto"),
        (A::Link, "LinkInto"),
    ] {
        let (service, path, iface, method, body) = wire(&p, a, ":42", 123).unwrap();
        assert_eq!(
            (service, path, iface, method),
            (
                "org.xfce.FileManager",
                "/org/xfce/FileManager",
                "org.xfce.FileManager",
                m
            )
        );
        assert_eq!(body.len(), 5);
        assert!(matches!(&body[4],hexface::desktop_bus::BusValue::String(v) if v=="_TIME123"));
    }
    let p = dnd::negotiate(D::Trash, vec![s], &[A::Move], Some(A::Move)).unwrap();
    assert_eq!(wire(&p, A::Move, ":42", 123).unwrap().2, "org.xfce.Trash");
    assert_eq!(wire(&p, A::Move, ":42", 123).unwrap().3, "MoveToTrash");
}
#[test]
fn direct_save_names_refuse_traversal_control_and_unbounded_inputs() {
    for name in ["", ".", "..", "a/b", "a\\b", "x\n", "x\0"] {
        assert!(dnd::basename(name).is_err());
    }
    assert!(dnd::basename(&"x".repeat(201)).is_err());
    assert_eq!(dnd::basename("é notes.txt").unwrap(), "é notes.txt");
}

#[test]
fn symlink_receipts_reject_a_replaced_followed_target() {
    let f = Fixture::new();
    let target = f.0.join("target");
    let link = f.0.join("link");
    fs::write(&target, b"original").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let receipt = dnd::receipt(link).unwrap();
    fs::rename(&target, f.0.join("retired")).unwrap();
    fs::write(&target, b"replacement").unwrap();
    assert!(receipt.current().is_err());
}

#[test]
fn joined_worker_cancellation_retires_queued_creations_and_returns_active_receipts() {
    use hexface::hex_desktop::drop_io::{Reply, Worker};
    use std::{sync::mpsc, time::Duration};
    let f = Fixture::new();
    let mut worker = Worker::new();
    let (started_tx, started_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let active = worker
        .submit(move |current| {
            started_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            if !current() {
                return Err(std::io::Error::other("cancelled"));
            }
            Ok(Reply::Transferred)
        })
        .unwrap();
    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let parent = f.0.clone();
    let queued = worker
        .submit(move |current| {
            let mut stage = Stage::prepare(&parent, "never-created")?;
            Ok(Reply::Saved(stage.write(b"data", current, Fault::None)?))
        })
        .unwrap();
    worker.cancel();
    resume_tx.send(()).unwrap();
    assert!(
        active
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .is_err()
    );
    assert!(
        queued
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .is_err()
    );
    worker.shutdown();
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
    assert!(worker.submit(|_| Ok(Reply::Transferred)).is_err());
}

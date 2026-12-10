//! Module: hexface.tests.hex_desktop_clipboard
//! Purpose: Verify literal formats, transfer preimages and cancellation using disposable files.
//! Created: 2026-12-10
//! Architecture: Pure parser and temporary filesystem fixtures never use the host clipboard.
use hexface::{
    desktop_bus::BusValue as B,
    hex_desktop::{
        clipboard::{self, Offer},
        dnd::Action,
        file_actions::Target,
        policy::file_uri,
        transfers::{self, Plan},
    },
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-clipboard-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str) -> Target {
        let p = self.0.join(name);
        fs::write(&p, b"literal bytes").unwrap();
        transfers::capture(&file_uri(&p).unwrap()).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn copied_files_headers_bounds_duplicates_and_literal_encoding_are_qualified() {
    let p = clipboard::parse(b"cUt\nfile:///tmp/literal%20%24%28name%29.txt\n").unwrap();
    assert!(p.cut);
    assert_eq!(p.uris.len(), 1);
    assert!(!clipboard::parse(b"copy\nfile:///tmp/a\r\n").unwrap().cut);
    for b in [
        b"".as_slice(),
        b"copy\n",
        b"move\nfile:///a",
        b"copy\nhttps://example.invalid/a",
        b"cut\nfile:///tmp/a\0",
        b"copy\nfile:///a\nfile://localhost/a",
        b"copy\nfile:///tmp/%2e%2e/a",
        b"copy\nfile:///tmp/%00",
    ] {
        assert!(clipboard::parse(b).is_err(), "{b:?}");
    }
    assert!(clipboard::parse(&vec![b'x'; clipboard::MAX_BYTES + 1]).is_err());
    assert!(
        clipboard::parse(
            format!(
                "copy\n{}",
                (0..513)
                    .map(|n| format!("file:///tmp/{n}\n"))
                    .collect::<String>()
            )
            .as_bytes()
        )
        .is_err()
    );
}
#[test]
fn three_representations_preserve_selected_paths_and_copy_cut_intent() {
    let f = Fixture::new();
    let a = f.file("a ' $(literal).txt");
    let b = f.file("é.txt");
    assert!(Offer::new(vec![a.clone(), a.clone()], false).is_err());
    for cut in [false, true] {
        let o = Offer::new(vec![a.clone(), b.clone()], cut).unwrap();
        assert_eq!(
            clipboard::parse(&o.representation(clipboard::COPIED).unwrap()).unwrap(),
            o.contents
        );
        assert_eq!(
            String::from_utf8(o.representation(clipboard::URI_LIST).unwrap()).unwrap(),
            format!("{}\r\n{}\r\n", a.uri, b.uri)
        );
        assert_eq!(
            String::from_utf8(o.representation(clipboard::UTF8).unwrap()).unwrap(),
            format!(
                "{}\n{}",
                a.path.as_ref().unwrap().display(),
                b.path.as_ref().unwrap().display()
            )
        );
    }
}
#[test]
fn owned_offers_reject_replaced_cut_entries_and_support_broken_link_entries() {
    let f = Fixture::new();
    let a = f.file("a");
    let o = Offer::new(vec![a.clone()], true).unwrap();
    fs::rename(a.path.as_ref().unwrap(), f.0.join("old")).unwrap();
    fs::write(a.path.as_ref().unwrap(), b"replacement").unwrap();
    assert!(o.current().is_err());
    std::os::unix::fs::symlink("missing", f.0.join("link")).unwrap();
    let link = transfers::capture(&file_uri(&f.0.join("link")).unwrap()).unwrap();
    assert!(Offer::new(vec![link], true).is_ok());
    assert!(!f.0.join("missing").exists());
}
#[test]
fn transfer_wire_preserves_explicit_actions_targets_and_startup_context() {
    let f = Fixture::new();
    let a = f.file("literal '$.txt");
    fs::create_dir(f.0.join("dest")).unwrap();
    let dest = Target::directory(f.0.join("dest")).unwrap();
    for (action, method) in [
        (Action::Copy, "CopyTo"),
        (Action::Move, "MoveInto"),
        (Action::Link, "LinkInto"),
    ] {
        let p = Plan::new(vec![a.clone()], dest.clone(), action).unwrap();
        let w = p.wire(":fixture", 99).unwrap();
        assert_eq!(w.member, method);
        assert_eq!(w.body[0], B::String(String::new()));
        assert_eq!(
            w.body[1],
            B::Array {
                element_signature: "s".into(),
                values: vec![B::String(a.uri.clone())]
            }
        );
        assert_eq!(
            w.body[2],
            if action == Action::Copy {
                B::Array {
                    element_signature: "s".into(),
                    values: vec![B::String(
                        file_uri(&f.0.join("dest/literal '$.txt")).unwrap(),
                    )],
                }
            } else {
                B::String(dest.uri.clone())
            }
        );
        assert_eq!(w.body[3], B::String(":fixture".into()));
        assert_eq!(w.body[4], B::String("_TIME99".into()));
        assert_eq!(
            fs::read(a.path.as_ref().unwrap()).unwrap(),
            b"literal bytes"
        );
    }
}
#[test]
fn transfer_receipts_reject_replaced_destinations_recursive_trees_and_stale_sources() {
    let f = Fixture::new();
    let a = f.file("a");
    fs::create_dir(f.0.join("dest")).unwrap();
    let p = Plan::new(
        vec![a.clone()],
        Target::directory(f.0.join("dest")).unwrap(),
        Action::Copy,
    )
    .unwrap();
    fs::rename(f.0.join("dest"), f.0.join("old")).unwrap();
    fs::create_dir(f.0.join("dest")).unwrap();
    assert!(p.current().is_err());
    let dir = transfers::capture(&file_uri(&f.0).unwrap()).unwrap();
    assert!(
        Plan::new(
            vec![dir],
            Target::directory(f.0.join("dest")).unwrap(),
            Action::Copy
        )
        .is_err()
    );
    assert!(
        Plan::new(
            vec![a.clone()],
            Target::directory(f.0.clone()).unwrap(),
            Action::Move
        )
        .is_err()
    );
    assert!(
        Plan::new(
            vec![a.clone()],
            Target::directory(f.0.clone()).unwrap(),
            Action::Copy
        )
        .is_ok()
    );
    fs::remove_file(a.path.as_ref().unwrap()).unwrap();
    assert!(
        Plan::new(
            vec![a],
            Target::directory(f.0.join("dest")).unwrap(),
            Action::Copy
        )
        .is_err()
    );
}
#[test]
fn joined_paste_worker_cancellation_never_becomes_an_admitted_retry() {
    let mut worker = transfers::Worker::default();
    let (tx, rx) = std::sync::mpsc::channel();
    worker
        .submit(move |current| {
            rx.recv().unwrap();
            assert!(!current());
            transfers::Report::failed("Cancelled before issuance")
        })
        .unwrap();
    assert!(worker.busy());
    assert!(
        worker
            .submit(|_| transfers::Report::failed("duplicate"))
            .is_err()
    );
    worker.cancel();
    tx.send(()).unwrap();
    while worker.busy() {
        if let Some(r) = worker.poll() {
            assert_eq!(r.state, "rejected");
            assert!(!r.admitted());
        }
        std::thread::yield_now();
    }
}

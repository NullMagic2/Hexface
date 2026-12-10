//! Independent editor peers qualify literal argv, staged publication and guarded edits.
use hexface::hex_desktop::{
    icon_metadata::Stamp,
    launcher::{self, Directory, Event, Kind, Operation, Request, Worker},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    desktop: PathBuf,
    program: PathBuf,
}
impl Fixture {
    fn new(config: serde_json::Value) -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-launcher-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let desktop = root.join("Desktop ' literal");
        fs::create_dir(&desktop).unwrap();
        let program = root.join("editor.py");
        fs::write(&program, EDITOR).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        Self {
            root,
            desktop,
            program,
        }
    }
    fn request(&self, op: Operation) -> Request {
        Request {
            id: 1,
            program: self.program.clone(),
            directory: Directory::capture(self.desktop.clone()).unwrap(),
            display: ":fixture.1".into(),
            operation: op,
        }
    }
    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.root.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
const EDITOR: &str = include_str!("fixtures/hex-desktop-editor.py");
fn link() -> Operation {
    Operation::Create {
        kind: Kind::Link,
        name: "é ' $(literal)".into(),
        value: "https://example.com/a%20b?q=$(literal)#é".into(),
    }
}
#[test]
fn browser_url_payloads_preserve_literal_metadata_and_refuse_malformed_data() {
    let u =
        launcher::decode_url("https://example.com/a%20b?q=x#é\r\nTitle ' $(literal)\0".as_bytes())
            .unwrap();
    assert_eq!(u.title, "Title ' $(literal)");
    assert_eq!(u.url, "https://example.com/a%20b?q=x#é");
    for bytes in [
        b"https://example.com/".as_slice(),
        b"https:///bad\ntitle",
        b"relative\ntitle",
        b"https://host/%zz\ntitle",
        b"https://host/\ntitle\nextra",
        b"https://host/\ntitle\0x",
    ] {
        assert!(launcher::decode_url(bytes).is_err(), "{bytes:?}");
    }
    assert!(launcher::decode_url(&vec![b'x'; 16385]).is_err());
}
#[test]
fn create_is_literal_staged_collision_safe_untrusted_and_never_executes() {
    let f = Fixture::new(serde_json::json!({}));
    fs::write(f.desktop.join("saved.desktop"), b"keep").unwrap();
    let mut started = false;
    let saved = launcher::run(&f.request(link()), &|| true, || started = true)
        .unwrap()
        .unwrap();
    assert!(started);
    assert_eq!(saved.path.file_name().unwrap(), "saved (1).desktop");
    assert_eq!(fs::read(f.desktop.join("saved.desktop")).unwrap(), b"keep");
    assert_eq!(
        fs::metadata(saved.path).unwrap().permissions().mode() & 0o111,
        0
    );
    let calls = f.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0..2], ["--display", ":fixture.1"]);
    assert_eq!(
        calls[1][calls[1].iter().position(|a| a == "--name").unwrap() + 1],
        "é ' $(literal)"
    );
    assert!(calls[1].contains(&"https://example.com/a%20b?q=$(literal)#é".into()));
    assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 2);
}
#[test]
fn cancelled_failed_unqualified_and_outside_editor_results_publish_nothing() {
    for cfg in [
        serde_json::json!({"mode":"cancel"}),
        serde_json::json!({"mode":"error"}),
        serde_json::json!({"mode":"oversize"}),
        serde_json::json!({"mode":"bad-uri"}),
        serde_json::json!({"capable":false}),
        serde_json::json!({"document":"[Desktop Entry]\nType=Application\nName=Wrong type\nExec=/bin/true\n"}),
    ] {
        let f = Fixture::new(cfg.clone());
        let result = launcher::run(&f.request(link()), &|| true, || {});
        if cfg["mode"] == "cancel" {
            assert!(result.unwrap().is_none());
        } else {
            assert!(result.is_err(), "{cfg}");
        }
        assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 0, "{cfg}");
    }
}
#[test]
fn application_creation_records_exec_as_data_and_edit_preserves_full_document_with_backup() {
    let original = "[Desktop Entry]\nType=Application\nName=Original\nName[pt]=Original PT\nExec=/bin/false\nX-Literal=value\n# comment\n[Desktop Action Custom]\nName=Action\nExec=/bin/false\n";
    let edited = original
        .replace("Name=Original\n", "Name=Changed\n")
        .replace("Exec=/bin/false", "Exec=/bin/true");
    let f = Fixture::new(serde_json::json!({"document":edited}));
    let path = f.desktop.join("app.desktop");
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o754)).unwrap();
    let req = f.request(Operation::Edit {
        path: path.clone(),
        stamp: Stamp::at(&path).unwrap(),
    });
    let saved = launcher::run(&req, &|| true, || {}).unwrap().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    assert_eq!(fs::read_to_string(saved.backup.unwrap()).unwrap(), original);
    assert_eq!(
        fs::read_to_string(f.root.join("original-copy")).unwrap(),
        original
    );
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o754
    );
    assert_eq!(f.calls().len(), 2);
    let a = Fixture::new(
        serde_json::json!({"document":"[Desktop Entry]\nType=Application\nName=Literal\nExec=sh -c 'touch SENTINEL'\n"}),
    );
    let op = Operation::Create {
        kind: Kind::Application,
        name: "Literal".into(),
        value: "sh -c 'touch SENTINEL'".into(),
    };
    let saved = launcher::run(&a.request(op), &|| true, || {})
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(saved.path)
            .unwrap()
            .contains("touch SENTINEL")
    );
    assert!(!a.root.join("SENTINEL").exists());
    assert!(a.calls()[1].contains(&"--command".into()));
}
#[test]
fn changed_originals_and_replaced_destination_receipts_refuse_publication() {
    let f = Fixture::new(serde_json::json!({}));
    let path = f.desktop.join("link.desktop");
    let text = "[Desktop Entry]\nType=Link\nName=Original\nURL=https://original.example/\n";
    fs::write(&path, text).unwrap();
    let stamp = Stamp::at(&path).unwrap();
    fs::write(
        f.root.join("config.json"),
        serde_json::to_vec(&serde_json::json!({"mode":"stale","original":path})).unwrap(),
    )
    .unwrap();
    assert!(
        launcher::run(
            &f.request(Operation::Edit {
                path: path.clone(),
                stamp
            }),
            &|| true,
            || {}
        )
        .is_err()
    );
    assert!(fs::read_to_string(path).unwrap().contains("Name=Newer"));
    assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 1);
    let request = f.request(link());
    fs::rename(&f.desktop, f.root.join("old-desktop")).unwrap();
    fs::create_dir(&f.desktop).unwrap();
    assert!(launcher::run(&request, &|| true, || {}).is_err());
    assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 0);
}
#[test]
fn joined_editor_cancellation_kills_owned_child_and_removes_staging() {
    let f = Fixture::new(serde_json::json!({"mode":"sleep"}));
    let mut worker = Worker::new();
    worker.submit(f.request(link())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut started = false;
    while !started {
        for e in worker.poll() {
            if matches!(e, Event::Started(1)) {
                started = true;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    worker.cancel();
    let mut finished = false;
    while !finished {
        for e in worker.poll() {
            if let Event::Finished(1, result) = e {
                assert!(result.is_err());
                finished = true;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    worker.shutdown();
    assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 0);
}

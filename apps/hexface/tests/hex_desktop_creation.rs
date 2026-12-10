//! Temporary roots qualify XDG/template discovery and create-only file publication.
use hexface::hex_desktop::creation::{
    self, Destination, Event, Fault, Kind, Limits, Request, Source, Template, Worker,
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct F {
    root: PathBuf,
    desktop: PathBuf,
    source: Source,
}
impl F {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-create-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let desktop = root.join("Desktop");
        fs::create_dir(&desktop).unwrap();
        let config = root.join("config");
        fs::create_dir(&config).unwrap();
        Self {
            source: Source {
                home: root.clone(),
                config,
            },
            root,
            desktop,
        }
    }
    fn req(&self, name: &str, kind: Kind) -> Request {
        Request {
            id: 1,
            destination: Destination::capture(self.desktop.clone()).unwrap(),
            kind,
            name: name.into(),
        }
    }
}
impl Drop for F {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.desktop, fs::Permissions::from_mode(0o700));
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn xdg_template_resolution_is_literal_home_disables_and_missing_catalog_is_empty() {
    let f = F::new();
    assert_eq!(f.source.resolve().unwrap(), Some(f.root.join("Templates")));
    assert!(
        creation::catalog(&f.source, Limits::default(), || true)
            .unwrap()
            .entries
            .is_empty()
    );
    let p = f.source.config.join("user-dirs.dirs");
    fs::write(&p, "XDG_TEMPLATES_DIR=\"${HOME}\"\n").unwrap();
    assert_eq!(f.source.resolve().unwrap(), None);
    fs::write(&p, "XDG_TEMPLATES_DIR=\"$HOME/Quoted \\\"é\\\"\"\n").unwrap();
    assert_eq!(
        f.source.resolve().unwrap(),
        Some(f.root.join("Quoted \"é\""))
    );
    for text in [
        "XDG_TEMPLATES_DIR=\"$(touch /tmp/never)\"\n",
        "XDG_TEMPLATES_DIR=\"$HOME/../escape\"\n",
        "XDG_TEMPLATES_DIR=\"$HOME/Templates\"\nXDG_TEMPLATES_DIR=\"$HOME/Other\"\n",
    ] {
        fs::write(&p, text).unwrap();
        assert!(f.source.resolve().is_err(), "{text}");
    }
}
#[test]
fn catalog_orders_directories_first_omits_empty_hidden_backups_symlinks_and_bounds_recursion() {
    let f = F::new();
    let t = f.root.join("Templates");
    fs::create_dir_all(t.join("Z.Folder/nested")).unwrap();
    fs::create_dir(t.join("Empty")).unwrap();
    for name in [
        "b.txt",
        "a.é.txt",
        ".hidden",
        "backup~",
        "Z.Folder/nested/document.txt",
    ] {
        fs::write(t.join(name), b"data").unwrap();
    }
    symlink(&t, t.join("cycle")).unwrap();
    symlink(t.join("a.é.txt"), t.join("shortcut.txt")).unwrap();
    let c = creation::catalog(&f.source, Limits::default(), || true).unwrap();
    assert_eq!(
        c.entries
            .iter()
            .map(|n| n.label.as_str())
            .collect::<Vec<_>>(),
        ["Z.Folder", "a.é", "b"]
    );
    assert_eq!(c.entries[0].children[0].children[0].label, "document");
    assert!(!c.truncated);
    let c = creation::catalog(
        &f.source,
        Limits {
            max_depth: 0,
            ..Limits::default()
        },
        || true,
    )
    .unwrap();
    assert_eq!(c.entries.len(), 2);
    assert!(c.truncated);
    let c = creation::catalog(
        &f.source,
        Limits {
            max_files: 1,
            ..Limits::default()
        },
        || true,
    )
    .unwrap();
    assert!(c.truncated);
    assert_eq!(c.entries.len(), 1);
    assert!(creation::catalog(&f.source, Limits::default(), || false).is_err());
}
#[test]
fn names_and_source_collision_prefill_preserve_final_extensions() {
    let f = F::new();
    for n in ["a.tar.gz", "a.tar 1.gz", "New Folder", ".hidden"] {
        fs::write(f.desktop.join(n), b"keep").unwrap();
    }
    assert_eq!(
        creation::suggested_name(&f.desktop, "a.tar.gz").unwrap(),
        "a.tar 2.gz"
    );
    assert_eq!(
        creation::suggested_name(&f.desktop, "New Folder").unwrap(),
        "New Folder 1"
    );
    assert_eq!(
        creation::suggested_name(&f.desktop, ".hidden").unwrap(),
        ".hidden 1"
    );
    for n in [
        "",
        " ",
        ".",
        "..",
        "../escape",
        "with/slash",
        "nul\0name",
        "line\nname",
    ] {
        assert!(creation::validate_name(n).is_err(), "{n:?}");
    }
    assert_eq!(Limits::configured(Some(0)).unwrap(), Limits::default());
    assert_eq!(Limits::configured(Some(2)).unwrap().max_files, 2);
    assert!(Limits::configured(Some(-1)).is_err());
}
#[test]
fn native_filesystem_publication_creates_folders_empty_and_full_templates_without_execution() {
    if let Ok(mask) = std::env::var("HEX_DESKTOP_CREATION_UMASK_CHILD") {
        let f = F::new();
        let empty = creation::create(&f.req("empty", Kind::Empty), || true, Fault::None).unwrap();
        let folder =
            creation::create(&f.req("folder", Kind::Folder), || true, Fault::None).unwrap();
        let (file_mode, dir_mode) = match mask.as_str() {
            "077" => (0o600, 0o700),
            "002" => (0o664, 0o775),
            _ => panic!("unexpected fixture mask"),
        };
        assert_eq!(
            fs::metadata(empty.path).unwrap().permissions().mode() & 0o777,
            file_mode
        );
        assert_eq!(
            fs::metadata(folder.path).unwrap().permissions().mode() & 0o777,
            dir_mode
        );
        return;
    }
    for mask in ["077", "002"] {
        let output=std::process::Command::new("/bin/sh").args(["-c","umask \"$1\"; exec \"$2\" --exact native_filesystem_publication_creates_folders_empty_and_full_templates_without_execution --nocapture","hex-desktop-umask",mask]).arg(std::env::current_exe().unwrap()).env("HEX_DESKTOP_CREATION_UMASK_CHILD",mask).output().unwrap();
        assert!(
            output.status.success(),
            "mask={mask}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let f = F::new();
    assert!(
        creation::create(&f.req("Folder ' é", Kind::Folder), || true, Fault::None)
            .unwrap()
            .path
            .is_dir()
    );
    let empty = creation::create(&f.req("empty", Kind::Empty), || true, Fault::None).unwrap();
    assert_eq!(fs::read(empty.path).unwrap(), b"");
    let path = f.root.join("template.sh");
    let mut data = b"#!/bin/sh\ntouch /tmp/never-execute-creation\n".to_vec();
    data.extend(vec![b'x'; 1_200_000]);
    fs::write(&path, &data).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    let t = Template::capture(path).unwrap();
    let saved = creation::create(
        &f.req("literal ' $(data).sh", Kind::Template(t)),
        || true,
        Fault::None,
    )
    .unwrap();
    assert_eq!(fs::read(&saved.path).unwrap(), data);
    assert_eq!(
        fs::metadata(saved.path).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert!(fs::read_dir(&f.desktop).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hex-desktop-create")
    }));
}
#[test]
fn collisions_stale_templates_destinations_and_io_failures_leave_originals_intact() {
    let f = F::new();
    fs::write(f.desktop.join("existing"), b"original").unwrap();
    assert!(creation::create(&f.req("existing", Kind::Empty), || true, Fault::None).is_err());
    assert_eq!(fs::read(f.desktop.join("existing")).unwrap(), b"original");
    let p = f.root.join("template");
    fs::write(&p, b"old").unwrap();
    let t = Template::capture(p.clone()).unwrap();
    fs::write(&p, b"new").unwrap();
    assert!(creation::create(&f.req("copied", Kind::Template(t)), || true, Fault::None).is_err());
    for fault in [Fault::Write, Fault::Close, Fault::Publish] {
        assert!(creation::create(&f.req("failed", Kind::Empty), || true, fault).is_err());
        assert!(!f.desktop.join("failed").exists());
    }
    assert!(creation::create(&f.req("cancelled", Kind::Folder), || false, Fault::None).is_err());
    let r = f.req("replaced", Kind::Empty);
    fs::rename(&f.desktop, f.root.join("retired")).unwrap();
    fs::create_dir(&f.desktop).unwrap();
    assert!(creation::create(&r, || true, Fault::None).is_err());
    assert_eq!(fs::read_dir(&f.desktop).unwrap().count(), 0);
    assert_eq!(
        fs::read(f.root.join("retired/existing")).unwrap(),
        b"original"
    );
}
#[test]
fn unsafe_template_types_and_kernel_denial_are_explicit_and_worker_joins() {
    let f = F::new();
    fs::write(f.root.join("real"), b"x").unwrap();
    symlink(f.root.join("real"), f.root.join("link")).unwrap();
    assert!(Template::capture(f.root.join("link")).is_err());
    let huge = f.root.join("huge");
    fs::File::create(&huge)
        .unwrap()
        .set_len(creation::MAX_TEMPLATE_BYTES + 1)
        .unwrap();
    assert!(Template::capture(huge).is_err());
    let r = f.req("denied", Kind::Empty);
    fs::set_permissions(&f.desktop, fs::Permissions::from_mode(0o555)).unwrap();
    if !hexface::hex_desktop::dnd::writable(&f.desktop) {
        assert!(creation::create(&r, || true, Fault::None).is_err());
    }
    fs::set_permissions(&f.desktop, fs::Permissions::from_mode(0o755)).unwrap();
    let mut w = Worker::new();
    w.catalog(1, f.source.clone(), Limits::default()).unwrap();
    w.submit(f.req("queued", Kind::Empty)).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let (mut cat, mut created) = (false, false);
    while !cat || !created {
        for e in w.poll() {
            match e {
                Event::Catalog(1, r) => {
                    assert!(r.is_ok());
                    cat = true;
                }
                Event::Created(1, r) => {
                    assert!(r.is_ok());
                    created = true;
                }
                _ => panic!("Unexpected creation receipt"),
            }
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    w.shutdown();
    assert!(w.submit(f.req("stopped", Kind::Empty)).is_err());
}

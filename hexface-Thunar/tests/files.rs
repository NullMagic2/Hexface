use hexface_thunar::{Folder, activation::*, jobs::*, preview::Key};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    sync::atomic::AtomicBool,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "hexface-thunar-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p.canonicalize().unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(10))
    }
}
fn run(q: &mut Queue, job: Job) -> Outcome {
    q.submit(job).unwrap();
    finish(q)
}
fn finish(q: &mut Queue) -> Outcome {
    let mut result = None;
    wait(|| {
        result = q.poll().unwrap();
        result.is_some()
    });
    result.unwrap()
}
fn target(path: &Path) -> Target {
    Target::new(path).unwrap()
}
fn file(path: &Path) -> Target {
    fs::write(path, b"contents").unwrap();
    target(path)
}
fn transfer(paths: &[&Path], dir: &Path, moving: bool) -> Job {
    Job::Transfer {
        items: paths.iter().map(|p| target(p)).collect(),
        directory: dir.into(),
        moving,
    }
}
fn start(q: &mut Queue, j: Job) {
    q.submit(j).unwrap();
    assert!(q.poll().unwrap().is_none())
}
#[test]
fn create_template_and_collisions() {
    let d = Fixture::new();
    let mut q = Queue::default();
    for n in ["", "..", ".", "/tmp", "a/b", "a\0b"] {
        assert!(child(&d.0, n.as_ref()).is_err())
    }
    let dir = d.0.join("test");
    let doc = dir.join("test.txt");
    assert_eq!(
        run(
            &mut q,
            Job::Create {
                path: dir.clone(),
                folder: true
            }
        )
        .completed,
        [dir.clone()]
    );
    let template = file(&d.0.join("sample.txt"));
    assert!(
        run(&mut q, Job::Template(template, doc.clone()))
            .failures
            .is_empty()
    );
    assert_eq!(
        run(
            &mut q,
            Job::Create {
                path: doc.clone(),
                folder: false
            }
        )
        .failures
        .len(),
        1
    );
    assert_eq!(fs::read(doc).unwrap(), b"contents");
}
#[test]
fn rename_and_dangling_links() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let from = d.0.join("data.old.txt");
    let to = d.0.join("Data.old.txt");
    assert_eq!(
        run(&mut q, Job::Rename(file(&from), to.clone())).completed,
        [to.clone()]
    );
    let link = d.0.join("alias");
    assert!(
        run(&mut q, Job::Link(target(&to), link.clone()))
            .failures
            .is_empty()
    );
    assert_eq!(fs::read_link(&link).unwrap(), to);
    assert!(
        !run(&mut q, Job::Rename(target(&to), link.clone()))
            .failures
            .is_empty()
    );
    fs::remove_file(&to).unwrap();
    let renamed = d.0.join("other");
    assert!(
        run(&mut q, Job::Rename(target(&link), renamed.clone()))
            .failures
            .is_empty()
    );
    assert!(renamed.is_symlink());
}
#[test]
fn verified_tree_copy() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let src = d.0.join("src");
    let dst = d.0.join("dst");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir(&dst).unwrap();
    let p = src.join("sub/file");
    file(&p);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
    symlink("missing", src.join("link")).unwrap();
    assert!(
        !run(&mut q, transfer(&[&src], &src.join("sub"), false))
            .failures
            .is_empty()
    );
    let out = run(&mut q, transfer(&[&src], &dst, false));
    assert!(out.failures.is_empty(), "{out:?}");
    let result = dst.join("src/sub/file");
    assert_eq!(fs::read(&result).unwrap(), b"contents");
    assert_eq!(result.metadata().unwrap().mode() & 0o777, 0o640);
    assert_eq!(
        result.metadata().unwrap().modified().unwrap(),
        p.metadata().unwrap().modified().unwrap()
    );
    assert_eq!(
        fs::read_link(dst.join("src/link")).unwrap(),
        Path::new("missing")
    );
}
#[test]
#[ignore = "requires a writable second filesystem"]
fn cross_volume_move() {
    let other = std::env::var("THUNAR_TEST_SECOND_FS").unwrap();
    let d = Fixture::new();
    let p = PathBuf::from(other).join(format!("hexface-move-{}", std::process::id()));
    fs::create_dir(&p).unwrap();
    let other = Fixture(p);
    assert_ne!(
        d.0.metadata().unwrap().dev(),
        other.0.metadata().unwrap().dev()
    );
    let mut q = Queue::default();
    let src = d.0.join("data");
    fs::create_dir(&src).unwrap();
    file(&src.join("file"));
    let dest = other.0.join("data");
    let out = run(&mut q, transfer(&[&src], &other.0, true));
    assert!(out.failures.is_empty(), "{out:?}");
    assert!(!src.exists());
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"contents");
    let out = run(&mut q, Job::Undo);
    assert!(out.failures.is_empty(), "{out:?}");
    assert!(src.join("file").is_file());
    assert!(!dest.exists());
    let large = src.join("large");
    fs::File::create(&large)
        .unwrap()
        .set_len(16 * 1024 * 1024)
        .unwrap();
    start(&mut q, transfer(&[&src], &other.0, true));
    let start = Instant::now();
    while q.progress().bytes == 0 {
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::yield_now()
    }
    q.cancel();
    assert!(finish(&mut q).cancelled);
    assert!(large.exists());
    assert!(!dest.exists());
}
#[test]
fn conflicts_recheck_and_apply_all() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let dst = d.0.join("dir");
    fs::create_dir(&dst).unwrap();
    let a = d.0.join("a");
    let b = d.0.join("b");
    file(&a);
    file(&b);
    for path in [dst.join("a"), dst.join("b")] {
        fs::write(path, b"old").unwrap()
    }
    start(&mut q, transfer(&[&a, &b], &dst, false));
    wait(|| q.progress().conflict.is_some());
    fs::write(dst.join("a"), b"intervening change").unwrap();
    q.decide(Choice::Replace, false);
    wait(|| q.progress().conflict.is_some_and(|c| c.path.ends_with("b")));
    q.decide(Choice::Replace, false);
    let out = finish(&mut q);
    assert_eq!(out.failures.len(), 1);
    assert_eq!(fs::read(dst.join("a")).unwrap(), b"intervening change");
    assert_eq!(fs::read(dst.join("b")).unwrap(), b"contents");
    start(&mut q, transfer(&[&a, &b], &dst, false));
    wait(|| q.progress().conflict.is_some());
    q.decide(Choice::Rename, true);
    assert_eq!(finish(&mut q).completed.len(), 2);
    assert!(dst.join("a (1)").exists());
    start(&mut q, transfer(&[&a], &dst, false));
    wait(|| q.progress().conflict.is_some());
    q.decide(Choice::Skip, false);
    assert_eq!(finish(&mut q).skipped, 1)
}
#[test]
fn pause_queue_and_cancel() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let dir = d.0.join("dest");
    fs::create_dir(&dir).unwrap();
    let p = d.0.join("file");
    file(&p);
    file(&dir.join("file"));
    start(&mut q, transfer(&[&p], &dir, true));
    wait(|| q.progress().conflict.is_some());
    q.pause(true);
    assert!(q.paused());
    q.submit(Job::Create {
        path: dir.join("next"),
        folder: false,
    })
    .unwrap();
    assert_eq!(q.queued(), 1);
    q.cancel();
    assert!(finish(&mut q).cancelled);
    assert!(p.exists());
    assert_eq!(finish(&mut q).completed, [dir.join("next")]);
}
#[test]
fn guarded_undo_redo() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let dst = d.0.join("dir");
    fs::create_dir(&dst).unwrap();
    let a = d.0.join("a");
    let b = d.0.join("b");
    file(&a);
    file(&b);
    run(&mut q, transfer(&[&a, &b], &dst, true));
    fs::rename(dst.join("b"), dst.join("other")).unwrap();
    let undone = run(&mut q, Job::Undo);
    assert_eq!(undone.failures.len(), 1);
    assert!(a.exists());
    assert!(!b.exists());
    assert!(run(&mut q, Job::Redo).failures.is_empty());
    assert!(dst.join("a").exists());
    assert!(run(&mut q, Job::Undo).failures.is_empty());
    run(
        &mut q,
        Job::Create {
            path: d.0.join("branch"),
            folder: false,
        },
    );
    assert!(!run(&mut q, Job::Redo).failures.is_empty());
    fs::write(d.0.join("branch"), b"external edit").unwrap();
    assert!(!run(&mut q, Job::Undo).failures.is_empty());
    assert!(d.0.join("branch").exists());
}
#[test]
fn mixed_modes_do_not_follow_links() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let dir = d.0.join("tree");
    fs::create_dir(&dir).unwrap();
    let outside = d.0.join("external");
    let old = file(&outside).stamp.mode;
    symlink(&outside, dir.join("link")).unwrap();
    let p = dir.join("internal");
    file(&p);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    let access = Access {
        recursive: true,
        mask: 0o007,
        bits: 0,
        group: Some(p.metadata().unwrap().gid()),
    };
    let out = run(&mut q, Job::Permissions(vec![target(&dir)], access));
    assert!(out.failures.is_empty(), "{out:?}");
    assert_eq!(out.skipped, 1);
    assert_eq!(p.metadata().unwrap().mode() & 0o777, 0o640);
    assert_eq!(outside.metadata().unwrap().mode(), old);
    let mut items = vec![];
    for n in 0..200 {
        items.push(file(&dir.join(n.to_string())))
    }
    start(&mut q, Job::Permissions(items, access));
    q.cancel();
    assert!(finish(&mut q).cancelled);
    assert_eq!(dir.join("199").metadata().unwrap().mode(), old);
}
#[test]
fn properties_link_and_cancel() {
    let d = Fixture::new();
    let p = d.0.join("file");
    file(&p);
    let link = d.0.join("link");
    symlink(&p, &link).unwrap();
    let flag = AtomicBool::new(false);
    let info = properties(&[target(&link)], &flag).unwrap();
    assert!(info.lines[0].contains("Link"));
    assert_eq!(info.count, 1);
    let count = properties(&[target(&d.0)], &flag).unwrap();
    assert_eq!(count.count, 3);
    flag.store(true, Ordering::Release);
    assert!(properties(&[target(&d.0)], &flag).is_err())
}
#[test]
fn preview_revision_and_scale() {
    use hextk::{
        color::RgbProfile, geometry::PixelDimensions, png::encode_png_rgba, surface::RgbaPixel,
    };
    let d = Fixture::new();
    let p = d.0.join("image.png");
    let png = encode_png_rgba(
        PixelDimensions::new(1, 1).unwrap(),
        &[RgbaPixel::new(12, 32, 80, 180)],
        RgbProfile::Srgb,
        Default::default(),
    )
    .unwrap();
    fs::write(&p, png.bytes()).unwrap();
    let rows = Folder::read(&d.0, false).unwrap();
    let key = Key::for_row(&d.0, &rows.entries[0], 72).unwrap();
    let pixels = key.decode().unwrap();
    assert_eq!(pixels.dimensions().width(), 72);
    assert_eq!(pixels.surface().pixel(0, 0).unwrap().alpha, 180);
    fs::write(&p, b"invalid").unwrap();
    assert!(!key.current());
    assert!(key.decode().is_none());
}

// The isolated child can change MIME defaults without touching the user's session.
fn isolated(test: &str) -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("HEXFACE_PRIVATE_APP_TEST_ROOT") {
        let p = PathBuf::from(root);
        assert!(p.starts_with(std::env::temp_dir()) && p.join("fixture").is_file());
        return Some(p);
    }
    let d = Fixture::new();
    fs::write(d.0.join("fixture"), []).unwrap();
    let apps = d.0.join("data/applications");
    let cfg = d.0.join("config");
    fs::create_dir_all(&apps).unwrap();
    fs::create_dir(&cfg).unwrap();
    let script = d.0.join("sink.py");
    fs::write(&script,"import sys,json,pathlib\npathlib.Path(__file__).with_suffix('.json').write_text(json.dumps(sys.argv[1:]))\n").unwrap();
    for name in ["first", "second"] {
        fs::write(apps.join(format!("{name}.desktop")),format!("[Desktop Entry]\nName={name}\nType=Application\nExec=/usr/bin/python3 {} %F\nMimeType=text/plain;\n",script.display())).unwrap();
    }
    fs::write(
        apps.join("mimeinfo.cache"),
        "[MIME Cache]\ntext/plain=first.desktop;second.desktop;\n",
    )
    .unwrap();
    fs::write(cfg.join("mimeapps.list"),"[Default Applications]\ntext/plain=first.desktop;\n[Added Associations]\ntext/plain=first.desktop;second.desktop;\n").unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &d.0)
        .env("XDG_CONFIG_HOME", &cfg)
        .env("XDG_CONFIG_DIRS", &cfg)
        .env("XDG_DATA_HOME", d.0.join("data"))
        .env("XDG_DATA_DIRS", "/usr/share")
        .env("GIO_USE_VFS", "local")
        .env("HEXFACE_PRIVATE_APP_TEST_ROOT", &d.0)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    None
}
#[test]
fn grouped_open_and_missing() {
    let Some(root) = isolated("grouped_open_and_missing") else {
        return;
    };
    let a = root.join("one ' #.txt");
    let b = root.join("file two.txt");
    let lost = root.join("absent.txt");
    let targets = vec![target(&root), file(&a), file(&b), file(&lost)];
    fs::remove_file(lost).unwrap();
    let plan = activate(targets, false, &AtomicBool::new(false)).unwrap();
    assert_eq!(plan.folders, [root.clone()]);
    assert_eq!(plan.opened, 2, "{plan:?}");
    assert_eq!(plan.errors.len(), 1);
    let sink = root.join("sink.json");
    wait(|| sink.is_file());
    assert_eq!(
        serde_json::from_slice::<Vec<PathBuf>>(&fs::read(sink).unwrap()).unwrap(),
        [a, b]
    );
}
#[test]
fn one_time_and_default() {
    let Some(root) = isolated("one_time_and_default") else {
        return;
    };
    let app = activate(
        vec![file(&root.join("note.txt"))],
        true,
        &AtomicBool::new(false),
    )
    .unwrap()
    .choices
    .remove(0);
    let index = app
        .handlers
        .iter()
        .position(|h| h.id == "second.desktop")
        .unwrap();
    let prefs = root.join("config/mimeapps.list");
    let old = fs::read(&prefs).unwrap();
    app.choose(index, false).unwrap();
    let sink = root.join("sink.json");
    wait(|| sink.exists());
    fs::remove_file(&sink).unwrap();
    assert_eq!(fs::read(&prefs).unwrap(), old);
    app.choose(index, true).unwrap();
    wait(|| sink.exists());
    assert!(
        fs::read_to_string(prefs)
            .unwrap()
            .contains("text/plain=second.desktop")
    );
}
#[test]
fn execution_requires_explicit_choice() {
    let Some(root) = isolated("execution_requires_explicit_choice") else {
        return;
    };
    let script = root.join("example script.sh");
    fs::write(&script, b"#!/bin/sh\nprintf 'ok' > ran\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let desktop = root.join("data/applications/first.desktop");
    let mut plan = activate(
        vec![target(&script), target(&desktop)],
        false,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(plan.prompts.len(), 2);
    assert!(!root.join("ran").exists());
    assert!(!root.join("sink.json").exists());
    let launcher = plan.prompts.pop().unwrap();
    assert!(launcher.desktop);
    drop(launcher);
    let exec = plan.prompts.pop().unwrap();
    exec.run().unwrap();
    wait(|| root.join("ran").exists());
    fs::write(script, b"changed").unwrap();
    assert!(exec.run().is_err());
}

#[test]
fn chained_history() {
    let d = Fixture::new();
    let mut q = Queue::default();
    let a = d.0.join("draft");
    let b = d.0.join("final");
    assert!(
        run(
            &mut q,
            Job::Create {
                path: a.clone(),
                folder: false
            }
        )
        .failures
        .is_empty()
    );
    assert!(
        run(&mut q, Job::Rename(target(&a), b.clone()))
            .failures
            .is_empty()
    );
    for job in [Job::Undo, Job::Undo, Job::Redo, Job::Redo] {
        let result = run(&mut q, job);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
    }
    assert!(b.exists() && !a.exists());
    fs::write(&b, "changed outside the browser").unwrap();
    assert!(run(&mut q, Job::Rename(target(&b), a)).failures.is_empty());
    assert!(run(&mut q, Job::Undo).failures.is_empty());
    assert!(!run(&mut q, Job::Undo).failures.is_empty());
    assert_eq!(
        fs::read_to_string(b).unwrap(),
        "changed outside the browser"
    );
}

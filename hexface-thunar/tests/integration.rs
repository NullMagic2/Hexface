use hexface_thunar::{
    bulk::{Batch, transform},
    extensions::{self, ActionDef, Providers},
    integration::{Options, Request, restore, save, snapshot, snapshot_books},
    jobs::{Job, Outcome, Queue, Target},
    service::decode,
    workspace::{Pane, Tab, Workspace},
};
use hextk::desktop_bus::BusValue as V;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hexface-file-tests-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
    fn file(&self, n: &str) -> Target {
        let p = self.0.join(n);
        fs::write(&p, n).unwrap();
        Target::new(&p).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(job: Job) -> Outcome {
    let mut q = Queue::default();
    q.submit(job).unwrap();
    let start = Instant::now();
    loop {
        if let Some(out) = q.poll().unwrap() {
            return out;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5))
    }
}
#[test]
fn options_keep_valid_paths() {
    let d = Temp::new();
    let a = d.file("a b");
    let b = d.file("-f");
    let o = Options::parse(
        &d.0,
        ["--window", "missing", "--bad", "a b", "--", "-f"]
            .into_iter()
            .map(Into::into),
    )
    .unwrap();
    assert_eq!(o.paths, [a.path, b.path]);
    assert!(o.window);
    assert_eq!(o.warnings.len(), 2);
    assert!(Options::parse(&d.0, ["--bulk-rename".into()].into_iter()).is_err());
    assert!(Options::parse(&d.0, ["--display".into()].into_iter()).is_err());
}
#[test]
fn group_filemanager_requests() {
    let files = V::Array {
        element_signature: "s".into(),
        values: ["file:///one/a", "file:///two/b", "file:///one/c"]
            .map(|s| V::String(s.into()))
            .to_vec(),
    };
    let r = decode(
        "org.freedesktop.FileManager1",
        "ShowItems",
        &[files, V::String("token".into())],
        "",
    )
    .unwrap();
    assert_eq!(r.token, "token");
    let groups = r.groups().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].1, ["a", "c"]);
    assert!(
        Request {
            paths: vec!["/".into()],
            action: "items".into(),
            ..Default::default()
        }
        .groups()
        .is_err()
    );
}
#[test]
fn compatibility_validation() {
    let s = |v: &str| V::String(v.into());
    assert!(
        decode(
            "org.xfce.FileManager",
            "DisplayFolderAndSelect",
            &[s("/tmp"), s("../escape"), s(""), s("")],
            ""
        )
        .is_err()
    );
    assert!(decode("org.xfce.Trash", "EmptyTrash", &[s(":1"), s("")], ":9").is_err());
    let a = V::Array {
        element_signature: "s".into(),
        values: vec![s("obj")],
    };
    let r = decode(
        "org.xfce.FileManager",
        "CopyInto",
        &[s("/tmp"), a, s("dir"), s(""), s("")],
        "",
    )
    .unwrap();
    assert_eq!(r.paths, [PathBuf::from("/tmp/obj")]);
    assert_eq!(r.destination.as_deref(), Some(Path::new("/tmp/dir")));
}
#[test]
fn versioned_split_session() {
    let d = Temp::new();
    let mut t = Tab::single(Pane::new(d.0.clone(), true, d.0.clone()).unwrap());
    t.split().unwrap();
    let mut w = Workspace::new(t);
    w.add().unwrap();
    save(&d.0, &[(1, snapshot(&w, [900, 740], 2).unwrap())].into()).unwrap();
    let oversized = (0..33)
        .map(|id| (id, snapshot(&w, [900, 740], 2).unwrap()))
        .collect();
    assert!(save(&d.0, &oversized).is_err());
    let v = restore(&d.0).unwrap().remove(0);
    assert_eq!(v.work.active, w.active);
    assert_eq!(v.work.tabs[0].panes.len(), 2);
    assert_eq!(v.sidebar, 2);
    assert_eq!(v.size, [900, 740]);
    fs::write(d.0.join("session.json"), r#"{"version":2}"#).unwrap();
    assert!(restore(&d.0).is_err())
}
#[test]
fn preview_conflicts_and_order() {
    let d = Temp::new();
    let a = d.file("alpha.txt");
    let b = d.file("beta.txt");
    let mut batch = Batch::new(vec![a.clone(), b.clone()]).unwrap();
    batch.preview("number 3 3 Test-");
    batch.reorder(0, 1);
    assert_eq!(batch.rows[0].original, b.path);
    assert!(batch.rows[0].proposed.ends_with("Test-003.txt"));
    batch.edit(1, "Test-003.txt").unwrap();
    assert!(!batch.ready());
    d.file("outside.txt");
    batch.edit(1, "outside.txt").unwrap();
    assert!(!batch.ready());
    batch.preview("insert 0 /");
    assert!(!batch.ready());
    assert!(a.path.exists() && b.path.exists());
}
#[test]
fn partial_recovery_and_cycles() {
    let d = Temp::new();
    let a = d.file("alpha.txt");
    let b = d.file("beta.txt");
    let mut plan = Batch::new(vec![a.clone(), b.clone()]).unwrap();
    plan.preview("number 1 2 Seq-");
    assert!(plan.ready());
    let collision = d.file("Seq-02.txt");
    let result = run(Job::Batch(plan, false));
    assert_eq!(result.completed.len(), 1);
    assert!(!a.path.exists());
    assert!(b.path.exists());
    let recovered = run(Job::Batch(result.recovery.unwrap(), true));
    assert!(recovered.failures.is_empty());
    assert_eq!(fs::read_to_string(&collision.path).unwrap(), "Seq-02.txt");
    let mut swap = Batch::new(vec![Target::new(&a.path).unwrap(), b.clone()]).unwrap();
    swap.edit(0, "beta.txt").unwrap();
    swap.edit(1, "alpha.txt").unwrap();
    let out = run(Job::Batch(swap, false));
    assert!(out.failures.is_empty(), "{out:?}");
    assert_eq!(fs::read_to_string(a.path).unwrap(), "beta.txt");
    assert_eq!(fs::read_to_string(b.path).unwrap(), "alpha.txt");
}
#[test]
fn unicode_rules() {
    let d = Temp::new();
    let a = d.file("á夏ß.txt");
    for (rule, want) in [
        ("upper", "Á夏SS.txt"),
        ("number 1 4 Pic-", "Pic-0003.txt"),
        ("insert 1 Sol", "áSol夏ß.txt"),
        ("remove 1 1", "áß.txt"),
        ("replace 夏=>!", "á!ß.txt"),
    ] {
        assert_eq!(transform(rule, &a.path, 2).unwrap(), want)
    }
    assert!(
        transform("date", &a.path, 0)
            .unwrap()
            .ends_with("-á夏ß.txt")
    );
    for rule in [
        "remove 1 9",
        "replace =>a",
        "number 0 123456 x",
        "insert 99 z",
    ] {
        assert!(transform(rule, &a.path, 0).is_err())
    }
}
#[test]
fn provider_isolation() {
    let d = Temp::new();
    for (n, kind) in ["menu", "property", "preference", "rename"]
        .iter()
        .enumerate()
    {
        fs::write(d.0.join(format!("{n}.json")),serde_json::json!({"name":"Example","version":1,"kind":kind,"argv":["example","%F"],"value":"lower"}).to_string()).unwrap();
    }
    fs::write(d.0.join("future.json"), r#"{"version":8}"#).unwrap();
    fs::write(d.0.join("old.so"), "unused").unwrap();
    let p = Providers::discover(&d.0);
    assert_eq!(p.issues.len(), 2);
    assert_eq!(
        [
            p.actions.len(),
            p.properties.len(),
            p.preferences.len(),
            p.rules.len()
        ],
        [1, 1, 1, 1]
    );
}
#[test]
fn literal_custom_arguments() {
    let d = Temp::new();
    let a = d.file("a $ & ' name.txt");
    let b = d.file("b;file.txt");
    let c = d.file("image.png");
    let action = ActionDef {
        name: "selection".into(),
        pattern: "*.txt".into(),
        kinds: vec![],
        argv: ["tool", "--name=%n", "%F", "%%"].map(String::from).to_vec(),
    };
    assert!(!action.matches(&[c]));
    let items = [a.clone(), b.clone()];
    assert!(action.matches(&items));
    let argv = action.expand(&items).unwrap();
    assert_eq!(argv.len(), 5);
    assert_eq!(argv[1], "--name=a $ & ' name.txt");
    assert_eq!(argv[2], a.path);
    assert_eq!(argv[3], b.path);
    assert_eq!(argv[4], "%");
}
#[test]
fn wallpaper_and_launcher_properties() {
    assert_eq!(
        extensions::wallpaper_key("HDMI-1", 2).unwrap(),
        "/backdrop/screen0/monitorHDMI-1/workspace2/last-image"
    );
    assert!(extensions::wallpaper_key("../bad", 0).is_err());
    let d = Temp::new();
    let p = d.0.join("test.desktop");
    fs::write(
        &p,
        "[Desktop Entry]\nType=Application\nName=Hello\nExec=never-run",
    )
    .unwrap();
    let lines = extensions::extra_properties(&Target::new(&p).unwrap()).unwrap();
    assert_eq!(lines.len(), 3);
}

#[test]
fn independent_notebooks_round_trip() {
    let d = Temp::new();
    let mut left = Workspace::new(Tab::single(
        Pane::new(d.0.clone(), false, d.0.clone()).unwrap(),
    ));
    let mut right = Workspace::new(Tab::single(
        Pane::new(d.0.clone(), true, d.0.clone()).unwrap(),
    ));
    left.add().unwrap();
    right.add().unwrap();
    right.add().unwrap();
    right.active = 1;
    let data = snapshot_books(&left, Some(&right), 1, 650, [640, 480], 1).unwrap();
    save(&d.0, &[(1, data)].into()).unwrap();
    let saved = restore(&d.0).unwrap().remove(0);
    assert_eq!(saved.work.tabs.len(), 2);
    assert_eq!(saved.work.active, 1);
    let other = saved.right.unwrap();
    assert_eq!(other.tabs.len(), 3);
    assert_eq!(other.active, 1);
    assert_eq!(saved.ratio, 650);
    assert_eq!(saved.focus, 1);
    assert!(other.pane().hidden && !saved.work.pane().hidden);
}

#[test]
fn shortcut_swap_and_persisted_map() {
    use hexface_thunar::chrome::Keys;
    let mut keys = Keys::default();
    assert_eq!(keys.assign(0, "F9"), Some(3));
    assert_eq!(keys.0[3], "F5");
    assert_eq!(Keys::load(&keys.0.join(","), "F4"), keys);
    assert_eq!(Keys::load("F4,F4,F4,F4,F4", "F9"), keys);
    assert!(!Keys::valid("F6") && !Keys::valid("F10"));
}
#[test]
fn additional_batch_is_atomic() {
    let t = Temp::new();
    let a = t.file("a.txt");
    let b = t.file("b.txt");
    let c = t.file("c.txt");
    let mut batch = Batch::new(vec![a.clone()]).unwrap();
    batch.preview("number 1 2 Item-");
    batch.edit(0, "manual.txt").unwrap();
    assert!(batch.append(vec![b.clone(), a.clone()]).is_err());
    assert_eq!(batch.rows.len(), 1);
    batch.append(vec![b, c]).unwrap();
    assert!(batch.rows[0].proposed.ends_with("manual.txt"));
    assert!(batch.rows[2].proposed.ends_with("Item-03.txt"));
    batch.reorder(0, 2);
    assert_eq!(batch.rows[2].original, a.path);
    assert!(a.path.exists());
}

#[test]
fn restore_viewport_and_disconnected_output() {
    use hexface_thunar::{integration::fit_window, view::Mode};
    fn loaded(p: &mut Pane) {
        let start = Instant::now();
        while p.pending() {
            p.poll().unwrap();
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let d = Temp::new();
    let folder = d.0.join("my documents");
    fs::create_dir(&folder).unwrap();
    for i in 0..50 {
        fs::write(folder.join(format!("item{i:02}")), []).unwrap();
    }
    let mut p = Pane::new(folder.clone(), false, d.0.clone()).unwrap();
    loaded(&mut p);
    p.change_mode(Mode::Compact);
    p.top = 15;
    p.left = 173;
    let mut work = Workspace::new(Tab::single(p));
    work.tabs.push(Tab::single(
        Pane::new(d.0.join("missing"), false, d.0.clone()).unwrap(),
    ));
    let mut window = snapshot(&work, [1280, 900], 1).unwrap();
    window["origin"] = serde_json::json!([-1920, 150]);
    window["sidebar_width"] = serde_json::json!(237);
    save(&d.0, &[(1, window)].into()).unwrap();
    fs::write(folder.join("a new file"), []).unwrap();
    let mut saved = restore(&d.0).unwrap().remove(0);
    assert_eq!(saved.sidebar_width, Some(237));
    let pending = snapshot(&saved.work, saved.size, saved.sidebar).unwrap();
    assert_eq!(pending["tabs"][0]["panes"][0]["top"], 15);
    assert_eq!(pending["tabs"][0]["panes"][0]["mode"], "Compact");
    assert_eq!(
        fit_window(saved.origin, saved.size, &[[0, 0, 1024, 768]]),
        (Some([0, 0]), [1024, 768])
    );
    assert_eq!(
        fit_window(
            saved.origin,
            saved.size,
            &[[0, 0, 1024, 768], [-1920, 0, 1920, 1080]]
        ),
        (saved.origin, saved.size)
    );
    let p = saved.work.pane_mut();
    loaded(p);
    assert_eq!(p.layout.mode, Mode::Compact);
    assert_eq!((p.top, p.left), (16, 173));
    assert_eq!(p.rows()[p.order[p.top]].name, "item15");
    let missing = saved.work.tabs[1].pane_mut();
    loaded(missing);
    assert_eq!(missing.path, d.0);
    assert_eq!(saved.work.pane().path, folder);
}

#[test]
fn network_crumbs_keep_encoded_names_and_port() {
    use hexface_thunar::remote::ancestors;
    assert_eq!(
        ancestors("dav://localhost:5678/"),
        ["dav://localhost:5678/"]
    );
    assert_eq!(
        ancestors("dav://localhost:5678/Blue%20sky/docs/"),
        [
            "dav://localhost:5678/",
            "dav://localhost:5678/Blue%20sky",
            "dav://localhost:5678/Blue%20sky/docs"
        ]
    );
}

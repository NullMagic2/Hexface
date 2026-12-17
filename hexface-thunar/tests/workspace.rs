use hexface_thunar::{Action, navigation::*, uri, view::*, workspace::*};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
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
fn ready(p: &mut Pane) {
    wait(|| {
        p.poll().unwrap();
        !p.pending() && !p.searching()
    })
}
fn pane(f: &Fixture) -> Pane {
    let mut p = Pane::new(f.0.clone(), false, f.0.join(".settings")).unwrap();
    ready(&mut p);
    p
}
#[test]
fn detach_loading_tab() {
    let f = Fixture::new();
    let sub = f.0.join("sub");
    fs::create_dir(&sub).unwrap();
    let mut w = Workspace::new(Tab::single(pane(&f)));
    w.add().unwrap();
    w.pane_mut().activate(0, false).unwrap();
    w.reorder(0);
    let mut child = Workspace::new(w.take());
    ready(child.pane_mut());
    assert_eq!(child.pane().path, sub);
    assert_eq!(w.pane().path, f.0);
    child.pane_mut().route(Route::Go(Action::Back)).unwrap();
    ready(child.pane_mut());
    assert_eq!(child.pane().focus(), Some(0));
    assert_eq!(w.pane().focus(), None);
    child.pane_mut().activate(0, false).unwrap();
    drop(child.take());
    assert!(child.tabs.is_empty());
}
#[test]
fn split_focus_and_collapse() {
    let f = Fixture::new();
    let sub = f.0.join("sub");
    fs::create_dir(&sub).unwrap();
    let mut t = Tab::single(pane(&f));
    t.split().unwrap();
    t.pane_mut().activate(0, false).unwrap();
    ready(t.pane_mut());
    assert_eq!(t.pane().path, sub);
    t.active = 0;
    assert_eq!(t.pane().path, f.0);
    t.split().unwrap();
    assert_eq!(t.pane().path, sub);
    assert_eq!(t.panes.len(), 1);
}
#[test]
fn complete_literal_and_uri() {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let complete = |cwd: &Path, text: &str| hexface_thunar::navigation::complete(cwd, text, &stop);
    let f = Fixture::new();
    let sub = f.0.join("My Photos");
    fs::create_dir(&sub).unwrap();
    assert_eq!(
        complete(&f.0, "My ").unwrap(),
        [format!("{}/", sub.display())]
    );
    assert_eq!(
        complete(&f.0, &format!("{}/My%20", uri(&f.0).unwrap())).unwrap(),
        [format!("{}/", uri(&sub).unwrap())]
    );
    assert!(complete(&f.0, "smb://host/share").is_err());
    stop.store(true, Ordering::Release);
    assert_eq!(
        complete(&f.0, "My").unwrap_err().kind(),
        std::io::ErrorKind::Interrupted
    );
}
#[test]
fn root_and_deep_crumbs() {
    let f = Fixture::new();
    let path = f.0.join("a/b/c/with spaces/d");
    let c = crumbs(&path);
    assert_eq!(c.first().unwrap(), Path::new("/"));
    assert_eq!(c.last(), Some(&path));
    assert_eq!(caption(&c[c.len() - 2]), "with spaces");
}
#[test]
fn persistent_places_and_offline_mount() {
    let f = Fixture::new();
    let disk = f.0.join("USB drive");
    fs::create_dir(&disk).unwrap();
    let mut marks = vec![
        Bookmark {
            path: disk.clone(),
            label: "Disk".into(),
        },
        Bookmark {
            path: f.0.clone(),
            label: "Root".into(),
        },
    ];
    let mounts = format!(
        "10 1 8:1 / {} rw - ext4 /dev/test rw",
        disk.display().to_string().replace(' ', "\\040")
    );
    assert!(places(&f.0, &[], &mounts).iter().any(|r| r.path == disk));
    marks.swap(0, 1);
    marks[1].label = "Photos".into();
    save_bookmarks(&f.0, &marks).unwrap();
    fs::remove_dir(&disk).unwrap();
    assert_eq!(bookmarks(&f.0), marks);
    assert!(
        places(&f.0, &marks, "")
            .iter()
            .any(|r| !r.online && r.label == "Photos")
    );
    marks.remove(1);
    save_bookmarks(&f.0, &marks).unwrap();
    assert_eq!(bookmarks(&f.0), marks);
}
#[test]
fn tree_collapse_drops_pending_branch() {
    let f = Fixture::new();
    let p = f.0.join("branch");
    fs::create_dir(&p).unwrap();
    symlink(&f.0, p.join("cycle")).unwrap();
    let mut t = Tree::default();
    t.follow(&p).unwrap();
    t.collapse(&p);
    t.poll().unwrap();
    assert!(!t.children.contains_key(&p));
    t.expand(p.clone()).unwrap();
    wait(|| {
        t.poll().unwrap();
        t.rows().iter().any(|r| r.0 == p) && t.children.contains_key(&p)
    });
    assert!(t.children[&p].is_empty());
}
#[test]
fn reflow_keeps_focus() {
    let f = Fixture::new();
    fs::write(f.0.join("item"), []).unwrap();
    let mut p = pane(&f);
    p.pick(0, false, false);
    for mode in [Mode::Icons, Mode::Compact, Mode::Details] {
        p.layout.mode = mode;
        p.layout.zoom = 125;
        p.save_view().unwrap();
        let big = p.layout.grid(1000, 500);
        let small = p.layout.grid(500, 250);
        assert!(big.0 * big.1 > small.0 * small.1);
        assert_eq!(p.focus(), Some(0));
    }
}
#[test]
fn columns_and_missing_attributes() {
    let f = Fixture::new();
    symlink("absent", f.0.join("link")).unwrap();
    let mut p = pane(&f);
    let e = &p.rows()[0];
    assert_eq!(Field::Modified.value(e), "—");
    assert_eq!(Field::Size.value(e), "—");
    p.layout.columns.swap(0, 1);
    p.layout.columns[0].1 = 156;
    p.layout.toggle(Field::Kind);
    p.save_view().unwrap();
    assert_eq!(pane(&f).layout, p.layout);
}
#[test]
fn natural_sort_roundtrip() {
    let f = Fixture::new();
    for name in ["file2", "file10", "file1"] {
        fs::write(f.0.join(name), []).unwrap();
    }
    fs::create_dir(f.0.join("dir")).unwrap();
    let mut p = pane(&f);
    assert_eq!(p.rows()[p.order[2]].name, "file2");
    p.layout.change_sort(Field::Name);
    p.layout.zoom = 150;
    p.save_view().unwrap();
    let q = pane(&f);
    assert_eq!(q.layout, p.layout);
    assert_eq!(q.rows()[q.order[0]].name, "dir");
    assert_eq!(q.rows()[q.order[1]].name, "file10");
}
#[test]
fn range_pattern_and_invert() {
    let f = Fixture::new();
    for n in ["a.jpg", "b.png", "c.jpg", "d.txt"] {
        fs::write(f.0.join(n), [1, 2]).unwrap()
    }
    let mut p = pane(&f);
    p.pick(0, false, false);
    p.pick(2, true, false);
    assert_eq!(p.selection.names.len(), 3);
    p.select_pattern(Some("?.jpg"));
    assert!(p.status().contains("4 bytes"));
    p.select_pattern(None);
    assert!(p.selection.names.contains(std::ffi::OsStr::new("b.png")));
    fs::remove_file(f.0.join("a.jpg")).unwrap();
    p.route(Route::Go(Action::Refresh)).unwrap();
    ready(&mut p);
    assert!(p.focus().is_some());
    assert_eq!(p.selection.names.len(), 2);
}
#[test]
fn replace_recursive_query_and_reveal() {
    let f = Fixture::new();
    let sub = f.0.join("sub");
    fs::create_dir(&sub).unwrap();
    symlink(&f.0, sub.join("cycle")).unwrap();
    for name in ["discard.jpg", "Match.txt"] {
        fs::write(sub.join(name), []).unwrap()
    }
    let mut p = pane(&f);
    p.find("discard".into()).unwrap();
    p.find("match".into()).unwrap();
    ready(&mut p);
    assert_eq!(p.rows().len(), 1);
    assert_eq!(p.rows()[0].name, "sub/Match.txt");
    p.activate(0, false).unwrap();
    ready(&mut p);
    assert_eq!(p.path, sub);
    assert_eq!(p.selection.focus.unwrap(), "Match.txt");
}
#[test]
fn live_rename_and_parent_removal() {
    let f = Fixture::new();
    let sub = f.0.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("a"), []).unwrap();
    let mut p = pane(&f);
    p.activate(0, false).unwrap();
    ready(&mut p);
    p.pick(0, false, false);
    fs::rename(sub.join("a"), sub.join("b")).unwrap();
    wait(|| {
        p.poll().unwrap();
        p.selection.focus.as_deref() == Some(std::ffi::OsStr::new("b"))
    });
    fs::remove_dir_all(&sub).unwrap();
    wait(|| {
        p.poll().unwrap();
        p.path == f.0
    });
    assert!(p.rows().is_empty())
}

#[test]
fn configurable_toolbar_status_and_real_history_state() {
    use hexface_thunar::chrome::{Chrome, TOOLS};
    let d = Fixture::new();
    fs::write(
        d.0.join("window.json"),
        r#"{"order":["bad","home","home"],"hidden":["invalid","search"],"fields":[true,false]}"#,
    )
    .unwrap();
    let mut config = Chrome::load(&d.0);
    assert_eq!(TOOLS[config.order[0]].0, "home");
    assert_eq!(config.order.len(), TOOLS.len());
    assert!(config.breadcrumbs);
    assert!(config.hidden.contains(&6));
    assert!(config.hidden.iter().all(|&i| i == 6 || i >= 10));
    assert!((10..TOOLS.len()).all(|i| config.hidden.contains(&i)));
    assert!(!config.fields[1]);
    config.order.swap(0, 1);
    config.save(&d.0).unwrap();
    assert_eq!(config, Chrome::load(&d.0));
    let mut p = Pane::new(PathBuf::from("/"), false, d.0.clone()).unwrap();
    ready(&mut p);
    assert!(!p.can_navigate(Action::Up));
    assert!(!p.can_navigate(Action::Back));
    p.route(Route::Open(d.0.clone())).unwrap();
    ready(&mut p);
    assert!(p.can_navigate(Action::Back) && !p.can_navigate(Action::Forward));
    p.route(Route::Go(Action::Back)).unwrap();
    ready(&mut p);
    assert!(p.can_navigate(Action::Forward));
}

#[test]
fn sidebar_visibility_is_stable_and_bookmark_drag_preserves_intervening_rows() {
    let f = Fixture::new();
    let original = ["one", "two", "three"].map(|name| Bookmark {
        path: f.0.join(name),
        label: name.into(),
    });
    save_bookmarks(&f.0, &original).unwrap();
    SidebarPrefs::toggle(&f.0, true, "devices").unwrap();
    let hidden = format!("mark:{}", uri(&original[0].path).unwrap());
    SidebarPrefs::toggle(&f.0, false, &hidden).unwrap();
    move_bookmark(&f.0, &original, &original[0].path, &original[2].path).unwrap();
    let after = bookmarks(&f.0);
    assert_eq!(
        after.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
        ["two", "three", "one"]
    );
    assert!(move_bookmark(&f.0, &original, &original[1].path, &original[2].path).is_err());
    assert_eq!(bookmarks(&f.0), after);
    let prefs = SidebarPrefs::load(&f.0);
    assert!(prefs.collapsed.contains("devices") && prefs.hidden.contains(&hidden));
    let rows = places(
        &f.0,
        &after,
        r"50 1 0:1 / /elsewhere/team\040files rw - nfs4 server:/share rw",
    );
    assert!(
        rows.iter()
            .any(|r| r.kind == PlaceKind::Network && r.label == "team files")
    );
}

#[test]
fn removed_tree_branch_discards_all_descendants() {
    let f = Fixture::new();
    let branch = f.0.join("parent");
    let leaf = branch.join("nested/deep");
    fs::create_dir_all(&leaf).unwrap();
    let mut tree = Tree::default();
    tree.follow(&leaf).unwrap();
    wait(|| {
        tree.poll().unwrap();
        tree.rows().iter().any(|(path, _)| path == &leaf)
    });
    fs::remove_dir_all(&branch).unwrap();
    wait(|| {
        tree.poll().unwrap();
        !tree
            .rows()
            .iter()
            .any(|(path, _)| path.starts_with(&branch))
    });
    assert!(!tree.expanded.contains(&leaf));
    assert!(!tree.children.contains_key(&branch));
}

#[test]
fn trash_history_and_snapshot_are_independent_of_ordinary_folder() {
    // Run the worker against an isolated XDG data folder without changing the
    // process environment of parallel tests.
    const KEY: &str = "HEXFACE_TRASH_HISTORY_FIXTURE";
    if std::env::var_os(KEY).is_none() {
        let f = Fixture::new();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trash_history_and_snapshot_are_independent_of_ordinary_folder",
            ])
            .env(KEY, "1")
            .env("XDG_DATA_HOME", &f.0)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    use hexface_thunar::integration::{restore, save, snapshot};
    let f = Fixture::new();
    fs::create_dir(f.0.join("child")).unwrap();
    let mut p = pane(&f);
    p.pick(0, false, false);
    p.route(Route::Trash).unwrap();
    ready(&mut p);
    assert!(p.trash().is_some() && p.order.is_empty() && p.selection.names.is_empty());
    assert!(!p.can_navigate(Action::Up));
    assert!(p.duplicate().unwrap().trash().is_some());
    p.route(Route::Go(Action::Back)).unwrap();
    ready(&mut p);
    assert_eq!(p.focus(), Some(0));
    p.route(Route::Go(Action::Forward)).unwrap();
    ready(&mut p);
    assert!(p.trash().is_some());
    let book = Workspace::new(Tab::single(p));
    save(&f.0, &[(0, snapshot(&book, [800, 550], 1).unwrap())].into()).unwrap();
    let mut saved = restore(&f.0).unwrap();
    let page = saved[0].work.pane_mut();
    ready(page);
    assert!(page.trash().is_some());
    page.route(Route::Open(f.0.clone())).unwrap();
    ready(page);
    assert!(page.trash().is_none());
    page.route(Route::Go(Action::Back)).unwrap();
    ready(page);
    assert!(page.trash().is_some());
}

#[test]
fn large_folder_restores_the_first_visible_child() {
    let f = Fixture::new();
    let child = f.0.join("child");
    fs::create_dir(&child).unwrap();
    for i in 0..10_000 {
        fs::write(f.0.join(format!("item{i:05}")), []).unwrap();
    }
    let mut p = pane(&f);
    p.top = 5000;
    let first = p.rows()[p.order[p.top]].name.clone();
    p.route(Route::Open(child)).unwrap();
    ready(&mut p);
    fs::write(f.0.join("a"), []).unwrap();
    p.route(Route::Go(Action::Back)).unwrap();
    ready(&mut p);
    assert_eq!(p.top, 5001);
    assert_eq!(p.rows()[p.order[p.top]].name, first);
    fs::write(f.0.join("b"), []).unwrap();
    p.route(Route::Go(Action::Refresh)).unwrap();
    ready(&mut p);
    assert_eq!(p.rows()[p.order[p.top]].name, first);
    p.top = 0;
    fs::create_dir(f.0.join("aaa")).unwrap();
    p.route(Route::Go(Action::Refresh)).unwrap();
    ready(&mut p);
    assert_eq!(p.top, 0);
}

#[test]
fn replacing_and_stopping_a_search_restores_the_view() {
    let f = Fixture::new();
    for i in 0..80 {
        fs::write(f.0.join(format!("match{i}")), []).unwrap();
    }
    let mut p = pane(&f);
    p.pick(40, false, false);
    p.pick(43, true, false);
    p.top = 38;
    p.left = 52;
    let before = p.selection.names.clone();
    p.find("discard".into()).unwrap();
    p.find("match".into()).unwrap();
    p.cancel_search();
    assert!(!p.searching());
    p.stop_search();
    ready(&mut p);
    assert_eq!(p.selection.names, before);
    assert_eq!((p.top, p.left, p.focus()), (38, 52, Some(43)));
    assert_eq!(p.order.len(), 80);
}

#[test]
fn scrolling_and_keyboard_follow_grid_orientation() {
    use hexface_thunar::viewport::*;
    let v = Viewport::new([0, 0, 560, 400], Mode::Icons, 4, 3, 10_000, 0);
    assert_eq!(v.step(0, 1), 4);
    assert_eq!(v.align(0, Some(9999)), 9988);
    assert_eq!(v.movement("Down", 6, 9999), 10);
    let c = Viewport::new(v.bounds, Mode::Compact, 4, 10, 101, 0);
    assert_eq!(c.movement("Right", 6, 100), 16);
    assert_eq!(c.step(40, -1), 30);
    let rail = Rail::new(58, 340, v.page(), v.max, 0);
    assert_eq!(rail.drag(340.), v.max);
    assert_eq!(rail.drag(-5.), 0);
    assert_eq!(wrapped("déjà long", 4), "déjà\n lo…");
    let f = Fixture::new();
    let opts = Options {
        click: Click::Double,
        hover: true,
        preview: true,
        width: 310,
        ..Options::default()
    };
    opts.save(&f.0).unwrap();
    assert_eq!(Options::load(&f.0), opts);
}

#[test]
fn xdg_places_preserve_bookmarks_and_filter_gvfs_and_duplicate_shares() {
    let d = Fixture::new();
    let desktop = d.0.join("Área de trabalho");
    let music = d.0.join("Minhas músicas");
    fs::create_dir(&desktop).unwrap();
    fs::create_dir(&music).unwrap();
    let music_uri = uri(&music).unwrap();
    let marks = import_bookmarks(&format!(
        "{music_uri} Jazz and folk\n{music_uri} Duplicate\n"
    ));
    let dirs = r#"XDG_DESKTOP_DIR="$HOME/Área de trabalho"
XDG_MUSIC_DIR="${HOME}/Minhas músicas"
XDG_DOWNLOAD_DIR="$HOME/"
XDG_DOCUMENTS_DIR="$HOME/Missing"
"#;
    let rows = places_with_dirs(
        &d.0,
        &marks,
        r"50 1 0:1 / /elsewhere/team\040files rw - nfs4 server:/share rw
51 1 0:1 / /second rw - nfs4 server:/share rw
52 1 0:2 / /run/user/1000/gvfs rw - fuse.gvfsd-fuse gvfsd-fuse rw",
        dirs,
    );
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].label, caption(&d.0));
    assert_eq!(rows[2].path, desktop);
    assert_eq!(rows[3].kind, PlaceKind::User("Music"));
    assert_eq!(rows[3].label, "Jazz and folk");
    assert_eq!(rows[3].path, music);
    assert_eq!(rows[4].kind, PlaceKind::Network);
    assert_eq!(rows[4].label, "team files");
    assert!(!d.0.join("Missing").exists());
    SidebarPrefs::resize(&d.0, Some(235)).unwrap();
    SidebarPrefs::toggle(&d.0, true, "network").unwrap();
    SidebarPrefs::toggle(&d.0, false, "recent").unwrap();
    let prefs = SidebarPrefs::load(&d.0);
    assert_eq!(prefs.width, Some(235));
    assert!(prefs.hidden.contains("recent") && prefs.collapsed.contains("network"));
}

#[test]
fn first_view_respects_folder_default_last_and_legacy_details() {
    let f = Fixture::new();
    let dir = &f.0;
    let a = dir.join("first");
    let b = dir.join("other");
    let mut layout = Layout::load(dir, &a);
    assert_eq!((layout.mode, layout.zoom), (Mode::Icons, 100));
    layout.mode = Mode::Details;
    layout.fixed_name = true;
    layout.columns[0].1 = 537;
    layout.change_sort(Field::Size);
    layout.change_sort(Field::Size);
    layout.columns.swap(1, 2);
    layout.save(dir, &a).unwrap();
    assert_eq!(Layout::load(dir, &b).mode, Mode::Details);
    Mode::set_preferred(dir, Some(Mode::Compact)).unwrap();
    assert_eq!(Layout::load(dir, &b).mode, Mode::Compact);
    assert_eq!(Layout::load(dir, &a), layout);
    Mode::set_preferred(dir, None).unwrap();
    let file = dir.join("views.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    json["last"] = serde_json::json!(90);
    json[uri(&b).unwrap()] = serde_json::json!({"mode":-1,"zoom":125});
    json[uri(&a).unwrap()] = serde_json::json!({"mode":0});
    fs::write(file, json.to_string()).unwrap();
    assert_eq!(Layout::load(dir, &a).mode, Mode::Details);
    let other = Layout::load(dir, &b);
    assert_eq!((other.mode, other.zoom), (Mode::Icons, 125));
}

#[test]
fn ubuntu_places_use_the_configured_folders_once() {
    let f = Fixture::new();
    let root = &f.0;
    fs::create_dir(root.join(".config")).unwrap();
    fs::write(root.join(".config/user-dirs.dirs"), r#"XDG_DOCUMENTS_DIR="$HOME/Documentos"
XDG_DOWNLOAD_DIR="$HOME/Meus downloads"
XDG_PICTURES_DIR="$HOME/Imagens"
"#).unwrap();
    for dir in ["Documentos", "Meus downloads", "Imagens", "Documents"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let marks = import_bookmarks(&uri(&root.join("Documentos")).unwrap());
    let rows = places(root, &marks, "");
    for (kind, dir) in [
        (PlaceKind::Home, ""),
        (PlaceKind::User("Documents"), "Documentos"),
        (PlaceKind::User("Downloads"), "Meus downloads"),
        (PlaceKind::User("Pictures"), "Imagens"),
    ] {
        let mut matches = rows.iter().filter(|r| r.kind == kind);
        assert_eq!(matches.next().unwrap().path, root.join(dir));
        assert!(matches.next().is_none());
    }
    assert!(!rows.iter().any(|r| r.path == root.join("Documents")));
}

use hexface_thunar::{Action, Browser, Folder, display, local_path, uri};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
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

#[test]
fn reveal_local_file_by_uri() {
    let f = Fixture::new();
    let name = OsStr::from_bytes(b"a #\xff\n");
    let p = f.0.join(name);
    fs::write(&p, b"abc").unwrap();
    assert_eq!(local_path(&f.0, name).unwrap(), p);
    let encoded = uri(&p).unwrap();
    assert_eq!(local_path(&f.0, OsStr::new(&encoded)).unwrap(), p);
    assert!(!display(name).contains('\n'));
    let b = Browser::open(&p, false).unwrap();
    assert_eq!(b.folder().entries[b.selected().unwrap()].name, name);
    for arg in [
        "",
        "file://example.org/tmp",
        "smb://example.org/tmp",
        "file:///a%00b",
    ] {
        assert!(local_path(&f.0, OsStr::new(arg)).is_err(), "{arg}");
    }
}
#[test]
fn snapshot_handles_links() {
    let f = Fixture::new();
    fs::write(f.0.join("text"), b"abc").unwrap();
    symlink("missing", f.0.join("broken")).unwrap();
    symlink(".", f.0.join("here")).unwrap();
    let items = Folder::read(&f.0, false).unwrap().entries;
    assert!(items[0].directory && items[0].link);
    assert!(items[1].link && items[1].size.is_none());
    assert_eq!(items[2].size, Some(3));
}
#[test]
fn hidden_toggle_and_reveal() {
    let f = Fixture::new();
    for name in [".dot", "backup~", "plain"] {
        fs::write(f.0.join(name), []).unwrap();
    }
    let mut b = Browser::open(&f.0, false).unwrap();
    assert_eq!(b.folder().entries.len(), 1);
    b.navigate(Action::Hidden).unwrap();
    assert_eq!(b.folder().entries.len(), 3);
    let mut revealed = Browser::open(&f.0.join(".dot"), false).unwrap();
    assert!(revealed.hidden() && revealed.selected().is_some());
    revealed.navigate(Action::Hidden).unwrap();
    assert_eq!(revealed.selected(), None);
}
#[test]
fn folders_first_then_case_insensitive() {
    let f = Fixture::new();
    for name in ["A", "z", "B", "a"] {
        fs::write(f.0.join(name), []).unwrap();
    }
    fs::create_dir(f.0.join("ZZ")).unwrap();
    let rows = Folder::read(&f.0, false).unwrap().entries;
    assert_eq!(
        rows.iter()
            .map(|r| r.name.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["ZZ", "A", "a", "B", "z"]
    );
}
#[test]
fn history_is_transactional() {
    let f = Fixture::new();
    let sub = f.0.join("sub");
    fs::create_dir(&sub).unwrap();
    let mut b = Browser::open(&f.0, false).unwrap();
    b.navigate(Action::Enter(0)).unwrap();
    assert_eq!(b.folder().path, sub);
    b.navigate(Action::Back).unwrap();
    assert_eq!(b.selected(), Some(0));
    b.navigate(Action::Forward).unwrap();
    b.navigate(Action::Up).unwrap();
    fs::remove_dir(&sub).unwrap();
    assert!(b.navigate(Action::Back).is_err());
    assert!(b.navigate(Action::Enter(0)).is_err());
    assert!(b.can_back() && !b.can_forward());
    assert_eq!(b.folder().path, f.0);
    fs::create_dir(&sub).unwrap();
    b.navigate(Action::Back).unwrap();
    b.navigate(Action::Up).unwrap();
    assert!(!b.can_forward());
    let mut root = Browser::open(Path::new("/"), false).unwrap();
    root.navigate(Action::Up).unwrap();
    assert!(!root.can_back());
}
#[test]
fn refresh_tracks_names() {
    let f = Fixture::new();
    let p = f.0.join("b");
    fs::write(&p, []).unwrap();
    let mut b = Browser::open(&p, false).unwrap();
    fs::write(f.0.join("a"), []).unwrap();
    b.navigate(Action::Refresh).unwrap();
    assert_eq!(b.selected(), Some(1));
    fs::remove_file(p).unwrap();
    b.navigate(Action::Refresh).unwrap();
    assert_eq!(b.selected(), None);
    assert!(!b.can_back());
}

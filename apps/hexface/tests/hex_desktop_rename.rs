//! Stable directory-entry receipts and real filesystem/model position carryover.
use hexface::hex_desktop::{
    file_actions::Operation,
    file_model::Model,
    icon_grid::Cell,
    icon_metadata::{self as metadata, Item, Stamp},
    icon_policy::Kind,
    icon_positions::{Config, Document, Position},
    policy::file_uri,
    rename,
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct F(PathBuf);
impl F {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-rename-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn item(&self, n: &str, id: u64) -> Item {
        item(&self.0.join(n), id)
    }
}
impl Drop for F {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn item(path: &Path, id: u64) -> Item {
    let mut i = metadata::special(
        file_uri(path).unwrap(),
        path.file_name().unwrap().to_str().unwrap(),
        Kind::File { hidden: false },
        "text-x-generic",
        Some(path.into()),
    );
    i.id = id;
    i.stamp = Stamp::at(path);
    i.target_stamp = fs::metadata(path).ok().map(|m| Stamp::of(&m));
    i.directory = fs::metadata(path).is_ok_and(|m| m.is_dir());
    i
}
fn doc(entries: Vec<(String, Cell)>) -> Document {
    Document {
        configs: vec![Config {
            level: 1,
            monitors: BTreeMap::new(),
            icons: entries
                .into_iter()
                .map(|(s, cell)| {
                    (
                        s,
                        Position {
                            cell,
                            last_seen: 77,
                        },
                    )
                })
                .collect(),
        }],
    }
}
#[test]
fn rename_filters_specials_selects_single_or_bulk_and_preserves_literal_targets() {
    let f = F::new();
    for n in ["a ' $(literal).txt", "b"] {
        fs::write(f.0.join(n), b"data").unwrap();
    }
    let a = f.item("a ' $(literal).txt", 1);
    let b = f.item("b", 2);
    let p = rename::plan(&[a.clone()]).unwrap();
    assert_eq!(p.operation, Operation::Rename);
    assert_eq!(p.targets[0].uri, a.uri);
    let mut home = metadata::special(
        file_uri(&f.0).unwrap(),
        "Home",
        Kind::Home,
        "user-home",
        Some(f.0.clone()),
    );
    home.stamp = Stamp::at(&f.0);
    let p = rename::plan(&[a, b, home.clone()]).unwrap();
    assert_eq!(p.operation, Operation::BulkRename);
    assert_eq!(p.targets.len(), 2);
    assert!(rename::plan(&[home]).is_err());
}
#[test]
fn stale_entries_and_cross_directory_bulk_refuse_before_redirecting_another_file() {
    let f = F::new();
    fs::write(f.0.join("original"), b"old").unwrap();
    let old = f.item("original", 1);
    let p = rename::plan(&[old.clone()]).unwrap();
    fs::rename(f.0.join("original"), f.0.join("retired")).unwrap();
    fs::write(f.0.join("original"), b"new").unwrap();
    assert!(rename::current(&p.targets[0]).is_err());
    assert!(rename::plan(&[old]).is_err());
    assert_eq!(fs::read(f.0.join("original")).unwrap(), b"new");
    let other = F::new();
    fs::write(other.0.join("outside"), b"x").unwrap();
    assert!(rename::plan(&[f.item("original", 1), other.item("outside", 2)]).is_err());
}
#[test]
fn broken_and_directory_links_use_the_link_receipt_and_ignore_replaced_followed_targets() {
    let f = F::new();
    let t = f.0.join("target");
    fs::create_dir(&t).unwrap();
    symlink(&t, f.0.join("link")).unwrap();
    let p = rename::plan(&[f.item("link", 1)]).unwrap();
    fs::rename(&t, f.0.join("retired-target")).unwrap();
    assert!(rename::current(&p.targets[0]).is_ok());
    let broken = rename::plan(&[f.item("link", 1)]).unwrap();
    assert!(rename::current(&broken.targets[0]).is_ok());
    fs::create_dir(&t).unwrap();
    assert!(rename::current(&p.targets[0]).is_ok());
    fs::rename(f.0.join("link"), f.0.join("retired-link")).unwrap();
    symlink(f.0.join("retired-target"), f.0.join("link")).unwrap();
    assert!(rename::current(&p.targets[0]).is_err());
    assert!(rename::current(&broken.targets[0]).is_err());
}
#[test]
fn real_rename_preserves_model_identity_and_saved_positions_with_unrelated_neighbors() {
    let f = F::new();
    fs::write(f.0.join("before.txt"), b"data").unwrap();
    fs::write(f.0.join("neighbor"), b"keep").unwrap();
    let mut model = Model::default();
    let (before, _) = model.reconcile(vec![f.item("before.txt", 0), f.item("neighbor", 0)]);
    let a = before.iter().find(|i| i.name == "before.txt").unwrap();
    let b = before.iter().find(|i| i.name == "neighbor").unwrap();
    let ac = Cell { row: 2, col: 3 };
    let bc = Cell { row: 0, col: 0 };
    let mut positions = doc(vec![(a.uri.clone(), ac), (b.position_key().into(), bc)]);
    fs::rename(f.0.join("before.txt"), f.0.join("after.txt")).unwrap();
    let (after, events) = model.reconcile(vec![f.item("after.txt", 0), f.item("neighbor", 0)]);
    assert!(events.iter().any(|e| e.kind == "renamed"));
    let a2 = after.iter().find(|i| i.name == "after.txt").unwrap();
    assert_eq!(a2.id, a.id);
    assert!(rename::carry_positions(&mut positions, &before, &after).unwrap());
    assert_eq!(positions.configs[0].icons[a2.position_key()].cell, ac);
    assert_eq!(positions.configs[0].icons[b.position_key()].cell, bc);
    assert!(!positions.configs[0].icons.contains_key(&a.uri));
}
#[test]
fn position_collisions_and_id_reuse_leave_original_document_unchanged_and_swaps_are_atomic() {
    let f = F::new();
    for n in ["a", "b"] {
        fs::write(f.0.join(n), n.as_bytes()).unwrap();
    }
    let a = f.item("a", 1);
    let b = f.item("b", 2);
    let mut na = a.clone();
    na.path = b.path.clone();
    na.uri = b.uri.clone();
    let ac = Cell { row: 0, col: 1 };
    let bc = Cell { row: 2, col: 3 };
    let mut positions = doc(vec![
        (a.position_key().into(), ac),
        (b.position_key().into(), bc),
    ]);
    let original = positions.clone();
    assert!(rename::carry_positions(&mut positions, &[a.clone()], &[na.clone()]).is_err());
    assert_eq!(positions, original);
    na.stamp.as_mut().unwrap().1 += 1;
    assert!(!rename::carry_positions(&mut positions, &[a.clone()], &[na.clone()]).unwrap());
    assert_eq!(positions, original);
    na.stamp = a.stamp.clone();
    let mut nb = b.clone();
    nb.path = a.path.clone();
    nb.uri = a.uri.clone();
    assert!(rename::carry_positions(&mut positions, &[a.clone(), b.clone()], &[na, nb]).unwrap());
    assert_eq!(positions.configs[0].icons[a.position_key()].cell, bc);
    assert_eq!(positions.configs[0].icons[b.position_key()].cell, ac);
}

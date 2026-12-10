//! Module: hexface.tests.hex_desktop_preferences
//! Purpose: Qualify native preferences schema, draft receipts and accelerator publication.
//! Created: 2026-12-10
//! Architecture: Pure source controls, injected Xfconf authorities and disposable owned files
//! exercise failures without changing live settings, the host keyboard or user accelerators.
use hexface::{
    hex_desktop::{
        Result,
        input::Registry,
        preferences as p,
        settings::{self, Backend, Configuration, MonitorName},
        shortcut_settings as keys,
    },
    xfconf::XfconfValue as V,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
#[derive(Default)]
struct Store {
    owner: String,
    values: BTreeMap<String, V>,
    locks: BTreeSet<String>,
    writes: Vec<String>,
    fail: Option<String>,
}
impl Backend for Store {
    fn owner(&self) -> String {
        self.owner.clone()
    }
    fn all(&mut self) -> Result<BTreeMap<String, V>> {
        Ok(self.values.clone())
    }
    fn get(&mut self, key: &str) -> Result<Option<V>> {
        Ok(self.values.get(key).cloned())
    }
    fn locked(&mut self, key: &str) -> Result<bool> {
        Ok(self.locks.contains(key))
    }
    fn set(&mut self, key: &str, value: V) -> Result<()> {
        if self.fail.as_deref() == Some(key) {
            return Err("Injected denial".into());
        }
        self.values.insert(key.into(), value);
        self.writes.push(key.into());
        Ok(())
    }
    fn reset(&mut self, key: &str) -> Result<()> {
        self.values.remove(key);
        self.writes.push(key.into());
        Ok(())
    }
}
fn config() -> Configuration<Store> {
    let mut s = Store {
        owner: ":1.9".into(),
        ..Default::default()
    };
    s.values
        .insert("/last-settings-migration-version".into(), V::U32(1));
    Configuration::new(s)
}
fn context() -> p::Context {
    p::Context {
        screen: 0,
        connector: "Display-A".into(),
        workspace: 2,
    }
}
fn monitor() -> MonitorName {
    MonitorName {
        screen: 0,
        index: 0,
        connector: "Display-A".into(),
        model: None,
    }
}
fn scoped(c: &mut Configuration<Store>) -> settings::Snapshot {
    let paths = p::controls(p::Section::Background, Some(&context()))
        .unwrap()
        .into_iter()
        .map(|c| c.path)
        .collect::<Vec<_>>();
    c.refresh_scoped(&[monitor()], 4, &paths).unwrap()
}
fn control(section: p::Section, suffix: &str) -> p::Control {
    p::controls(section, Some(&context()))
        .unwrap()
        .into_iter()
        .find(|c| c.path.ends_with(suffix))
        .unwrap()
}
#[test]
fn every_native_control_uses_runtime_types_ranges_and_literal_binding_prefix() {
    for section in [p::Section::Background, p::Section::Icons, p::Section::Menus] {
        let rows = p::controls(section, Some(&context())).unwrap();
        assert!(!rows.is_empty());
        let mut unique = BTreeSet::new();
        for row in rows {
            assert!(unique.insert(row.path.clone()));
            assert!(settings::property_spec(&row.path).is_some());
            assert!(!row.label.is_empty());
            if row.path.starts_with("/backdrop/screen") {
                assert!(
                    row.path
                        .starts_with("/backdrop/screen0/monitorDisplay-A/workspace2/")
                );
            }
        }
    }
    assert!(p::controls(p::Section::Shortcuts, None).unwrap().is_empty());
}
#[test]
fn numeric_enum_boolean_and_rgba_edits_reject_out_of_source_range() {
    for section in [p::Section::Background, p::Section::Icons, p::Section::Menus] {
        for row in p::controls(section, Some(&context())).unwrap() {
            match row.spec.default {
                V::I32(_) | V::U32(_) | V::Double(_) => {
                    for value in [row.spec.minimum, row.spec.maximum] {
                        assert!(
                            p::parse(&row, &value.to_string()).is_ok(),
                            "{} {value}",
                            row.path
                        );
                    }
                    assert!(p::parse(&row, &(row.spec.maximum + 1.0).to_string()).is_err());
                    assert!(p::parse(&row, "NaN").is_err());
                }
                V::Bool(_) => {
                    assert_eq!(p::parse(&row, "true").unwrap(), V::Bool(true));
                    assert!(p::parse(&row, "1").is_err());
                }
                V::Array(_) => {
                    assert!(p::parse(&row, "[0, 0.5, 1, 0.75]").is_ok());
                    for invalid in ["[]", "[0,1,0]", "[-1,0,0,1]", "[0,0,0,2]"] {
                        assert!(p::parse(&row, invalid).is_err());
                    }
                }
                _ => (),
            }
        }
    }
}
#[test]
fn icon_mode_parent_flags_and_cycle_color_dependencies_have_real_sensitivity() {
    let mut c = config();
    let mut s = scoped(&mut c);
    let font = control(p::Section::Icons, "/font-size");
    assert!(!p::enabled(&font, &s));
    s.values
        .get_mut("/desktop-icons/use-custom-font-size")
        .unwrap()
        .value = V::Bool(true);
    assert!(p::enabled(&font, &s));
    s.values.get_mut("/desktop-icons/style").unwrap().value = V::I32(0);
    assert!(!p::enabled(&font, &s));
    assert!(p::enabled(&control(p::Section::Icons, "/style"), &s));
    let period = control(p::Section::Background, "/backdrop-cycle-period");
    assert!(!p::enabled(&period, &s));
    let prefix = context().prefix().unwrap();
    s.values
        .get_mut(&format!("{prefix}/backdrop-cycle-enable"))
        .unwrap()
        .value = V::Bool(true);
    assert!(p::enabled(&period, &s));
    s.values.get_mut(&period.path).unwrap().value = V::I32(6);
    assert!(!p::enabled(
        &control(p::Section::Background, "/backdrop-cycle-random-order"),
        &s
    ));
    assert!(!p::enabled(
        &control(p::Section::Background, "/backdrop-cycle-timer"),
        &s
    ));
    assert!(!p::enabled(&control(p::Section::Background, "/rgba1"), &s));
}
#[test]
fn removed_output_workspace_and_invalid_names_never_alias_other_bindings() {
    let x = context();
    assert!(x.valid(&[monitor()], &[0, 1, 2]));
    assert!(!x.valid(&[], &[2]));
    assert!(!x.valid(&[monitor()], &[0, 1]));
    assert_ne!(
        x.prefix().unwrap(),
        p::Context {
            workspace: 1,
            ..x.clone()
        }
        .prefix()
        .unwrap()
    );
    assert!(
        p::Context {
            connector: "bad/name".into(),
            ..x
        }
        .prefix()
        .is_err()
    );
}
#[test]
fn scoped_observation_reveals_unset_locks_and_preserves_raw_malformed_preimages() {
    let mut c = config();
    let row = control(p::Section::Icons, "/icon-size");
    c.backend.values.insert(row.path.clone(), V::U32(999));
    let s = scoped(&mut c);
    assert_eq!(s.values[&row.path].value, V::U32(48));
    let edit = p::edit(&s, &row, Some(V::U32(64))).unwrap();
    assert_eq!(edit.expected, Some(V::U32(999)));
    c.edit_batch(&s.owner, &[edit], &[], &|| true).unwrap();
    assert_eq!(c.backend.values[&row.path], V::U32(64));
    let background = control(p::Section::Background, "/last-image");
    c.backend.locks.insert(background.path.clone());
    let s = scoped(&mut c);
    assert!(s.values[&background.path].locked);
    assert!(p::edit(&s, &background, Some(V::String("/tmp/image".into()))).is_err());
}
#[test]
fn one_control_apply_reset_and_cancellation_preserve_unrelated_choices() {
    let mut c = config();
    c.backend
        .values
        .insert("/unrelated".into(), V::String("keep".into()));
    let s = scoped(&mut c);
    let row = control(p::Section::Icons, "/icon-size");
    let edit = p::edit(&s, &row, Some(V::U32(192))).unwrap();
    assert!(
        c.edit_batch(&s.owner, &[edit.clone()], &[], &|| false)
            .is_err()
    );
    assert!(!c.backend.values.contains_key(&row.path));
    c.edit_batch(&s.owner, &[edit], &[], &|| true).unwrap();
    let s = scoped(&mut c);
    let reset = p::edit(&s, &row, None).unwrap();
    c.edit_batch(&s.owner, &[reset], &[], &|| true).unwrap();
    assert!(!c.backend.values.contains_key(&row.path));
    assert_eq!(c.backend.values["/unrelated"], V::String("keep".into()));
    assert_eq!(c.backend.writes, vec![row.path.clone(), row.path]);
}
#[test]
fn dirty_drafts_reject_external_edit_owner_change_lock_and_denial() {
    let mut c = config();
    let s = scoped(&mut c);
    let row = control(p::Section::Icons, "/icon-size");
    let edit = p::edit(&s, &row, Some(V::U32(64))).unwrap();
    c.backend.values.insert(row.path.clone(), V::U32(96));
    assert!(
        c.edit_batch(&s.owner, &[edit.clone()], &[], &|| true)
            .is_err()
    );
    c.backend.values.remove(&row.path);
    c.backend.owner = ":2.9".into();
    assert!(
        c.edit_batch(&s.owner, &[edit.clone()], &[], &|| true)
            .is_err()
    );
    c.backend.owner = s.owner.clone();
    c.backend.locks.insert(row.path.clone());
    assert!(
        c.edit_batch(&s.owner, &[edit.clone()], &[], &|| true)
            .is_err()
    );
    c.backend.locks.clear();
    c.backend.fail = Some(row.path.clone());
    assert!(c.edit_batch(&s.owner, &[edit], &[], &|| true).is_err());
    assert!(c.backend.writes.is_empty());
}
#[test]
fn apply_all_is_source_shared_workspace_policy_with_preflight_and_honest_partial_failure() {
    let mut c = config();
    let s = scoped(&mut c);
    let edits = p::all_workspaces(&s, &context()).unwrap();
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0].path, "/backdrop/single-workspace-number");
    c.backend.locks.insert(edits[1].path.clone());
    assert!(c.edit_batch(&s.owner, &edits, &[], &|| true).is_err());
    assert!(c.backend.writes.is_empty());
    c.backend.locks.clear();
    c.backend.fail = Some(edits[1].path.clone());
    let e = c
        .edit_batch(&s.owner, &edits, &[], &|| true)
        .unwrap_err()
        .to_string();
    assert!(e.contains("Applied 1/2"));
    assert_eq!(c.backend.values[&edits[0].path], V::I32(2));
    assert!(!c.backend.values.contains_key(&edits[1].path));
}
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Files(PathBuf);
impl Files {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-preferences-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> PathBuf {
        self.0.join("accels.scm")
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const FOLDER: &str = "<Actions>/XfdesktopFileIconManager/create-folder";
#[test]
fn shortcut_scopes_source_paths_and_empty_aliases_share_the_runtime_registry() {
    let entries = Registry::new(None).unwrap().bindings();
    for path in [
        FOLDER,
        "<Actions>/XfdesktopFileIconManager/cut-2",
        "<Actions>/XfdesktopFileIconManager/trash-3",
        "<Actions>/XfdesktopFileIconManager/delete-3",
    ] {
        assert!(entries.iter().any(|b| b.path == path));
    }
    assert!(keys::active(0, 0));
    assert!(!keys::active(2, 1));
    assert!(keys::active(3, 1));
    assert!(keys::active(3, 2));
}
#[test]
fn shortcut_publication_preserves_literal_unknown_bindings_and_reset_one_action() {
    let f = Files::new();
    let original =
        b"; keep literal comments\n(gtk_accel_path \"<Actions>/Other/literal\" \"F8\")\n";
    fs::write(f.path(), original).unwrap();
    let doc = keys::Document::load(&f.path()).unwrap();
    let bytes = doc.prepare(FOLDER, Some("F9"), 2).unwrap();
    assert!(bytes.starts_with(original));
    assert!(!f.path().with_extension("tmp").exists());
    let next = doc.publish(&bytes).unwrap();
    assert_eq!(fs::read(f.path()).unwrap(), bytes);
    let reset = next.prepare(FOLDER, None, 2).unwrap();
    let current = next.publish(&reset).unwrap();
    assert!(current.bytes.as_ref().unwrap().starts_with(original));
    let expected = Registry::new(None)
        .unwrap()
        .bindings()
        .into_iter()
        .find(|b| b.path == FOLDER)
        .unwrap()
        .key;
    assert_eq!(
        current
            .bindings()
            .unwrap()
            .into_iter()
            .find(|b| b.path == FOLDER)
            .unwrap()
            .key,
        expected
    );
}
#[test]
fn shortcut_conflicts_inactive_modes_and_cancel_do_not_change_disk() {
    let f = Files::new();
    fs::write(f.path(), b"; untouched\n").unwrap();
    let doc = keys::Document::load(&f.path()).unwrap();
    assert!(doc.prepare(FOLDER, Some("F5"), 2).is_err());
    assert!(doc.prepare(FOLDER, Some("F9"), 1).is_err());
    assert!(
        doc.prepare("<Actions>/Other/unsupported", Some("F9"), 2)
            .is_err()
    );
    let _draft = doc.prepare(FOLDER, Some("F9"), 2).unwrap();
    assert_eq!(fs::read(f.path()).unwrap(), b"; untouched\n");
}
#[test]
fn changed_shortcut_file_and_read_only_or_symlink_authority_are_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Files::new();
    fs::write(f.path(), b"; before\n").unwrap();
    let doc = keys::Document::load(&f.path()).unwrap();
    let bytes = doc.prepare(FOLDER, Some("F9"), 2).unwrap();
    fs::write(f.path(), b"; external change\n").unwrap();
    assert!(doc.publish(&bytes).is_err());
    assert_eq!(fs::read(f.path()).unwrap(), b"; external change\n");
    fs::set_permissions(f.path(), fs::Permissions::from_mode(0o400)).unwrap();
    let doc = keys::Document::load(&f.path()).unwrap();
    assert!(doc.prepare(FOLDER, Some("F9"), 2).is_err());
    fs::remove_file(f.path()).unwrap();
    fs::write(f.0.join("target"), b"; target\n").unwrap();
    symlink(f.0.join("target"), f.path()).unwrap();
    assert!(keys::Document::load(&f.path()).is_err());
}

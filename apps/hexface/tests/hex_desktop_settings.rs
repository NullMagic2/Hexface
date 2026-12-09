//! Module: hexface.tests.hex_desktop_settings
//! Purpose: Verify source settings types, migrations, live locks and cooperative guarded edits.
//! Created: 2026-12-09
//! Architecture: A small authority fixture exposes lock/race/failure cases Xfconf cannot
//! configure dynamically. Native tests separately exercise a real private xfconfd.
use hexface::hex_desktop::Result;
use hexface::hex_desktop::settings::{Backend, Configuration, MonitorName, property_spec};
use hexface::xfconf::XfconfValue as V;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default)]
struct Store {
    values: BTreeMap<String, V>,
    locks: BTreeSet<String>,
    writes: Vec<String>,
    fail: Option<String>,
    owner: String,
    concurrent: Option<(String, V)>,
}
impl Backend for Store {
    fn owner(&self) -> String {
        self.owner.clone()
    }
    fn all(&mut self) -> Result<BTreeMap<String, V>> {
        Ok(self.values.clone())
    }
    fn get(&mut self, path: &str) -> Result<Option<V>> {
        if self.concurrent.as_ref().is_some_and(|(key, _)| key == path) {
            let (key, value) = self.concurrent.take().unwrap();
            self.values.insert(key, value);
        }
        Ok(self.values.get(path).cloned())
    }
    fn locked(&mut self, path: &str) -> Result<bool> {
        Ok(self.locks.contains(path))
    }
    fn set(&mut self, path: &str, value: V) -> Result<()> {
        if self.locks.contains(path) {
            return Err("Locked".into());
        }
        if self.fail.as_deref() == Some(path) {
            return Err("Injected write failure".into());
        }
        self.writes.push(path.into());
        self.values.insert(path.into(), value);
        Ok(())
    }
    fn reset(&mut self, path: &str) -> Result<()> {
        if self.locks.contains(path) {
            return Err("Locked".into());
        }
        self.writes.push(path.into());
        self.values.remove(path);
        Ok(())
    }
}
fn store() -> Store {
    Store {
        owner: ":1.2".into(),
        ..Default::default()
    }
}
fn monitor() -> MonitorName {
    MonitorName {
        screen: 0,
        index: 0,
        connector: "DP-1".into(),
        model: Some("DP-1".into()),
    }
}
#[test]
fn defaults_are_not_saved_unknown_values_survive_and_live_locks_are_reobserved() {
    let mut backend = store();
    backend
        .values
        .insert("/unrelated/user-intent".into(), V::String("keep".into()));
    let mut c = Configuration::new(backend);
    let s = c.refresh(&[monitor()], 2).unwrap();
    assert_eq!(s.values["/desktop-icons/icon-size"].value, V::U32(48));
    assert!(!s.values["/desktop-menu/show"].explicit);
    assert_eq!(s.unsupported, ["/unrelated/user-intent"]);
    assert_eq!(c.backend.writes, ["/last-settings-migration-version"]);
    c.backend.locks.insert("/desktop-menu/show".into());
    assert!(c.refresh(&[monitor()], 2).unwrap().values["/desktop-menu/show"].locked);
    assert!(
        c.edit(":1.2", "/desktop-menu/show", None, Some(V::Bool(false)))
            .unwrap_err()
            .to_string()
            .contains("locked")
    );
    c.backend.locks.clear();
    c.edit(":1.2", "/desktop-menu/show", None, Some(V::Bool(false)))
        .unwrap();
    assert_eq!(
        c.backend.values["/unrelated/user-intent"],
        V::String("keep".into())
    );
    c.edit(":1.2", "/desktop-menu/show", Some(&V::Bool(false)), None)
        .unwrap();
    assert!(!c.refresh(&[monitor()], 2).unwrap().values["/desktop-menu/show"].explicit);
}
#[test]
fn legacy_monitor_values_migrate_to_each_workspace_without_replacing_modern_intent() {
    let mut b = store();
    b.values.insert(
        "/backdrop/screen0/monitor0/color1".into(),
        V::Array(vec![V::U16(65535), V::U16(0), V::U16(32768), V::U16(65535)]),
    );
    b.values.insert(
        "/backdrop/screen0/monitor0/image-path".into(),
        V::String("/tmp/legacy.png".into()),
    );
    b.values.insert(
        "/backdrop/screen0/monitor0/image-show".into(),
        V::Bool(false),
    );
    b.values.insert(
        "/backdrop/screen0/monitorDP-1/workspace1/last-image".into(),
        V::String("/tmp/user.png".into()),
    );
    let mut c = Configuration::new(b);
    let snapshot = c.refresh(&[monitor()], 2).unwrap();
    assert!(snapshot.errors.is_empty(), "{:?}", snapshot.errors);
    let root = "/backdrop/screen0/monitorDP-1";
    assert_eq!(
        c.backend.values[&format!("{root}/workspace1/last-image")],
        V::String("/tmp/user.png".into())
    );
    assert_eq!(
        c.backend.values[&format!("{root}/workspace0/last-image")],
        V::String("/tmp/legacy.png".into())
    );
    assert_eq!(
        c.backend.values[&format!("{root}/workspace1/image-style")],
        V::I32(0)
    );
    assert!(
        matches!(&c.backend.values[&format!("{root}/workspace0/rgba1")],V::Array(v)if v[0]==V::Double(1.0)&&v[1]==V::Double(0.0))
    );
    assert!(
        !c.backend
            .values
            .contains_key("/backdrop/screen0/monitor0/color1")
    );
    assert_eq!(
        c.backend.values["/last-settings-migration-version"],
        V::U32(1)
    );
}
#[test]
fn locked_failed_and_disconnected_migrations_retain_legacy_data_and_resume() {
    let old = "/backdrop/screen0/monitor0/image-path";
    let dest = "/backdrop/screen0/monitorDP-1/workspace0/last-image";
    let mut b = store();
    b.values
        .insert(old.into(), V::String("/tmp/image.png".into()));
    b.locks.insert(dest.into());
    let mut c = Configuration::new(b);
    let s = c.refresh(&[], 2).unwrap();
    assert!(s.errors.is_empty());
    assert!(c.backend.values.contains_key(old));
    assert!(
        !c.backend
            .values
            .contains_key("/last-settings-migration-version")
    );
    assert!(
        c.refresh(&[monitor()], 2)
            .unwrap()
            .errors
            .iter()
            .any(|e| e.contains("Locked migration"))
    );
    assert!(c.backend.values.contains_key(old));
    c.backend.locks.clear();
    c.backend.fail = Some(dest.into());
    assert!(!c.refresh(&[monitor()], 2).unwrap().errors.is_empty());
    assert!(c.backend.values.contains_key(old));
    c.backend.fail = None;
    assert!(c.refresh(&[monitor()], 2).unwrap().errors.is_empty());
    assert!(!c.backend.values.contains_key(old));
}
#[test]
fn malformed_values_and_enums_preserve_the_previous_valid_observation() {
    let path = "/backdrop/screen0/monitorDP-1/workspace0/image-style";
    let mut b = store();
    b.values.insert(path.into(), V::I32(5));
    let mut c = Configuration::new(b);
    c.refresh(&[monitor()], 1).unwrap();
    c.backend.values.insert(path.into(), V::I32(999));
    let s = c.refresh(&[monitor()], 1).unwrap();
    assert_eq!(s.values[path].value, V::I32(5));
    assert!(s.errors.iter().any(|e| e.contains(path)));
    assert!(
        property_spec("/desktop-icons/icon-size")
            .unwrap()
            .validate(&V::I32(48))
            .is_err()
    );
    assert!(property_spec(path).unwrap().validate(&V::I32(-1)).is_err());
    assert!(
        property_spec("/backdrop/screen0/monitorDP-1/workspace0/rgba1")
            .unwrap()
            .validate(&V::Array(vec![V::Double(f64::NAN); 4]))
            .is_err()
    );
}
#[test]
fn edits_reject_replaced_owners_concurrent_values_and_visible_backend_failures() {
    let path = "/desktop-menu/show";
    let mut c = Configuration::new(store());
    assert!(
        c.edit(":old", path, None, Some(V::Bool(false)))
            .unwrap_err()
            .to_string()
            .contains("owner changed")
    );
    c.backend.concurrent = Some((path.into(), V::Bool(true)));
    assert!(
        c.edit(":1.2", path, None, Some(V::Bool(false)))
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    assert_eq!(c.backend.values[path], V::Bool(true));
    c.backend.fail = Some(path.into());
    assert!(
        c.edit(":1.2", path, Some(&V::Bool(true)), Some(V::Bool(false)))
            .unwrap_err()
            .to_string()
            .contains("write failure")
    );
    assert_eq!(c.backend.values[path], V::Bool(true));
}

#[test]
fn cycling_guards_reject_changed_schedules_and_cancelled_requests_before_any_write() {
    let period =
        property_spec("/backdrop/screen0/monitorDP-1/workspace0/backdrop-cycle-period").unwrap();
    period.validate(&V::U32(6)).unwrap();
    assert!(period.validate(&V::U32(7)).is_err());
    let property = "/backdrop/screen0/monitorDP-1/workspace0/last-image";
    let enabled = "/backdrop/screen0/monitorDP-1/workspace0/backdrop-cycle-enable";
    let old = V::String("/old.png".into());
    let new = V::String("/new.png".into());
    let mut backend = store();
    backend.values.insert(property.into(), old.clone());
    backend.values.insert(enabled.into(), V::Bool(false));
    let mut c = Configuration::new(backend);
    assert!(
        c.guarded_edit(
            ":1.2",
            property,
            Some(&old),
            Some(new.clone()),
            &[(enabled.into(), Some(V::Bool(true)))],
            &|| true
        )
        .unwrap_err()
        .to_string()
        .contains("scheduling setting changed")
    );
    assert!(c.backend.writes.is_empty());
    c.backend.values.insert(enabled.into(), V::Bool(true));
    c.backend.concurrent = Some((enabled.into(), V::Bool(false)));
    assert!(
        c.guarded_edit(
            ":1.2",
            property,
            Some(&old),
            Some(new.clone()),
            &[(enabled.into(), Some(V::Bool(true)))],
            &|| true
        )
        .is_err()
    );
    assert!(c.backend.writes.is_empty());
    c.backend.values.insert(enabled.into(), V::Bool(true));
    assert!(
        c.guarded_edit(
            ":1.2",
            property,
            Some(&old),
            Some(new.clone()),
            &[(enabled.into(), Some(V::Bool(true)))],
            &|| false
        )
        .is_err()
    );
    assert!(c.backend.writes.is_empty());
    c.guarded_edit(
        ":1.2",
        property,
        Some(&old),
        Some(new.clone()),
        &[(enabled.into(), Some(V::Bool(true)))],
        &|| true,
    )
    .unwrap();
    assert_eq!(c.backend.values[property], new);
    assert_eq!(c.backend.writes, [property]);
}

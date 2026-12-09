//! Module: hexface.tests.panel_profiles
//! Purpose: Verify reviewed migration, exact backups, unsupported retention and stale publication.
//! Created: 2026-12-06
//! Architecture: Temporary native records and representative upstream XML avoid live settings.

use hexface::desktop_panel::{PanelItems, backup_legacy_record};
use hexface::panel_customization::{PanelCustomizationStore, PanelItemId};
use hexface::panel_plugins::{PanelPluginRegistry, PluginSettings};
use hexface::panel_profiles::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hexface-profiles-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn config(&self) -> PathBuf {
        self.0.join("scales.json")
    }
    fn source(&self, text: &str) -> PathBuf {
        let p = self.0.join("input.xml");
        std::fs::write(&p, text).unwrap();
        p
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
const PROFILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<channel name="xfce4-panel" version="1.0">
 <property name="configver" type="int" value="2"/>
 <property name="panels" type="array"><value type="int" value="1"/>
  <property name="panel-1" type="empty">
   <property name="size" type="uint" value="40"/>
   <property name="nrows" type="uint" value="2"/>
   <property name="length" type="double" value="75.25"/>
   <property name="position" type="string" value="p=10;x=400;y=480"/>
   <property name="autohide-behavior" type="uint" value="1"/>
   <property name="plugin-ids" type="array"><value type="int" value="8"/><value type="int" value="9"/><value type="int" value="10"/><value type="int" value="11"/></property>
  </property>
 </property>
 <property name="plugins" type="empty">
  <property name="plugin-8" type="string" value="clock"><property name="digital-format" type="string" value="%H:%M &amp; %Z"/><property name="timezone" type="string" value="UTC"/></property>
  <property name="plugin-9" type="string" value="weather"><property name="opaque" type="string" value="secret &lt; &#x41;"/></property>
  <property name="plugin-10" type="string" value="launcher"><property name="items" type="array"><value type="string" value="example.desktop"/></property></property>
  <property name="plugin-11" type="string" value="tasklist"/>
 </property>
</channel>"#;

#[test]
fn xml_import_preserves_unknown_plugins_order_values_and_exact_input_backup() {
    let f = Fixture::new();
    let source = f.source(PROFILE);
    let config = f.config();
    let mut before = PanelItems::default();
    before.bind_panels(&["OUT".into()]).unwrap();
    before.save(&PanelItems::path_for(&config)).unwrap();
    let original = std::fs::read(PanelItems::path_for(&config)).unwrap();
    let plan = ProfilePlan::preview(&config, &source, &["OUT".into()]).unwrap();
    assert!(plan.diagnostics.iter().any(|s| s.contains("weather")));
    assert_eq!(plan.panel_count, 1);
    assert_eq!(
        std::fs::read(PanelItems::path_for(&config)).unwrap(),
        original
    );
    let backup = plan.apply().unwrap();
    assert_eq!(
        std::fs::read(backup.join("input.profile")).unwrap(),
        PROFILE.as_bytes()
    );
    assert_eq!(std::fs::read(backup.join("panels.json")).unwrap(), original);
    let p = PanelItems::load(&PanelItems::path_for(&config)).unwrap();
    let row = &p.panels["OUT"];
    assert_eq!(row.height, Some(40));
    assert_eq!(row.layout.length, 7525);
    assert_eq!(row.layout.edge.key(), "bottom");
    assert_eq!(row.visibility.mode.key(), "intelligent");
    assert_eq!(row.launchers, ["example.desktop"]);
    let g = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&config)).unwrap();
    assert!(
        matches!(&g.instances[1].settings,PluginSettings::Unavailable(v) if v["/plugins/plugin-9/opaque"]["value"]=="secret < A")
    );
    let c = PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&config)).unwrap();
    let ids = c.panels["OUT"]
        .items
        .iter()
        .filter(|i| i.enabled)
        .map(|i| i.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(ids[0], PanelItemId::Plugin(8));
    assert_eq!(ids[1], PanelItemId::Plugin(9));
    assert!(matches!(ids[2], PanelItemId::Launcher(_)));
}

#[test]
fn export_reimport_round_trips_supported_and_opaque_data_without_overwriting_exports() {
    let f = Fixture::new();
    let config = f.config();
    ProfilePlan::preview(&config, &f.source(PROFILE), &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    let exported = f.0.join("export.json");
    export_profile(&config, &exported).unwrap();
    assert!(export_profile(&config, &exported).is_err());
    let bytes = std::fs::read(&exported).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("weather"));
    let other = f.0.join("other/scales.json");
    ProfilePlan::preview(&other, &exported, &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(
        PanelItems::load(&PanelItems::path_for(&other)).unwrap(),
        PanelItems::load(&PanelItems::path_for(&config)).unwrap()
    );
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&other)).unwrap(),
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&config)).unwrap()
    );
}

#[test]
fn invalid_future_duplicate_unsafe_xml_and_out_of_bounds_inputs_leave_records_untouched() {
    for xml in [
        PROFILE.replace("value=\"2\"/>", "value=\"99\"/>"),
        PROFILE.replace("value=\"40\"", "value=\"999\""),
        PROFILE.replace(
            "<channel",
            "<!DOCTYPE channel SYSTEM \"file:///etc/passwd\"><channel",
        ),
        PROFILE.replace(
            "value=\"8\"/>",
            "value=\"8\"/><value type=\"int\" value=\"8\"/>",
        ),
        PROFILE.replace("&amp;", "&bad;"),
        PROFILE.replace("</channel>", "</wrong>"),
    ] {
        let f = Fixture::new();
        let config = f.config();
        assert!(ProfilePlan::preview(&config, &f.source(&xml), &["OUT".into()]).is_err());
        assert!(!PanelItems::path_for(&config).exists());
    }
}

#[test]
fn source_and_target_edits_since_preview_reject_without_clobbering_or_consuming_changes() {
    let f = Fixture::new();
    let source = f.source(PROFILE);
    let config = f.config();
    let plan = ProfilePlan::preview(&config, &source, &["OUT".into()]).unwrap();
    std::fs::write(&source, "changed").unwrap();
    assert!(plan.apply().is_err());
    assert!(!PanelItems::path_for(&config).exists());
    let source = f.source(PROFILE);
    let plan = ProfilePlan::preview(&config, &source, &["OUT".into()]).unwrap();
    let target = PanelItems::path_for(&config);
    std::fs::write(&target, b"external edit").unwrap();
    assert!(plan.apply().is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"external edit");
}

#[test]
fn legacy_native_saves_back_up_exact_input_and_refuse_unknown_schema_overwrite() {
    let f = Fixture::new();
    let path = PanelItems::path_for(&f.config());
    let old = br#"{"version":1,"launchers":["old.desktop"]}"#;
    std::fs::write(&path, old).unwrap();
    let p = PanelItems::load(&path).unwrap();
    p.save(&path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    assert_eq!(
        std::fs::read(f.0.join(format!("{name}.pre-v4-0.bak"))).unwrap(),
        old
    );
    let gpath = PanelPluginRegistry::path_for(&f.config());
    let gold = br#"{"version":1,"items":[{"id":7,"output":"OUT","kind":"unknown"}]}"#;
    std::fs::write(&gpath, gold).unwrap();
    let g = PanelPluginRegistry::load(&gpath).unwrap();
    g.save(&gpath).unwrap();
    assert_eq!(
        std::fs::read(f.0.join("scales.extensions.json.pre-v3-0.bak")).unwrap(),
        gold
    );
    std::fs::write(&path, br#"{"version":99}"#).unwrap();
    assert!(p.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), br#"{"version":99}"#);
    assert!(backup_legacy_record(&path, 4, &[1, 2, 3]).is_err());
}

#[test]
fn multiple_imported_panels_share_outputs_without_creating_extra_default_panels() {
    let f = Fixture::new();
    let xml = PROFILE.replace(
        "<value type=\"int\" value=\"1\"/>",
        "<value type=\"int\" value=\"1\"/><value type=\"int\" value=\"2\"/>",
    );
    ProfilePlan::preview(&f.config(), &f.source(&xml), &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    let mut panels = PanelItems::load(&PanelItems::path_for(&f.config())).unwrap();
    assert_eq!(panels.panels.len(), 2);
    assert!(!panels.bind_panels(&["OUT".into()]).unwrap());
    assert_eq!(panels.panels.len(), 2);
}

#[test]
fn utf8_bom_profiles_keep_the_exact_archived_source_and_supported_values() {
    let f = Fixture::new();
    let xml = format!("\u{feff}{PROFILE}");
    let source = f.source(&xml);
    let backup = ProfilePlan::preview(&f.config(), &source, &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(
        std::fs::read(backup.join("input.profile")).unwrap(),
        xml.as_bytes()
    );
    assert_eq!(
        PanelItems::load(&PanelItems::path_for(&f.config()))
            .unwrap()
            .panels["OUT"]
            .height,
        Some(40)
    );
}

#[test]
fn native_bundles_reject_unknown_fields_and_invalid_metadata_without_replacing_records() {
    let f = Fixture::new();
    let source = f.0.join("export.json");
    export_profile(&f.config(), &source).unwrap();
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    let mut future = original.clone();
    let object = future.as_object_mut().unwrap();
    let scope = object.remove("scope").unwrap();
    object.insert("future-scope".into(), scope);
    std::fs::write(&source, serde_json::to_vec(&future).unwrap()).unwrap();
    assert!(ProfilePlan::preview(&f.config(), &source, &["OUT".into()]).is_err());
    let mut malformed = original;
    malformed["scope"] = serde_json::json!(false);
    std::fs::write(&source, serde_json::to_vec(&malformed).unwrap()).unwrap();
    assert!(ProfilePlan::preview(&f.config(), &source, &["OUT".into()]).is_err());
    assert!(!PanelItems::path_for(&f.config()).exists());
}

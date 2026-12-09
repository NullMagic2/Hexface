//! Module: hexface.tests.panel_navigation
//! Purpose: Check pager geometry, wheel policy, hover ownership and composition migrations.
//! Created: 2026-12-07
//! Architecture: Pure policy checks exercise boundary cases independently of native adapters;
//! temporary profile fixtures verify installed-SDK record interoperability and exact backups.

use hexface::geometry::PixelRect;
use hexface::panel_navigation::*;
use std::time::Duration;

#[test]
fn pager_layout_handles_incomplete_rows_transposition_and_count_changes() {
    let horizontal = pager_cells(5, 2, true);
    assert_eq!(
        horizontal
            .iter()
            .map(|c| (c.column, c.row))
            .collect::<Vec<_>>(),
        [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1)]
    );
    let vertical = pager_cells(5, 2, false);
    assert_eq!(
        vertical
            .iter()
            .map(|c| (c.column, c.row))
            .collect::<Vec<_>>(),
        [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1)]
    );
    assert_eq!(
        pager_cells(2, 50, true)
            .iter()
            .map(|c| (c.column, c.row))
            .collect::<Vec<_>>(),
        [(0, 0), (0, 1)]
    );
    assert!(pager_cells(0, 1, true).is_empty());
    assert_eq!(pager_cells(u32::MAX, 0, true).len(), 64);
}

#[test]
fn pager_scroll_enforces_enable_wrap_endpoints_and_live_workspace_count() {
    let mut s = NavigationSettings::default();
    assert_eq!(scroll_target(1, 5, true, &s), Some(2));
    assert_eq!(scroll_target(0, 5, false, &s), None);
    assert_eq!(scroll_target(4, 5, true, &s), None);
    s.wrap = true;
    assert_eq!(scroll_target(0, 5, false, &s), Some(4));
    assert_eq!(scroll_target(4, 5, true, &s), Some(0));
    assert_eq!(scroll_target(4, 3, true, &s), None);
    assert_eq!(scroll_target(0, 1, true, &s), None);
    s.scrolling = false;
    assert_eq!(scroll_target(1, 5, true, &s), None);
}

#[test]
fn thumbnails_clip_negative_origins_gaps_offscreen_windows_and_tiny_cells() {
    let desktop = PixelRect::new(-640, 0, 1280, 480).unwrap();
    let w = PixelRect::new(-800, 120, 480, 240).unwrap();
    let r = thumbnail(w, desktop, 128, 48).unwrap();
    assert_eq!((r.x(), r.y(), r.width(), r.height()), (0, 12, 32, 24));
    assert!(thumbnail(PixelRect::new(900, 0, 10, 10).unwrap(), desktop, 128, 48).is_none());
    assert!(thumbnail(w, desktop, 0, 48).is_none());
    let r = thumbnail(PixelRect::new(-1, 1, 1, 1).unwrap(), desktop, 1, 1).unwrap();
    assert_eq!((r.width(), r.height()), (1, 1));
}

#[test]
fn hover_owns_only_its_activation_and_restores_after_ack_or_early_leave() {
    let mut h = DesktopHover::default();
    let ms = Duration::from_millis;
    assert_eq!(h.observe(ms(0), true, true, false, false, false), None);
    assert_eq!(
        h.observe(ms(500), true, true, false, false, false),
        Some(true)
    );
    assert!(h.owned());
    assert_eq!(
        h.observe(ms(501), false, true, false, false, false),
        Some(false)
    );
    assert!(!h.owned());
    assert_eq!(h.observe(ms(600), true, true, false, true, false), None);
    assert_eq!(h.observe(ms(1200), false, true, false, true, false), None);
    h.observe(ms(1300), true, true, false, false, false);
    assert_eq!(
        h.observe(ms(1800), true, true, false, false, false),
        Some(true)
    );
    h.observe(ms(1801), true, true, false, true, false);
    assert_eq!(
        h.observe(ms(1802), true, false, false, true, false),
        Some(false)
    );
}

#[test]
fn drag_dwell_fires_once_and_menu_policy_or_adoption_cancels_pending_hover() {
    let mut h = DesktopHover::default();
    let ms = Duration::from_millis;
    h.observe(ms(0), true, false, true, false, false);
    assert_eq!(
        h.observe(ms(500), true, false, true, false, false),
        Some(true)
    );
    assert!(!h.owned());
    assert_eq!(h.observe(ms(2000), true, false, true, true, false), None);
    h.observe(ms(2100), false, false, false, true, false);
    h.observe(ms(2200), true, true, false, false, false);
    assert_eq!(h.observe(ms(2500), true, true, false, false, true), None);
    assert_eq!(h.observe(ms(2700), true, true, false, false, false), None);
    h.adopt();
    assert_eq!(h.observe(ms(3000), true, true, false, false, false), None);
    assert_eq!(h.observe(ms(4000), true, true, false, false, false), None);
    assert_eq!(h.observe(ms(5000), false, true, false, true, false), None);
}

#[test]
fn navigation_settings_reject_unknown_fields_and_unbounded_rows() {
    let s = NavigationSettings::default();
    assert_eq!(NavigationSettings::parse(&s.value()).unwrap(), s);
    for rows in [0, u32::MAX] {
        let mut v = s.value();
        v["rows"] = serde_json::json!(rows);
        assert!(NavigationSettings::parse(&v).is_err());
    }
    let mut v = s.value();
    v["unrecognized"] = serde_json::json!(true);
    assert!(NavigationSettings::parse(&v).is_err());
}

#[test]
fn composition_two_upgrades_with_exact_backup_and_navigation_profile_round_trip() {
    use hexface::desktop_panel::PanelItems;
    use hexface::panel_customization::PanelCustomizationStore;
    use hexface::panel_plugins::PanelPluginRegistry;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tmp = Temp(
        std::env::temp_dir().join(format!("hexface-navigation-profile-{}", std::process::id())),
    );
    std::fs::create_dir(&tmp.0).unwrap();
    let config = tmp.0.join("scales.json");
    let path = PanelCustomizationStore::path_for(&config);
    let mut panels = PanelItems::default();
    panels.bind_panels(&["OUT".into()]).unwrap();
    panels.save(&PanelItems::path_for(&config)).unwrap();
    let plugins = PanelPluginRegistry::default();
    plugins
        .save(&PanelPluginRegistry::path_for(&config))
        .unwrap();
    let mut store = PanelCustomizationStore::default();
    store.synchronize(&panels, &plugins).unwrap();
    store.panels.get_mut("OUT").unwrap().tasks.grouping = true;
    store.save(&path).unwrap();
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    v["version"] = serde_json::json!(2);
    v["panels"]["OUT"]
        .as_object_mut()
        .unwrap()
        .remove("navigation");
    v["panels"]["OUT"]
        .as_object_mut()
        .unwrap()
        .remove("applications");
    v["panels"]["OUT"]
        .as_object_mut()
        .unwrap()
        .remove("launcher_settings");
    let old = serde_json::to_vec(&v).unwrap();
    std::fs::write(&path, &old).unwrap();
    let mut upgraded = PanelCustomizationStore::load(&path).unwrap();
    assert_eq!(
        upgraded.panels["OUT"].navigation,
        NavigationSettings::default()
    );
    assert!(upgraded.panels["OUT"].tasks.grouping);
    upgraded.panels.get_mut("OUT").unwrap().navigation = NavigationSettings {
        rows: 2,
        wrap: true,
        show_on_hover: true,
        ..Default::default()
    };
    upgraded.save(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("scales.panel-customization.json.pre-v4-0.bak")).unwrap(),
        old
    );
    let export = tmp.0.join("profile.json");
    hexface::panel_profiles::export_profile(&config, &export).unwrap();
    let other = tmp.0.join("other/scales.json");
    hexface::panel_profiles::ProfilePlan::preview(&other, &export, &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&other))
            .unwrap()
            .panels["OUT"]
            .navigation,
        upgraded.panels["OUT"].navigation
    );
}

#[test]
fn xml_profiles_map_pager_layout_scroll_and_show_desktop_hover_without_opaque_fallback() {
    use hexface::panel_customization::PanelCustomizationStore;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tmp =
        Temp(std::env::temp_dir().join(format!("hexface-navigation-xml-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let config = tmp.0.join("scales.json");
    let source = tmp.0.join("profile.xml");
    std::fs::write(&source,r#"<channel name="xfce4-panel" version="1.0"><property name="panels" type="array"><value type="int" value="1"/><property name="panel-1" type="empty"><property name="plugin-ids" type="array"><value type="int" value="8"/><value type="int" value="9"/></property></property></property><property name="plugins" type="empty"><property name="plugin-8" type="string" value="pager"><property name="rows" type="uint" value="2"/><property name="miniature-view" type="bool" value="false"/><property name="numbering" type="bool" value="true"/><property name="workspace-scrolling" type="bool" value="false"/><property name="wrap-workspaces" type="bool" value="true"/></property><property name="plugin-9" type="string" value="showdesktop"><property name="show-on-hover" type="bool" value="true"/></property></property></channel>"#).unwrap();
    let plan =
        hexface::panel_profiles::ProfilePlan::preview(&config, &source, &["OUT".into()]).unwrap();
    assert!(
        plan.diagnostics.iter().all(|d| !d.contains("/plugins/")),
        "{:?}",
        plan.diagnostics
    );
    plan.apply().unwrap();
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&config))
            .unwrap()
            .panels["OUT"]
            .navigation,
        NavigationSettings {
            rows: 2,
            miniature: false,
            numbering: true,
            scrolling: false,
            wrap: true,
            show_on_hover: true
        }
    );
}

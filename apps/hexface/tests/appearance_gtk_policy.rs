//! Module: hexface.tests.appearance_gtk_policy
//! Purpose: Verify appearance schema/assets, SDK consumers and loop-free GTK propagation policy.
//! Created: 2026-12-07
//! Architecture: Synthetic XDG assets and pure typed transitions exercise defaults and conflicts;
//! real external-client protocol checks live in the native settings service suite.
use hexface::appearance_policy::*;
use hexface::desktop_scale_bridge::DesktopScaleBridgeProfile;
use hexface::gtk_propagation::*;
use hexface::settings::{SettingValue, SettingsDirectories};
use hexface::xfconf::XfconfValue as V;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Assets {
    root: PathBuf,
    dirs: SettingsDirectories,
}
impl Assets {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-appearance-assets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/themes/TestTheme/gtk-3.0")).unwrap();
        std::fs::write(
            root.join("data/themes/TestTheme/gtk-3.0/gtk.css"),
            "* { color: #123456; }",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("data/icons/TestIcons/cursors")).unwrap();
        std::fs::write(
            root.join("data/icons/TestIcons/cursors/left_ptr"),
            b"cursor fixture",
        )
        .unwrap();
        std::fs::write(
            root.join("data/icons/TestIcons/index.theme"),
            "[Icon Theme]\nName=TestIcons\nDirectories=16x16/apps\n",
        )
        .unwrap();
        let dirs = SettingsDirectories {
            home: root.join("home"),
            user_data: root.join("data"),
            user_config: root.join("config"),
            system_data: vec![],
            system_config: vec![],
            data_prefix: root.join("prefix"),
            sysconf: root.join("etc"),
        };
        Self { root, dirs }
    }
}
impl Drop for Assets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn installed_theme_icon_cursor_and_font_validation_reject_missing_or_unsafe_assets() {
    let a = Assets::new();
    let e = AppearanceExtras {
        theme: Some("TestTheme".into()),
        icons: Some("TestIcons".into()),
        ..Default::default()
    };
    e.validate_assets(&a.dirs).unwrap();
    let catalog = asset_catalog(&a.dirs);
    assert_eq!(catalog.0, vec!["TestTheme"]);
    assert_eq!(catalog.1, vec!["TestIcons"]);
    let mut bad = e.clone();
    bad.theme = Some("missing".into());
    assert!(bad.validate_assets(&a.dirs).is_err());
    for name in ["../TestTheme", "bad/name", "name\n", "."] {
        assert!(asset_name(name).is_err());
    }
    let mut p = DesktopScaleBridgeProfile::default();
    p.cursor_theme = Some("TestIcons".into());
    p.font_name = Some("Sans Bold 11".into());
    validate_profile(&p, &a.dirs).unwrap();
    p.cursor_theme = Some("missing".into());
    assert!(validate_profile(&p, &a.dirs).is_err());
}

#[test]
fn strict_private_overrides_round_trip_detect_stale_edits_and_preserve_future_data() {
    let a = Assets::new();
    let config = a.root.join("config/scale.json");
    let e = AppearanceExtras {
        antialias: Some(1),
        hint_style: Some("hintslight".into()),
        ..Default::default()
    };
    e.save(&config, &Default::default()).unwrap();
    assert_eq!(AppearanceExtras::load(&config).unwrap(), e);
    assert!(e.save(&config, &Default::default()).is_err());
    let path = AppearanceExtras::path(&config);
    let before = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"version\": 1", "\"version\": 99");
    std::fs::write(&path, &before).unwrap();
    assert!(AppearanceExtras::default().save(&config, &e).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
}

#[test]
fn rendering_overrides_reach_sdk_settings_and_reset_releases_only_their_origin() {
    let display = hexface::gdk_desktop::GdkDisplay::new(":appearance-fixture").unwrap();
    let screen =
        hexface::gdk_desktop::GdkScreen::new(&display, 0, ":appearance-fixture.0").unwrap();
    let settings = hexface::settings::SettingsRegistry::new()
        .get_for_screen(&screen)
        .unwrap();
    let e = AppearanceExtras {
        antialias: Some(1),
        hinting: Some(1),
        hint_style: Some("hintfull".into()),
        rgba: Some("rgb".into()),
        ..Default::default()
    };
    e.apply_native(&settings).unwrap();
    assert_eq!(
        settings.property("gtk-xft-antialias").unwrap(),
        SettingValue::Integer(1)
    );
    AppearanceExtras::default().apply_native(&settings).unwrap();
    assert_eq!(
        settings.property("gtk-xft-antialias").unwrap(),
        SettingValue::Integer(-1)
    );
    let mut bad = e;
    bad.rgba = Some("invalid".into());
    assert!(bad.apply_native(&settings).is_err());
    assert_eq!(
        settings.property("gtk-xft-antialias").unwrap(),
        SettingValue::Integer(-1)
    );
}

#[test]
fn decoration_translation_preserves_sides_menu_order_and_rejects_incompatible_layouts() {
    assert_eq!(
        decoration_layout("O|HMC").unwrap(),
        "icon,menu:minimize,maximize,close"
    );
    assert_eq!(
        decoration_layout("CHM|O").unwrap(),
        "close,minimize,maximize:menu,icon"
    );
    assert_eq!(
        decoration_layout("OS|HMC").unwrap(),
        "icon,menu:minimize,maximize,close"
    );
    for bad in ["O||C", "CC|", "close:", "O\n|C"] {
        assert!(decoration_layout(bad).is_err());
    }
    assert!(!valid_gtk_layout("menu:close,close"));
    assert!(valid_gtk_layout(":minimize,maximize,close"));
}

#[test]
fn gsettings_scalar_text_round_trips_quotes_unicode_and_supported_types() {
    for value in [
        V::String("a'b\\c São Paulo".into()),
        V::Bool(false),
        V::I32(-1),
        V::U32(42),
    ] {
        assert_eq!(parse_value(&format_value(&value).unwrap()).unwrap(), value);
    }
    assert!(parse_value("['unsupported']").is_err());
    assert!(format_value(&V::Double(1.0)).is_err());
}

#[test]
fn bidirectional_sync_uses_startup_xfconf_precedence_then_acknowledges_without_echo() {
    let mut r = SyncRecord::default();
    let a = V::String("A".into());
    let b = V::String("B".into());
    let c = V::String("C".into());
    assert_eq!(
        r.action(Some(&a), &b).unwrap(),
        SyncAction::ToExternal(Some(a.clone()))
    );
    r.commit(Some(a.clone()), a.clone());
    assert_eq!(r.action(Some(&a), &a).unwrap(), SyncAction::None);
    assert_eq!(
        r.action(Some(&a), &b).unwrap(),
        SyncAction::ToXfconf(b.clone())
    );
    r.commit(Some(b.clone()), b.clone());
    assert_eq!(r.action(Some(&b), &b).unwrap(), SyncAction::None);
    assert_eq!(
        r.action(Some(&c), &a).unwrap(),
        SyncAction::ToExternal(Some(c))
    );
    assert_eq!(r.action(None, &b).unwrap(), SyncAction::ToExternal(None));
    assert!(r.action(Some(&V::Bool(true)), &b).is_err());
}

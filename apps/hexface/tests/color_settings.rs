//! Module: hexface.tests.color_settings
//! Purpose: Qualify generated working metadata and catalog migration without hardware changes.
//! Created: 2026-12-08
//! Architecture: Independent samples inspect the public ICC factory and strict catalog formats.
use hexface::color::{ProfiledColor, RgbProfile};
use hexface::color_policy::*;
use hexface::surface::RgbaPixel;
#[test]
fn external_working_profile_is_valid_v4_and_matches_builtin_srgb() {
    let bytes = working_srgb_icc();
    if let Ok(path) = std::env::var("HEXFACE_COLOR_PROFILE_ARTIFACT") {
        std::fs::write(path, &bytes).unwrap();
    }
    assert!(bytes.len() < 4096);
    let p = ValidatedProfile::parse(bytes, RenderingIntent::RelativeColorimetric).unwrap();
    assert_eq!(p.profile().version_major(), 4);
    assert!(p.calibration().is_none());
    for n in [0, 1, 12, 64, 128, 188, 254, 255] {
        let conversion = p
            .profile()
            .from_color(ProfiledColor::from_pixel(
                RgbaPixel::new(n, n, n, 255),
                RgbProfile::Srgb,
            ))
            .unwrap();
        for value in conversion.channels {
            assert!(((value * 255.0).round() as i16 - i16::from(n)).abs() <= 1);
        }
    }
}
#[test]
fn version_two_migration_retains_renderer_and_disables_external_publication() {
    let c = Catalog::default();
    let mut v = c.value();
    v["version"] = 2.into();
    v["renderer"] = "gpu".into();
    v.as_object_mut().unwrap().remove("external_metadata");
    let parsed = Catalog::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(parsed.renderer, FinalBackend::Gpu);
    assert!(!parsed.external_metadata);
    assert_eq!(parsed.value()["version"], 3);
}
#[test]
fn publication_intent_requires_a_boolean_and_unknown_schema_stays_rejected() {
    let mut value = Catalog::default().value();
    value["external_metadata"] = "true".into();
    assert!(Catalog::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    value["external_metadata"] = true.into();
    value["unexpected"] = 1.into();
    assert!(Catalog::parse(&serde_json::to_vec(&value).unwrap()).is_err());
}
#[test]
fn native_color_module_is_discoverable_without_a_retained_xfce_color_launcher() {
    let root = std::env::temp_dir().join(format!("hexface-color-catalog-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("xfce4-color-settings.desktop"),"[Desktop Entry]\nType=Application\nName=Legacy Color\nExec=/usr/bin/true\nCategories=Settings;\n").unwrap();
    let c =
        hexface::settings_catalog::SettingsCatalog::load(&[root.clone()], &["Hexface".into()], &[])
            .unwrap();
    assert_eq!(
        c.modules
            .iter()
            .filter(|m| m.name == "Color Profiles")
            .count(),
        1
    );
    assert!(
        !c.modules
            .iter()
            .any(|m| m.id == "xfce4-color-settings.desktop")
    );
    let _ = std::fs::remove_dir_all(root);
}

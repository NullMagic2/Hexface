//! Module: hexface.tests.hex_desktop_wayland_capabilities
//! Purpose: Keep compiled native adapters distinct from configured intent and observed owners.
//! Created: 2026-12-11
//! Architecture: Pure manifests require no compositor, bus or host settings. Runtime samples
//! supply explicit observations; neither a live surface nor an owner name invents availability.
use hexface::hex_desktop::{
    Backend,
    capabilities::{Context, Feature, Manifest, Observation, validate_start},
};
use serde_json::Value;

fn row<'a>(manifest: &'a Value, id: &str) -> &'a Value {
    manifest["features"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
}

#[test]
fn pure_native_inventory_reports_compiled_adapters_without_probing_protocols_or_owners() {
    let manifest = Manifest::pure(Some(Backend::Wayland)).value();
    assert_eq!(manifest["backend"], "wayland");
    assert_eq!(manifest["runtime"], false);
    for id in [
        "wayland",
        "file-icons",
        "window-icons",
        "window-menu",
        "file-manager",
        "file-activation",
        "shortcuts",
        "clipboard",
        "drag-drop",
        "managed-installation",
        "fractional-scale",
        "output-color",
        "png",
        "jpeg",
        "svg",
    ] {
        let feature = row(&manifest, id);
        assert_eq!(feature["implemented"], true, "{id}");
        assert!(feature["available"].is_null(), "{id}");
        assert!(feature["owner"].is_null(), "{id}");
        assert!(
            validate_start(Some(Backend::Wayland), &[Feature::parse(id).unwrap()]).is_ok(),
            "{id}"
        );
    }
    assert_eq!(
        row(&manifest, "applications-menu")["implemented"],
        cfg!(feature = "desktop-applications-menu")
    );
    for id in [
        "x11",
        "settings",
        "media",
        "thumbnails",
        "layout-import",
        "accessible-objects",
        "atspi-bus-bridge",
        "webp",
        "thunarx-binary-plugins",
    ] {
        let feature = row(&manifest, id);
        assert_eq!(feature["implemented"], false, "{id}");
        assert_eq!(feature["enabled"], false, "{id}");
        assert_eq!(feature["available"], false, "{id}");
        assert!(
            validate_start(Some(Backend::Wayland), &[Feature::parse(id).unwrap()]).is_err(),
            "{id}"
        );
    }
    assert!(
        row(&manifest, "output-color")["authority"]
            .as_str()
            .unwrap()
            .contains("compositor-owned")
    );
    assert!(
        row(&manifest, "clipboard")["authority"]
            .as_str()
            .unwrap()
            .contains("keyboard focus")
    );
    assert!(
        !row(&manifest, "window-menu")["authority"]
            .as_str()
            .unwrap()
            .contains("X11 WM")
    );
}

#[test]
fn an_active_native_surface_does_not_establish_optional_protocol_availability() {
    let manifest = Manifest::new(Context {
        runtime: true,
        backend: Some(Backend::Wayland),
        active: Some(true),
        icon_mode: Some(2),
        applications_menu: Some(true),
        window_menu: Some(true),
        ..Default::default()
    })
    .value();
    for id in [
        "wayland",
        "file-icons",
        "fractional-scale",
        "output-color",
        "clipboard",
        "drag-drop",
        "window-menu",
        "file-manager",
        "shortcuts",
    ] {
        assert!(row(&manifest, id)["available"].is_null(), "{id}");
    }
    assert_eq!(row(&manifest, "window-icons")["enabled"], false);
    assert_eq!(row(&manifest, "window-icons")["available"], false);
}

#[test]
fn owner_presence_and_missing_optional_protocols_never_change_compiled_support() {
    let mut context = Context {
        runtime: true,
        backend: Some(Backend::Wayland),
        active: Some(true),
        icon_mode: Some(2),
        ..Default::default()
    };
    context.observations.insert(
        Feature::FileBackend,
        Observation::owner(Some(":1.90".into()), None),
    );
    context.observations.insert(
        Feature::OutputColor,
        Observation::local(
            false,
            "Color protocol was not advertised; default pixels remain unqualified",
        ),
    );
    context.observations.insert(
        Feature::Clipboard,
        Observation::local(false, "No focused current seat offer"),
    );
    let manifest = Manifest::new(context).value();
    assert_eq!(row(&manifest, "file-manager")["owner"], ":1.90");
    assert!(row(&manifest, "file-manager")["available"].is_null());
    for id in ["output-color", "clipboard"] {
        assert_eq!(row(&manifest, id)["implemented"], true);
        assert_eq!(row(&manifest, id)["available"], false);
    }
    assert!(
        validate_start(
            Some(Backend::Wayland),
            &[Feature::OutputColor, Feature::Clipboard]
        )
        .is_ok()
    );
}

#[test]
fn foreign_observations_cannot_enable_absent_native_consumers_or_disabled_modes() {
    let mut context = Context {
        runtime: true,
        backend: Some(Backend::Wayland),
        active: Some(true),
        icon_mode: Some(0),
        applications_menu: Some(false),
        ..Default::default()
    };
    for feature in [
        Feature::Settings,
        Feature::Media,
        Feature::AccessibleObjects,
        Feature::Atspi,
        Feature::FileIcons,
        Feature::ApplicationsMenu,
    ] {
        context.observations.insert(
            feature,
            Observation::local(true, "An unrelated service or adapter is active"),
        );
    }
    let manifest = Manifest::new(context).value();
    for id in [
        "settings",
        "media",
        "accessible-objects",
        "atspi-bus-bridge",
    ] {
        assert_eq!(row(&manifest, id)["implemented"], false);
        assert_eq!(row(&manifest, id)["available"], false);
    }
    for id in ["file-icons", "applications-menu"] {
        assert_eq!(row(&manifest, id)["enabled"], false);
        assert_eq!(row(&manifest, id)["available"], false);
    }
}

#[test]
fn native_inventory_and_startup_requirements_share_one_support_definition() {
    let manifest = Manifest::pure(Some(Backend::Wayland)).value();
    for record in manifest["features"].as_array().unwrap() {
        let feature = Feature::parse(record["id"].as_str().unwrap()).unwrap();
        assert_eq!(
            validate_start(Some(Backend::Wayland), &[feature]).is_ok(),
            record["implemented"] == true,
            "{}",
            feature.id()
        );
    }
}

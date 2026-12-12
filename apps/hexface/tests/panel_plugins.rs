//! Module: hexface.tests.panel_plugins
//! Purpose: Verify plugin discovery, recoverable records, ordering and deterministic clock behavior.
//! Created: 2026-12-06
//! Architecture: Filesystem fixtures use temporary roots; clock tests pass explicit Unix times
//! to the installed SDK's zone rules, without changing process time, environment or host settings.

use hexface::local_time::{CivilDate, LocaleTime};
use hexface::panel_plugins::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hexface-plugin-record-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn catalog_and_restore_repair_duplicate_ids_without_dropping_missing_modules() {
    assert_eq!(
        descriptor("clock").unwrap().availability,
        PluginAvailability::Managed
    );
    assert_eq!(
        descriptor("tasklist").unwrap().availability,
        PluginAvailability::Provided
    );
    assert_eq!(
        descriptor("systray").unwrap().availability,
        PluginAvailability::Managed
    );
    let dir = Directory::new();
    let path = dir.0.join("plugins.json");
    let unknown = json!({"future":{"keep":[1,"opaque",true]}});
    let record = json!({"version":2,"next_id":2,"initialized_outputs":["one"],"items":[
        {"id":1,"output":"one","kind":"clock","settings":{"format":"%H:%M","timezone":"local"}},
        {"id":1,"output":"one","kind":"separator","settings":{"style":"line","expand":false,"size":8}},
        {"id":2,"output":"one","kind":"future-plugin","settings":unknown}]});
    let original = serde_json::to_vec(&record).unwrap();
    std::fs::write(&path, &original).unwrap();
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    assert_eq!(
        registry
            .instances
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [1, 3, 2]
    );
    assert!(
        registry
            .diagnostics
            .iter()
            .any(|text| text.contains("Duplicate"))
    );
    assert!(
        registry
            .diagnostics
            .iter()
            .any(|text| text.contains("unavailable"))
    );
    assert_eq!(registry.instances[2].settings.value(), unknown);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        original,
        "restore must not silently rewrite the source"
    );
    let before = registry.clone();
    for _ in 0..2 {
        assert!(registry.add("one", "tasklist").is_err());
    }
    assert!(registry.add("one", "missing-plugin").is_err());
    assert_eq!(registry, before);
    registry.save(&path).unwrap();
    let restored = PanelPluginRegistry::load(&path).unwrap();
    assert_eq!(restored.instances, registry.instances);
    assert_eq!(restored.instances[2].settings.value(), unknown);
}

#[test]
fn ordered_instances_keep_identity_and_removal_survives_hotplug_and_restart() {
    let dir = Directory::new();
    let path = dir.0.join("plugins.json");
    let mut registry = PanelPluginRegistry::default();
    assert!(registry.bind_outputs(&["one".into()]).unwrap());
    let default = registry.instances[0].id;
    let separator = registry.add("one", "separator").unwrap();
    let clock = registry.add("one", "clock").unwrap();
    registry.move_by(clock, -1).unwrap();
    assert_eq!(
        registry
            .instances
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [default, clock, separator]
    );
    registry
        .configure(
            clock,
            PluginSettings::Clock(ClockSettings {
                format: "%F".into(),
                timezone: "UTC".into(),
                ..Default::default()
            }),
        )
        .unwrap();
    registry
        .configure(
            separator,
            PluginSettings::Separator(SeparatorSettings {
                style: SeparatorStyle::Transparent,
                expand: true,
                size: 32,
            }),
        )
        .unwrap();
    let before = registry.clone();
    assert!(
        registry
            .configure(separator, PluginSettings::Clock(ClockSettings::default()))
            .is_err()
    );
    assert_eq!(registry, before);
    registry
        .bind_outputs(&["one".into(), "two".into()])
        .unwrap();
    let other = registry
        .instances
        .iter()
        .find(|item| item.output == "two")
        .unwrap()
        .clone();
    registry.remove(default).unwrap();
    assert!(!registry.bind_outputs(&["one".into()]).unwrap());
    registry.save(&path).unwrap();
    let mut restored = PanelPluginRegistry::load(&path).unwrap();
    assert!(
        !restored
            .bind_outputs(&["two".into(), "one".into()])
            .unwrap()
    );
    assert!(!restored.instances.iter().any(|item| item.id == default));
    assert_eq!(
        restored
            .instances
            .iter()
            .find(|item| item.output == "two")
            .unwrap(),
        &other
    );
    let new = restored.add("one", "clock").unwrap();
    assert!(new > other.id && new > clock);
}

#[test]
fn legacy_records_migrate_once_and_rejected_changes_preserve_the_registry() {
    let dir = Directory::new();
    let path = dir.0.join("plugins.json");
    std::fs::write(
        &path,
        serde_json::to_vec(
            &json!({"version":1,"items":[{"id":7,"output":"one","kind":"separator"}]}),
        )
        .unwrap(),
    )
    .unwrap();
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    registry.bind_outputs(&["one".into()]).unwrap();
    assert_eq!(registry.instances[0].kind, "clock");
    assert_eq!(registry.instances[1].id, 7);
    registry.save(&path).unwrap();
    assert!(
        !PanelPluginRegistry::load(&path)
            .unwrap()
            .bind_outputs(&["one".into()])
            .unwrap()
    );
    while registry.instances.len() < MAX_PLUGINS {
        registry.add("one", "separator").unwrap();
    }
    let before = registry.clone();
    assert!(registry.bind_outputs(&["new-output".into()]).is_err());
    assert_eq!(registry, before);
    assert!(registry.add("one", "clock").is_err());
    assert_eq!(registry, before);
    let bytes = std::fs::read(&path).unwrap();
    let mut malformed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    malformed["unexpected"] = json!(true);
    std::fs::write(&path, serde_json::to_vec(&malformed).unwrap()).unwrap();
    assert!(PanelPluginRegistry::load(&path).is_err());
}

fn instant(year: i64, month: u32, day: u32, hour: i64, minute: i64, second: i64) -> i64 {
    const SECONDS_PER_DAY: i64 = 86_400;
    const SECONDS_PER_HOUR: i64 = 3_600;
    const SECONDS_PER_MINUTE: i64 = 60;
    CivilDate { year, month, day }.days_since_epoch() * SECONDS_PER_DAY
        + hour * SECONDS_PER_HOUR
        + minute * SECONDS_PER_MINUTE
        + second
}

#[test]
fn digital_clocks_follow_midnight_dst_folds_and_wall_clock_jumps() {
    let locale = LocaleTime::c_locale();
    let utc = ClockSettings {
        format: "%F %H:%M:%S %z".into(),
        timezone: "UTC".into(),
        ..Default::default()
    };
    assert_eq!(
        utc.format_at_with_locale(-1, &locale).unwrap(),
        "1969-12-31 23:59:59 +0000"
    );
    assert_eq!(
        utc.format_at_with_locale(0, &locale).unwrap(),
        "1970-01-01 00:00:00 +0000"
    );
    let new_york = ClockSettings {
        timezone: "America/New_York".into(),
        ..utc.clone()
    };
    assert_eq!(
        new_york
            .format_at_with_locale(instant(2024, 3, 10, 6, 59, 59), &locale)
            .unwrap(),
        "2024-03-10 01:59:59 -0500"
    );
    assert_eq!(
        new_york
            .format_at_with_locale(instant(2024, 3, 10, 7, 0, 0), &locale)
            .unwrap(),
        "2024-03-10 03:00:00 -0400"
    );
    assert_eq!(
        new_york
            .format_at_with_locale(instant(2024, 11, 3, 5, 59, 59), &locale)
            .unwrap(),
        "2024-11-03 01:59:59 -0400"
    );
    assert_eq!(
        new_york
            .format_at_with_locale(instant(2024, 11, 3, 6, 0, 0), &locale)
            .unwrap(),
        "2024-11-03 01:00:00 -0500"
    );
    let tokyo = ClockSettings {
        timezone: "Asia/Tokyo".into(),
        ..utc.clone()
    };
    assert_eq!(
        tokyo
            .format_at_with_locale(instant(2030, 1, 1, 20, 0, 0), &locale)
            .unwrap(),
        "2030-01-02 05:00:00 +0900"
    );
    let twelve = ClockSettings {
        format: "%I:%M %p".into(),
        timezone: "UTC".into(),
        ..Default::default()
    };
    assert_eq!(
        twelve.format_at_with_locale(0, &locale).unwrap(),
        "12:00 AM"
    );
    assert_eq!(
        twelve
            .format_at_with_locale(instant(1970, 1, 1, 12, 0, 0), &locale)
            .unwrap(),
        "12:00 PM"
    );
    assert_eq!(
        tokyo.date_at(instant(2030, 1, 1, 20, 0, 0)).unwrap(),
        CivilDate {
            year: 2030,
            month: 1,
            day: 2
        }
    );
}

#[test]
fn invalid_clock_preferences_and_timezone_paths_are_rejected() {
    for (format, timezone) in [
        ("%Q", "UTC"),
        ("%H%", "UTC"),
        ("%H:%M", "../etc/passwd"),
        ("%H:%M", "/etc/localtime"),
        ("%H:%M", "Not/A_Zone"),
    ] {
        assert!(
            ClockSettings {
                format: format.into(),
                timezone: timezone.into(),
                ..Default::default()
            }
            .validate()
            .is_err(),
            "{format} {timezone}"
        );
    }
    assert!(
        ClockSettings {
            format: "x".repeat(MAX_FORMAT_BYTES + 1),
            timezone: "UTC".into(),
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        ClockSettings {
            format: "%F".into(),
            timezone: "Europe/London".into(),
            ..Default::default()
        }
        .validate()
        .is_ok()
    );
}

#[test]
fn notification_indicator_is_managed_and_instances_survive_restart() {
    let kind = "notification-plugin";
    assert_eq!(
        descriptor(kind).unwrap().availability,
        PluginAvailability::Managed
    );
    assert!(hexface::native_plugins::supported(kind));
    let dir = Directory::new();
    let path = dir.0.join("plugins.json");
    let mut registry = PanelPluginRegistry::default();
    let first = registry.add("one", kind).unwrap();
    let second = registry.add("one", kind).unwrap();
    assert_ne!(first, second);
    registry.save(&path).unwrap();
    let mut loaded = PanelPluginRegistry::load(&path).unwrap();
    assert_eq!(loaded.instances, registry.instances);
    loaded.remove(first).unwrap();
    assert_eq!(loaded.instances[0].id, second);
    assert_eq!(loaded.instances[0].settings, PluginSettings::Notifications);
}

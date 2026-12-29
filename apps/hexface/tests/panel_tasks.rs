//! Module: hexface.tests.panel_tasks
//! Purpose: Check fresh task intent resolution independently of native transport.
//! Created: 2026-12-06
//! Architecture: Explicit EWMH observations cover selection and stale action decisions.
use hexface::desktop_shell::{DesktopSnapshot, DesktopTask, DesktopTaskAction as A};
use hexface::panel_tasks::*;
fn snapshot() -> DesktopSnapshot {
    DesktopSnapshot {
        tasks: vec![DesktopTask {
            window: 7,
            title: "Task".into(),
            workspace: Some(1),
            minimized: false,
        }],
        active: Some(7),
        workspace: 1,
        workspace_names: vec![],
        showing_desktop: false,
    }
}
#[test]
fn primary_click_uses_current_active_minimized_and_show_desktop_state() {
    let mut s = snapshot();
    assert_eq!(resolve(&s, 7, TaskIntent::Primary), Some(A::Minimize));
    s.tasks[0].minimized = true;
    assert_eq!(resolve(&s, 7, TaskIntent::Primary), Some(A::Activate));
    s.tasks[0].minimized = false;
    s.showing_desktop = true;
    assert_eq!(resolve(&s, 7, TaskIntent::Primary), Some(A::Activate));
    s.showing_desktop = false;
    s.active = None;
    assert_eq!(resolve(&s, 7, TaskIntent::Primary), Some(A::Activate));
}
#[test]
fn sticky_tasks_survive_workspace_changes_and_stale_or_excluded_targets_have_no_action() {
    let mut s = snapshot();
    s.workspace = 0;
    assert_eq!(resolve(&s, 7, TaskIntent::Explicit(A::Close)), None);
    s.tasks[0].workspace = None;
    assert_eq!(
        resolve(&s, 7, TaskIntent::Explicit(A::Close)),
        Some(A::Close)
    );
    s.tasks.clear();
    assert_eq!(resolve(&s, 7, TaskIntent::Primary), None);
    assert_eq!(resolve(&s, 7, TaskIntent::Explicit(A::Close)), None);
}

use std::collections::BTreeMap;
use std::time::Duration;
fn fixture() -> (DesktopSnapshot, BTreeMap<u32, TaskMetadata>) {
    let mut s = snapshot();
    s.tasks = vec![
        DesktopTask {
            window: 1,
            title: "Zulu".into(),
            workspace: Some(0),
            minimized: false,
        },
        DesktopTask {
            window: 2,
            title: "Alpha".into(),
            workspace: Some(1),
            minimized: true,
        },
        DesktopTask {
            window: 3,
            title: "Beta".into(),
            workspace: None,
            minimized: false,
        },
        DesktopTask {
            window: 4,
            title: "Delta".into(),
            workspace: Some(1),
            minimized: false,
        },
    ];
    s.workspace = 0;
    s.active = Some(1);
    let meta = [
        (
            1,
            TaskMetadata {
                application: Some("Editor".into()),
                output: Some("A".into()),
                urgent: false,
                icon: None,
            },
        ),
        (
            2,
            TaskMetadata {
                application: Some("Editor".into()),
                output: Some("B".into()),
                urgent: true,
                icon: None,
            },
        ),
        (3, TaskMetadata::default()),
        (4, TaskMetadata::default()),
    ]
    .into_iter()
    .collect();
    (s, meta)
}
fn flat(groups: Vec<TaskGroup>) -> Vec<u32> {
    groups.into_iter().flat_map(|g| g.windows).collect()
}

#[test]
fn groups_apply_workspace_monitor_urgency_and_minimized_filters_before_merging() {
    let (s, m) = fixture();
    let mut settings = TaskSettings {
        grouping: true,
        ..Default::default()
    };
    let mut model = TaskModel::default();
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [1, 3]);
    settings.include_urgent = true;
    let groups = model.build(&s, &m, &settings, "A");
    assert_eq!(groups[0].windows, [1, 2]);
    assert!(groups[0].urgent);
    settings.all_monitors = false;
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [1, 3]);
    settings.all_monitors = true;
    settings.only_minimized = true;
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [2]);
    settings.only_minimized = false;
    settings.all_workspaces = true;
    assert_eq!(
        model.build(&s, &m, &settings, "A").len(),
        3,
        "unknown apps stay separate"
    );
}

#[test]
fn every_sort_is_stable_under_stacking_changes_and_manual_order_survives_a_new_model() {
    let (mut s, m) = fixture();
    let mut settings = TaskSettings {
        grouping: false,
        all_workspaces: true,
        ..Default::default()
    };
    let mut model = TaskModel::default();
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [1, 2, 3, 4]);
    s.tasks.reverse();
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [1, 2, 3, 4]);
    settings.sort = TaskSort::Title;
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [2, 3, 4, 1]);
    settings.sort = TaskSort::ApplicationCreation;
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [1, 2, 3, 4]);
    settings.sort = TaskSort::ApplicationTitle;
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [2, 1, 3, 4]);
    settings.sort = TaskSort::Manual;
    settings.manual_order = vec![4, 1, 2, 3];
    assert_eq!(
        flat(TaskModel::default().build(&s, &m, &settings, "A")),
        [4, 1, 2, 3]
    );
    settings.manual_order.clear();
    assert!(model.move_before(4, Some(1)));
    assert!(!model.move_before(99, Some(1)));
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [4, 1, 2, 3]);
}

#[test]
fn removed_and_returned_windows_get_new_ranks_and_do_not_restore_old_manual_membership() {
    let (mut s, m) = fixture();
    let settings = TaskSettings {
        grouping: false,
        all_workspaces: true,
        ..Default::default()
    };
    let mut model = TaskModel::default();
    model.build(&s, &m, &settings, "A");
    let removed = s.tasks.remove(0);
    model.build(&s, &m, &settings, "A");
    s.tasks.push(removed);
    assert_eq!(flat(model.build(&s, &m, &settings, "A")), [2, 3, 4, 1]);
}

#[test]
fn output_assignment_uses_maximum_physical_overlap_with_stable_ties_and_no_false_overlap() {
    use hexface::geometry::PixelRect as R;
    let outputs = vec![
        ("left".into(), R::new(-640, 0, 640, 480).unwrap()),
        ("right".into(), R::new(0, 0, 640, 480).unwrap()),
        ("lower".into(), R::new(0, 480, 640, 480).unwrap()),
    ];
    assert_eq!(
        output_for_bounds(R::new(-20, 20, 100, 100).unwrap(), &outputs).as_deref(),
        Some("right")
    );
    assert_eq!(
        output_for_bounds(R::new(-50, 0, 100, 100).unwrap(), &outputs).as_deref(),
        Some("left")
    );
    assert_eq!(
        output_for_bounds(R::new(0, 500, 100, 100).unwrap(), &outputs).as_deref(),
        Some("lower")
    );
    assert_eq!(
        output_for_bounds(R::new(900, 0, 20, 20).unwrap(), &outputs),
        None
    );
}

#[test]
fn overflow_reserves_a_reachable_control_even_at_zero_space_and_bounds_large_lengths() {
    assert_eq!(overflow_visible(&[100, 100, 100], 320, 30, 5), 3);
    assert_eq!(overflow_visible(&[100, 100, 100], 240, 30, 5), 2);
    assert_eq!(overflow_visible(&[100], 1, 30, 5), 0);
    assert_eq!(overflow_visible(&[], 0, 30, 5), 0);
    assert_eq!(overflow_visible(&[u32::MAX, u32::MAX], u32::MAX, 30, 5), 0);
}

#[test]
fn cycling_respects_visible_order_endpoints_wrapping_and_missing_active_clients() {
    let ids = [5, 3, 9];
    assert_eq!(cycle_target(&ids, Some(5), true, false), Some(3));
    assert_eq!(cycle_target(&ids, Some(5), false, false), None);
    assert_eq!(cycle_target(&ids, Some(5), false, true), Some(9));
    assert_eq!(cycle_target(&ids, Some(9), true, true), Some(5));
    assert_eq!(cycle_target(&ids, None, true, true), None);
    assert_eq!(cycle_target(&[5], Some(5), true, true), None);
}

#[test]
fn drag_dwell_is_once_per_hover_and_generation_fenced_against_reorder_removal_and_menu_focus() {
    let mut d = DragDwell::default();
    let delay = Duration::from_millis(500);
    let t = Duration::from_millis;
    assert_eq!(d.observe(t(0), Some(1), 1, delay, true), None);
    assert_eq!(d.observe(t(499), Some(1), 1, delay, true), None);
    assert_eq!(d.observe(t(500), Some(1), 1, delay, true), Some(1));
    assert_eq!(d.observe(t(1000), Some(1), 1, delay, true), None);
    d.observe(t(1001), Some(2), 1, delay, true);
    assert_eq!(d.observe(t(1500), Some(2), 2, delay, true), None);
    assert_eq!(d.observe(t(1600), None, 2, delay, true), None);
    assert_eq!(d.observe(t(2000), Some(2), 2, delay, false), None);
    assert_eq!(d.observe(t(2500), Some(2), 2, delay, true), None);
    assert_eq!(d.observe(t(3000), Some(2), 2, delay, true), Some(2));
}

#[test]
fn task_settings_validate_exact_schema_ranges_and_ambiguous_manual_ids() {
    let settings = TaskSettings::default();
    assert_eq!(TaskSettings::parse(&settings.value()).unwrap(), settings);
    let mut v = settings.value();
    v["future"] = serde_json::json!(true);
    assert!(TaskSettings::parse(&v).is_err());
    let mut v = settings.value();
    v["dwell_ms"] = serde_json::json!(-1);
    assert!(TaskSettings::parse(&v).is_err());
    let mut v = settings.value();
    v["manual_order"] = serde_json::json!([1, 1]);
    assert!(TaskSettings::parse(&v).is_err());
    let mut v = settings.value();
    v["button_length"] = serde_json::json!(0);
    assert!(TaskSettings::parse(&v).is_err());
}

#[test]
fn composition_schema_one_backs_up_and_upgrades_task_preferences_through_profile_round_trip() {
    use hexface::desktop_panel::PanelItems;
    use hexface::panel_customization::PanelCustomizationStore;
    use hexface::panel_plugins::PanelPluginRegistry;
    struct Temporary(std::path::PathBuf);
    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tmp = Temporary(
        std::env::temp_dir().join(format!("hexface-task-profile-{}", std::process::id())),
    );
    std::fs::create_dir(&tmp.0).unwrap();
    let config = tmp.0.join("scales.json");
    let mut panels = PanelItems::default();
    panels.bind_panels(&["A".into()]).unwrap();
    panels.save(&PanelItems::path_for(&config)).unwrap();
    let plugins = PanelPluginRegistry::default();
    plugins
        .save(&PanelPluginRegistry::path_for(&config))
        .unwrap();
    let mut store = PanelCustomizationStore::default();
    store.synchronize(&panels, &plugins).unwrap();
    let path = PanelCustomizationStore::path_for(&config);
    store.save(&path).unwrap();
    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["version"] = serde_json::json!(1);
    old["panels"]["A"].as_object_mut().unwrap().remove("tasks");
    old["panels"]["A"]
        .as_object_mut()
        .unwrap()
        .remove("navigation");
    old["panels"]["A"]
        .as_object_mut()
        .unwrap()
        .remove("applications");
    old["panels"]["A"]
        .as_object_mut()
        .unwrap()
        .remove("launcher_settings");
    let bytes = serde_json::to_vec(&old).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut migrated = PanelCustomizationStore::load(&path).unwrap();
    assert_eq!(migrated.panels["A"].tasks, TaskSettings::default());
    migrated.panels.get_mut("A").unwrap().tasks = TaskSettings {
        grouping: true,
        all_workspaces: true,
        sort: TaskSort::Manual,
        manual_order: vec![9, 7],
        ..Default::default()
    };
    migrated.save(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("scales.panel-customization.json.pre-v5-0.bak")).unwrap(),
        bytes
    );
    let export = tmp.0.join("profile.json");
    hexface::panel_profiles::export_profile(&config, &export).unwrap();
    let other = tmp.0.join("other/scales.json");
    hexface::panel_profiles::ProfilePlan::preview(&other, &export, &["A".into()])
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&other))
            .unwrap()
            .panels["A"]
            .tasks,
        migrated.panels["A"].tasks
    );
}

#[test]
fn settings_from_before_the_stacks_get_the_new_defaults_once() {
    let chosen = TaskSettings {
        grouping: false,
        thumbnails: false,
        ..Default::default()
    };
    assert_eq!(TaskSettings::parse(&chosen.value()).unwrap(), chosen);
    let mut old = chosen.value();
    old.as_object_mut().unwrap().remove("thumbnails");
    let upgraded = TaskSettings::parse(&old).unwrap();
    assert!(upgraded.grouping && upgraded.thumbnails);
}

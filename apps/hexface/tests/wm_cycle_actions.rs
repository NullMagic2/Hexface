//! Module: hexface.tests.wm_cycle_actions
//! Purpose: Verify typed WM catalogs, capability restrictions and switcher snapshots.
//! Created: 2026-12-08
//! Architecture: Pure expectations independently check policy. Separate private native tests
//! observe focus, stack, geometry, urgency, popup pixels and exact input-grab availability.
use hexface::window_cycle::*;
use hexface::wm_actions::*;
use hexface::wm_preferences::TitleAction as T;
use hexface::workspaces::WorkspaceDirection;
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;
fn entry(id: u32, app: &str) -> CycleEntry {
    CycleEntry {
        id,
        application: app.into(),
        workspace: 0,
        hidden: false,
        skip: false,
        modal: false,
        focusable: true,
        regular: true,
        transient: false,
        recent: id as usize,
        stacking: (10 - id) as usize,
        creation: id as usize,
    }
}
fn context() -> WindowActionContext {
    WindowActionContext {
        regular: true,
        decorated: true,
        fullscreen: false,
        fixed: false,
        transient: false,
        maximized: false,
        horizontal: false,
        vertical: false,
        functions: WindowCapabilities::from_motif(&[]),
    }
}

#[test]
fn native_defaults_preserve_snap_and_workspace_keys_and_add_cycle_and_menu_actions() {
    let defaults = shortcuts(&BTreeMap::new()).unwrap();
    assert!(
        defaults.iter().any(|s| s.accelerator == "<Alt>Tab"
            && s.action == WmAction::Cycle(CycleMode::Windows, false))
    );
    assert!(
        defaults
            .iter()
            .any(|s| s.accelerator == "<Super>z" && s.action == WmAction::Picker)
    );
    assert!(
        defaults
            .iter()
            .any(|s| s.accelerator == "<Super><Shift>Left"
                && matches!(s.action, WmAction::SnapDirection(_, true)))
    );
    assert!(
        defaults
            .iter()
            .any(|s| s.accelerator == "<Control><Alt>Left"
                && matches!(s.action, WmAction::Workspace(_, false)))
    );
    assert!(WmAction::parse("cancel_key").unwrap().interactive());
}

#[test]
fn shortcut_override_disabled_entries_unknown_actions_types_and_duplicate_aliases_are_checked() {
    let mut values = BTreeMap::from([
        (
            "/xfwm4/default/<Alt>F4".into(),
            V::String("close_window_key".into()),
        ),
        ("/xfwm4/custom/override".into(), V::Bool(true)),
        (
            "/xfwm4/custom/<Control>F1".into(),
            V::String("shade_window_key".into()),
        ),
    ]);
    assert_eq!(shortcuts(&values).unwrap().len(), 1);
    values.insert("/xfwm4/custom/<Control>F1".into(), V::String(String::new()));
    assert!(shortcuts(&values).unwrap().is_empty());
    values.insert(
        "/xfwm4/custom/<Control>F1".into(),
        V::String("/bin/sh -c true".into()),
    );
    assert!(shortcuts(&values).is_err());
    values.insert(
        "/xfwm4/custom/<Control>F1".into(),
        V::String("shade_window_key".into()),
    );
    values.insert(
        "/xfwm4/custom/<Primary>F1".into(),
        V::String("close_window_key".into()),
    );
    assert!(shortcuts(&values).is_err());
    values.insert("/xfwm4/custom/override".into(), V::Bool(false));
    assert_eq!(
        shortcuts(&values).unwrap()[0].action,
        WmAction::Title(T::Close)
    );
    values.insert("/xfwm4/custom/override".into(), V::String("false".into()));
    assert!(shortcuts(&values).is_err());
}

#[test]
fn catalog_covers_window_state_tile_fill_monitor_workspace_and_interactive_families() {
    assert_eq!(
        WmAction::parse("move_window_right_key").unwrap(),
        WmAction::Workspace(WorkspaceDirection::Right, true)
    );
    assert_eq!(
        WmAction::parse("move_window_to_monitor_right_key").unwrap(),
        WmAction::Monitor(WorkspaceDirection::Right)
    );
    for name in [
        "cycle_windows_key",
        "cycle_reverse_windows_key",
        "switch_application_key",
        "switch_window_key",
        "fill_window_key",
        "fill_horiz_key",
        "fill_vert_key",
        "move_window_to_monitor_left_key",
        "move_window_right_key",
        "add_workspace_key",
        "del_active_workspace_key",
        "shade_window_key",
        "stick_window_key",
        "above_key",
        "below_key",
        "fullscreen_key",
        "tile_up_left_key",
        "tile_down_right_key",
        "workspace_64_key",
        "move_window_workspace_64_key",
        "move_window_prev_workspace_key",
        "raiselower_window_key",
        "cancel_key",
    ] {
        assert!(WmAction::parse(name).is_ok(), "{name}");
    }
    for name in [
        "workspace_0_key",
        "workspace_65_key",
        "move_window_workspace_65_key",
        "exec /bin/true",
        "unknown_key",
    ] {
        assert!(WmAction::parse(name).is_err(), "{name}");
    }
}

#[test]
fn motif_function_inversion_and_role_geometry_restrictions_drive_one_action_model() {
    let only_close = WindowCapabilities::from_motif(&[1, 32, 0]);
    assert!(only_close.close);
    assert!(
        !only_close.move_window
            && !only_close.resize
            && !only_close.maximize
            && !only_close.minimize
    );
    let except_close = WindowCapabilities::from_motif(&[1, 1 | 32, 0]);
    assert!(!except_close.close);
    assert!(except_close.resize && except_close.move_window && except_close.maximize);
    let mut c = context();
    assert!(c.allows(WmAction::Title(T::Shade)));
    c.decorated = false;
    assert!(!c.allows(WmAction::Title(T::Shade)));
    c = context();
    c.fixed = true;
    assert!(!c.allows(WmAction::Title(T::Resize)));
    assert!(!c.allows(WmAction::Title(T::Maximize)));
    assert!(c.allows(WmAction::Title(T::Close)));
    c = context();
    c.fullscreen = true;
    assert!(!c.allows(WmAction::Title(T::Move)));
    assert!(!c.allows(WmAction::Title(T::Shade)));
    assert!(c.allows(WmAction::Fullscreen));
    c = context();
    c.regular = false;
    assert!(!c.allows(WmAction::Title(T::Minimize)));
    assert!(!c.allows(WmAction::Title(T::Menu)));
    c = context();
    c.transient = true;
    assert!(!c.allows(WmAction::Above));
}

#[test]
fn cycle_filters_hidden_workspaces_skip_modal_focus_and_non_application_roles() {
    let mut entries = (1..=7).map(|n| entry(n, "App")).collect::<Vec<_>>();
    entries[1].hidden = true;
    entries[2].workspace = 1;
    entries[3].skip = true;
    entries[4].skip = true;
    entries[4].modal = true;
    entries[5].focusable = false;
    entries[6].regular = false;
    let mut prefs = CyclePreferences::default();
    prefs.hidden = false;
    assert_eq!(
        candidates(&entries, 0, Some(1), CycleMode::Windows, &prefs).unwrap(),
        [1, 5]
    );
    prefs.hidden = true;
    prefs.all_workspaces = true;
    prefs.minimum = false;
    let ids = candidates(&entries, 0, Some(1), CycleMode::Windows, &prefs).unwrap();
    assert_eq!(ids, [1, 3, 4, 5, 2]);
    entries[2].workspace = u32::MAX;
    prefs.all_workspaces = false;
    assert!(
        candidates(&entries, 0, Some(1), CycleMode::Windows, &prefs)
            .unwrap()
            .contains(&3)
    );
}

#[test]
fn application_cycles_prefer_modals_deduplicate_classes_and_limit_within_application() {
    let mut entries = vec![entry(1, "A"), entry(2, "A"), entry(3, "B"), entry(4, "B")];
    entries[3].modal = true;
    entries[3].transient = true;
    let prefs = CyclePreferences::default();
    assert_eq!(
        candidates(&entries, 0, Some(1), CycleMode::Applications, &prefs).unwrap(),
        [1, 4]
    );
    assert_eq!(
        candidates(&entries, 0, Some(1), CycleMode::WithinApplication, &prefs).unwrap(),
        [1, 2]
    );
    let mut prefs = prefs;
    prefs.applications = true;
    assert_eq!(
        candidates(&entries, 0, Some(1), CycleMode::Windows, &prefs).unwrap(),
        [1, 4]
    );
}

#[test]
fn cycle_order_rotation_minimized_ranking_invalid_inventory_and_wrap_are_deterministic() {
    let mut entries = vec![entry(1, "A"), entry(2, "B"), entry(3, "C")];
    let mut prefs = CyclePreferences::default();
    prefs.order = CycleOrder::Stacking;
    assert_eq!(
        candidates(&entries, 0, None, CycleMode::Windows, &prefs).unwrap(),
        [3, 2, 1]
    );
    prefs.order = CycleOrder::Creation;
    assert_eq!(
        candidates(&entries, 0, Some(2), CycleMode::Windows, &prefs).unwrap(),
        [2, 3, 1]
    );
    entries[0].hidden = true;
    assert_eq!(
        candidates(&entries, 0, None, CycleMode::Windows, &prefs).unwrap(),
        [2, 3, 1]
    );
    prefs.minimized_in_order = true;
    assert_eq!(
        candidates(&entries, 0, None, CycleMode::Windows, &prefs).unwrap(),
        [1, 2, 3]
    );
    assert_eq!(next_index(0, 3, true), Some(2));
    assert_eq!(next_index(2, 3, false), Some(0));
    assert_eq!(next_index(0, 0, false), None);
    entries.push(entry(1, "Duplicate"));
    assert!(candidates(&entries, 0, None, CycleMode::Windows, &prefs).is_err());
    let values = BTreeMap::from([("/general/cycle_hidden".into(), V::String("true".into()))]);
    assert!(CyclePreferences::from_values(&values).is_err());
}

#[test]
fn task_view_has_a_dedicated_shortcut_and_keeps_explicit_overrides() {
    let defaults = shortcuts(&BTreeMap::new()).unwrap();
    assert!(
        defaults
            .iter()
            .any(|b| b.accelerator == "<Super>Tab" && b.action == WmAction::TaskView)
    );
    assert!(
        defaults.iter().any(|b| b.accelerator == "<Alt>Tab"
            && b.action == WmAction::Cycle(CycleMode::Windows, false))
    );
    let custom = BTreeMap::from([
        ("/xfwm4/custom/override".to_owned(), V::Bool(true)),
        (
            "/xfwm4/custom/<Super>Tab".to_owned(),
            V::String("switch_application_key".into()),
        ),
    ]);
    assert!(
        shortcuts(&custom)
            .unwrap()
            .iter()
            .any(|b| b.accelerator == "<Super>Tab"
                && b.action == WmAction::Cycle(CycleMode::Applications, false))
    );
}

#[test]
fn miniatures_have_rounded_corners_and_only_the_selected_one_has_an_accent_edge() {
    use hexface::geometry::PixelDimensions;
    use hexface::panel_navigation::artwork::*;
    let accent = hexface::panel_navigation::verano::current().highlight();
    for (w, h) in [(58, 33), (196, 110), (293, 165)] {
        let size = PixelDimensions::new(w, h).unwrap();
        let image = landscape(size, false).unwrap();
        let selected = miniature(size, true, &image).unwrap();
        let other = miniature(size, false, &image).unwrap();
        assert_eq!(selected.pixel(0, 0).unwrap().alpha, 0);
        assert_eq!(selected.pixel(w / 2, 0), Some(accent));
        assert_ne!(other.pixel(w / 2, 0), Some(accent));
        assert_ne!(other.pixel(w / 2, 5), other.pixel(w / 2, h - 5));
    }
}

#[test]
fn shell_keys_fill_only_unbound_slots_in_the_default_xfce_catalog() {
    let mut values = BTreeMap::from([(
        "/xfwm4/default/<Alt>F4".into(),
        V::String("close_window_key".into()),
    )]);
    let normal = shortcuts(&values).unwrap();
    assert!(
        normal
            .iter()
            .any(|s| s.accelerator == "<Super>t" && s.action == WmAction::FocusPanel)
    );
    assert!(
        normal
            .iter()
            .any(|s| s.accelerator == "<Super>d" && s.action == WmAction::ShowDesktop)
    );
    values.insert(
        "/commands/custom/<Super>t".into(),
        V::String("terminal".into()),
    );
    values.insert("/xfwm4/default/<Super>d".into(), V::String(String::new()));
    for (key, reverse) in [("<Alt>Tab", false), ("<Alt><Shift>Tab", true)] {
        assert!(
            normal.iter().any(|s| s.accelerator == key
                && s.action == WmAction::Cycle(CycleMode::Windows, reverse))
        );
    }
    values.insert("/xfwm4/default/<Alt>Tab".into(), V::String(String::new()));
    values.insert(
        "/commands/custom/<Shift><Alt>Tab".into(),
        V::String("custom-switcher".into()),
    );
    assert_eq!(shortcuts(&values).unwrap().len(), 1);
    values.insert("/xfwm4/custom/override".into(), V::Bool(true));
    assert!(shortcuts(&values).unwrap().is_empty());
}

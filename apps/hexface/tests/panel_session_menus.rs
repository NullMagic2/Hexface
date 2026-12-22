//! Module: hexface.tests.panel_session_menus
//! Purpose: Verify session capability fences, directory identities and separator/window policy.
//! Created: 2026-12-07
//! Architecture: Private D-Bus mocks, temporary files and immutable desktop scenes observe policy.

mod support {
    pub mod session_fixture;
}
use hexface::desktop_bus::BusValue;
use hexface::desktop_bus::DesktopBusConnection;
use hexface::desktop_shell::{DesktopSnapshot, DesktopTask};
use hexface::panel_menus::*;
use hexface::panel_plugins::*;
use hexface::session_actions::*;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use support::session_fixture::SessionFixture;

#[test]
fn session_capabilities_are_denied_for_missing_services_denied_queries_and_inhibitors() {
    let bus = PrivateBus::new();
    let mut client = bus.connect();
    let missing = discover(&mut client, None);
    assert!(SessionAction::ALL.iter().all(|a| !missing.permits(*a)));
    let service = SessionFixture::new(&bus.address);
    let available = discover(&mut client, None);
    assert!(SessionAction::ALL.iter().all(|a| available.permits(*a)));
    {
        let mut s = service.state.lock().unwrap();
        s.deny.push("CanShutdown".into());
        s.inhibited = 4;
    }
    let denied = discover(&mut client, None);
    assert!(!denied.permits(SessionAction::Shutdown));
    assert!(!denied.permits(SessionAction::Suspend));
    assert!(denied.permits(SessionAction::Restart));
    assert!(denied.permits(SessionAction::Lock));
    service.state.lock().unwrap().inhibited = 3;
    let inhibited = discover(&mut client, None);
    assert!(!inhibited.permits(SessionAction::Logout));
    assert!(!inhibited.permits(SessionAction::SwitchUser));
    assert!(inhibited.permits(SessionAction::Suspend));
}
#[test]
fn session_dispatch_checks_confirmation_and_exact_action_arguments_without_fallback() {
    let bus = PrivateBus::new();
    let service = SessionFixture::new(&bus.address);
    let mut client = bus.connect();
    let observed = discover(&mut client, None);
    assert!(
        dispatch(
            &mut client,
            &observed,
            SessionAction::Shutdown,
            &ActionPolicy::default(),
            false
        )
        .is_err()
    );
    assert!(service.state.lock().unwrap().calls.is_empty());
    for action in SessionAction::ALL {
        dispatch(
            &mut client,
            &observed,
            action,
            &ActionPolicy::default(),
            true,
        )
        .unwrap();
    }
    let calls = &service.state.lock().unwrap().calls;
    assert_eq!(calls.len(), SessionAction::ALL.len());
    for ((method, args), action) in calls.iter().zip(SessionAction::ALL) {
        assert_eq!(method, action.method());
        assert_eq!(*args, action.arguments(true));
    }
    assert!(calls.contains(&(
        "Logout".into(),
        vec![BusValue::Bool(false), BusValue::Bool(true)]
    )));
    assert!(calls.contains(&("Suspend".into(), vec![])));
}
#[test]
fn a_wayland_login_answers_under_its_own_name() {
    let bus = PrivateBus::new();
    let service = SessionFixture::named(&bus.address, WAYLAND_SERVICE);
    let mut client = bus.connect();
    let observed = discover(&mut client, None);
    assert!(observed.permits(SessionAction::Logout));
    let policy = ActionPolicy::default();
    dispatch(&mut client, &observed, SessionAction::Logout, &policy, true).unwrap();
    assert_eq!(service.state.lock().unwrap().calls[0].0, "Logout");
}
#[test]
fn changed_session_owners_and_new_inhibitors_fence_stale_requests_and_return_failures() {
    let bus = PrivateBus::new();
    let service = SessionFixture::new(&bus.address);
    let mut client = bus.connect();
    let old = discover(&mut client, None);
    drop(service);
    let service = SessionFixture::new(&bus.address);
    assert!(
        dispatch(
            &mut client,
            &old,
            SessionAction::Restart,
            &ActionPolicy::default(),
            true
        )
        .is_err()
    );
    assert!(service.state.lock().unwrap().calls.is_empty());
    let observed = discover(&mut client, None);
    service.state.lock().unwrap().inhibited = 1;
    assert!(
        dispatch(
            &mut client,
            &observed,
            SessionAction::Logout,
            &ActionPolicy::default(),
            true
        )
        .is_err()
    );
    {
        let mut s = service.state.lock().unwrap();
        s.inhibited = 0;
        s.fail = true;
    }
    assert!(
        dispatch(
            &mut client,
            &observed,
            SessionAction::Restart,
            &ActionPolicy::default(),
            true
        )
        .unwrap_err()
        .to_string()
        .contains("Failed")
    );
    service.state.lock().unwrap().fail = false;
    dispatch(
        &mut client,
        &observed,
        SessionAction::Shutdown,
        &ActionPolicy {
            confirm: false,
            allow_save: false,
        },
        false,
    )
    .unwrap();
    assert_eq!(
        service.state.lock().unwrap().calls.last().unwrap(),
        &("Shutdown".into(), vec![BusValue::Bool(false)])
    );
}
#[test]
fn malformed_capabilities_fail_closed_and_missing_lock_helpers_are_explicit() {
    let bus = PrivateBus::new();
    let service = SessionFixture::new(&bus.address);
    service.state.lock().unwrap().malformed = true;
    let mut client = bus.connect();
    let observed = discover(&mut client, None);
    assert!(!observed.permits(SessionAction::Hibernate));
    assert!(observed.permits(SessionAction::Logout));
    assert!(find_lock_helper(&[bus.directory.clone()]).is_none());
    let helper = bus.directory.join("xflock4");
    std::fs::write(&helper, "#!/bin/sh\nexit 0\n").unwrap();
    assert!(find_lock_helper(&[bus.directory.clone()]).is_none());
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        find_lock_helper(&[bus.directory.clone()]),
        Some(helper.clone())
    );
    drop(service);
    let marker = bus.directory.join("lock-args");
    std::fs::write(
        &helper,
        format!("#!/bin/sh\nprintf '%s' \"$#\" > '{}'\n", marker.display()),
    )
    .unwrap();
    let lock = discover(&mut client, Some(helper.clone()));
    assert!(lock.permits(SessionAction::Lock));
    dispatch(
        &mut client,
        &lock,
        SessionAction::Lock,
        &ActionPolicy::default(),
        false,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "0");
    std::fs::write(&helper, "#!/bin/sh\nexit 7\n").unwrap();
    assert!(
        dispatch(
            &mut client,
            &lock,
            SessionAction::Lock,
            &ActionPolicy::default(),
            false
        )
        .is_err()
    );
    std::fs::remove_file(&helper).unwrap();
    assert!(!discover(&mut client, Some(helper)).permits(SessionAction::Lock));
}
#[test]
fn confirmation_policy_is_private_persistent_and_rejects_unknown_or_oversized_schemas() {
    let bus = PrivateBus::new();
    let path = ActionPolicy::path_for(&bus.directory.join("scales.json"));
    assert_eq!(ActionPolicy::load(&path).unwrap(), ActionPolicy::default());
    let policy = ActionPolicy {
        confirm: false,
        allow_save: true,
    };
    policy.save(&path).unwrap();
    assert_eq!(ActionPolicy::load(&path).unwrap(), policy);
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::write(&path, r#"{"version":2,"confirm":true,"allow_save":false}"#).unwrap();
    assert!(ActionPolicy::load(&path).is_err());
    std::fs::write(&path, vec![b' '; 5000]).unwrap();
    assert!(ActionPolicy::load(&path).is_err());
}
#[test]
fn directory_patterns_hidden_entries_and_symlinks_preserve_directory_first_order() {
    let bus = PrivateBus::new();
    let root = bus.directory.join("files");
    std::fs::create_dir(&root).unwrap();
    for name in ["Zulu", "alpha", ".private"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    for name in ["z.txt", "a.png", ".hidden.txt"] {
        std::fs::write(root.join(name), "hello").unwrap();
    }
    symlink(root.join("alpha"), root.join("link")).unwrap();
    symlink(root.join("missing"), root.join("broken")).unwrap();
    let mut settings = DirectorySettings {
        base: root.clone(),
        hidden: false,
        pattern: "*.txt;*.png".into(),
    };
    let list = list_directory(&root, &settings).unwrap();
    assert_eq!(
        list.entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "link", "Zulu", "a.png", "z.txt"]
    );
    settings.hidden = true;
    assert!(
        list_directory(&root, &settings)
            .unwrap()
            .entries
            .iter()
            .any(|e| e.name == ".hidden.txt")
    );
    settings.pattern.clear();
    assert!(
        list_directory(&root, &settings)
            .unwrap()
            .entries
            .iter()
            .all(|e| e.directory)
    );
    assert!(glob("a?*.txt", "aé123.txt"));
    assert!(!glob("*.txt", "a.png"));
}
#[test]
fn stale_removed_replaced_or_retargeted_files_and_changed_root_are_rejected() {
    let bus = PrivateBus::new();
    let root = bus.directory.join("files");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("one"), "1").unwrap();
    std::fs::write(root.join("two"), "2").unwrap();
    symlink(root.join("one"), root.join("link")).unwrap();
    let settings = DirectorySettings {
        base: root.clone(),
        pattern: "*".into(),
        hidden: false,
    };
    let listing = list_directory(&root, &settings).unwrap();
    let link = listing.entries.iter().find(|e| e.name == "link").unwrap();
    validate_selection(&listing.directory, link, &settings).unwrap();
    std::fs::remove_file(root.join("link")).unwrap();
    symlink(root.join("two"), root.join("link")).unwrap();
    assert!(validate_selection(&listing.directory, link, &settings).is_err());
    let entry = listing.entries.iter().find(|e| e.name == "one").unwrap();
    std::fs::remove_file(&entry.path).unwrap();
    assert!(validate_selection(&listing.directory, entry, &settings).is_err());
    std::fs::rename(&root, bus.directory.join("old")).unwrap();
    std::fs::create_dir(&root).unwrap();
    assert!(listing.directory.current().is_err());
}
#[test]
fn directory_errors_and_large_listings_are_bounded_and_invalid_preferences_fail() {
    let bus = PrivateBus::new();
    let settings = DirectorySettings {
        base: bus.directory.join("missing"),
        ..Default::default()
    };
    assert!(list_directory(&settings.base, &settings).is_err());
    let root = bus.directory.join("large");
    std::fs::create_dir(&root).unwrap();
    for i in 0..MAX_DIRECTORY_ITEMS + 8 {
        std::fs::write(root.join(format!("file-{i}")), "").unwrap();
    }
    let settings = DirectorySettings {
        base: root.clone(),
        pattern: "*".into(),
        hidden: false,
    };
    let listing = list_directory(&root, &settings).unwrap();
    assert_eq!(listing.entries.len(), MAX_DIRECTORY_ITEMS);
    assert!(listing.truncated);
    let mut invalid = settings.clone();
    invalid.base = "relative".into();
    assert!(invalid.validate().is_err());
    assert!(
        DirectorySettings::parse(
            &serde_json::json!({"base":"/","hidden":true,"pattern":"*","extra":1})
        )
        .is_err()
    );
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0)).unwrap();
    let result = list_directory(&root, &settings);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
}
fn scene() -> DesktopSnapshot {
    DesktopSnapshot {
        tasks: vec![
            DesktopTask {
                window: 1,
                title: "Current".into(),
                workspace: Some(0),
                minimized: false,
            },
            DesktopTask {
                window: 2,
                title: "Elsewhere".into(),
                workspace: Some(1),
                minimized: true,
            },
            DesktopTask {
                window: 3,
                title: "Sticky".into(),
                workspace: None,
                minimized: false,
            },
        ],
        active: Some(1),
        workspace: 0,
        workspace_names: vec!["One".into(), "Two".into()],
        showing_desktop: false,
    }
}
#[test]
fn window_menus_filter_workspaces_keep_sticky_and_urgent_and_drop_closed_members() {
    let mut scene = scene();
    let mut settings = WindowMenuSettings::default();
    let urgent = BTreeSet::new();
    assert_eq!(
        settings
            .windows(&scene, &urgent)
            .iter()
            .map(|t| t.window)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    let urgent = BTreeSet::from([2]);
    assert_eq!(settings.windows(&scene, &urgent).len(), 3);
    settings.urgent = false;
    assert_eq!(settings.windows(&scene, &urgent).len(), 2);
    settings.all_workspaces = true;
    assert_eq!(settings.windows(&scene, &urgent).len(), 3);
    scene.tasks.remove(0);
    assert!(
        !settings
            .windows(&scene, &urgent)
            .iter()
            .any(|t| t.window == 1)
    );
}
#[test]
fn new_menu_instances_round_trip_settings_and_opaque_records_without_legacy_execution() {
    let bus = PrivateBus::new();
    let path = bus.directory.join("plugins.json");
    let mut registry = PanelPluginRegistry::default();
    registry.bind_outputs(&["OUT".into()]).unwrap();
    let directory = registry.add("OUT", "directorymenu").unwrap();
    let windows = registry.add("OUT", "windowmenu").unwrap();
    registry
        .configure(
            directory,
            PluginSettings::Directory(DirectorySettings {
                base: bus.directory.clone(),
                hidden: true,
                pattern: "*.rs".into(),
            }),
        )
        .unwrap();
    registry
        .configure(
            windows,
            PluginSettings::Windows(WindowMenuSettings {
                all_workspaces: true,
                ..Default::default()
            }),
        )
        .unwrap();
    registry.save(&path).unwrap();
    assert_eq!(
        registry.instances,
        PanelPluginRegistry::load(&path).unwrap().instances
    );
    let opaque = serde_json::json!({"/plugins/plugin-1/custom":{"type":"string","value":"keep"}});
    assert_eq!(
        PluginSettings::parse("directorymenu", &opaque).unwrap(),
        PluginSettings::Unavailable(opaque)
    );
    assert!(hexface::native_plugins::supported("windowmenu"));
}
#[test]
fn separators_negotiate_row_spans_orientation_and_minimum_space_without_cross_row_inflation() {
    let separator = SeparatorSettings {
        style: SeparatorStyle::Line,
        size: 8,
        expand: true,
    };
    assert_eq!(separator.request(true, 32, 3, 1), (8, 32));
    assert_eq!(separator.request(true, 32, 3, 0), (8, 96));
    assert_eq!(separator.request(false, 32, 3, 2), (64, 8));
    assert_eq!(separator.request(false, 32, 3, 9), (96, 8));
}
#[test]
fn separator_styles_rotate_and_remain_inside_tiny_or_fractional_density_bounds() {
    for style in SeparatorStyle::ALL {
        for (w, h) in [(1, 1), (8, 32), (24, 96)] {
            let horizontal = separator_marks(style, w, h, true);
            let vertical = separator_marks(style, h, w, false);
            assert_eq!(
                horizontal
                    .iter()
                    .map(|m| [m[1], m[0], m[3], m[2]])
                    .collect::<Vec<_>>(),
                vertical
            );
            for [x, y, width, height] in horizontal {
                assert!(x >= 0.0 && y >= 0.0 && x + width <= w as f64 && y + height <= h as f64);
            }
        }
    }
    assert!(separator_marks(SeparatorStyle::Transparent, 8, 32, true).is_empty());
    assert!(separator_marks(SeparatorStyle::Dots, 8, 32, true).len() > 1);
    assert_eq!(
        hexface::ScaleFactor::new(5, 4)
            .unwrap()
            .snap_edge(8)
            .unwrap(),
        10
    );
}

static NEXT: AtomicUsize = AtomicUsize::new(0);
pub struct PrivateBus {
    pub directory: PathBuf,
    pub address: String,
    process: Child,
}
impl PrivateBus {
    pub fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-session-menus-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("bus.conf");
        std::fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",directory.display())).unwrap();
        let mut process = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            directory,
            address: address.trim().into(),
            process,
        }
    }
    pub fn connect(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
}
impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

//! Module: hexface.tests.session_manager
//! Purpose: Verify configuration admission, manager states and exact upstream bus signatures.
//! Created: 2026-12-08
//! Architecture: Independent malformed/boundary fixtures exercise policy without host services;
//! the separate native suite observes actual bus authority and emitted events.
use hexface::session_manager::*;
use hexface::xfconf::XfconfValue as V;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;

fn parsed(value: Value) -> std::io::Result<SessionConfig> {
    SessionConfig::parse(&serde_json::to_vec(&value).unwrap())
}

#[test]
fn defaults_and_supported_custom_limits_round_trip_without_activating_unimplemented_features() {
    let default = SessionConfig::default();
    assert_eq!(parsed(default.value()).unwrap(), default);
    let mut value = default.value();
    value["settings_channel"] = "hexface-session-fixture".into();
    value["limits"] = json!({"clients":2,"request_bytes":4096,"requests_per_tick":1,"poll_ms":10});
    let config = parsed(value).unwrap();
    assert_eq!(config.limits.clients, 2);
    assert_eq!(parsed(config.value()).unwrap(), config);
    assert_eq!(
        SessionConfig::path_for(std::path::Path::new("scales.json")),
        std::path::Path::new("scales.session-manager.json")
    );
}

#[test]
fn unknown_schema_backends_fields_types_and_excessive_resources_are_rejected() {
    for (key, value) in [
        ("version", json!(99)),
        ("version", json!(1.0)),
        ("backend", json!("wayland")),
        ("settings_channel", json!("bad/channel")),
        ("settings_channel", json!("")),
    ] {
        let mut config = SessionConfig::default().value();
        config[key] = value;
        assert!(parsed(config).is_err(), "{key}");
    }
    for field in ["clients", "request_bytes", "requests_per_tick", "poll_ms"] {
        for value in [json!(0), json!(-1), json!(u64::MAX), json!("2")] {
            let mut config = SessionConfig::default().value();
            config["limits"][field] = value;
            assert!(parsed(config).is_err(), "{field}");
        }
    }
    for field in ["xsmp", "autostart", "restore", "system_actions"] {
        let mut config = SessionConfig::default().value();
        config["features"][field] = true.into();
        assert_eq!(parsed(config).is_err(), field != "xsmp");
        let mut config = SessionConfig::default().value();
        config["features"][field] = 1.into();
        assert!(parsed(config).is_err());
    }
    let mut extra = SessionConfig::default().value();
    extra["unknown"] = true.into();
    assert!(parsed(extra).is_err());
    let mut missing = SessionConfig::default().value();
    missing.as_object_mut().unwrap().remove("features");
    assert!(parsed(missing).is_err());
    assert!(SessionConfig::parse(&vec![b' '; MAX_CONFIG_BYTES + 1]).is_err());
}

#[test]
fn configuration_reads_create_nothing_and_refuse_symlinks_directories_and_oversized_files() {
    let root = std::env::temp_dir().join(format!("hexface-sm-config-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let missing = root.join("missing/manager.json");
    assert_eq!(
        SessionConfig::load(&missing).unwrap(),
        SessionConfig::default()
    );
    assert!(!missing.parent().unwrap().exists());
    let file = root.join("manager.json");
    fs::write(&file, SessionConfig::default().value().to_string()).unwrap();
    let link = root.join("link.json");
    symlink(&file, &link).unwrap();
    assert!(SessionConfig::load(&link).is_err());
    assert!(SessionConfig::load(&root).is_err());
    fs::write(&file, vec![b' '; MAX_CONFIG_BYTES + 1]).unwrap();
    assert!(SessionConfig::load(&file).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn settings_defaults_locks_and_selected_types_are_admitted_without_changing_intent() {
    let mut values = BTreeMap::new();
    values.insert("/general/SessionName".into(), V::String(String::new()));
    let locks = BTreeSet::from(["/general/SessionName".into(), "/general/SaveOnExit".into()]);
    let state = SessionSettings::from_values(&values, locks.clone(), ":1.5".into()).unwrap();
    assert_eq!(state.session_name, "Default");
    assert_eq!(state.locked, locks);
    assert_eq!(state.failsafe_name, None);
    values.insert(
        "/general/SessionName".into(),
        V::String("Trabalho 日本語".into()),
    );
    values.insert("/general/SaveOnExit".into(), V::Bool(true));
    let state = SessionSettings::from_values(&values, BTreeSet::new(), ":1.5".into()).unwrap();
    assert_eq!(state.session_name, "Trabalho 日本語");
    assert!(state.booleans["/general/SaveOnExit"]);
    values.insert("/general/SaveOnExit".into(), V::I32(1));
    assert!(SessionSettings::from_values(&values, BTreeSet::new(), ":1.5".into()).is_err());
    values.remove("/general/SaveOnExit");
    values.insert("/general/SessionName".into(), V::String("bad\nname".into()));
    assert!(SessionSettings::from_values(&values, BTreeSet::new(), ":1.5".into()).is_err());
}

#[test]
fn inherited_ice_authority_is_classified_conservatively_without_implicit_takeover() {
    assert_eq!(
        InheritedManager::inspect(None).unwrap(),
        InheritedManager::Absent
    );
    assert_eq!(
        InheritedManager::inspect(Some("")).unwrap(),
        InheritedManager::Absent
    );
    let missing = format!(
        "unix/localhost:/tmp/hexface-absent-{}-ice",
        std::process::id()
    );
    assert_eq!(
        InheritedManager::inspect(Some(&missing)).unwrap(),
        InheritedManager::StaleLocalEndpoints
    );
    for value in [
        "tcp/remote:4000",
        "local/localhost:@/tmp/.ICE-unix/0",
        "malformed",
        "unix/host:relative",
    ] {
        assert_eq!(
            InheritedManager::inspect(Some(value)).unwrap(),
            InheritedManager::UnverifiedEndpoints
        );
    }
    assert!(InheritedManager::inspect(Some("bad\naddress")).is_err());
}

#[test]
fn legal_state_events_cancellation_noops_and_client_membership_preserve_order_and_bounds() {
    let limits = SessionLimits {
        clients: 2,
        ..Default::default()
    };
    let mut core = ManagerCore::new(&limits).unwrap();
    assert_eq!(core.state(), ManagerState::Startup);
    assert!(core.transition(ManagerState::Shutdown).is_err());
    assert!(core.transition(ManagerState::Startup).unwrap().is_empty());
    for state in [
        ManagerState::Idle,
        ManagerState::Checkpoint,
        ManagerState::Idle,
        ManagerState::Shutdown,
    ] {
        assert_eq!(core.transition(state).unwrap().len(), 1);
    }
    assert_eq!(
        core.transition(ManagerState::Checkpoint).unwrap(),
        vec![
            ManagerEvent::StateChanged {
                old: ManagerState::Shutdown,
                new: ManagerState::Checkpoint
            },
            ManagerEvent::ShutdownCancelled
        ]
    );
    for path in ["/org/xfce/SessionClients/b", "/org/xfce/SessionClients/a"] {
        assert_eq!(
            core.client_registered(path).unwrap(),
            vec![ManagerEvent::ClientRegistered(path.into())]
        );
    }
    assert!(
        core.client_registered("/org/xfce/SessionClients/c")
            .is_err()
    );
    assert!(
        core.client_registered("/org/xfce/SessionClients/a")
            .is_err()
    );
    assert_eq!(core.clients()[0], "/org/xfce/SessionClients/b");
    core.client_disconnected("/org/xfce/SessionClients/b")
        .unwrap();
    assert!(core.client_registered("/wrong/path").is_err());
    core.transition(ManagerState::Idle).unwrap();
    core.transition(ManagerState::Shutdown).unwrap();
    core.transition(ManagerState::ShutdownPhase2).unwrap();
    assert!(core.transition(ManagerState::Idle).is_err());
    assert_eq!(core.state() as u32, 4);
}

#[test]
fn introspection_keeps_all_frozen_method_and_signal_signatures_and_marks_unimplemented_actions() {
    let frozen: Value = serde_json::from_str(include_str!(
        "../../../reports/hexface-session-source-baseline.json"
    ))
    .unwrap();
    let xml = introspection();
    let interface = &frozen["dbus_interfaces"][0];
    for method in interface["methods"].as_array().unwrap() {
        let name = method["name"].as_str().unwrap();
        let opening = format!("<method name=\"{name}\">");
        let section = xml
            .split_once(&opening)
            .unwrap()
            .1
            .split_once("</method>")
            .unwrap()
            .0;
        for (direction, key) in [("in", "in"), ("out", "out")] {
            let prefix = format!("<arg direction=\"{direction}\" type=\"");
            let types = section
                .split(&prefix)
                .skip(1)
                .map(|part| part.split_once('"').unwrap().0)
                .collect::<String>();
            assert_eq!(types, method[key], "{name}/{direction}");
        }
        if name == "Logout" {
            assert!(section.contains("value=\"true\""));
        }
    }
    assert_eq!(xml.matches("<signal name=").count(), 3);
    for signal in interface["signals"].as_array().unwrap() {
        let opening = format!("<signal name=\"{}\">", signal["name"].as_str().unwrap());
        let section = xml
            .split_once(&opening)
            .unwrap()
            .1
            .split_once("</signal>")
            .unwrap()
            .0;
        let types = section
            .split("<arg type=\"")
            .skip(1)
            .map(|part| part.split_once('"').unwrap().0)
            .collect::<String>();
        assert_eq!(types, signal["signature"]);
    }
}

#[test]
fn kiosk_precedence_defaults_exact_users_groups_and_invalid_files_are_explicit() {
    let identity = PolicyIdentity {
        user: "alice".into(),
        groups: BTreeSet::from(["staff".into()]),
    };
    assert_eq!(
        KioskSource::parse("", "", &identity).unwrap(),
        KioskPermissions {
            shutdown: true,
            save_session: true
        }
    );
    let global =
        "[General]\nDefault=NONE\n[xfce4-session]\nShutdown=alice,%wheel\nSaveSession=%staff\n";
    assert_eq!(
        KioskSource::parse(global, "", &identity).unwrap(),
        KioskPermissions {
            shutdown: true,
            save_session: true
        }
    );
    assert_eq!(
        KioskSource::parse(global, "Shutdown=NONE\nSaveSession=bob\n", &identity).unwrap(),
        KioskPermissions {
            shutdown: false,
            save_session: false
        }
    );
    assert!(
        !KioskSource::parse("[General]\nDefault=ALL junk\n", "", &identity)
            .unwrap()
            .shutdown
    );
    assert!(
        !KioskSource::parse("[General]\nDefault=bob, alice\n", "", &identity)
            .unwrap()
            .shutdown
    );
    assert!(KioskSource::parse("broken", "", &identity).is_err());
    assert!(KioskSource::parse("[General]\nDefault=ALL\nDefault=NONE\n", "", &identity).is_err());
}

#[test]
fn version_one_configuration_migrates_without_starting_children_and_commands_are_bounded() {
    let mut old = SessionConfig::default().value();
    old["version"] = 1.into();
    old["features"].as_object_mut().unwrap().remove("agents");
    old["features"]
        .as_object_mut()
        .unwrap()
        .remove("legacy_save");
    old["features"]
        .as_object_mut()
        .unwrap()
        .remove("command_lifecycle");
    old.as_object_mut().unwrap().remove("children");
    old.as_object_mut().unwrap().remove("startup");
    let migrated = parsed(old).unwrap();
    assert!(migrated.children.is_empty());
    assert_eq!(migrated.value()["version"], CONFIG_VERSION);
    let mut value = SessionConfig::default().value();
    value["children"] =
        json!([{"program":"/bin/echo","arguments":["one space","$HOME"],"required":true}]);
    assert_eq!(
        parsed(value.clone()).unwrap().children[0].arguments,
        vec!["one space", "$HOME"]
    );
    value["children"][0]["program"] = "relative".into();
    assert!(parsed(value).is_err());
    let mut value = SessionConfig::default().value();
    value["children"] =
        json!([{"program":"/bin/echo","arguments":["bad\u{0}argument"],"required":false}]);
    assert!(parsed(value).is_err());
}

#[test]
fn environment_preserves_agent_and_argument_data_without_mutating_process_or_expanding_shell_text()
{
    use std::ffi::OsString;
    let values = BTreeMap::from([
        (OsString::from("HOME"), OsString::from("/private home")),
        ("SSH_AUTH_SOCK".into(), "/private/agent".into()),
        ("GPG_AGENT_INFO".into(), "literal:123:1".into()),
        ("UNCHANGED".into(), "$HOME;`not executed`".into()),
    ]);
    let environment = SessionEnvironment::new(values, ":42").unwrap();
    assert_eq!(
        environment.get("XDG_CONFIG_HOME").unwrap(),
        std::ffi::OsStr::new("/private home/.config")
    );
    assert_eq!(
        environment.get("SSH_AUTH_SOCK").unwrap(),
        std::ffi::OsStr::new("/private/agent")
    );
    assert_eq!(
        environment.get("XDG_CURRENT_DESKTOP").unwrap(),
        std::ffi::OsStr::new("Hexface:XFCE")
    );
    assert!(
        !environment
            .activation_values()
            .unwrap()
            .contains_key("SSH_AUTH_SOCK")
    );
    let mut command = std::process::Command::new("/bin/true");
    environment.apply(&mut command);
    assert!(
        command
            .get_envs()
            .any(|(k, v)| k == "UNCHANGED"
                && v == Some(std::ffi::OsStr::new("$HOME;`not executed`")))
    );
    let mut invalid = environment.clone();
    invalid.set("XDG_RUNTIME_DIR", "relative").unwrap();
    assert!(invalid.activation_values().is_err());
    assert!(SessionEnvironment::new(BTreeMap::new(), "invalid display").is_err());
}

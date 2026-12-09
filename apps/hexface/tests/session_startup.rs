//! Module: hexface.tests.session_startup
//! Purpose: Verify saved/failsafe selection, startup barriers and effective autostart inventory.
//! Created: 2026-12-08
//! Architecture: Independent records and temporary roots exercise decisions without a live session;
//! native tests separately observe private-bus manager publication and actual owned child processes.
use hexface::session_manager::*;
use hexface::xfconf::XfconfValue as V;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
static NEXT: AtomicUsize = AtomicUsize::new(0);
const BARRIER: Duration = Duration::from_millis(100);

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hexface-startup-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn environment(root: &Path) -> SessionEnvironment {
    SessionEnvironment::new(
        BTreeMap::<OsString, OsString>::from([
            ("HOME".into(), root.into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("LITERAL".into(), "one space;$(no shell)".into()),
        ]),
        ":42.1",
    )
    .unwrap()
}
fn settings() -> SessionSettings {
    SessionSettings::from_values(
        &BTreeMap::from([
            ("/general/SessionName".into(), V::String("Chosen".into())),
            (
                "/general/FailsafeSessionName".into(),
                V::String("Safe".into()),
            ),
        ]),
        BTreeSet::new(),
        ":fixture".into(),
    )
    .unwrap()
}
fn failsafe() -> BTreeMap<String, V> {
    BTreeMap::from([
        ("/sessions/Safe/IsFailsafe".into(), V::Bool(true)),
        ("/sessions/Safe/Count".into(), V::I32(3)),
        (
            "/sessions/Safe/Client0_Command".into(),
            V::Array(vec![V::String("/bin/true".into())]),
        ),
        ("/sessions/Safe/Client0_Priority".into(), V::I32(40)),
        (
            "/sessions/Safe/Client1_Command".into(),
            V::Array(vec![V::String("/bin/sleep".into()), V::String("2".into())]),
        ),
        ("/sessions/Safe/Client1_Priority".into(), V::I32(10)),
        ("/sessions/Safe/Client1_PerScreen".into(), V::Bool(true)),
    ])
}
fn saved() -> String {
    "[Session: Chosen]\nCount=3\nClient0_ClientId=first\nClient0_Hostname=host\nClient0_Program=fixture\nClient0_RestartCommand=/bin/echo,hello\\,world,,end,\nClient0_Priority=20\nClient0_CurrentDirectory=/tmp\nClient0_RestartStyleHint=2\nClient1_ClientId=second\nClient1_Hostname=host\nClient1_Program=fixture\nClient1_RestartCommand=/bin/true,\nClient1_Priority=20\nClient2_Program=broken\n".into()
}
fn client(id: &str, priority: u8) -> StartupClient {
    StartupClient {
        id: id.into(),
        previous_id: None,
        command: vec!["/bin/true".into()],
        priority,
        per_screen: false,
        screen: 0,
        directory: None,
        restart_hint: 0,
    }
}
fn plan() -> StartupPlan {
    StartupPlan {
        source: "fixture".into(),
        clients: vec![client("a", 10), client("b", 10), client("c", 30)],
        diagnostics: vec![],
    }
}

#[test]
fn named_saved_records_preserve_equal_priority_order_escaped_arguments_and_metadata() {
    let plan = StartupPlan::select(Some(&saved()), &settings(), &failsafe(), 2).unwrap();
    assert_eq!(plan.source, "saved:Chosen");
    assert_eq!(plan.clients.len(), 2);
    assert_eq!(plan.clients[0].previous_id.as_deref(), Some("second"));
    assert_eq!(
        plan.clients[1].command,
        vec!["/bin/echo", "hello,world", "", "end"]
    );
    assert_eq!(
        plan.clients[1].directory.as_deref(),
        Some(Path::new("/tmp"))
    );
    assert_eq!(plan.clients[1].restart_hint, 2);
    assert!(plan.diagnostics[0].contains("Client2"));
    let malformed = saved().replace("hello\\,world", "bad\\q");
    assert_eq!(
        StartupPlan::saved(&malformed, "Chosen")
            .unwrap()
            .clients
            .len(),
        1
    );
    assert!(StartupPlan::saved(&saved(), "Missing").is_err());
    assert!(StartupPlan::saved("[Session: Chosen]\nCount=99999\n", "Chosen").is_err());
    assert!(StartupPlan::saved("[Session: Chosen]\nCount=1\nCount=1\n", "Chosen").is_err());
}

#[test]
fn missing_corrupt_empty_saved_data_falls_back_to_validated_per_screen_failsafe() {
    for cache in [None, Some("broken"), Some("[Session: Chosen]\nCount=0\n")] {
        let p = StartupPlan::select(cache, &settings(), &failsafe(), 2).unwrap();
        assert_eq!(p.source, "failsafe:Safe");
        assert_eq!(
            p.clients.iter().map(|c| c.priority).collect::<Vec<_>>(),
            vec![10, 10, 40]
        );
        assert_eq!(p.clients[1].screen, 1);
        assert!(p.clients[1].per_screen);
        assert!(!p.diagnostics.is_empty());
    }
    let mut bad = failsafe();
    bad.insert("/sessions/Safe/IsFailsafe".into(), V::Bool(false));
    assert!(StartupPlan::select(None, &settings(), &bad, 1).is_err());
    bad = failsafe();
    bad.insert("/sessions/Safe/Client0_Command".into(), V::Array(vec![]));
    assert!(StartupPlan::select(None, &settings(), &bad, 1).is_err());
    bad = failsafe();
    bad.insert("/sessions/Safe/Client1_Priority".into(), V::I32(-1));
    assert!(StartupPlan::select(None, &settings(), &bad, 1).is_err());
    assert!(StartupPlan::select(None, &settings(), &failsafe(), 0).is_err());
    assert!(StartupPlan::select(None, &settings(), &failsafe(), 17).is_err());
}

#[test]
fn native_role_mapping_avoids_legacy_duplicates_and_expands_variables_without_a_shell() {
    let root = Root::new();
    let env = environment(&root.0);
    let mut p = plan();
    p.clients[0].command = vec!["xfwm4".into()];
    p.clients[1].command = vec!["/usr/bin/xfce4-panel".into()];
    p.clients[2].command = vec![
        "/bin/echo".into(),
        "${LITERAL}".into(),
        "$MISSING".into(),
        "~/file".into(),
    ];
    let mut duplicate = p.clients[0].clone();
    duplicate.id = "duplicate-wm".into();
    p.clients.push(duplicate);
    p.prepare(
        Path::new("/native/hexface"),
        Path::new("/private/scales.json"),
        &env,
        &[ChildSpec {
            program: "/native/hexface".into(),
            arguments: vec!["--panel".into()],
            required: false,
        }],
    )
    .unwrap();
    assert_eq!(p.clients.len(), 2);
    assert_eq!(
        p.clients[0].command,
        vec![
            "/native/hexface",
            "--window-manager",
            "--config",
            "/private/scales.json"
        ]
    );
    assert_eq!(p.clients[1].command[1], "one space;$(no shell)");
    assert_eq!(p.clients[1].command[2], "");
    assert_eq!(
        p.clients[1].command[3],
        root.0.join("file").to_str().unwrap()
    );
    assert_eq!(p.diagnostics.len(), 2);
    assert_eq!(
        session_cache_path(&env, ":42.1", "fixture-host").unwrap(),
        root.0.join(".cache/sessions/xfce4-session-fixture-host:42")
    );
    assert_eq!(
        session_cache_path(&env, "remote.host:2.1", "local").unwrap(),
        root.0.join(".cache/sessions/xfce4-session-remote.host:2")
    );
    assert!(session_cache_path(&env, ":1", "../bad").is_err());
}

#[test]
fn priority_barriers_require_every_member_registration_exit_or_deadline_and_complete_once() {
    let now = Instant::now();
    let mut s = StartupScheduler::new(plan(), 4, BARRIER, now).unwrap();
    let first = s.advance(now).unwrap();
    assert_eq!(first.len(), 2);
    s.spawned(first[0], Some(101), now).unwrap();
    s.spawned(first[1], Some(102), now).unwrap();
    assert!(s.advance(now).unwrap().is_empty());
    s.registered(first[1], 102, now).unwrap();
    assert!(s.advance(now).unwrap().is_empty());
    s.exited(first[0], 101).unwrap();
    let next = s.advance(now).unwrap();
    assert_eq!(next[0].index, 2);
    assert_eq!(next.len(), 1);
    s.spawned(next[0], Some(103), now).unwrap();
    assert!(
        s.advance(now + BARRIER - Duration::from_millis(1))
            .unwrap()
            .is_empty()
    );
    assert!(!s.take_complete());
    assert!(s.advance(now + BARRIER).unwrap().is_empty());
    assert_eq!(s.phase(2), Some(StartupPhase::TimedOut));
    assert!(s.take_complete());
    assert!(!s.take_complete());
    assert!(s.advance(now + BARRIER).unwrap().is_empty());
    assert!(!s.take_complete());
}

#[test]
fn stale_registration_generation_pid_clock_and_duplicate_notifications_cannot_release_barriers() {
    let now = Instant::now();
    let mut s = StartupScheduler::new(plan(), 2, BARRIER, now).unwrap();
    let first = s.advance(now).unwrap();
    s.spawned(first[0], Some(101), now).unwrap();
    s.spawned(first[1], None, now).unwrap();
    assert!(
        s.registered(
            LaunchTicket {
                generation: 1,
                index: 0
            },
            101,
            now
        )
        .is_err()
    );
    assert!(s.registered(first[0], 999, now).is_err());
    assert!(
        s.registered(
            LaunchTicket {
                generation: 2,
                index: 2
            },
            101,
            now
        )
        .is_err()
    );
    assert!(s.advance(now - Duration::from_millis(1)).is_err());
    s.registered(first[0], 101, now).unwrap();
    assert!(s.registered(first[0], 101, now).is_err());
    let next = s.advance(now).unwrap();
    assert_eq!(next.len(), 1);
    s.spawned(next[0], None, now).unwrap();
    s.advance(now).unwrap();
    assert!(s.take_complete());
    let mut late = StartupScheduler::new(plan(), 3, BARRIER, now).unwrap();
    let tickets = late.advance(now).unwrap();
    late.spawned(tickets[0], Some(201), now).unwrap();
    late.spawned(tickets[1], None, now).unwrap();
    assert!(late.registered(tickets[0], 201, now + BARRIER).is_err());
    assert_eq!(late.phase(0), Some(StartupPhase::TimedOut));
    assert_eq!(late.advance(now + BARRIER).unwrap()[0].index, 2);
    let root = Root::new();
    assert!(
        StartupExecutor::new(
            plan(),
            1,
            BARRIER,
            environment(&root.0),
            "invalid-display".into(),
            now
        )
        .is_err()
    );
    assert!(
        StartupExecutor::new(plan(), 1, BARRIER, environment(&root.0), ":999".into(), now).is_err()
    );
    let mut invalid = plan();
    invalid.clients[0].command.clear();
    assert!(StartupScheduler::new(invalid, 1, BARRIER, now).is_err());
}

#[test]
fn schema_three_startup_is_opt_in_and_older_versions_migrate_without_launch_intent() {
    let current = SessionConfig::default();
    assert!(!current.startup.enabled);
    for version in [1, 2] {
        let mut value = current.value();
        value["version"] = version.into();
        value["features"].as_object_mut().unwrap().remove("agents");
        value["features"]
            .as_object_mut()
            .unwrap()
            .remove("legacy_save");
        value["features"]
            .as_object_mut()
            .unwrap()
            .remove("command_lifecycle");
        value.as_object_mut().unwrap().remove("startup");
        if version == 1 {
            value.as_object_mut().unwrap().remove("children");
        }
        let config = SessionConfig::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(!config.startup.enabled);
        assert_eq!(config.value()["version"], CONFIG_VERSION);
    }
    for bad in [
        json!({"enabled":true,"cache_file":"relative","timeout_ms":8}),
        json!({"enabled":true,"cache_file":null,"timeout_ms":0}),
        json!({"enabled":true,"cache_file":null,"timeout_ms":60001}),
        json!({"enabled":"yes","cache_file":null,"timeout_ms":8}),
    ] {
        let mut v = current.value();
        v["startup"] = bad;
        assert!(SessionConfig::parse(&serde_json::to_vec(&v).unwrap()).is_err());
    }
    let mut v = current.value();
    v["startup"] = json!({"enabled":true,"cache_file":"/private/cache","timeout_ms":500});
    assert!(
        SessionConfig::parse(&serde_json::to_vec(&v).unwrap())
            .unwrap()
            .startup
            .enabled
    );
}

#[test]
fn autostart_eligibility_matches_desktops_override_exclusions_hooks_and_accessibility_pass() {
    let root = Root::new();
    let env = environment(&root.0);
    let desktops = vec!["Hexface".into(), "XFCE".into()];
    let cases = [
        ("", true),
        ("OnlyShowIn=xfce;\n", true),
        ("OnlyShowIn=Hexface;\n", true),
        ("OnlyShowIn=GNOME;\n", false),
        ("OnlyShowIn=GNOME;\nX-XFCE-Autostart-Override=true\n", true),
        (
            "OnlyShowIn=GNOME;\nX-XFCE-Autostart-Override=true\nNotShowIn=XFCE;\n",
            false,
        ),
        ("Hidden=true\nX-XFCE-Autostart-Override=true\n", false),
        ("Type=Link\n", false),
        ("TryExec=/bin/true\n", true),
        ("TryExec=true --ignored\n", true),
        ("TryExec=/bin/true --invalid\n", false),
        ("Terminal=ON\nStartupNotify=Yes\n", true),
        ("TryExec=missing-fixture-program\n", false),
        ("RunHook=1\n", false),
        ("RunHook=8\n", false),
        ("Hidden=yes\n", false),
        ("OnlyShowIn=XFCE\\q;\n", false),
    ];
    for (extra, expected) in cases {
        let text = format!("[Desktop Entry]\nExec=/bin/true\n{extra}");
        let e = AutostartEntry::evaluate(
            "fixture.desktop",
            root.0.join("fixture.desktop"),
            &text,
            &env,
            &desktops,
            false,
            0,
        );
        assert_eq!(e.eligible, expected, "{extra}: {}", e.reason);
    }
    let text = "[Desktop Entry]\nExec=/bin/true\nOnlyShowIn=Other;\nNotShowIn=XFCE;\n";
    assert!(
        !AutostartEntry::evaluate(
            "at-spi-fixture.desktop",
            root.0.join("at.desktop"),
            text,
            &env,
            &desktops,
            false,
            0
        )
        .eligible
    );
    assert!(
        AutostartEntry::evaluate(
            "at-spi-fixture.desktop",
            root.0.join("at.desktop"),
            text,
            &env,
            &desktops,
            true,
            0
        )
        .eligible
    );
    assert!(
        !AutostartEntry::evaluate(
            "ordinary.desktop",
            root.0.join("other.desktop"),
            text,
            &env,
            &desktops,
            true,
            0
        )
        .eligible
    );
    assert!(
        !AutostartEntry::evaluate(
            "at-spi-fixture.desktop",
            root.0.join("at.desktop"),
            "[Desktop Entry]\nExec=/bin/true\nHidden=true\n",
            &env,
            &desktops,
            true,
            0
        )
        .eligible
    );
}

#[test]
fn effective_autostarts_are_masked_by_basename_even_when_user_entry_is_invalid_or_hidden() {
    let root = Root::new();
    let env = environment(&root.0);
    let user = root.0.join("user");
    let system = root.0.join("system");
    for dir in [&user, &system] {
        fs::create_dir_all(dir.join("autostart")).unwrap();
    }
    let write = |base: &Path, name: &str, text: &str| {
        fs::write(base.join("autostart").join(name), text).unwrap()
    };
    write(
        &system,
        "masked.desktop",
        "[Desktop Entry]\nExec=/bin/true\n",
    );
    write(&user, "masked.desktop", "[Desktop Entry]\nHidden=true\n");
    write(
        &system,
        "broken.desktop",
        "[Desktop Entry]\nExec=/bin/true\n",
    );
    write(&user, "broken.desktop", "broken");
    write(
        &system,
        "kept.desktop",
        "[Desktop Entry]\nExec=/bin/echo literal\nTerminal=true\nStartupNotify=true\n",
    );
    std::os::unix::fs::symlink(
        system.join("autostart/kept.desktop"),
        user.join("autostart/link.desktop"),
    )
    .unwrap();
    let inventory = AutostartInventory::scan(
        &[user.clone(), system.clone()],
        &env,
        &["XFCE".into()],
        false,
        0,
    )
    .unwrap();
    assert_eq!(inventory.entries.len(), 4);
    assert_eq!(
        inventory
            .entries
            .iter()
            .filter(|e| e.eligible)
            .map(|e| e.basename.as_str())
            .collect::<Vec<_>>(),
        vec!["kept.desktop"]
    );
    assert!(
        inventory
            .entries
            .iter()
            .find(|e| e.basename == "masked.desktop")
            .unwrap()
            .path
            .starts_with(&user)
    );
    assert_eq!(inventory.diagnostics.len(), 2);
    let kept = inventory.entries.iter().find(|e| e.eligible).unwrap();
    assert!(kept.terminal && kept.startup_notify);
    assert_eq!(inventory.value()["execution_implemented"], true);
    let mut env = env;
    env.set(
        "XDG_CONFIG_DIRS",
        format!("{}:relative:{}", system.display(), system.display()),
    )
    .unwrap();
    assert_eq!(
        AutostartInventory::roots(&env).unwrap(),
        vec![root.0.join(".config"), system]
    );
    assert!(AutostartInventory::scan(&[PathBuf::from("relative")], &env, &[], false, 0).is_err());
}

#[test]
fn frozen_keyfile_writer_fixture_decodes_double_delimiter_and_scalar_escaping() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/session-startup-keyfile.json")).unwrap();
    let plan = StartupPlan::saved(fixture["cache"].as_str().unwrap(), "Chosen").unwrap();
    assert_eq!(
        serde_json::json!(plan.clients[0].command),
        fixture["expected_command"]
    );
    assert_eq!(
        plan.clients[0]
            .directory
            .as_ref()
            .unwrap()
            .to_str()
            .unwrap(),
        fixture["expected_directory"].as_str().unwrap()
    );
}

#[test]
fn desktop_autostart_expansion_reuses_literal_launcher_fields_and_rejects_malformed_commands() {
    let root = Root::new();
    let env = environment(&root.0);
    let path = root.0.join("name with space.desktop");
    let content = "[Desktop Entry]\nName=One Name\nIcon=one-icon\nExec=/bin/echo \"%c\" %i %k %% %f %d '$HOME;`literal`'\n";
    let entry = AutostartEntry::evaluate(
        "fixture.desktop",
        path.clone(),
        content,
        &env,
        &["XFCE".into()],
        false,
        0,
    );
    let command = entry.command(&env).unwrap();
    assert_eq!(
        &command[1..],
        &[
            "One Name",
            "--icon",
            "one-icon",
            path.to_str().unwrap(),
            "%",
            "$HOME;`literal`"
        ]
    );
    for exec in [
        "/bin/echo %Q",
        "/bin/echo %F%U",
        "/bin/echo \"unclosed",
        "/missing/autostart-program",
    ] {
        let entry = AutostartEntry::evaluate(
            "bad.desktop",
            path.clone(),
            &format!("[Desktop Entry]\nExec={exec}\n"),
            &env,
            &["XFCE".into()],
            false,
            0,
        );
        assert!(entry.command(&env).is_err(), "{exec}");
    }
    let mut isolated = env;
    isolated.set("PATH", root.0.as_os_str()).unwrap();
    let entry = AutostartEntry::evaluate(
        "terminal.desktop",
        path,
        "[Desktop Entry]\nExec=/bin/true\nTerminal=true\n",
        &isolated,
        &["XFCE".into()],
        false,
        0,
    );
    assert!(
        entry
            .command(&isolated)
            .unwrap_err()
            .to_string()
            .contains("terminal unavailable")
    );
}

#[test]
fn all_restart_styles_distinguish_live_retention_future_session_and_immediate_retry() {
    let now = Instant::now();
    for (style, expected, save) in [
        (RestartStyle::IfRunning, RestartDecision::Discard, false),
        (RestartStyle::Anyway, RestartDecision::Retain, true),
        (RestartStyle::Never, RestartDecision::Discard, false),
    ] {
        let mut policy = RestartPolicy::new(style, now);
        assert_eq!(policy.save_eligible(true), style != RestartStyle::Never);
        assert_eq!(policy.failed(now, false).unwrap(), expected);
        assert_eq!(policy.save_eligible(false), save);
    }
    let mut policy = RestartPolicy::new(RestartStyle::Immediately, now);
    let mut clock = now;
    for attempt in 1..=MAX_RESTART_ATTEMPTS {
        let RestartDecision::RetryAt(deadline) = policy.failed(clock, false).unwrap() else {
            panic!("retry {attempt} missing")
        };
        assert!(deadline > clock && deadline - clock <= Duration::from_secs(2));
        assert_eq!(policy.value()["attempts"], attempt);
        clock = deadline;
    }
    assert_eq!(
        policy.failed(clock, false).unwrap(),
        RestartDecision::Retain
    );
    assert!(policy.save_eligible(false));
    let mut spawn = RestartPolicy::new(RestartStyle::Immediately, now);
    assert_eq!(spawn.failed(now, true).unwrap(), RestartDecision::Retain);
    assert!(RestartStyle::parse(4).is_err());
}

#[test]
fn registered_stability_resets_restart_budget_while_shutdown_and_explicit_stop_suppress_restarts() {
    let now = Instant::now();
    let mut policy = RestartPolicy::new(RestartStyle::Immediately, now);
    let RestartDecision::RetryAt(next) = policy.failed(now, false).unwrap() else {
        panic!()
    };
    policy.registered(next).unwrap();
    assert!(matches!(
        policy.failed(next + RESTART_RESET, false).unwrap(),
        RestartDecision::RetryAt(_)
    ));
    assert_eq!(policy.value()["attempts"], 1);
    policy.quiesce(true);
    assert_eq!(
        policy.failed(next + RESTART_RESET, false).unwrap(),
        RestartDecision::Suppressed
    );
    policy.quiesce(false);
    policy.update(RestartStyle::Never);
    assert!(!policy.save_eligible(true));
    policy.update(RestartStyle::Immediately);
    policy.terminate();
    policy.quiesce(false);
    assert_eq!(
        policy.failed(next + RESTART_RESET, false).unwrap(),
        RestartDecision::Suppressed
    );
    assert!(!policy.save_eligible(true));
    assert!(policy.failed(now, false).is_err());
}

#[test]
fn autostart_feature_requires_explicit_startup_and_hook_mapping_excludes_non_action_operations() {
    let mut config = SessionConfig::default();
    config.features.autostart = true;
    assert!(config.validate().is_err());
    config.startup.enabled = true;
    config.validate().unwrap();
    assert_eq!(
        SessionConfig::parse(&serde_json::to_vec(&config.value()).unwrap()).unwrap(),
        config
    );
    for (operation, hook) in [
        (PolicyOperation::Logout, RunHook::Logout),
        (PolicyOperation::Shutdown, RunHook::Shutdown),
        (PolicyOperation::Restart, RunHook::Restart),
        (PolicyOperation::Suspend, RunHook::Suspend),
        (PolicyOperation::Hibernate, RunHook::Hibernate),
        (PolicyOperation::HybridSleep, RunHook::HybridSleep),
        (PolicyOperation::SwitchUser, RunHook::SwitchUser),
    ] {
        assert_eq!(RunHook::for_operation(operation).unwrap(), hook);
    }
    assert!(RunHook::for_operation(PolicyOperation::Checkpoint).is_err());
    assert!(RunHook::for_operation(PolicyOperation::Lock).is_err());
}

#[test]
fn literal_agent_environment_rejects_shell_commands_unknown_keys_duplicates_and_invalid_pid_data() {
    let result=AgentEnvironment::parse("SSH_AUTH_SOCK=/private/socket; export SSH_AUTH_SOCK;\nSSH_AGENT_PID=123; export SSH_AGENT_PID;\nGNOME_KEYRING_CONTROL='/private/control dir'\nGPG_AGENT_INFO=/private/gpg:456:1\n").unwrap();
    assert_eq!(result.values["SSH_AUTH_SOCK"], "/private/socket");
    assert_eq!(
        result.values["GNOME_KEYRING_CONTROL"],
        "/private/control dir"
    );
    for value in [
        "SSH_AGENT_PID=-1",
        "SSH_AGENT_PID=0",
        "SSH_AGENT_PID=12junk",
        "SSH_AUTH_SOCK=relative",
        "PATH=/malicious",
        "SSH_AUTH_SOCK=$(touch /tmp/must-not-run)",
        "SSH_AUTH_SOCK=/tmp/one; echo bad",
        "SSH_AGENT_PID=123\nSSH_AGENT_PID=456",
        "GPG_AGENT_INFO=/tmp/sock:123:2",
        "SSH_AUTH_SOCK=`bad`",
    ] {
        assert!(AgentEnvironment::parse(value).is_err(), "{value}");
    }
}

#[test]
fn agent_options_and_gpg_socket_discovery_are_typed_bounded_and_literal() {
    let defaults = AgentOptions::from_values(&BTreeMap::new()).unwrap();
    assert!(defaults.ssh && defaults.gpg);
    assert_eq!(defaults.ssh_kind, SshAgentKind::OpenSsh);
    let mut values = BTreeMap::from([
        ("/startup/gpg-agent/enabled".into(), V::Bool(false)),
        (
            "/startup/ssh-agent/type".into(),
            V::String("gpg-agent".into()),
        ),
    ]);
    assert_eq!(
        AgentOptions::from_values(&values).unwrap().ssh_kind,
        SshAgentKind::Gpg
    );
    values.insert(
        "/startup/ssh-agent/enabled".into(),
        V::String("true".into()),
    );
    assert!(AgentOptions::from_values(&values).is_err());
    assert_eq!(
        decode_agent_path("/private/one%20space/S.gpg-agent\n").unwrap(),
        Path::new("/private/one space/S.gpg-agent")
    );
    for path in [
        "relative",
        "/private/%zz",
        "/private/%00",
        "/one\n/two",
        "/private/%",
    ] {
        assert!(decode_agent_path(path).is_err(), "{path}");
    }
}

#[test]
fn version_four_agents_are_explicit_and_version_three_migrates_without_starting_agents() {
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.features.autostart = true;
    let mut old = config.value();
    old["version"] = 3.into();
    old["features"].as_object_mut().unwrap().remove("agents");
    old["features"]
        .as_object_mut()
        .unwrap()
        .remove("legacy_save");
    old["features"]
        .as_object_mut()
        .unwrap()
        .remove("command_lifecycle");
    let migrated = SessionConfig::parse(&serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(migrated.startup.enabled && migrated.features.autostart);
    assert!(!migrated.features.agents);
    assert_eq!(migrated.value()["version"], CONFIG_VERSION);
    config.features.agents = true;
    assert_eq!(
        SessionConfig::parse(&serde_json::to_vec(&config.value()).unwrap()).unwrap(),
        config
    );
    config.startup.enabled = false;
    assert!(config.validate().is_err());
}

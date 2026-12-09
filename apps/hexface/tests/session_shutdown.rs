//! Module: hexface.tests.session_shutdown
//! Purpose: Prove bounded generation/transport shutdown and sleep state without signalling PIDs.
//! Created: 2026-12-09
//! Architecture: Pure clocks and receipts qualify decisions; native owned-child acceptance is separate.
use hexface::session_manager::*;
use std::time::Instant;
fn token(path: &str, connection: u64) -> SaveToken {
    SaveToken {
        generation: 4,
        path: path.into(),
        transport: ClientTransport::Xsmp {
            connection,
            generation: connection,
        },
    }
}
#[test]
fn shutdown_waits_declared_grace_and_returns_only_unresolved_current_transports() {
    let now = Instant::now();
    let t = token("one", 1);
    let mut p = ShutdownProgress::new(4, EndSessionAction::Logout, vec![t.clone()], now).unwrap();
    assert!(
        p.observe(
            &[(t.path.clone(), t.transport.clone())],
            false,
            now + CLIENT_EXIT_TIMEOUT / 2
        )
        .is_empty()
    );
    assert!(!p.cleanup_ready);
    assert_eq!(
        p.observe(
            &[(t.path.clone(), t.transport)],
            false,
            now + CLIENT_EXIT_TIMEOUT
        ),
        vec!["one"]
    );
    assert!(p.cleanup_ready);
}
#[test]
fn disconnected_or_replaced_receipt_never_retires_a_new_client_generation() {
    let now = Instant::now();
    let mut p =
        ShutdownProgress::new(4, EndSessionAction::Shutdown, vec![token("same", 1)], now).unwrap();
    let new = token("same", 2);
    assert!(
        p.observe(&[(new.path, new.transport)], false, now)
            .is_empty()
    );
    assert!(p.cleanup_ready);
}
#[test]
fn owned_children_still_receive_grace_after_protocol_clients_leave() {
    let now = Instant::now();
    let mut p = ShutdownProgress::new(4, EndSessionAction::Logout, vec![], now).unwrap();
    p.observe(&[], true, now);
    assert!(!p.cleanup_ready);
    p.observe(&[], false, now + CLIENT_EXIT_TIMEOUT / 2);
    assert!(p.cleanup_ready);
}
#[test]
fn invalid_shutdown_generations_are_rejected_and_sleep_never_implies_session_end() {
    assert!(
        ShutdownProgress::new(
            5,
            EndSessionAction::Logout,
            vec![token("one", 1)],
            Instant::now()
        )
        .is_err()
    );
    assert!(
        ShutdownProgress::new(
            4,
            EndSessionAction::Logout,
            vec![token("same", 1), token("same", 2)],
            Instant::now()
        )
        .is_err()
    );
    let observation = SystemObservation {
        action: SystemAction::Suspend,
        owner: ":1.1".into(),
        capability: SystemCapability::Yes,
    };
    let mut sleep = SleepProgress {
        generation: 1,
        observation,
        deadline: Instant::now() + SLEEP_RESUME_TIMEOUT,
        entered: false,
        result: None,
    };
    sleep.signal(false);
    assert!(sleep.result.is_none());
    sleep.signal(true);
    sleep.signal(false);
    assert_eq!(sleep.result.as_deref(), Some("resumed"));
}
#[test]
fn schema_seven_requires_explicit_system_action_opt_in_and_older_true_flags_stay_disabled() {
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.features.system_actions = true;
    assert!(
        SessionConfig::parse(&serde_json::to_vec(&config.value()).unwrap())
            .unwrap()
            .features
            .system_actions
    );
    let mut old = config.value();
    old["version"] = 6.into();
    assert!(
        !SessionConfig::parse(&serde_json::to_vec(&old).unwrap())
            .unwrap()
            .features
            .system_actions
    );
}

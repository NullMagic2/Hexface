//! Module: hexface.tests.session_saving
//! Purpose: Check save receipts, inter-client barriers, interaction, cancellation and deadlines.
//! Created: 2026-12-08
//! Architecture: Pure shared-coordinator scenarios mix typed D-Bus and XSMP participants.
use hexface::session_manager::*;
use std::time::Instant;
fn xsmp(id: u64) -> ClientTransport {
    ClientTransport::Xsmp {
        connection: id,
        generation: id,
    }
}
fn dbus() -> ClientTransport {
    ClientTransport::Dbus {
        sender: ":1.1".into(),
        process: ProcessIdentity {
            pid: 1,
            uid: 1000,
            start_time: 1,
        },
    }
}
fn parameters(shutdown: bool) -> SaveParameters {
    SaveParameters {
        save_type: 2,
        shutdown,
        interaction: 2,
        fast: false,
    }
}
#[test]
fn phase_two_waits_for_every_peer_and_old_generation_cannot_finish_new_operation() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    let (first, _) = c
        .begin(
            parameters(false),
            true,
            false,
            vec![("a".into(), xsmp(1)), ("b".into(), xsmp(2))],
            now,
        )
        .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    let wait = c.phase_two(&a).unwrap();
    assert!(!wait.iter().any(|a| matches!(
        a,
        SaveAction::Send {
            signal: SaveSignal::PhaseTwo,
            ..
        }
    )));
    let release = c.done(&b, true).unwrap();
    assert!(release.contains(&SaveAction::Send {
        path: "a".into(),
        signal: SaveSignal::PhaseTwo
    }));
    let end = c.done(&a, true).unwrap();
    assert!(end.contains(&SaveAction::Finished {
        generation: first,
        shutdown: false,
        success: true,
        prepared: false,
        global: true
    }));
    let (second, _) = c
        .begin(
            parameters(false),
            true,
            false,
            vec![("a".into(), xsmp(1))],
            now,
        )
        .unwrap();
    assert!(second > first);
    assert!(c.done(&a, true).is_err());
    assert!(c.done(&c.token("a").unwrap(), true).is_ok());
}
#[test]
fn one_interaction_owner_is_granted_in_order_and_duplicate_done_does_not_advance() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(false),
        true,
        false,
        vec![("a".into(), xsmp(1)), ("b".into(), xsmp(2))],
        Instant::now(),
    )
    .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    assert!(c.interact(&a, 1).unwrap().contains(&SaveAction::Send {
        path: "a".into(),
        signal: SaveSignal::Interact
    }));
    assert!(!c.interact(&b, 1).unwrap().iter().any(|a| matches!(
        a,
        SaveAction::Send {
            signal: SaveSignal::Interact,
            ..
        }
    )));
    assert!(c.done(&a, true).is_err());
    assert!(c.interact_done(&b, false).is_err());
    assert!(
        c.interact_done(&a, false)
            .unwrap()
            .contains(&SaveAction::Send {
                path: "b".into(),
                signal: SaveSignal::Interact
            })
    );
    assert!(c.interact_done(&a, false).is_err());
    c.interact_done(&b, false).unwrap();
    c.done(&a, true).unwrap();
    c.done(&b, true).unwrap();
}
#[test]
fn shutdown_prepares_both_transports_without_terminating_and_cancel_clears_receipts() {
    let mut c = SaveCoordinator::default();
    let (generation, actions) = c
        .begin(
            parameters(true),
            true,
            false,
            vec![("x".into(), xsmp(1)), ("d".into(), dbus())],
            Instant::now(),
        )
        .unwrap();
    assert_eq!(
        actions
            .iter()
            .filter(|a| matches!(
                a,
                SaveAction::Send {
                    signal: SaveSignal::Save(_),
                    ..
                }
            ))
            .count(),
        2
    );
    let x = c.token("x").unwrap();
    let d = c.token("d").unwrap();
    c.done(&x, true).unwrap();
    let actions = c.done(&d, true).unwrap();
    assert!(actions.contains(&SaveAction::Finished {
        generation,
        shutdown: true,
        success: true,
        prepared: true,
        global: true
    }));
    assert_eq!(c.value()["operations"][0]["prepared"], true);
    assert!(c.done(&d, true).is_err());
    let cancelled = c.cancel(generation).unwrap();
    assert!(cancelled.contains(&SaveAction::Send {
        path: "x".into(),
        signal: SaveSignal::Cancelled
    }));
    assert!(c.token("x").is_none());
    assert!(c.done(&d, true).is_err());
}
#[test]
fn checkpoint_uses_dbus_snapshot_and_xsmp_callbacks_share_its_barrier() {
    let mut c = SaveCoordinator::default();
    let (_, actions) = c
        .begin(
            parameters(false),
            true,
            false,
            vec![("x".into(), xsmp(1)), ("d".into(), dbus())],
            Instant::now(),
        )
        .unwrap();
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a,SaveAction::Send{path,..}if path=="d"))
    );
    let x = c.token("x").unwrap();
    let actions = c.done(&x, true).unwrap();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, SaveAction::Finished { success: true, .. }))
    );
    assert!(c.token("d").is_none());
}
#[test]
fn timeout_disconnect_and_cancel_retire_ambiguous_wire_receipts() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(true),
        true,
        false,
        vec![("x".into(), xsmp(1)), ("d".into(), dbus())],
        now,
    )
    .unwrap();
    let old = c.token("x").unwrap();
    let actions = c.expire(now + SAVE_TIMEOUT).unwrap();
    assert!(actions.contains(&SaveAction::Retire("x".into())));
    assert!(actions.contains(&SaveAction::Retire("d".into())));
    assert!(c.done(&old, true).is_err());
    c.begin(
        parameters(false),
        true,
        false,
        vec![("x".into(), xsmp(2))],
        now,
    )
    .unwrap();
    assert!(!c.disconnected("x").unwrap().is_empty());
    assert!(c.token("x").is_none());
}
#[test]
fn illegal_callbacks_and_transport_replacement_do_not_change_active_operation() {
    let mut c = SaveCoordinator::default();
    c.begin(
        SaveParameters::initial(),
        false,
        true,
        vec![("x".into(), xsmp(1))],
        Instant::now(),
    )
    .unwrap();
    let token = c.token("x").unwrap();
    let before = c.value();
    assert!(c.interact(&token, 0).is_err());
    assert!(c.interact_done(&token, true).is_err());
    assert!(
        c.done(
            &SaveToken {
                transport: xsmp(2),
                ..token.clone()
            },
            true
        )
        .is_err()
    );
    assert_eq!(c.value(), before);
    c.done(&token, false).unwrap();
    assert!(c.done(&token, true).is_err());
}
#[test]
fn independent_initial_saves_coexist_but_global_overlap_and_bad_parameters_are_rejected() {
    let mut c = SaveCoordinator::default();
    let now = Instant::now();
    for id in 1..=2 {
        c.begin(
            SaveParameters::initial(),
            false,
            true,
            vec![(id.to_string(), xsmp(id))],
            now,
        )
        .unwrap();
    }
    let before = c.value();
    assert!(
        c.begin(parameters(false), true, false, vec![], now)
            .is_err()
    );
    assert!(
        c.begin(
            SaveParameters {
                save_type: 3,
                ..parameters(false)
            },
            false,
            false,
            vec![],
            now
        )
        .is_err()
    );
    assert_eq!(c.value(), before);
}
#[test]
fn interaction_cancellation_abandons_shutdown_without_completing_any_new_generation() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(true),
        true,
        false,
        vec![("x".into(), xsmp(1)), ("d".into(), dbus())],
        Instant::now(),
    )
    .unwrap();
    let token = c.token("x").unwrap();
    c.interact(&token, 1).unwrap();
    let actions = c.interact_done(&token, true).unwrap();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, SaveAction::Retire(_)))
    );
    assert!(c.token("x").is_some());
    assert!(c.phase_two(&token).is_err());
    assert!(
        c.begin(parameters(false), true, false, vec![], Instant::now())
            .is_err()
    );
    c.done(&token, true).unwrap();
    assert!(c.token("x").is_none());
}

#[test]
fn external_legacy_barrier_prevents_preparation_and_failure_cancels_without_end_session() {
    let mut c = SaveCoordinator::default();
    let now = Instant::now();
    let (generation, _) = c
        .begin_with_external(
            parameters(true),
            true,
            false,
            vec![("d".into(), dbus())],
            now,
            true,
        )
        .unwrap();
    let token = c.token("d").unwrap();
    let actions = c.response(&token, true, "").unwrap();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, SaveAction::Finished { prepared: true, .. }))
    );
    assert!(c.commit_end(generation, now).is_err());
    assert!(c.external_ready(generation + 1, true).is_err());
    let actions = c.external_ready(generation, false).unwrap();
    assert!(actions.contains(&SaveAction::Send {
        path: "d".into(),
        signal: SaveSignal::Cancelled
    }));
    assert!(!actions.iter().any(|action| matches!(
        action,
        SaveAction::Send {
            signal: SaveSignal::EndSession | SaveSignal::Stop,
            ..
        }
    )));
}

#[test]
fn refused_query_retains_reason_and_cancels_without_waiting_for_other_clients() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(true),
        true,
        false,
        vec![("a".into(), dbus()), ("b".into(), xsmp(2))],
        Instant::now(),
    )
    .unwrap();
    let token = c.token("a").unwrap();
    let actions = c
        .response(&token, false, "document remains unsaved")
        .unwrap();
    assert_eq!(
        c.value()["last_failure"]["reason"],
        "document remains unsaved"
    );
    assert!(actions.contains(&SaveAction::Send {
        path: "b".into(),
        signal: SaveSignal::Cancelled
    }));
    assert!(c.token("a").is_none());
    assert!(!actions.iter().any(|action| matches!(
        action,
        SaveAction::Send {
            signal: SaveSignal::EndSession | SaveSignal::Stop,
            ..
        }
    )));
}

#[test]
fn end_session_requires_prepared_commit_and_all_current_responses_before_stop() {
    let mut c = SaveCoordinator::default();
    let now = Instant::now();
    let mut other = dbus();
    if let ClientTransport::Dbus { sender, .. } = &mut other {
        *sender = ":1.2".into();
    }
    let (generation, _) = c
        .begin(
            parameters(true),
            true,
            false,
            vec![("a".into(), dbus()), ("b".into(), other)],
            now,
        )
        .unwrap();
    assert!(c.commit_end(generation, now).is_err());
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.response(&a, true, "").unwrap();
    assert!(c.response(&a, true, "duplicate query").is_err());
    c.response(&b, true, "").unwrap();
    let committed = c.commit_end(generation, now).unwrap();
    assert_eq!(
        committed
            .iter()
            .filter(|action| matches!(
                action,
                SaveAction::Send {
                    signal: SaveSignal::EndSession,
                    ..
                }
            ))
            .count(),
        2
    );
    assert!(c.commit_end(generation, now).is_err());
    let first = c.response(&a, true, "").unwrap();
    assert!(!first.iter().any(|action| matches!(
        action,
        SaveAction::Send {
            signal: SaveSignal::Stop,
            ..
        }
    )));
    let last = c.response(&b, true, "").unwrap();
    assert_eq!(
        last.iter()
            .filter(|action| matches!(
                action,
                SaveAction::Send {
                    signal: SaveSignal::Stop,
                    ..
                }
            ))
            .count(),
        2
    );
    assert!(c.response(&b, true, "duplicate end").is_err());
    assert!(c.cancel(generation).is_err());
    assert!(c.expire(now + SAVE_TIMEOUT).unwrap().is_empty());
}

#[test]
fn end_refusal_and_end_timeout_never_send_stop_to_an_unsaved_client() {
    for refused in [false, true] {
        let mut c = SaveCoordinator::default();
        let now = Instant::now();
        let (generation, _) = c
            .begin(
                parameters(true),
                true,
                false,
                vec![("a".into(), dbus())],
                now,
            )
            .unwrap();
        let token = c.token("a").unwrap();
        c.response(&token, true, "").unwrap();
        c.commit_end(generation, now).unwrap();
        let actions = if refused {
            c.response(&token, false, "not saved").unwrap()
        } else {
            c.expire(now + SAVE_TIMEOUT).unwrap()
        };
        assert!(actions.contains(&SaveAction::Send {
            path: "a".into(),
            signal: SaveSignal::Cancelled
        }));
        assert!(!actions.iter().any(|action| matches!(
            action,
            SaveAction::Send {
                signal: SaveSignal::Stop,
                ..
            }
        )));
        assert!(c.response(&token, true, "late").is_err());
    }
}

#[test]
fn successful_end_response_followed_by_sdk_unregister_does_not_cancel_other_clients() {
    let mut c = SaveCoordinator::default();
    let now = Instant::now();
    let mut b = dbus();
    if let ClientTransport::Dbus { sender, .. } = &mut b {
        *sender = ":1.2".into();
    }
    let (generation, _) = c
        .begin(
            parameters(true),
            true,
            false,
            vec![("a".into(), dbus()), ("b".into(), b)],
            now,
        )
        .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.response(&a, true, "").unwrap();
    c.response(&b, true, "").unwrap();
    c.commit_end(generation, now).unwrap();
    c.response(&a, true, "").unwrap();
    assert!(c.disconnected("a").unwrap().is_empty());
    let stop = c.response(&b, true, "").unwrap();
    assert_eq!(
        stop.iter()
            .filter(|action| matches!(
                action,
                SaveAction::Send {
                    signal: SaveSignal::Stop,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(c.disconnected("b").unwrap().is_empty());
}

#[test]
fn end_response_rejects_foreign_tokens_and_oversized_reason_without_state_mutation() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(true),
        true,
        false,
        vec![("a".into(), dbus())],
        Instant::now(),
    )
    .unwrap();
    let token = c.token("a").unwrap();
    let before = c.value();
    assert!(
        c.response(
            &SaveToken {
                transport: xsmp(1),
                ..token.clone()
            },
            true,
            ""
        )
        .is_err()
    );
    assert!(c.response(&token, false, &"x".repeat(4097)).is_err());
    assert_eq!(before, c.value());
}

#[test]
fn checkpoint_target_freezes_named_or_current_identity_and_rejects_unbounded_names() {
    let current = CheckpointTarget::new("", "Current", 7).unwrap();
    assert_eq!(current.name, "Current");
    assert!(!current.explicit);
    let named = CheckpointTarget::new("Work", "Current", 8).unwrap();
    assert_eq!(named.name, "Work");
    assert!(named.explicit);
    assert_eq!(named.policy_revision, 8);
    for invalid in ["\n", "bad\0name", &"x".repeat(MAX_NAME_BYTES + 1)] {
        assert!(CheckpointTarget::new(invalid, "Current", 1).is_err());
    }
    assert!(CheckpointTarget::new("", "", 1).is_err());
}

#[test]
fn hung_checkpoint_peer_does_not_discard_successful_or_waiting_phase_two_peers() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    let (generation, _) = c
        .begin(
            parameters(false),
            true,
            false,
            vec![
                ("saved".into(), xsmp(1)),
                ("phase-two".into(), xsmp(2)),
                ("hung".into(), xsmp(3)),
                ("gone".into(), xsmp(4)),
            ],
            now,
        )
        .unwrap();
    let saved = c.token("saved").unwrap();
    let second = c.token("phase-two").unwrap();
    let hung = c.token("hung").unwrap();
    c.done_at(&saved, true, now).unwrap();
    c.phase_two_at(&second, now).unwrap();
    assert!(c.disconnected("gone").unwrap().is_empty());
    let actions = c.expire(now + SAVE_TIMEOUT).unwrap();
    assert!(actions.contains(&SaveAction::Retire("hung".into())));
    assert!(actions.contains(&SaveAction::Send {
        path: "phase-two".into(),
        signal: SaveSignal::PhaseTwo
    }));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, SaveAction::Finished { .. }))
    );
    assert!(c.done_at(&hung, true, now + SAVE_TIMEOUT).is_err());
    assert!(c.done_at(&saved, true, now + SAVE_TIMEOUT).is_err());
    let actions = c
        .done_at(&second, true, now + SAVE_TIMEOUT + SAVE_TIMEOUT / 2)
        .unwrap();
    assert_eq!(
        actions
            .iter()
            .filter(|a| matches!(a, SaveAction::Finished { .. }))
            .count(),
        1
    );
    assert!(actions.contains(&SaveAction::Finished {
        generation,
        shutdown: false,
        success: false,
        prepared: false,
        global: true
    }));
    assert!(c.saved_successfully(generation, "saved"));
    assert!(c.saved_successfully(generation, "phase-two"));
    assert!(!c.saved_successfully(generation, "hung"));
    assert!(c.expire(now + SAVE_RECOVERY_TIMEOUT).unwrap().is_empty());
}

#[test]
fn phase_two_gets_a_new_response_window_and_successful_clients_have_no_timer() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(false),
        true,
        false,
        vec![("a".into(), xsmp(1)), ("b".into(), xsmp(2))],
        now,
    )
    .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.phase_two_at(&a, now).unwrap();
    let released = now + SAVE_TIMEOUT / 2;
    c.done_at(&b, true, released).unwrap();
    assert!(c.expire(now + SAVE_TIMEOUT).unwrap().is_empty());
    let expired = c.expire(released + SAVE_TIMEOUT).unwrap();
    assert!(expired.contains(&SaveAction::Retire("a".into())));
    assert!(!expired.contains(&SaveAction::Retire("b".into())));
    assert_eq!(
        expired
            .iter()
            .filter(|a| matches!(a, SaveAction::Finished { .. }))
            .count(),
        1
    );
    assert!(c.expire(now + SAVE_RECOVERY_TIMEOUT).unwrap().is_empty());
}

#[test]
fn interaction_suspends_response_timers_and_resumption_gets_a_full_response_window() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(false),
        true,
        false,
        vec![("a".into(), xsmp(1)), ("b".into(), xsmp(2))],
        now,
    )
    .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.interact(&b, 1).unwrap();
    c.interact(&a, 1).unwrap();
    assert!(c.expire(now + SAVE_TIMEOUT).unwrap().is_empty());
    let resumed = now + SAVE_TIMEOUT + SAVE_TIMEOUT / 2;
    let grant = c.interact_done_at(&b, false, resumed).unwrap();
    assert!(grant.contains(&SaveAction::Send {
        path: "a".into(),
        signal: SaveSignal::Interact
    }));
    assert!(c.expire(resumed + SAVE_TIMEOUT / 2).unwrap().is_empty());
    c.done_at(&b, true, resumed + SAVE_TIMEOUT / 2).unwrap();
    c.interact_done_at(&a, false, resumed + SAVE_TIMEOUT / 2)
        .unwrap();
    c.done_at(&a, true, resumed + SAVE_TIMEOUT / 2).unwrap();
    assert!(c.expire(now + SAVE_RECOVERY_TIMEOUT).unwrap().is_empty());
}

#[test]
fn vanished_checkpoint_interactor_releases_next_waiter_without_cancelling_its_save() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(false),
        true,
        false,
        vec![("a".into(), xsmp(1)), ("b".into(), xsmp(2))],
        Instant::now(),
    )
    .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.interact(&b, 1).unwrap();
    c.interact(&a, 1).unwrap();
    let actions = c.disconnected("b").unwrap();
    assert!(actions.contains(&SaveAction::Send {
        path: "a".into(),
        signal: SaveSignal::Interact
    }));
    assert!(c.interact_done(&b, true).is_err());
    c.interact_done(&a, false).unwrap();
    assert!(
        c.done(&a, true)
            .unwrap()
            .iter()
            .any(|a| matches!(a, SaveAction::Finished { success: false, .. }))
    );
}

#[test]
fn reversed_interaction_cancellation_fans_out_once_and_old_cancel_cannot_reach_next_save() {
    let mut c = SaveCoordinator::default();
    c.begin(
        parameters(true),
        true,
        false,
        vec![
            ("a".into(), xsmp(1)),
            ("b".into(), xsmp(2)),
            ("d".into(), dbus()),
        ],
        Instant::now(),
    )
    .unwrap();
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    let d = c.token("d").unwrap();
    c.interact(&b, 1).unwrap();
    c.interact(&a, 1).unwrap();
    c.response(&d, true, "").unwrap();
    let actions = c.interact_done(&b, true).unwrap();
    for path in ["a", "b", "d"] {
        assert_eq!(
            actions
                .iter()
                .filter(
                    |a| matches!(a,SaveAction::Send{path:p,signal:SaveSignal::Cancelled}if p==path)
                )
                .count(),
            1
        );
    }
    assert!(!actions.iter().any(|a| matches!(
        a,
        SaveAction::Send {
            signal: SaveSignal::Interact,
            ..
        }
    )));
    assert!(c.interact_done(&b, true).is_err());
    c.done(&a, true).unwrap();
    c.done(&b, true).unwrap();
    c.begin(
        parameters(false),
        true,
        false,
        vec![("a".into(), xsmp(1))],
        Instant::now(),
    )
    .unwrap();
    let before = c.value();
    assert!(c.interact_done(&b, true).is_err());
    assert_eq!(c.value(), before);
}

#[test]
fn hard_recovery_ceiling_bounds_interaction_and_removes_expired_waiters_before_granting() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    for (path, id) in [("a", 1), ("b", 2)] {
        c.begin(
            parameters(false),
            false,
            false,
            vec![(path.into(), xsmp(id))],
            now,
        )
        .unwrap();
    }
    let a = c.token("a").unwrap();
    let b = c.token("b").unwrap();
    c.interact(&a, 1).unwrap();
    c.interact(&b, 1).unwrap();
    let actions = c.expire(now + SAVE_RECOVERY_TIMEOUT).unwrap();
    assert!(!actions.iter().any(|a| matches!(
        a,
        SaveAction::Send {
            signal: SaveSignal::Interact,
            ..
        }
    )));
    assert_eq!(
        actions
            .iter()
            .filter(|a| matches!(a, SaveAction::Retire(_)))
            .count(),
        2
    );
    assert_eq!(c.value()["draining"], serde_json::json!([]));
    assert_eq!(c.value()["operations"], serde_json::json!([]));
}

#[test]
fn expired_callbacks_and_disallowed_interaction_are_atomic() {
    let now = Instant::now();
    let mut c = SaveCoordinator::default();
    let mut p = parameters(false);
    p.interaction = 1;
    c.begin(p, true, false, vec![("a".into(), xsmp(1))], now)
        .unwrap();
    let a = c.token("a").unwrap();
    let before = c.value();
    assert!(c.interact(&a, 1).is_err());
    assert_eq!(c.value(), before);
    assert!(c.done_at(&a, true, now + SAVE_TIMEOUT).is_err());
    assert!(c.phase_two_at(&a, now + SAVE_TIMEOUT).is_err());
    assert_eq!(c.value(), before);
    c.interact(&a, 0).unwrap();
    let before = c.value();
    assert!(c.interact_done(&a, true).is_err());
    assert_eq!(c.value(), before);
    c.interact_done(&a, false).unwrap();
    c.done(&a, true).unwrap();
    let mut fast = parameters(false);
    fast.fast = true;
    c.begin(fast, true, false, vec![("a".into(), xsmp(1))], now)
        .unwrap();
    assert!(c.interact(&c.token("a").unwrap(), 0).is_err());
}

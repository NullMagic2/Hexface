//! Module: hexface.tests.session_end_session
//! Purpose: Check caller-owned inhibitors and generation-qualified end-session decisions.
//! Created: 2026-12-09
//! Architecture: Pure models receive explicit policy observations and clocks; no process/OS action runs.
use hexface::session_manager::*;
use serde_json::json;
use std::io;
use std::time::Instant;

fn decision(revision: u64, save: bool) -> PolicyDecision {
    PolicyDecision {
        revision,
        session_name: format!("Session {revision}"),
        save_session: save,
        lock_before_sleep: false,
    }
}

#[test]
fn all_inhibitor_flag_combinations_preserve_metadata_and_use_any_matching_bit() {
    for flags in 1..=INHIBIT_FLAGS {
        let mut registry = InhibitorRegistry::new().unwrap();
        let cookie = registry
            .inhibit(":1.10", "fixture.app", 123, "Unsaved document", flags)
            .unwrap();
        assert_ne!(cookie, 0);
        let value = registry.value();
        assert_eq!(value["leases"][0]["app_id"], "fixture.app");
        assert_eq!(value["leases"][0]["toplevel_xid"], 123);
        assert_eq!(value["leases"][0]["reason"], "Unsaved document");
        for query in 0..=INHIBIT_FLAGS {
            assert_eq!(registry.is_inhibited(query).unwrap(), flags & query != 0);
        }
        registry.uninhibit(":1.10", cookie).unwrap();
        assert!(!registry.is_inhibited(INHIBIT_FLAGS).unwrap());
    }
}

#[test]
fn foreign_unknown_and_invalid_inhibitor_requests_are_atomic() {
    let mut registry = InhibitorRegistry::new().unwrap();
    let cookie = registry
        .inhibit(":1.10", "", 0, "", INHIBIT_LOGOUT)
        .unwrap();
    let before = registry.value();
    assert_eq!(
        registry.uninhibit(":1.11", cookie).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        registry.uninhibit(":1.10", 0).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    for flags in [0, INHIBIT_FLAGS + 1, u32::MAX] {
        assert!(
            registry
                .inhibit(":1.10", "fixture", 0, "reason", flags)
                .is_err()
        );
    }
    assert!(
        registry
            .inhibit("well.known", "fixture", 0, "reason", INHIBIT_LOGOUT)
            .is_err()
    );
    assert!(
        registry
            .inhibit(
                ":1.10",
                &"a".repeat(MAX_NAME_BYTES + 1),
                0,
                "reason",
                INHIBIT_LOGOUT
            )
            .is_err()
    );
    assert!(
        registry
            .inhibit(
                ":1.10",
                "fixture",
                0,
                &"x".repeat(MAX_INHIBITOR_REASON_BYTES + 1),
                INHIBIT_LOGOUT
            )
            .is_err()
    );
    assert!(registry.is_inhibited(INHIBIT_FLAGS + 1).is_err());
    assert_eq!(registry.value(), before);
}

#[test]
fn owner_death_releases_only_its_leases_and_cookies_are_not_reused() {
    let mut registry = InhibitorRegistry::new().unwrap();
    let first = registry
        .inhibit(":1.1", "a", 0, "one", INHIBIT_LOGOUT)
        .unwrap();
    let second = registry
        .inhibit(":1.1", "a", 0, "two", INHIBIT_IDLE)
        .unwrap();
    let other = registry
        .inhibit(":1.2", "b", 0, "three", INHIBIT_SUSPEND)
        .unwrap();
    assert_eq!(registry.owner_gone(":1.1"), 2);
    assert_eq!(registry.owner_gone(":1.1"), 0);
    assert!(!registry.is_inhibited(INHIBIT_LOGOUT).unwrap());
    assert!(registry.is_inhibited(INHIBIT_SUSPEND).unwrap());
    let later = registry
        .inhibit(":1.1", "a", 0, "new", INHIBIT_LOGOUT)
        .unwrap();
    assert!(later > first && later > second && later > other);
    assert!(registry.uninhibit(":1.1", first).is_err());
    registry.uninhibit(":1.2", other).unwrap();
}

#[test]
fn per_owner_and_global_inhibitor_budgets_do_not_damage_existing_leases() {
    let mut registry = InhibitorRegistry::new().unwrap();
    for index in 0..MAX_INHIBITORS {
        let owner = format!(":1.{}", index / MAX_OWNER_INHIBITORS);
        registry
            .inhibit(&owner, "fixture", 0, "held", INHIBIT_IDLE)
            .unwrap();
    }
    let before = registry.value();
    assert_eq!(
        registry
            .inhibit(":1.0", "fixture", 0, "over owner", INHIBIT_IDLE)
            .unwrap_err()
            .kind(),
        io::ErrorKind::OutOfMemory
    );
    assert_eq!(
        registry
            .inhibit(":1.99", "fixture", 0, "over global", INHIBIT_IDLE)
            .unwrap_err()
            .kind(),
        io::ErrorKind::OutOfMemory
    );
    assert_eq!(registry.value(), before);
}

#[test]
fn action_restrictions_do_not_confuse_checkpoint_manual_lock_and_automatic_idle() {
    let mut registry = InhibitorRegistry::new().unwrap();
    registry
        .inhibit(":1.1", "fixture", 0, "all", INHIBIT_FLAGS)
        .unwrap();
    for op in [
        PolicyOperation::Logout,
        PolicyOperation::Restart,
        PolicyOperation::Shutdown,
        PolicyOperation::SwitchUser,
        PolicyOperation::Suspend,
        PolicyOperation::Hibernate,
        PolicyOperation::HybridSleep,
    ] {
        assert!(!registry.permits(op));
    }
    assert!(registry.permits(PolicyOperation::Checkpoint));
    assert!(registry.permits(PolicyOperation::Lock));
    assert!(registry.is_inhibited(INHIBIT_IDLE).unwrap());
}

#[test]
fn all_end_actions_freeze_requested_save_without_turning_policy_into_os_execution() {
    for action in [
        EndSessionAction::Logout,
        EndSessionAction::Restart,
        EndSessionAction::Shutdown,
    ] {
        for allow in [false, true] {
            for permitted_save in [false, true] {
                let registry = InhibitorRegistry::new().unwrap();
                let mut coordinator = EndSessionCoordinator::default();
                let id = coordinator
                    .request(
                        action,
                        false,
                        allow,
                        ":1.1",
                        &decision(3, permitted_save),
                        &registry,
                        Instant::now(),
                    )
                    .unwrap();
                let intent = coordinator.current().unwrap();
                assert_eq!(intent.id, id);
                assert_eq!(intent.action, action);
                assert_eq!(intent.requested_save, allow);
                assert_eq!(intent.save_session, allow && permitted_save);
                assert_eq!(intent.phase, EndSessionPhase::Ready);
                assert_eq!(coordinator.value()["os_action_completed"], false);
            }
        }
    }
}

#[test]
fn overlapping_end_requests_cannot_replace_an_admitted_action() {
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            Instant::now(),
        )
        .unwrap();
    let before = coordinator.value();
    assert!(
        coordinator
            .request(
                EndSessionAction::Shutdown,
                false,
                false,
                ":1.2",
                &decision(2, false),
                &registry,
                Instant::now()
            )
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
}

#[test]
fn prompt_confirmation_reobserves_save_policy_and_current_session_name() {
    let now = Instant::now();
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let id = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            now,
        )
        .unwrap();
    coordinator
        .resolve_dialog(id, true, true, &decision(2, false), &registry, now)
        .unwrap();
    let intent = coordinator.current().unwrap();
    assert_eq!(intent.phase, EndSessionPhase::Ready);
    assert!(!intent.save_session);
    assert_eq!(intent.policy_revision, 2);
    assert_eq!(intent.session_name, "Session 2");
    coordinator
        .start(id, 8, &decision(3, true), &registry)
        .unwrap();
    assert!(coordinator.current().unwrap().save_session);
    assert_eq!(coordinator.current().unwrap().policy_revision, 3);
}

#[test]
fn cancelling_or_expiring_a_dialog_never_consumes_a_future_request() {
    let now = Instant::now();
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let first = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            now,
        )
        .unwrap();
    coordinator
        .resolve_dialog(first, false, false, &decision(1, true), &registry, now)
        .unwrap();
    assert!(coordinator.current().is_none());
    let second = coordinator
        .request(
            EndSessionAction::Restart,
            true,
            true,
            ":1.2",
            &decision(2, true),
            &registry,
            now,
        )
        .unwrap();
    let before = coordinator.value();
    assert!(
        coordinator
            .resolve_dialog(first, true, true, &decision(1, true), &registry, now)
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
    assert_eq!(
        coordinator.expire(now + END_SESSION_DIALOG_TIMEOUT),
        Some(second)
    );
    assert!(coordinator.current().is_none());
    assert_eq!(coordinator.expire(now + END_SESSION_DIALOG_TIMEOUT), None);
}

#[test]
fn late_inhibitors_block_confirmation_start_and_commit_without_mutating_intent() {
    let now = Instant::now();
    let mut registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let id = coordinator
        .request(
            EndSessionAction::Shutdown,
            true,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            now,
        )
        .unwrap();
    let cookie = registry
        .inhibit(":1.2", "editor", 0, "unsaved", INHIBIT_LOGOUT)
        .unwrap();
    let before = coordinator.value();
    assert!(
        coordinator
            .resolve_dialog(id, true, true, &decision(2, true), &registry, now)
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
    registry.uninhibit(":1.2", cookie).unwrap();
    coordinator
        .resolve_dialog(id, true, true, &decision(3, true), &registry, now)
        .unwrap();
    let cookie = registry
        .inhibit(":1.2", "editor", 0, "unsaved", INHIBIT_LOGOUT)
        .unwrap();
    let before = coordinator.value();
    assert!(
        coordinator
            .start(id, 7, &decision(3, true), &registry)
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
    registry.uninhibit(":1.2", cookie).unwrap();
    coordinator
        .start(id, 7, &decision(4, true), &registry)
        .unwrap();
    assert!(coordinator.save_finished(7, true, true));
    registry
        .inhibit(":1.2", "editor", 0, "unsaved", INHIBIT_LOGOUT)
        .unwrap();
    let before = coordinator.value();
    assert!(
        coordinator
            .commit(7, &decision(5, true), &registry)
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
}

#[test]
fn preparation_and_commit_are_generation_qualified_and_one_shot() {
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let id = coordinator
        .request(
            EndSessionAction::Restart,
            false,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            Instant::now(),
        )
        .unwrap();
    coordinator
        .start(id, 9, &decision(1, true), &registry)
        .unwrap();
    let before = coordinator.value();
    assert!(!coordinator.save_finished(8, true, true));
    assert!(
        coordinator
            .commit(9, &decision(1, true), &registry)
            .is_err()
    );
    assert_eq!(coordinator.value(), before);
    assert!(coordinator.save_finished(9, true, true));
    assert!(!coordinator.save_finished(9, true, true));
    let committed = coordinator
        .commit(9, &decision(2, false), &registry)
        .unwrap();
    assert_eq!(committed.phase, EndSessionPhase::Committed);
    assert!(!committed.save_session);
    let before = coordinator.value();
    assert!(
        coordinator
            .commit(9, &decision(3, true), &registry)
            .is_err()
    );
    assert!(coordinator.cancel(id).is_err());
    assert_eq!(coordinator.value(), before);
    assert_eq!(
        coordinator.value()["last_result"]["final_action_pending"],
        true
    );
}

#[test]
fn save_refusal_clears_current_intent_and_late_failure_cannot_cancel_the_next_generation() {
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let first = coordinator
        .request(
            EndSessionAction::Logout,
            false,
            false,
            ":1.1",
            &decision(1, true),
            &registry,
            Instant::now(),
        )
        .unwrap();
    coordinator
        .start(first, 11, &decision(1, true), &registry)
        .unwrap();
    assert!(coordinator.save_finished(11, false, false));
    assert!(coordinator.current().is_none());
    let second = coordinator
        .request(
            EndSessionAction::Shutdown,
            false,
            false,
            ":1.2",
            &decision(2, true),
            &registry,
            Instant::now(),
        )
        .unwrap();
    coordinator
        .start(second, 12, &decision(2, true), &registry)
        .unwrap();
    let before = coordinator.value();
    assert!(!coordinator.save_finished(11, false, false));
    assert_eq!(coordinator.value(), before);
    assert!(coordinator.save_finished(12, true, true));
    assert!(coordinator.save_finished(12, false, false));
    assert!(coordinator.current().is_none());
}

#[test]
fn user_disabling_save_and_original_allow_save_false_cannot_be_upgraded_by_later_policy() {
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let now = Instant::now();
    let id = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &decision(1, true),
            &registry,
            now,
        )
        .unwrap();
    coordinator
        .resolve_dialog(id, true, false, &decision(2, true), &registry, now)
        .unwrap();
    coordinator
        .start(id, 1, &decision(3, true), &registry)
        .unwrap();
    assert!(!coordinator.current().unwrap().save_session);
    coordinator.cancel(id).unwrap();
    let id = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            false,
            ":1.1",
            &decision(4, true),
            &registry,
            now,
        )
        .unwrap();
    coordinator
        .resolve_dialog(id, true, true, &decision(5, true), &registry, now)
        .unwrap();
    coordinator
        .start(id, 2, &decision(6, true), &registry)
        .unwrap();
    assert!(!coordinator.current().unwrap().requested_save);
    assert!(!coordinator.current().unwrap().save_session);
}

#[test]
fn failed_friendly_end_phase_allows_a_new_request_without_recommitting_old_intent() {
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let id = coordinator
        .request(
            EndSessionAction::Logout,
            false,
            false,
            ":1.1",
            &decision(1, false),
            &registry,
            Instant::now(),
        )
        .unwrap();
    coordinator
        .start(id, 1, &decision(1, false), &registry)
        .unwrap();
    coordinator.save_finished(1, true, true);
    coordinator
        .commit(1, &decision(1, false), &registry)
        .unwrap();
    assert!(coordinator.save_finished(1, false, false));
    assert_eq!(coordinator.value()["current"], json!(null));
    let next = coordinator
        .request(
            EndSessionAction::Logout,
            false,
            false,
            ":1.1",
            &decision(1, false),
            &registry,
            Instant::now(),
        )
        .unwrap();
    assert!(next > id);
    assert!(
        coordinator
            .commit(1, &decision(1, false), &registry)
            .is_err()
    );
}

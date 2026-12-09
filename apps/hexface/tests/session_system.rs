//! Module: hexface.tests.session_system
//! Purpose: Qualify typed power/sleep transport exclusively against private fake authorities.
//! Created: 2026-12-09
//! Architecture: Independent D-Bus logind/locker fakes record order, denial and owner replacement.
#[path = "support/system_fixture.rs"]
mod fixture;
use fixture::*;
use hexface::desktop_bus::DesktopBusConnection;
use hexface::session_manager::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
struct SystemFixture {
    services: SystemServices,
    address: String,
    daemon: Child,
}
impl SystemFixture {
    fn new() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1", "--nopidfile"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_string();
        let services = SystemServices::on(&address);
        Self {
            services,
            address,
            daemon,
        }
    }
    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
}
impl Drop for SystemFixture {
    fn drop(&mut self) {
        self.services.stop();
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[test]
fn all_logind_capabilities_are_typed_and_dispatch_rechecks_authority() {
    for capability in ["yes", "challenge", "no", "na"] {
        let f = SystemFixture::new();
        f.services.state.lock().unwrap().capability = capability.into();
        let mut backend = SystemBackend::new(f.connection()).unwrap();
        let observed = backend.observe(SystemAction::Restart).unwrap();
        assert_eq!(
            observed.capability.permits(),
            ["yes", "challenge"].contains(&capability)
        );
        assert_eq!(
            backend.dispatch(&observed).is_ok(),
            ["yes", "challenge"].contains(&capability)
        );
        let calls = &f.services.state.lock().unwrap().calls;
        assert_eq!(
            calls.iter().filter(|c| c.as_str() == "Reboot").count(),
            usize::from(["yes", "challenge"].contains(&capability))
        );
    }
    assert!(SystemCapability::parse("unexpected").is_err());
}
#[test]
fn capability_changes_denial_and_invalid_replies_never_trigger_a_fallback() {
    let f = SystemFixture::new();
    let mut backend = SystemBackend::new(f.connection()).unwrap();
    let observed = backend.observe(SystemAction::Shutdown).unwrap();
    f.services.state.lock().unwrap().capability = "no".into();
    assert_eq!(
        backend.dispatch(&observed).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(
        !f.services
            .state
            .lock()
            .unwrap()
            .calls
            .contains(&"PowerOff".into())
    );
    f.services.state.lock().unwrap().capability = "yes".into();
    f.services.state.lock().unwrap().deny_action = true;
    assert_eq!(
        backend.dispatch(&observed).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    f.services.state.lock().unwrap().deny_action = false;
    f.services.state.lock().unwrap().malformed_action = true;
    assert!(backend.dispatch(&observed).is_err());
    f.services.state.lock().unwrap().malformed_capability = true;
    assert!(backend.observe(SystemAction::Suspend).is_err());
}
#[test]
fn replacement_during_capability_observation_cannot_receive_an_action() {
    let f = SystemFixture::new();
    let mut backend = SystemBackend::new(f.connection()).unwrap();
    f.services.state.lock().unwrap().replace_on_capability = true;
    assert!(backend.observe(SystemAction::Restart).is_err());
    assert!(
        !f.services
            .state
            .lock()
            .unwrap()
            .calls
            .contains(&"Reboot".into())
    );
}
#[test]
fn disappearing_backend_is_unavailable_without_helper_or_consolekit_execution() {
    let f = SystemFixture::new();
    let mut backend = SystemBackend::new(f.connection()).unwrap();
    let observed = backend.observe(SystemAction::Shutdown).unwrap();
    f.services.drop_logind();
    assert!(backend.dispatch(&observed).is_err());
    assert!(
        !f.services
            .state
            .lock()
            .unwrap()
            .calls
            .contains(&"PowerOff".into())
    );
}
#[test]
fn lock_acknowledgement_precedes_all_sleep_methods_and_resume_signals_are_owner_qualified() {
    for action in [
        SystemAction::Suspend,
        SystemAction::Hibernate,
        SystemAction::HybridSleep,
    ] {
        let f = SystemFixture::new();
        f.services.state.lock().unwrap().auto_resume = true;
        let mut backend = SystemBackend::new(f.connection()).unwrap();
        let observed = backend.observe(action).unwrap();
        lock_before_sleep(&mut f.connection()).unwrap();
        backend.dispatch(&observed).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        let mut signals = Vec::new();
        while signals.len() < 2 {
            signals.extend(backend.sleep_signals(&observed.owner).unwrap());
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(signals, vec![true, false]);
        let calls = &f.services.state.lock().unwrap().calls;
        assert!(
            calls.iter().position(|c| c == "Lock").unwrap()
                < calls.iter().position(|c| c == action.method()).unwrap()
        );
        assert!(
            calls.iter().position(|c| c == "GetActive").unwrap()
                < calls.iter().position(|c| c == action.method()).unwrap()
        );
    }
}
#[test]
fn failed_inactive_or_replaced_locker_cannot_be_treated_as_a_successful_lock() {
    for mode in ["deny", "inactive", "replace"] {
        let f = SystemFixture::new();
        {
            let mut state = f.services.state.lock().unwrap();
            state.lock_error = mode == "deny";
            state.lock_active = mode != "inactive";
            state.replace_on_lock = mode == "replace";
        }
        assert!(lock_before_sleep(&mut f.connection()).is_err());
        assert!(
            !f.services.state.lock().unwrap().calls.iter().any(|c| [
                "Suspend",
                "Hibernate",
                "HybridSleep"
            ]
            .contains(&c.as_str()))
        );
    }
}

#[test]
fn unrelated_bus_owner_cannot_forge_sleep_resume_signals() {
    let f = SystemFixture::new();
    let mut backend = SystemBackend::new(f.connection()).unwrap();
    let observed = backend.observe(SystemAction::Suspend).unwrap();
    let mut foreign = f.connection();
    for value in [true, false] {
        foreign
            .signal(
                LOGIND_PATH,
                LOGIND_INTERFACE,
                "PrepareForSleep",
                vec![hexface::desktop_bus::BusValue::Bool(value)],
            )
            .unwrap();
    }
    f.services.signals(vec![true, false]);
    let end = Instant::now() + Duration::from_secs(2);
    let mut values = Vec::new();
    while values.len() < 2 {
        values.extend(backend.sleep_signals(&observed.owner).unwrap());
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(values, vec![true, false]);
}

const SEAT: &str = "/org/freedesktop/DisplayManager/Seat0";

#[test]
fn display_manager_switch_qualifies_seat_capability_owner_and_result() {
    for mode in ["allow", "deny", "fail", "replace", "missing"] {
        let f = SystemFixture::new();
        {
            let mut state = f.services.state.lock().unwrap();
            state.can_switch = mode != "deny";
            state.switch_error = mode == "fail";
        }
        let mut backend = SystemBackend::new(f.connection()).unwrap();
        let observed = backend.observe_switch(SEAT).unwrap();
        if mode == "replace" {
            f.services.state.lock().unwrap().replace_on_switch = true;
        }
        if mode == "missing" {
            f.services.drop_service(DISPLAY_MANAGER_SERVICE);
        }
        assert_eq!(
            backend.switch_user(&observed).is_ok(),
            mode == "allow",
            "{mode}"
        );
        let calls = &f.services.state.lock().unwrap().calls;
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.as_str() == "SwitchToGreeter")
                .count(),
            usize::from(["allow", "fail"].contains(&mode))
        );
        for seat in [
            "/",
            "relative",
            "/org/freedesktop/DisplayManager/",
            "/org/freedesktop/DisplayManager/../Seat0",
        ] {
            assert!(backend.observe_switch(seat).is_err());
        }
    }
}

#[test]
fn offline_update_observation_missing_changed_denied_and_replaced_are_distinct() {
    for mode in ["missing", "changed", "denied", "malformed", "replace"] {
        let f = SystemFixture::new();
        let mut backend = SystemBackend::new(f.connection()).unwrap();
        f.services.state.lock().unwrap().prepared = true;
        let observed = backend.offline().unwrap();
        match mode {
            "missing" => f.services.drop_service(PACKAGEKIT_SERVICE),
            "changed" => f.services.state.lock().unwrap().prepared = false,
            "denied" => f.services.state.lock().unwrap().update_error = true,
            "malformed" => f.services.state.lock().unwrap().malformed_update = true,
            "replace" => f.services.state.lock().unwrap().replace_on_update = true,
            _ => unreachable!(),
        }
        assert!(
            backend
                .trigger_offline(&observed, EndSessionAction::Restart)
                .is_err(),
            "{mode}"
        );
        assert!(f.services.state.lock().unwrap().trigger_actions.is_empty());
        if mode == "missing" {
            assert_eq!(
                backend.offline().unwrap(),
                OfflineObservation {
                    owner: None,
                    prepared: false
                }
            );
        }
    }
}

#[test]
fn offline_trigger_uses_literal_action_and_acknowledges_denial_without_power_fallback() {
    for action in [EndSessionAction::Restart, EndSessionAction::Shutdown] {
        let f = SystemFixture::new();
        f.services.state.lock().unwrap().prepared = true;
        let mut backend = SystemBackend::new(f.connection()).unwrap();
        let observed = backend.offline().unwrap();
        assert!(observed.caption(action).to_lowercase().contains("update"));
        backend.trigger_offline(&observed, action).unwrap();
        assert_eq!(
            f.services.state.lock().unwrap().trigger_actions,
            vec![if action == EndSessionAction::Restart {
                "reboot"
            } else {
                "power-off"
            }]
        );
        f.services.state.lock().unwrap().trigger_error = true;
        assert!(backend.trigger_offline(&observed, action).is_err());
        assert!(
            !f.services
                .state
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|c| ["Reboot", "PowerOff"].contains(&c.as_str()))
        );
        assert!(
            backend
                .trigger_offline(&observed, EndSessionAction::Logout)
                .is_err()
        );
    }
}

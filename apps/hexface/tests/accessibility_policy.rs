//! Module: hexface.tests.accessibility_policy
//! Purpose: Verify typed AccessX controls and actual filtered input on private Xorg.
//! Created: 2026-12-07
//! Architecture: Independent SDK clients receive physical fixture keys and pointer observations;
//! no host keyboard, accessibility preferences or device state is accessed.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use hexface::keyboard_accessibility::*;
use hexface::keyboard_policy::KeyboardControl;
use hexface::x11::*;
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
fn server() -> fakes::FakeXorg {
    fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &std::env::temp_dir().join(format!("hexface-accessibility-{}", std::process::id())),
    )
}
fn preferences(values: &[(&str, V)]) -> AccessibilityPreferences {
    AccessibilityPreferences::from_values(
        &values
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
    .unwrap()
}
fn receiver(display: &str) -> (X11Connection, X11Window) {
    let mut x = X11Connection::connect(
        X11Display::parse(display).unwrap(),
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let (window, _) = x
        .create_window(
            X11WindowGeometry {
                x: 10,
                y: 10,
                width: 200,
                height: 150,
            },
            X11EventMask::from_bits(3).unwrap(),
        )
        .unwrap();
    x.map_window(window).unwrap();
    x.set_input_focus(
        X11FocusDestination::Owned(window),
        X11FocusRevert::PointerRoot,
        X11FocusTime::current_time(),
    )
    .unwrap();
    x.synchronize().unwrap();
    (x, window)
}
fn keys(x: &mut X11Connection, time: Duration) -> Vec<X11InputEvent> {
    let deadline = Instant::now() + time;
    let mut result = Vec::new();
    while Instant::now() < deadline {
        if let Some(X11ServerMessage::Event(e)) = x.poll_message(Duration::from_millis(10)).unwrap()
        {
            if let X11EventKind::Input(i) = e.kind {
                if i.kind == X11InputKind::KeyPress {
                    result.push(i);
                }
            }
        }
    }
    result
}

#[test]
fn accessibility_defaults_bounds_combined_modes_and_negative_curve_are_typed() {
    let p = preferences(&[]);
    assert_eq!(p.enabled, 0);
    assert_eq!(p.numbers["/MouseKeys/Interval"], 20);
    for value in [
        V::I32(0),
        V::I32(-1),
        V::I32(65536),
        V::String("100".into()),
    ] {
        assert!(
            AccessibilityPreferences::from_values(&BTreeMap::from([(
                "/SlowKeys/Delay".into(),
                value
            )]))
            .is_err()
        );
    }
    assert!(
        AccessibilityPreferences::from_values(&BTreeMap::from([(
            "/MouseKeys/Curve".into(),
            V::I32(-1001)
        )]))
        .is_err()
    );
    let p = preferences(&[
        ("/StickyKeys", V::Bool(true)),
        ("/SlowKeys", V::Bool(true)),
        ("/BounceKeys", V::Bool(true)),
        ("/MouseKeys/Curve", V::I32(-75)),
    ]);
    assert_eq!(p.enabled, STICKY | SLOW | BOUNCE);
}

#[test]
fn native_accessibility_readback_preserves_repeat_numlock_and_unselected_controls() {
    let s = server();
    let display = s.name();
    let mut repeat = KeyboardControl::connect(&display).unwrap();
    let before = repeat.snapshot().unwrap();
    let mut control = AccessibilityControl::connect(&display).unwrap();
    let p = preferences(&[
        ("/StickyKeys", V::Bool(true)),
        ("/StickyKeys/LatchToLock", V::Bool(true)),
        ("/SlowKeys", V::Bool(true)),
        ("/BounceKeys", V::Bool(true)),
        ("/MouseKeys", V::Bool(true)),
        ("/SlowKeys/Delay", V::I32(211)),
        ("/BounceKeys/Delay", V::I32(123)),
        ("/MouseKeys/Interval", V::I32(25)),
        ("/MouseKeys/MaxSpeed", V::I32(800)),
        ("/MouseKeys/Curve", V::I32(-50)),
    ]);
    let state = control.apply(&p).unwrap();
    assert_eq!(state.enabled & MODES, p.enabled);
    assert_eq!(state.numbers["/SlowKeys/Delay"], 211);
    assert_eq!(state.numbers["/MouseKeys/TimeToMax"], 120);
    assert_eq!(state.numbers["/MouseKeys/MaxSpeed"], 20);
    assert_eq!(state.numbers["/MouseKeys/Curve"] as i16, -50);
    assert_eq!(repeat.snapshot().unwrap(), before);
    control.apply(&preferences(&[])).unwrap();
    assert_eq!(control.snapshot().unwrap().enabled & MODES, 0);
}

#[test]
fn native_sticky_slow_and_bounce_keys_change_delivered_key_sequences() {
    let s = server();
    let display = s.name();
    let (mut x, _window) = receiver(&display);
    let mut c = AccessibilityControl::connect(&display).unwrap();
    c.apply(&preferences(&[("/StickyKeys", V::Bool(true))]))
        .unwrap();
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(37, true);
        k.key(37, false);
        k.key(38, true);
        k.key(38, false);
    });
    let events = keys(&mut x, Duration::from_millis(50));
    assert!(
        events.iter().any(|e| e.detail == 38 && e.state & 4 != 0),
        "{events:?}"
    );
    c.apply(&preferences(&[
        ("/SlowKeys", V::Bool(true)),
        ("/SlowKeys/Delay", V::I32(150)),
    ]))
    .unwrap();
    keys(&mut x, Duration::from_millis(30));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    assert!(
        !keys(&mut x, Duration::from_millis(180))
            .iter()
            .any(|e| e.detail == 38)
    );
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| k.key(38, true));
    std::thread::sleep(Duration::from_millis(200));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| k.key(38, false));
    assert!(
        keys(&mut x, Duration::from_millis(50))
            .iter()
            .any(|e| e.detail == 38)
    );
    c.apply(&preferences(&[
        ("/BounceKeys", V::Bool(true)),
        ("/BounceKeys/Delay", V::I32(180)),
    ]))
    .unwrap();
    keys(&mut x, Duration::from_millis(20));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
        k.key(38, true);
        k.key(38, false);
    });
    assert_eq!(
        keys(&mut x, Duration::from_millis(30))
            .iter()
            .filter(|e| e.detail == 38)
            .count(),
        1
    );
    std::thread::sleep(Duration::from_millis(210));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    assert!(
        keys(&mut x, Duration::from_millis(30))
            .iter()
            .any(|e| e.detail == 38)
    );
}

#[test]
fn native_mouse_keys_move_the_pointer_and_idle_timeout_changes_observed_state() {
    let s = server();
    let display = s.name();
    let (mut x, _window) = receiver(&display);
    let mut c = AccessibilityControl::connect(&display).unwrap();
    c.apply(&preferences(&[("/MouseKeys", V::Bool(true))]))
        .unwrap();
    let root = x.peer_window(x.screen().root).unwrap();
    let before = x.query_window_pointer(root).unwrap();
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(85, true);
    });
    std::thread::sleep(Duration::from_millis(250));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| k.key(85, false));
    let after = x.query_window_pointer(root).unwrap();
    assert_ne!((before.root_x, before.root_y), (after.root_x, after.root_y));
    c.apply(&preferences(&[
        ("/StickyKeys", V::Bool(true)),
        ("/AccessXTimeout", V::I32(1)),
    ]))
    .unwrap();
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    while c.snapshot().unwrap().enabled & STICKY != 0 {
        assert!(
            Instant::now() < deadline,
            "AccessX idle timeout did not expire"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

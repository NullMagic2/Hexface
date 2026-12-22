//! Module: hexface.tests.input_policy
//! Purpose: Observe layout, command shortcut and pointer policy on private X servers.
//! Created: 2026-12-07
//! Architecture: Independent X.Org tools check actual keymaps, grants, driver properties and
//! XI1 fallback; private temporary files prove literal argv launches without host mutations.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
#[path = "support/keys.rs"]
mod keys;
use hexface::application_shortcuts::*;
use hexface::device_policy::{DeviceInventory, DeviceRole};
use hexface::keyboard_layout::*;
use hexface::pointer_policy::*;
use hexface::x11::drag_grab::X11DragKey;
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
        &std::env::temp_dir().join(format!("hexface-input-fixtures-{}", std::process::id())),
    )
}
fn map(layouts: &str, variants: &str) -> LayoutConfig {
    LayoutConfig {
        model: "pc105".into(),
        layouts: layouts.into(),
        variants: variants.into(),
        options: vec!["grp:alt_shift_toggle".into(), "compose:ralt".into()],
    }
}
fn until(service: &mut ApplicationShortcuts, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "shortcut did not launch");
        service.poll(Duration::from_millis(20)).unwrap();
    }
}

#[test]
fn layout_policy_preserves_opt_out_and_unrelated_options_and_rejects_invalid_variants() {
    let current = LayoutConfig {
        options: vec!["caps:escape".into()],
        ..map("us", "")
    };
    assert_eq!(
        LayoutConfig::from_values(&BTreeMap::new(), &current).unwrap(),
        None
    );
    let mut v = BTreeMap::from([
        ("/Default/XkbDisable".into(), V::Bool(false)),
        ("/Default/XkbLayout".into(), V::String("us,br".into())),
        ("/Default/XkbVariant".into(), V::String(",".into())),
        (
            "/Default/XkbOptions/Compose".into(),
            V::String("compose:rwin".into()),
        ),
    ]);
    let c = LayoutConfig::from_values(&v, &current).unwrap().unwrap();
    assert!(c.options.contains(&"caps:escape".into()));
    assert!(c.options.contains(&"compose:rwin".into()));
    for invalid in ["bogus,", "dvorak,not_a_variant", "dvorak"] {
        v.insert("/Default/XkbVariant".into(), V::String(invalid.into()));
        assert!(LayoutConfig::from_values(&v, &current).is_err());
    }
    v.insert("/Default/XkbDisable".into(), V::Bool(true));
    assert!(LayoutConfig::from_values(&v, &current).unwrap().is_none());
    assert!(map("us;touch /tmp/no", "").validate().is_err());
}

#[test]
fn native_layout_compiles_multigroup_compose_and_invalid_request_leaves_map_unchanged() {
    let s = server();
    let display = s.name();
    map("us,br", ",").apply(&display).unwrap();
    let query = LayoutConfig::query(&display).unwrap();
    assert_eq!(query.layouts, "us,br");
    assert!(query.options.contains(&"compose:ralt".into()));
    let before = s.tool_ok("xkbcomp", &["-xkb", &display, "-"]);
    assert!(map("us,br", ",not_a_variant").apply(&display).is_err());
    assert_eq!(before, s.tool_ok("xkbcomp", &["-xkb", &display, "-"]));
    assert!(
        before.contains("Group2"),
        "Map must contain the second layout"
    );
    s.with_device(fakes::FakeXorgDevice::Keyboard, |keyboard| {
        keyboard.key(64, true);
        keyboard.key(50, true);
        keyboard.key(50, false);
        keyboard.key(64, false);
    });
    let mut x = X11Connection::connect(
        X11Display::parse(&display).unwrap(),
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let state = x
        .desktop_operation(X11DesktopOperation::Native(
            X11NativeDesktopOperation::XkbState,
        ))
        .unwrap();
    assert!(format!("{state:?}").contains("group: 1"), "{state:?}");
}

#[test]
fn shortcut_configuration_uses_literal_argv_defaults_override_and_disabled_bindings() {
    let mut v = BTreeMap::from([(
        "/commands/default/<Primary>F8".into(),
        V::String("/bin/echo 'two words' '$HOME;literal'".into()),
    )]);
    let c = commands(&v).unwrap();
    assert_eq!(c[0].argv, vec!["/bin/echo", "two words", "$HOME;literal"]);
    v.insert("/commands/custom/override".into(), V::Bool(true));
    assert!(commands(&v).unwrap().is_empty());
    v.insert("/commands/custom/<Primary>F8".into(), V::String("".into()));
    assert!(commands(&v).unwrap().is_empty());
    v.insert(
        "/commands/custom/<Primary>F8".into(),
        V::String("'unclosed".into()),
    );
    assert!(commands(&v).is_err());
}

#[test]
fn native_shortcuts_launch_with_lock_modifiers_refresh_after_maps_and_release_owned_grabs() {
    let s = server();
    let display = s.name();
    let path = std::env::temp_dir().join(format!(
        "hexface-input-{} literal $HOME; file",
        std::process::id()
    ));
    let mut service = ApplicationShortcuts::connect(&display).unwrap();
    let command = ShortcutCommand {
        accelerator: "<Primary><Alt>a".into(),
        argv: vec!["/usr/bin/touch".into(), path.to_str().unwrap().into()],
    };
    service.configure(&[command.clone()]).unwrap();
    assert!(service.owned_count() > 0, "{:?}", service.conflicts);
    s.tool_ok("xdotool", &["key", "Caps_Lock", "Num_Lock", "ctrl+alt+a"]);
    until(&mut service, || path.exists());
    std::fs::remove_file(&path).unwrap();
    std::thread::sleep(Duration::from_millis(180));
    map("fr", "").apply(&display).unwrap();
    let end = Instant::now() + Duration::from_millis(200);
    while Instant::now() < end {
        service.poll(Duration::from_millis(10)).unwrap();
    }
    assert!(
        service.owned_count() > 0,
        "after map: {:?}",
        service.conflicts
    );
    s.tool_ok("xdotool", &["key", "ctrl+alt+a"]);
    until(&mut service, || path.exists());
    service.configure(&[]).unwrap();
    assert_eq!(service.owned_count(), 0);
    std::fs::remove_file(&path).unwrap();
    s.tool_ok("xdotool", &["key", "ctrl+alt+a"]);
    for _ in 0..10 {
        service.poll(Duration::from_millis(10)).unwrap();
    }
    assert!(!path.exists());
}

#[test]
fn native_shortcut_conflict_does_not_steal_or_retire_another_clients_grab() {
    let s = server();
    let display = s.name();
    let mut other = X11Connection::connect(
        X11Display::parse(&display).unwrap(),
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let owner = keys::Keys::new(&display);
    let map = other.keyboard_mapping().unwrap();
    let code = (other.setup().minimum_keycode..=other.setup().maximum_keycode)
        .find(|c| map.row(*c).unwrap_or_default().contains(&0xffc5))
        .unwrap();
    let key = X11DragKey {
        keycode: code,
        modifiers: 12,
    };
    assert!(owner.grab(key));
    let mut service = ApplicationShortcuts::connect(&display).unwrap();
    service
        .configure(&[ShortcutCommand {
            accelerator: "<Primary><Alt>F8".into(),
            argv: vec!["/bin/true".into()],
        }])
        .unwrap();
    assert!(!service.conflicts.is_empty());
    service.configure(&[]).unwrap();
    drop(service);
    let third = keys::Keys::new(&display);
    assert!(!third.grab(key));
    owner.release(key);
    assert!(third.grab(key));
}

#[test]
fn pointer_profiles_validate_identity_keys_types_and_preserve_nonstandard_button_maps() {
    assert_eq!(device_key("USB: Mouse (α) #1"), "USB_Mouse__1");
    let v = BTreeMap::from([
        ("/USB_Mouse/RightHanded".into(), V::Bool(false)),
        ("/USB_Mouse/Acceleration".into(), V::Double(7.0)),
    ]);
    let p = PointerPreferences::from_values("USB Mouse", &v).unwrap();
    assert_eq!(p.right_handed, Some(false));
    assert_eq!(p.acceleration, Some(7.0));
    let original = vec![1, 2, 3, 4, 5, 6, 7, 0, 9];
    let left = button_mapping(&original, Some(false), Some(true)).unwrap();
    assert_eq!(left, vec![3, 2, 1, 5, 4, 7, 6, 0, 9]);
    assert_eq!(
        button_mapping(&left, Some(false), Some(true)).unwrap(),
        left
    );
    assert_eq!(
        button_mapping(&left, Some(true), Some(false)).unwrap(),
        original
    );
    assert!(
        PointerPreferences::from_values(
            "USB Mouse",
            &BTreeMap::from([(
                "/USB_Mouse/Properties/Device_Enabled".into(),
                V::Bool(false)
            )])
        )
        .is_err()
    );
}

#[test]
fn native_pointer_driver_properties_read_back_restore_on_removal_and_refuse_ambiguous_devices() {
    let s = server();
    let display = s.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let d = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.role == DeviceRole::Pointer && d.name == "Fake mouse")
        .unwrap();
    let id = d.id.to_string();
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "libinput Left Handed Enabled",
            "0",
        ],
    );
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "libinput Natural Scrolling Enabled",
            "0",
        ],
    );
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=float",
            "--format=32",
            &id,
            "libinput Accel Speed",
            "0",
        ],
    );
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "libinput Disable While Typing Enabled",
            "0",
        ],
    );
    let mut control = PointerControl::connect(&display).unwrap();
    let before = control
        .property(d.id, "libinput Accel Speed")
        .unwrap()
        .unwrap();
    let p = PointerPreferences {
        right_handed: Some(false),
        reverse_scrolling: Some(true),
        acceleration: Some(7.5),
        properties: BTreeMap::from([(
            "libinput Disable While Typing Enabled".into(),
            V::Bool(true),
        )]),
        ..Default::default()
    };
    control.apply(&d, &p).unwrap();
    assert_eq!(
        control
            .property(d.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data,
        vec![1]
    );
    assert_eq!(
        control
            .property(d.id, "libinput Accel Speed")
            .unwrap()
            .unwrap()
            .data,
        0.5f32.to_le_bytes()
    );
    assert!(
        s.tool_ok("xinput", &["list-props", &id])
            .contains("0.500000")
    );
    control.remove(&d).unwrap();
    assert_eq!(
        control
            .property(d.id, "libinput Accel Speed")
            .unwrap()
            .unwrap(),
        before
    );
    let mut ambiguous = d.clone();
    ambiguous.ambiguous_identity = true;
    assert!(control.apply(&ambiguous, &p).is_err());
    let mut stale = d.clone();
    stale.name = "Replacement".into();
    assert!(control.apply(&stale, &p).is_err());
}

#[test]
fn native_pointer_fallback_is_per_device_and_removal_preserves_an_external_edit() {
    let s = server();
    let display = s.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let d = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.role == DeviceRole::Pointer && d.name == "Fake mouse")
        .unwrap();
    let id = d.id.to_string();
    let before = s.tool_ok("xinput", &["get-button-map", &id]);
    let mut control = PointerControl::connect(&display).unwrap();
    control
        .apply(
            &d,
            &PointerPreferences {
                right_handed: Some(false),
                reverse_scrolling: Some(true),
                acceleration: Some(2.5),
                threshold: Some(7),
                ..Default::default()
            },
        )
        .unwrap();
    let after = s.tool_ok("xinput", &["get-button-map", &id]);
    assert_ne!(before, after);
    assert!(after.starts_with("3 2 1 5 4"), "{after}");
    control.remove(&d).unwrap();
    assert_eq!(before, s.tool_ok("xinput", &["get-button-map", &id]));
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "libinput Left Handed Enabled",
            "0",
        ],
    );
    control
        .apply(
            &d,
            &PointerPreferences {
                right_handed: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    s.tool_ok(
        "xinput",
        &["set-prop", &id, "libinput Left Handed Enabled", "0"],
    );
    control.remove(&d).unwrap();
    assert_eq!(
        control
            .property(d.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data,
        vec![0]
    );
}

#[test]
fn typing_policy_validates_duration_and_boolean_types() {
    use hexface::pointer_policy::typing::TypingPreferences;
    assert!(
        !TypingPreferences::from_values(&BTreeMap::new())
            .unwrap()
            .enabled
    );
    for n in [0.0, -1.0, 61.0, f64::NAN] {
        assert!(
            TypingPreferences::from_values(&BTreeMap::from([(
                "/DisableTouchpadDuration".into(),
                V::Double(n)
            )]))
            .is_err()
        );
    }
    assert!(
        TypingPreferences::from_values(&BTreeMap::from([(
            "/DisableTouchpadWhileTyping".into(),
            V::I32(1)
        )]))
        .is_err()
    );
}

#[test]
fn native_typing_suppression_times_out_preserves_external_disabled_state_and_recovers_a_crash_marker()
 {
    use hexface::pointer_policy::typing::{TypingControl, TypingPreferences};
    let s = server();
    let display = s.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let devices = inventory.refresh().unwrap().devices;
    let d = devices.iter().find(|d| d.name == "Fake mouse").unwrap();
    let id = d.id.to_string();
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "Synaptics Off",
            "0",
        ],
    );
    let mut read = PointerControl::connect(&display).unwrap();
    let value =
        |read: &mut PointerControl| read.property(d.id, "Synaptics Off").unwrap().unwrap().data[0];
    let mut typing = TypingControl::connect(&display).unwrap();
    let p = TypingPreferences {
        enabled: true,
        idle: Duration::from_millis(200),
    };
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    typing.tick(&devices, p).unwrap();
    assert_eq!(value(&mut read), 1);
    std::thread::sleep(Duration::from_millis(240));
    typing.tick(&devices, p).unwrap();
    assert_eq!(value(&mut read), 0);
    assert!(
        read.property(d.id, "_HEXFACE_TYPING_RESTORE")
            .unwrap()
            .is_none()
    );
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    typing.tick(&devices, p).unwrap();
    assert_eq!(value(&mut read), 1);
    s.tool_ok("xinput", &["set-prop", &id, "Synaptics Off", "2"]);
    typing.restore().unwrap();
    assert_eq!(value(&mut read), 2);
    s.tool_ok("xinput", &["set-prop", &id, "Synaptics Off", "0"]);
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    typing.tick(&devices, p).unwrap();
    assert_eq!(value(&mut read), 1);
    // Forgetting the owner simulates a crash before Drop; recovery uses the device-local marker.
    std::mem::forget(typing);
    let mut recovered = TypingControl::connect(&display).unwrap();
    assert_eq!(value(&mut read), 0);
    recovered.restore().unwrap();
}

#[test]
fn native_dead_shortcut_command_is_diagnosed_without_disabling_other_bindings() {
    let s = server();
    let display = s.name();
    let path = std::env::temp_dir().join(format!("hexface-good-shortcut-{}", std::process::id()));
    let mut service = ApplicationShortcuts::connect(&display).unwrap();
    service
        .configure(&[
            ShortcutCommand {
                accelerator: "<Primary>F8".into(),
                argv: vec!["/nonexistent/hexface-command".into()],
            },
            ShortcutCommand {
                accelerator: "<Primary>F9".into(),
                argv: vec!["/usr/bin/touch".into(), path.to_str().unwrap().into()],
            },
        ])
        .unwrap();
    assert!(service.owned_count() > 0, "{:?}", service.conflicts);
    s.with_device(fakes::FakeXorgDevice::Keyboard, |keyboard| {
        keyboard.key(37, true);
        keyboard.key(74, true);
        keyboard.key(74, false);
        keyboard.key(37, false);
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while service.last_error.is_none() {
        assert!(Instant::now() < deadline);
        service.poll(Duration::from_millis(10)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(180));
    s.with_device(fakes::FakeXorgDevice::Keyboard, |keyboard| {
        keyboard.key(37, true);
        keyboard.key(75, true);
        keyboard.key(75, false);
        keyboard.key(37, false);
    });
    until(&mut service, || path.exists());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn native_differing_pointers_keep_independent_profiles_through_detach_reattach_and_invalid_updates()
{
    let s = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
            fakes::FakeXorgDevice::PenStylus,
        ],
        &std::env::temp_dir().join(format!("hexface-two-pointers-{}", std::process::id())),
    );
    let display = s.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let devices = inventory.refresh().unwrap().devices;
    let mouse = devices.iter().find(|d| d.name == "Fake mouse").unwrap();
    let track = devices
        .iter()
        .find(|d| d.name == "Fake Pen stylus")
        .unwrap();
    assert_ne!(mouse.capabilities, track.capabilities);
    for d in [mouse, track] {
        s.tool_ok(
            "xinput",
            &[
                "set-prop",
                "--type=int",
                "--format=8",
                &d.id.to_string(),
                "libinput Left Handed Enabled",
                "0",
            ],
        );
        s.tool_ok(
            "xinput",
            &[
                "set-prop",
                "--type=float",
                "--format=32",
                &d.id.to_string(),
                "libinput Accel Speed",
                "0",
            ],
        );
    }
    let mut control = PointerControl::connect(&display).unwrap();
    let profile = PointerPreferences {
        right_handed: Some(false),
        acceleration: Some(7.5),
        ..Default::default()
    };
    control.apply(mouse, &profile).unwrap();
    control
        .apply(
            track,
            &PointerPreferences {
                right_handed: Some(true),
                acceleration: Some(2.5),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        control
            .property(mouse.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data,
        [1]
    );
    assert_eq!(
        control
            .property(track.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data,
        [0]
    );
    let invalid = PointerPreferences {
        properties: BTreeMap::from([("libinput Accel Speed".into(), V::String("invalid".into()))]),
        ..Default::default()
    };
    assert!(control.apply(mouse, &invalid).is_err());
    assert_eq!(
        control
            .property(mouse.id, "libinput Accel Speed")
            .unwrap()
            .unwrap()
            .data,
        0.5f32.to_le_bytes()
    );
    s.tool_ok("xinput", &["float", &mouse.id.to_string()]);
    let floated = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.id == mouse.id)
        .unwrap();
    assert_eq!(floated.role, DeviceRole::Floating);
    control.apply(&floated, &profile).unwrap();
    s.tool_ok(
        "xinput",
        &[
            "reattach",
            &mouse.id.to_string(),
            &mouse.attachment.unwrap().to_string(),
        ],
    );
    let returned = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.id == mouse.id)
        .unwrap();
    control.apply(&returned, &profile).unwrap();
    assert_eq!(
        control
            .property(track.id, "libinput Accel Speed")
            .unwrap()
            .unwrap()
            .data,
        (-0.5f32).to_le_bytes()
    );
    control.remove(track).unwrap();
    assert_eq!(
        control
            .property(track.id, "libinput Accel Speed")
            .unwrap()
            .unwrap()
            .data,
        0.0f32.to_le_bytes()
    );
}

#[test]
fn native_pointer_mode_reads_back_or_rolls_back_other_writes_on_driver_refusal() {
    let s = server();
    let display = s.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let device = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.name == "Fake mouse")
        .unwrap();
    s.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &device.id.to_string(),
            "libinput Left Handed Enabled",
            "0",
        ],
    );
    let mut control = PointerControl::connect(&display).unwrap();
    let result = control.apply(
        &device,
        &PointerPreferences {
            right_handed: Some(false),
            mode: Some(PointerMode::Absolute),
            ..Default::default()
        },
    );
    match result {
        Ok(()) => {
            assert!(
                inventory
                    .refresh()
                    .unwrap()
                    .devices
                    .iter()
                    .find(|d| d.id == device.id)
                    .unwrap()
                    .capabilities
                    .absolute_axes
                    > 0
            );
            control.remove(&device).unwrap();
        }
        Err(error) => assert!(!error.to_string().contains("rollback failed"), "{error}"),
    }
    assert_eq!(
        control
            .property(device.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data,
        [0]
    );
}

#[test]
fn native_shifted_symbol_shortcut_derives_its_required_level_modifier() {
    let s = server();
    let display = s.name();
    let file = std::env::temp_dir().join(format!("hexface-punctuation-{}", std::process::id()));
    let mut service = ApplicationShortcuts::connect(&display).unwrap();
    service
        .configure(&[ShortcutCommand {
            accelerator: "<Primary>exclam".into(),
            argv: vec!["/usr/bin/touch".into(), file.to_str().unwrap().into()],
        }])
        .unwrap();
    assert!(service.owned_count() > 0, "{:?}", service.conflicts);
    s.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(37, true);
        k.key(50, true);
        k.key(10, true);
        k.key(10, false);
        k.key(50, false);
        k.key(37, false);
    });
    until(&mut service, || file.exists());
    std::fs::remove_file(file).unwrap();
}

#[test]
fn native_pointer_scale_writes_a_fractional_transformation_matrix() {
    let s = server();
    let display = s.name();
    let d = DeviceInventory::connect(&display)
        .unwrap()
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.role == DeviceRole::Pointer && d.name == "Fake mouse")
        .unwrap();
    let (k, o) = (V::Double(1.5), V::Double(0.0));
    let matrix = V::Array(vec![
        k.clone(), o.clone(), o.clone(), o.clone(), k, o.clone(), o.clone(), o, V::Double(1.0),
    ]);
    let mut control = PointerControl::connect(&display).unwrap();
    control
        .apply(
            &d,
            &PointerPreferences {
                properties: BTreeMap::from([("Coordinate Transformation Matrix".into(), matrix)]),
                ..Default::default()
            },
        )
        .unwrap();
    let props = s.tool_ok("xinput", &["list-props", &d.id.to_string()]);
    let line = props
        .lines()
        .find(|l| l.contains("Coordinate Transformation Matrix"))
        .unwrap();
    assert!(line.contains("1.500000, 0.000000, 0.000000, 0.000000, 1.500000"), "{line}");
}

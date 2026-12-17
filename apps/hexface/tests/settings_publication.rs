//! Module: hexface.tests.settings_publication
//! Purpose: Check independent XSETTINGS decoding, serials, resource merging and selection loss.
//! Created: 2026-12-07
//! Architecture: Pure packets and private multiscreen Xvfb isolate all settings publication.
use hexface::settings_publication::*;
use hexface::x11::xsettings::{X11SettingValue as V, parse_settings};
use hexface::x11::*;
use hexface::xfconf::XfconfValue as X;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[test]
fn typed_packets_round_trip_and_change_only_affected_serials_including_removal() {
    let mut values = BTreeMap::from([
        (
            "Net/ThemeName".into(),
            V::String(b"Hexface".as_slice().into()),
        ),
        ("Gtk/EnableAnimations".into(), V::Integer(1)),
        ("Gtk/Color".into(), V::Color([0, 10, 255, 65535])),
    ]);
    let (bytes, first) = SettingsPacket::default()
        .candidate(&values)
        .unwrap()
        .unwrap();
    let (serial, entries) = parse_settings(&bytes).unwrap();
    assert_eq!(serial, 1);
    assert_eq!(entries.len(), 3);
    assert!(first.candidate(&values).unwrap().is_none());
    values.insert("Gtk/EnableAnimations".into(), V::Integer(0));
    let (bytes, next) = first.candidate(&values).unwrap().unwrap();
    let (serial, entries) = parse_settings(&bytes).unwrap();
    assert_eq!(serial, 2);
    assert_eq!(
        entries
            .iter()
            .find(|e| e.name == "Net/ThemeName")
            .unwrap()
            .last_change_serial,
        1
    );
    assert_eq!(
        entries
            .iter()
            .find(|e| e.name == "Gtk/EnableAnimations")
            .unwrap()
            .last_change_serial,
        2
    );
    values.remove("Gtk/Color");
    let (bytes, _) = next.candidate(&values).unwrap().unwrap();
    assert_eq!(parse_settings(&bytes).unwrap().1.len(), 2);
}

#[test]
fn xfconf_mapping_handles_domains_booleans_dpi_and_rejects_invalid_names_or_resources() {
    let values = BTreeMap::from([
        ("/Gtk/EnableAnimations".into(), X::Bool(true)),
        ("/Net/ThemeName".into(), X::String("Hexface".into())),
        ("/Xft/DPI".into(), X::I32(120)),
        ("/Gdk/WindowScalingFactor".into(), X::I32(2)),
        ("/Unknown/Thing".into(), X::I32(1)),
    ]);
    let mapped = from_xfconf(&values, 96).unwrap();
    assert_eq!(mapped["Xft/DPI"], V::Integer(120 * 1024));
    assert!(!mapped.contains_key("Unknown/Thing"));
    assert_eq!(mapped["Gtk/EnableAnimations"], V::Integer(1));
    let invalid = BTreeMap::from([("bad name".into(), V::Integer(1))]);
    assert!(SettingsPacket::default().candidate(&invalid).is_err());
    let invalid = BTreeMap::from([(
        "Gtk/CursorThemeName".into(),
        V::String(b"theme\nXft.dpi: 1".as_slice().into()),
    )]);
    assert!(merge_resources("", &invalid).is_err());
}

#[test]
fn resources_preserve_unrelated_lines_remove_obsolete_owned_keys_and_noop_is_stable() {
    let old = "! comment\nMyapp.color: blue\nXft.dpi: 96\nXft.dpi: 75\nXcursor.theme: stale\n";
    let v = BTreeMap::from([
        ("Xft/DPI".into(), V::Integer(144 * 1024)),
        ("Gtk/CursorThemeSize".into(), V::Integer(32)),
    ]);
    let result = merge_resources(old, &v).unwrap();
    assert!(result.contains("Myapp.color: blue"));
    assert_eq!(result.matches("Xft.dpi:").count(), 1);
    assert!(result.contains("144"));
    assert!(!result.contains("stale"));
    assert_eq!(merge_resources(&result, &v).unwrap(), result);
}

struct Server {
    child: Child,
    name: String,
}
impl Server {
    fn new() -> Self {
        let mut child = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-screen",
                "1",
                "640x480x24",
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut number = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut number)
            .unwrap();
        Self {
            child,
            name: format!(":{}", number.trim()),
        }
    }
    fn connection(&self, screen: usize) -> X11Connection {
        X11Connection::connect(
            X11Display::parse(&format!("{}.{screen}", self.name)).unwrap(),
            None,
            Duration::from_secs(2),
        )
        .unwrap()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn native_multiscreen_publication_is_typed_noop_and_relinquishes_on_owner_replacement() {
    let server = Server::new();
    let mut shared = hexface::desktop_scale_bridge::DesktopScaleBridgeProfile::default();
    shared.enabled = true;
    assert!(
        hexface::appearance_policy::publish_profile(
            &format!("{}.0", server.name),
            &shared,
            &shared
        )
        .unwrap_err()
        .to_string()
        .contains("multiple X11 screens")
    );
    let mut publishers = (0..2)
        .map(|s| SettingsPublisher::connect(&format!("{}.{s}", server.name)).unwrap())
        .collect::<Vec<_>>();
    let mut observer = server.connection(0);
    let resource = observer
        .intern_atom(
            &X11AtomName::new(b"RESOURCE_MANAGER".to_vec()).unwrap(),
            false,
        )
        .unwrap()
        .unwrap();
    let string = observer
        .intern_atom(&X11AtomName::new(b"STRING".to_vec()).unwrap(), false)
        .unwrap()
        .unwrap();
    let root = observer.peer_window(observer.screen().root).unwrap();
    observer
        .change_peer_property(
            root,
            resource,
            string,
            &X11PropertyData::from_bytes(b"Fixture.color: blue\nXft.dpi: 72\n".to_vec()).unwrap(),
        )
        .unwrap();
    observer.synchronize().unwrap();
    let values = BTreeMap::from([
        (
            "Net/ThemeName".into(),
            V::String(b"Native".as_slice().into()),
        ),
        ("Xft/DPI".into(), V::Integer(96 * 1024)),
    ]);
    for (s, p) in publishers.iter_mut().enumerate() {
        assert!(p.publish(&values).unwrap());
        assert!(!p.publish(&values).unwrap());
        let mut x = server.connection(s);
        let report = x.desktop_settings(s);
        assert!(report.stable_owner);
        assert!(report.error.is_none());
        assert_eq!(report.entries.len(), 2);
        assert_eq!(report.serial, Some(1));
        assert!(SettingsPublisher::connect(&format!("{}.{s}", server.name)).is_err());
    }
    let read = observer
        .get_property(
            root,
            resource,
            Some(string),
            0,
            (MAX_X11_PROPERTY_BYTES / 4) as u32,
            false,
        )
        .unwrap();
    let data = read.data.unwrap();
    let bytes = data.encoded();
    let resource_text = std::str::from_utf8(bytes).unwrap();
    assert!(resource_text.contains("Fixture.color: blue"));
    assert!(resource_text.contains("Xft.dpi:\t96"));
    assert_eq!(resource_text.matches("Xft.dpi:").count(), 1);
    let first_owner = observer.desktop_settings(0).manager.unwrap().id();
    let mut replacement = server.connection(0);
    let selection = replacement
        .intern_atom(&X11AtomName::new(b"_XSETTINGS_S0".to_vec()).unwrap(), false)
        .unwrap()
        .unwrap();
    let (window, _) = replacement
        .create_window(
            X11WindowGeometry {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            X11EventMask::PROPERTY_CHANGED,
        )
        .unwrap();
    replacement
        .set_selection_owner(selection, Some(window), 0)
        .unwrap();
    replacement.synchronize().unwrap();
    assert!(publishers[0].publish(&values).is_err());
    assert!(publishers[1].publish(&values).is_ok());
    assert_eq!(
        replacement
            .get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        window.id()
    );
    drop(replacement);
    assert!(publishers[0].check().is_err());
    observer
        .set_peer_event_mask(root, X11EventMask::STRUCTURE)
        .unwrap();
    observer.synchronize().unwrap();
    let mut next = SettingsPublisher::connect(&format!("{}.0", server.name)).unwrap();
    let mut changed = values.clone();
    changed.insert(
        "Net/ThemeName".into(),
        V::String(b"ReplacementNative".as_slice().into()),
    );
    next.publish(&changed).unwrap();
    let fresh = observer.desktop_settings(0);
    assert!(fresh.stable_owner && fresh.error.is_none());
    assert_ne!(fresh.manager.unwrap().id(), first_owner);
    assert_eq!(fresh.serial, Some(1));
    let manager_atom = observer
        .intern_atom(&X11AtomName::new(b"MANAGER".to_vec()).unwrap(), false)
        .unwrap()
        .unwrap();
    let mut announced = false;
    while let Some(message) = observer.poll_message(Duration::ZERO).unwrap() {
        if let X11ServerMessage::Event(event) = message {
            if let X11EventKind::ClientMessage {
                message_type, data, ..
            } = event.kind
            {
                if message_type == manager_atom.id() {
                    let timestamp = u32::from_le_bytes(data[0..4].try_into().unwrap());
                    let owner = u32::from_le_bytes(data[8..12].try_into().unwrap());
                    announced |= timestamp != 0 && owner == fresh.manager.unwrap().id();
                }
            }
        }
    }
    assert!(announced);
    drop(publishers);
    assert!(
        fresh
            .entries
            .iter()
            .any(|e| e.name == "Net/ThemeName" && e.value == changed["Net/ThemeName"])
    );
}

#[test]
fn application_density_splits_window_and_font_scaling_without_compounding() {
    let prefs = BTreeMap::from([
        ("/Xft/DPI".into(), X::I32(100)),
        ("/Gdk/WindowScalingFactor".into(), X::I32(2)),
        ("/Gtk/FontName".into(), X::String("Sans 11".into())),
    ]);
    for (n, d, window, logical, physical) in [
        (1, 1, 1, 100, 100),
        (5, 4, 1, 125, 125),
        (3, 2, 1, 150, 150),
        (2, 1, 2, 100, 200),
        (5, 2, 2, 125, 250),
    ] {
        let scale = hexface::ScaleFactor::new(n, d).unwrap();
        let mapped = application_settings(&prefs, scale).unwrap();
        assert_eq!(mapped["Gdk/WindowScalingFactor"], V::Integer(window));
        assert_eq!(mapped["Gdk/UnscaledDPI"], V::Integer(logical * 1024));
        assert_eq!(mapped["Xft/DPI"], V::Integer(physical * 1024));
        assert_eq!(
            mapped["Gtk/FontName"],
            V::String(b"Sans 11".as_slice().into())
        );
        assert!(
            merge_resources("", &mapped)
                .unwrap()
                .contains(&format!("Xft.dpi:\t{physical}\n"))
        );
    }
}

#[test]
fn native_display_dpi_recovers_logical_base_without_double_scaling() {
    use hexface::desktop_scale_bridge::unscaled_native_xft_dpi;
    let prefs = BTreeMap::from([("/Xft/DPI".into(), X::I32(100))]);
    for (n, d) in [(5, 4), (3, 2), (7, 4), (2, 1), (5, 2)] {
        let scale = hexface::ScaleFactor::new(n, d).unwrap();
        let mapped = application_settings(&prefs, scale).unwrap();
        let V::Integer(physical) = mapped["Xft/DPI"] else {
            panic!("expected integer Xft/DPI");
        };
        assert_eq!(
            unscaled_native_xft_dpi(
                Some(physical),
                mapped.contains_key("Gdk/UnscaledDPI"),
                Some(scale),
            ),
            Some(100 * 1024),
        );
    }
    let unit = hexface::ScaleFactor::new(1, 1).unwrap();
    assert_eq!(unscaled_native_xft_dpi(Some(96 * 1024), true, Some(unit)), None);
    assert_eq!(
        unscaled_native_xft_dpi(Some(144 * 1024), false, Some(hexface::ScaleFactor::new(3, 2).unwrap())),
        None,
    );
    assert_eq!(unscaled_native_xft_dpi(Some(144 * 1024), true, None), None);
}

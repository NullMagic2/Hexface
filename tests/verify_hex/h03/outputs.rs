//! Module: hex_toolkit.tests.verify_hex.h03.outputs
//! Purpose: Prove RandR output discovery, scale policy and overrides, root ICC association, the
//! output tracker, coordinate mapping and change watches on the real Xvfb screen.
//! Created: 2026-11-18
//! Architecture: Xvfb exposes one RandR output covering the 1280x1024 root. Scenarios read it
//! through direct connections and the X11 worker; root ICC data and the toolkit scale property
//! are written for real and removed by guards so later scenarios see a clean screen.

use crate::hex_h03_native::{IccGuard, icc_profile, write_root_icc};
use crate::hex_h03_support::{PREDEFINED_CARDINAL, connect, next_event, root, wait};
use hex_toolkit::color::RgbProfile;
use hex_toolkit::geometry::PixelRect;
use hex_toolkit::icc::IccProfile;
use hex_toolkit::scaling::ScaleFactor;
use hex_toolkit::x11::outputs::{
    X11OutputChangeKind, X11OutputIccState, X11OutputId, X11OutputOptions, X11OutputProfileSource,
    X11OutputRule, X11OutputScaleSource, X11OutputTracker,
};
use hex_toolkit::x11::{X11Error, X11EventKind, X11EventMask, X11PropertyState};
use hex_toolkit::x11_worker::{X11Operation, X11OperationResult, X11Worker};
use std::sync::Arc;

const SCREEN_BOUNDS: (i64, i64, u32, u32) = (0, 0, 1280, 1024);
const BAD_NAME: u8 = 15;

fn scale(numerator: u32, denominator: u32) -> ScaleFactor {
    ScaleFactor::new(numerator, denominator).unwrap()
}

fn discover(options: &X11OutputOptions) -> hex_toolkit::x11::outputs::X11OutputSnapshot {
    connect().discover_outputs(options).unwrap()
}

/// Clears the toolkit scale override of every output on drop.
struct ScaleGuard;

impl Drop for ScaleGuard {
    fn drop(&mut self) {
        let mut cleaner = connect();
        if let Ok(snapshot) = cleaner.discover_outputs(&X11OutputOptions::default()) {
            for output in snapshot.outputs {
                let _ = cleaner.clear_output_scale(output.id);
            }
        }
    }
}

#[test]
fn discovery_reports_randr_geometry_scale_policy_and_root_icc_association() {
    let _guard = IccGuard;
    let snapshot = discover(&X11OutputOptions::default());
    let mut connection = connect();
    assert_eq!(snapshot.root.id(), connection.screen().root);
    assert!(snapshot.version >= (1, 2));
    assert!(snapshot.stable_topology);
    assert_eq!(snapshot.outputs.len(), 1);
    let output = &snapshot.outputs[0];
    let (x, y, width, height) = SCREEN_BOUNDS;
    assert_eq!(output.bounds, PixelRect::new(x, y, width, height).unwrap());
    assert_eq!(output.scale, ScaleFactor::default());
    assert_eq!(output.scale_source, X11OutputScaleSource::DefaultPolicy);
    assert!(matches!(output.icc.state, X11OutputIccState::Absent));
    assert_ne!(output.crtc, 0);
    assert_eq!(output.scanout_to_framebuffer_scale(), Some(scale(1, 1)));
    let name = output.name.clone();

    let named = discover(&X11OutputOptions {
        rules: vec![X11OutputRule {
            name: name.clone(),
            scale: Some(scale(3, 2)),
            profile: None,
            root_icc_property: None,
        }],
        ..X11OutputOptions::default()
    });
    assert_eq!(named.outputs[0].scale, scale(3, 2));
    assert_eq!(
        named.outputs[0].scale_source,
        X11OutputScaleSource::NamedPolicy
    );
    let fallback = discover(&X11OutputOptions {
        default_scale: scale(5, 4),
        ..X11OutputOptions::default()
    });
    assert_eq!(fallback.outputs[0].scale, scale(5, 4));

    write_root_icc(&mut connection, PREDEFINED_CARDINAL, icc_profile());
    let profiled = discover(&X11OutputOptions::default());
    let icc = &profiled.outputs[0].icc;
    assert_eq!(icc.source, X11OutputProfileSource::SingleOutputRoot);
    assert!(matches!(icc.state, X11OutputIccState::Parsed(_)));
    assert_eq!(icc.bytes.len(), icc_profile().len());
    let ignored = discover(&X11OutputOptions {
        single_output_root_icc: false,
        ..X11OutputOptions::default()
    });
    assert!(matches!(
        ignored.outputs[0].icc.state,
        X11OutputIccState::Absent
    ));
    let explicit = Arc::new(IccProfile::parse(&icc_profile()).unwrap());
    let ruled = discover(&X11OutputOptions {
        rules: vec![X11OutputRule {
            name: name.clone(),
            scale: None,
            profile: Some(Arc::clone(&explicit)),
            root_icc_property: None,
        }],
        ..X11OutputOptions::default()
    });
    assert_eq!(
        ruled.outputs[0].icc.source,
        X11OutputProfileSource::ExplicitProfile
    );
    write_root_icc(&mut connection, PREDEFINED_CARDINAL, vec![1, 2, 3]);
    let rejected = discover(&X11OutputOptions::default());
    assert!(matches!(
        rejected.outputs[0].icc.state,
        X11OutputIccState::Rejected(_)
    ));
    assert!(
        rejected.outputs[0].binding(RgbProfile::Srgb).is_err(),
        "unqualified ICC never falls back"
    );
    assert!(matches!(
        connection.discover_outputs_for_screen(3, &X11OutputOptions::default()),
        Err(X11Error::Invalid(_))
    ));
}

#[test]
fn toolkit_scale_overrides_write_clear_and_read_back_through_randr_properties() {
    let _guard = ScaleGuard;
    let mut connection = connect();
    let snapshot = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    let id = snapshot.outputs[0].id;
    connection.set_output_scale(id, scale(2, 1)).unwrap();
    let written = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    assert_eq!(written.outputs[0].scale, scale(2, 1));
    assert_eq!(
        written.outputs[0].scale_source,
        X11OutputScaleSource::NativeProperty
    );
    let unread = connection
        .discover_outputs(&X11OutputOptions {
            read_scale_property: false,
            ..X11OutputOptions::default()
        })
        .unwrap();
    assert_eq!(
        unread.outputs[0].scale_source,
        X11OutputScaleSource::DefaultPolicy
    );
    let other = connect()
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    assert_eq!(
        other.outputs[0].scale,
        scale(2, 1),
        "another client reads the same metadata"
    );
    let foreign: X11OutputId = other.outputs[0].id;
    assert!(matches!(
        connection.set_output_scale(foreign, scale(3, 1)),
        Err(X11Error::Invalid(_))
    ));
    connection.clear_output_scale(id).unwrap();
    assert!(
        matches!(connection.clear_output_scale(id), Err(X11Error::ServerRequest(error)) if error.code == BAD_NAME),
        "RandR refuses deleting an absent override; the refusal stays typed"
    );
    assert!(!connection.is_closed());
    let cleared = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    assert_eq!(
        cleared.outputs[0].scale_source,
        X11OutputScaleSource::DefaultPolicy
    );

    let worker = X11Worker::from_connection(connect()).unwrap();
    let id = match wait(
        &mut worker
            .submit(X11Operation::DiscoverOutputs(X11OutputOptions::default()))
            .unwrap(),
    ) {
        Ok(X11OperationResult::OutputsDiscovered(snapshot)) => snapshot.outputs[0].id,
        other => panic!("unexpected {other:?}"),
    };
    assert!(matches!(
        wait(
            &mut worker
                .submit(X11Operation::SetOutputScale {
                    output: id,
                    scale: scale(7, 4)
                })
                .unwrap()
        ),
        Ok(X11OperationResult::OutputScaleSet)
    ));
    assert_eq!(
        discover(&X11OutputOptions::default()).outputs[0].scale,
        scale(7, 4)
    );
    assert!(matches!(
        wait(&mut worker.submit(X11Operation::ClearOutputScale(id)).unwrap()),
        Ok(X11OperationResult::OutputScaleSet)
    ));
    assert_eq!(
        discover(&X11OutputOptions::default()).outputs[0].scale,
        ScaleFactor::default()
    );
    match wait(
        &mut worker
            .submit(X11Operation::ObserveDesktopSettings { screen: 0 })
            .unwrap(),
    ) {
        Ok(X11OperationResult::DesktopSettings(settings)) => assert!(settings.manager.is_none()),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn output_tracker_commits_changes_reuses_parsed_profiles_and_maps_geometry() {
    let _guard = IccGuard;
    let mut writer = connect();
    write_root_icc(&mut writer, PREDEFINED_CARDINAL, icc_profile());
    let mut connection = connect();
    let mut tracker = X11OutputTracker::default();
    assert!(tracker.current().is_none());
    let first = tracker
        .commit(
            connection
                .discover_outputs(&X11OutputOptions::default())
                .unwrap(),
        )
        .unwrap();
    assert!(first.previous.is_none());
    assert_eq!(first.changes.len(), 1);
    assert_eq!(first.changes[0].kind, X11OutputChangeKind::Added);
    let original = match &first.current.outputs[0].icc.state {
        X11OutputIccState::Parsed(profile) => Arc::clone(profile),
        other => panic!("unexpected {other:?}"),
    };
    let same = tracker
        .commit(
            connection
                .discover_outputs(&X11OutputOptions::default())
                .unwrap(),
        )
        .unwrap();
    assert!(same.changes.is_empty());
    match &same.current.outputs[0].icc.state {
        X11OutputIccState::Parsed(profile) => assert!(Arc::ptr_eq(profile, &original)),
        other => panic!("unexpected {other:?}"),
    }
    let screen = PixelRect::new(100, 100, 50, 50).unwrap();
    let binding = tracker
        .binding_for_rect(screen, RgbProfile::Srgb)
        .unwrap()
        .unwrap();
    assert!(tracker.binding_is_current(&binding));
    assert!(binding.profile.is_some());
    assert!(
        tracker
            .binding_for_rect(PixelRect::new(5000, 0, 10, 10).unwrap(), RgbProfile::Srgb)
            .unwrap()
            .is_none()
    );

    let name = same.current.outputs[0].name.clone();
    let scaled = X11OutputOptions {
        rules: vec![X11OutputRule {
            name,
            scale: Some(scale(3, 2)),
            profile: None,
            root_icc_property: None,
        }],
        ..X11OutputOptions::default()
    };
    let changed = tracker
        .commit(connection.discover_outputs(&scaled).unwrap())
        .unwrap();
    assert_eq!(changed.changes.len(), 1);
    assert_eq!(changed.changes[0].kind, X11OutputChangeKind::Changed);
    assert!(
        !tracker.binding_is_current(&binding),
        "a scale change retires older bindings"
    );
    let scaled_binding = tracker
        .binding_for_rect(screen, RgbProfile::Srgb)
        .unwrap()
        .unwrap();
    assert_eq!(
        scaled_binding
            .logical_to_root_rect(PixelRect::new(10, 20, 30, 40).unwrap())
            .unwrap(),
        PixelRect::new(15, 30, 45, 60).unwrap()
    );
    assert_eq!(
        scaled_binding
            .root_damage(PixelRect::new(1, 1, 1, 1).unwrap())
            .unwrap(),
        Some(PixelRect::new(1, 1, 2, 2).unwrap()),
        "damage expands outward to whole physical pixels"
    );
    assert_eq!(
        scaled_binding
            .root_damage(PixelRect::new(900, 0, 10, 10).unwrap())
            .unwrap(),
        None
    );
    assert_eq!(
        scaled_binding.root_to_logical_position(30, 45).unwrap(),
        (20.0, 30.0)
    );

    let mut unstable = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    unstable.stable_topology = false;
    assert!(matches!(
        tracker.commit(unstable),
        Err(X11Error::Invalid(_))
    ));
    let mut foreign = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    foreign.root = connection.peer_window(foreign.root.id() + 1).unwrap();
    assert!(matches!(tracker.commit(foreign), Err(X11Error::Invalid(_))));
    assert!(
        Arc::ptr_eq(tracker.current().unwrap(), &changed.current),
        "refused commits publish nothing"
    );
    let mut removed = connection
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    removed.outputs.clear();
    let update = tracker.commit(removed).unwrap();
    assert_eq!(update.changes[0].kind, X11OutputChangeKind::Removed);
}

#[test]
fn output_watch_installs_root_interests_classifies_events_and_restores_masks() {
    let _guard = ScaleGuard;
    let mut watcher = connect();
    let watcher_root = root(&watcher);
    let before = watcher.get_peer_event_mask(watcher_root).unwrap().events;
    let watch = watcher.watch_outputs().unwrap();
    assert_eq!(watcher.current_output_watch(), Some(watch));
    assert!(matches!(watcher.watch_outputs(), Err(X11Error::Invalid(_))));
    let installed = watcher.get_peer_event_mask(watcher_root).unwrap().events;
    assert_eq!(
        installed.bits(),
        before.bits() | X11EventMask::PROPERTY_CHANGED.bits() | X11EventMask::STRUCTURE.bits()
    );
    let snapshot = watcher
        .discover_outputs(&X11OutputOptions::default())
        .unwrap();
    assert!(!watch.needs_desktop_refresh(&snapshot));
    assert_eq!(watch.desktop_manager(), None);

    let mut writer = connect();
    let id = writer
        .discover_outputs(&X11OutputOptions::default())
        .unwrap()
        .outputs[0]
        .id;
    writer.set_output_scale(id, scale(2, 1)).unwrap();
    let mut errors = Vec::new();
    let notify = next_event(&mut watcher, &mut errors, |event| {
        matches!(event.kind, X11EventKind::Opaque { .. })
    })
    .expect("RandR property notification");
    assert!(watch.matches(&notify));
    assert!(watcher.output_event_is_current(watch, &notify));
    let root_change = hex_toolkit::x11::X11Event {
        sequence: Some(1),
        synthetic: false,
        kind: X11EventKind::PropertyChanged {
            window: watcher_root.id(),
            atom: 1,
            time_ms: 0,
            state: X11PropertyState::NewValue,
        },
    };
    assert!(watch.matches(&root_change));
    let mut synthetic = root_change.clone();
    synthetic.synthetic = true;
    assert!(!watch.matches(&synthetic));
    let elsewhere = hex_toolkit::x11::X11Event {
        kind: X11EventKind::PropertyChanged {
            window: watcher_root.id() + 1,
            atom: 1,
            time_ms: 0,
            state: X11PropertyState::NewValue,
        },
        ..root_change.clone()
    };
    assert!(!watch.matches(&elsewhere));

    watcher.unwatch_outputs(watch).unwrap();
    assert_eq!(watcher.current_output_watch(), None);
    assert_eq!(
        watcher.get_peer_event_mask(watcher_root).unwrap().events,
        before
    );
    assert!(!watcher.output_event_is_current(watch, &root_change));
    assert!(matches!(
        watcher.unwatch_outputs(watch),
        Err(X11Error::Invalid(_))
    ));

    let worker = X11Worker::from_connection(connect()).unwrap();
    let watch = match wait(&mut worker.submit(X11Operation::WatchOutputs).unwrap()) {
        Ok(X11OperationResult::OutputWatchInstalled(watch)) => watch,
        other => panic!("unexpected {other:?}"),
    };
    assert!(matches!(
        wait(&mut worker.submit(X11Operation::CurrentOutputWatch).unwrap()),
        Ok(X11OperationResult::OutputWatchCurrent(Some(current))) if current == watch
    ));
    match wait(
        &mut worker
            .submit(X11Operation::ObserveOutputEvent {
                watch,
                event: root_change.clone(),
            })
            .unwrap(),
    ) {
        Ok(X11OperationResult::OutputEventObserved { current, event }) => {
            assert!(current);
            assert_eq!(event, root_change);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        wait(&mut worker.submit(X11Operation::UnwatchOutputs(watch)).unwrap()),
        Ok(X11OperationResult::OutputWatchRemoved)
    ));
    assert!(matches!(
        wait(&mut worker.submit(X11Operation::CurrentOutputWatch).unwrap()),
        Ok(X11OperationResult::OutputWatchCurrent(None))
    ));
    writer.clear_output_scale(id).unwrap();
}

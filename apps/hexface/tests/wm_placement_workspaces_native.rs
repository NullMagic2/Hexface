//! Module: hexface.tests.wm_placement_workspaces_native
//! Purpose: Observe configured placement, state restoration and indexed workspace changes.
//! Created: 2026-12-07
//! Architecture: Private Xorg/bus fixtures execute installed-SDK Hexface. Independent clients
//! measure native geometry, desktop/state properties, monitor indices and persisted edit receipts.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::PixelRect;
use hexface::workspaces::*;
use hexface::x11::wm::X11WmConfigure;
use hexface::x11::*;
use hexface::xfconf::{XfconfChannel, XfconfValue as V};
use wm_contracts_support::*;

fn bounds(f: &mut Fixture, w: X11Window) -> PixelRect {
    let p = f.peer(w);
    let g = f.x.query_window_geometry(p).unwrap().geometry;
    let root = f.root();
    let o = f.x.translate_window_coordinates(p, root, 0, 0).unwrap();
    PixelRect::new(o.x.into(), o.y.into(), g.width.into(), g.height.into()).unwrap()
}
fn configure(f: &mut Fixture, w: X11Window, x: i16, y: i16, width: u16, height: u16) {
    let p = f.peer(w);
    f.x.wm_configure(
        p,
        X11WmConfigure {
            x: Some(x),
            y: Some(y),
            width: Some(width),
            height: Some(height),
            ..Default::default()
        },
    )
    .unwrap();
    f.x.synchronize().unwrap();
}
fn state(f: &mut Fixture, w: X11Window, operation: u32, names: &[&[u8]]) {
    let mut ids = [0; 2];
    for (slot, name) in ids.iter_mut().zip(names) {
        *slot = atom(&mut f.x, name).id();
    }
    f.message(w, b"_NET_WM_STATE", [operation, ids[0], ids[1], 2, 0]);
}
fn desktops(f: &mut Fixture) -> WorkspaceClient {
    f.until("workspace service ready", |f| {
        WorkspaceClient::connect(f.bus(), &f.server.name())
            .and_then(|mut c| c.get())
            .is_ok()
    });
    WorkspaceClient::connect(f.bus(), &f.server.name()).unwrap()
}
fn selected(f: &mut Fixture, n: u32) {
    let root = f.root();
    let message_type = atom(&mut f.x, b"_NET_CURRENT_DESKTOP");
    f.x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: root,
        message_type,
        payload: [n, 0, 0, 0, 0],
        event_mask: X11EventMask::from_bits(
            X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
        )
        .unwrap(),
    })
    .unwrap();
    f.x.synchronize().unwrap();
    f.until("desktop selected", |f| {
        f.root_words(b"_NET_CURRENT_DESKTOP") == [n]
    });
}
fn monitors(f: &mut Fixture) -> Vec<PixelRect> {
    let helper = f.window(0, 0, true);
    let result =
        f.x.desktop_operation(X11DesktopOperation::Native(
            X11NativeDesktopOperation::XineramaScreens { window: helper },
        ))
        .unwrap();
    f.x.destroy_window(helper).unwrap();
    let X11DesktopResult::Native(X11NativeDesktopResult::XineramaScreens(monitors)) = result else {
        panic!("monitor query")
    };
    monitors
}
fn stagger(f: &mut Fixture) {
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x160", "--fb", "1280x640",
        ],
    );
}
fn restart(f: &mut Fixture) {
    let selection = atom(&mut f.x, b"WM_S0");
    drop(f.manager.take());
    f.until("old manager selection retired", |f| {
        f.x.get_selection_owner(selection).unwrap().window.is_none()
    });
    f.start(120);
    f.until("replacement manager owns selection", |f| {
        f.x.get_selection_owner(selection).unwrap().window.is_some()
    });
}

#[test]
fn configured_center_mouse_smart_and_explicit_positions_use_actual_frames_and_live_policy() {
    let mut f = Fixture::new();
    f.set("placement_mode", V::String("center".into()));
    f.set("placement_ratio", V::I32(100));
    f.start(120);
    let a = f.window(20, 20, false);
    f.map(a);
    let frame = f.frame_bounds(a);
    assert_eq!(
        (frame.x(), frame.y()),
        (
            (1280 - i64::from(frame.width())) / 2,
            (800 - i64::from(frame.height())) / 2
        )
    );
    f.set("placement_mode", V::String("mouse".into()));
    f.tool(&["mousemove", "300", "300"]);
    f.tick();
    let b = f.window(20, 20, false);
    f.map(b);
    let fb = f.frame_bounds(b);
    assert_eq!(
        (fb.x(), fb.y()),
        (
            300 - i64::from(fb.width() / 2),
            300 - i64::from(fb.height() / 2)
        )
    );
    let c = f.window(30, 70, false);
    let mut hints = [0; 18];
    hints[0] = 1;
    f.put(c, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    f.map(c);
    assert_eq!((bounds(&mut f, c).x(), bounds(&mut f, c).y()), (30, 70));
    f.set("placement_mode", V::String("smart".into()));
    f.tick();
    let d = f.window(20, 20, false);
    f.map(d);
    let fd = f.frame_bounds(d);
    assert!(fd.intersection(frame).is_none());
    assert!(fd.intersection(fb).is_none());
    assert!(fd.intersection(f.frame_bounds(c)).is_none());
    f.set("placement_mode", V::String("bad".into()));
    f.tick();
    let e = f.window(20, 20, false);
    f.map(e);
    assert!(f.frame_bounds(e).intersection(fd).is_none());
    let parent = bounds(&mut f, a);
    let dialog = f.window(0, 0, false);
    f.put(dialog, b"WM_TRANSIENT_FOR", b"WINDOW", &[a.id()]);
    f.map(dialog);
    let child = bounds(&mut f, dialog);
    assert_eq!((child.x(), child.y()), (parent.x(), parent.y()));
}

#[test]
fn placement_uses_pointer_monitor_reservations_and_keeps_oversized_legal_clients_reachable() {
    let mut f = Fixture::new();
    stagger(&mut f);
    f.set("placement_mode", V::String("mouse".into()));
    f.set("placement_ratio", V::I32(100));
    f.start(120);
    f.tool(&["mousemove", "900", "360"]);
    let w = f.window(0, 0, false);
    f.map(w);
    let frame = f.frame_bounds(w);
    assert!(frame.x() >= 640 && frame.y() >= 160 && frame.right() <= 1280 && frame.bottom() <= 640);
    let dock = f.window(640, 160, false);
    let kind = atom(&mut f.x, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    f.put(dock, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[kind]);
    // Root-relative top strut reaches the staggered output's top and spans only that output.
    f.put(
        dock,
        b"_NET_WM_STRUT_PARTIAL",
        b"CARDINAL",
        &[0, 0, 210, 0, 0, 0, 0, 0, 640, 1279, 0, 0],
    );
    f.map(dock);
    f.tick();
    let large = f.window(0, 0, false);
    let mut hints = [0; 18];
    hints[0] = 1 << 4;
    hints[5] = 900;
    hints[6] = 700;
    f.put(large, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    f.map(large);
    let content = bounds(&mut f, large);
    let outer = f.frame_bounds(large);
    assert!(content.width() >= 900 && content.height() >= 700);
    assert_eq!((outer.x(), outer.y()), (640, 210));
    f.server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    f.tick();
    let outer = f.frame_bounds(large);
    assert!(outer.x() >= 0 && outer.x() < 640 && outer.y() >= 0 && outer.y() < 480);
    assert!(bounds(&mut f, large).width() >= 900);
}

#[test]
fn state_combinations_restore_floating_geometry_through_fullscreen_minimize_panel_and_density_changes()
 {
    let mut f = Fixture::new();
    f.start(120);
    let w = f.window(160, 210, false);
    f.map(w);
    configure(&mut f, w, 160, 210, 360, 240);
    f.until("floating geometry", |f| bounds(f, w).width() == 360);
    let original = bounds(&mut f, w);
    let hor = b"_NET_WM_STATE_MAXIMIZED_HORZ".as_slice();
    let ver = b"_NET_WM_STATE_MAXIMIZED_VERT".as_slice();
    let full = b"_NET_WM_STATE_FULLSCREEN".as_slice();
    for mask in 0..4 {
        state(&mut f, w, 0, &[hor, ver]);
        f.tick();
        if mask & 1 != 0 {
            state(&mut f, w, 1, &[hor]);
        }
        if mask & 2 != 0 {
            state(&mut f, w, 1, &[ver]);
        }
        f.tick();
        let before = bounds(&mut f, w);
        if mask & 1 == 0 {
            assert_eq!(
                (before.x(), before.width()),
                (original.x(), original.width())
            );
        }
        if mask & 2 == 0 {
            assert_eq!(
                (before.y(), before.height()),
                (original.y(), original.height())
            );
        }
        state(&mut f, w, 1, &[full]);
        f.until("fullscreen geometry", |f| {
            bounds(f, w) == PixelRect::new(0, 0, 1280, 800).unwrap()
        });
        f.message(w, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
        f.until("iconified fullscreen", |f| {
            f.words(w, b"WM_STATE").first() == Some(&3)
        });
        f.activate(w);
        state(&mut f, w, 0, &[full]);
        f.until("prior axis state restored", |f| bounds(f, w) == before);
        state(&mut f, w, 0, &[hor, ver]);
        f.until("floating baseline restored", |f| bounds(f, w) == original);
    }
    let dock = f.window(0, 0, false);
    let kind = atom(&mut f.x, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    f.put(dock, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[kind]);
    f.put(dock, b"_NET_WM_STRUT", b"CARDINAL", &[0, 0, 60, 0]);
    f.map(dock);
    state(&mut f, w, 1, &[hor, ver]);
    f.until("maximized panel workarea", |f| f.frame_bounds(w).y() == 60);
    state(&mut f, w, 1, &[full]);
    f.until("fullscreen ignores panel", |f| bounds(f, w).height() == 800);
    state(&mut f, w, 0, &[full]);
    f.until("maximized panel workarea restored", |f| {
        f.frame_bounds(w).y() == 60
    });
    state(&mut f, w, 0, &[hor, ver]);
    f.until("original floating geometry preserved", |f| {
        bounds(f, w) == original
    });
    let outputs = f.x.discover_outputs(&Default::default()).unwrap().outputs;
    for output in outputs {
        f.x.set_output_scale(output.id, hexface::ScaleFactor::new(5, 4).unwrap())
            .unwrap();
    }
    f.tick();
    let baseline = bounds(&mut f, w);
    state(&mut f, w, 1, &[hor]);
    f.tick();
    state(&mut f, w, 1, &[full]);
    f.tick();
    state(&mut f, w, 0, &[full]);
    f.tick();
    state(&mut f, w, 0, &[hor]);
    f.tick();
    let final_bounds = bounds(&mut f, w);
    assert_eq!(
        (final_bounds.width(), final_bounds.height()),
        (baseline.width(), baseline.height())
    );
}

#[test]
fn fullscreen_monitor_indices_span_staggered_outputs_reset_invalid_requests_and_reflow_after_removal()
 {
    let mut f = Fixture::new();
    stagger(&mut f);
    f.start(120);
    let list = monitors(&mut f);
    assert_eq!(list.len(), 2);
    let w = f.window(100, 140, false);
    f.map(w);
    let original = bounds(&mut f, w);
    let (left, right) = if list[0].x() < list[1].x() {
        (0, 1)
    } else {
        (1, 0)
    };
    f.message(
        w,
        b"_NET_WM_FULLSCREEN_MONITORS",
        [left, right, left, right, 2],
    );
    f.until("monitor selection published", |f| {
        f.words(w, b"_NET_WM_FULLSCREEN_MONITORS").len() == 4
    });
    state(&mut f, w, 1, &[b"_NET_WM_STATE_FULLSCREEN"]);
    f.until("fullscreen union", |f| {
        bounds(f, w) == PixelRect::new(0, 0, 1280, 640).unwrap()
    });
    f.message(
        w,
        b"_NET_WM_FULLSCREEN_MONITORS",
        [u32::MAX, u32::MAX, u32::MAX, u32::MAX, 2],
    );
    f.until("invalid indices reset to one monitor", |f| {
        f.words(w, b"_NET_WM_FULLSCREEN_MONITORS").is_empty() && bounds(f, w).width() == 640
    });
    f.message(
        w,
        b"_NET_WM_FULLSCREEN_MONITORS",
        [left, right, left, right, 2],
    );
    f.until("span restored", |f| bounds(f, w).width() == 1280);
    f.server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    f.until("removed output retires span", |f| {
        f.words(w, b"_NET_WM_FULLSCREEN_MONITORS").is_empty() && bounds(f, w).width() == 640
    });
    state(&mut f, w, 0, &[b"_NET_WM_STATE_FULLSCREEN"]);
    f.until("original floating bounds", |f| bounds(f, w) == original);
}

#[test]
fn indexed_workspace_edits_preserve_logical_selection_groups_sticky_clients_and_restart_desktops() {
    let mut f = Fixture::new();
    f.start(120);
    let mut c = desktops(&mut f);
    let s = c.get().unwrap();
    let s = c
        .apply(
            s.revision,
            WorkspaceSettings::new(
                5,
                vec!["A".into(), "B".into(), "C".into(), "D".into(), "E".into()],
            )
            .unwrap(),
        )
        .unwrap();
    let p = f.window(100, 140, false);
    f.map(p);
    let d = f.window(200, 200, false);
    f.put(d, b"WM_TRANSIENT_FOR", b"WINDOW", &[p.id()]);
    f.map(d);
    let sticky = f.window(300, 300, false);
    f.put(sticky, b"_NET_WM_DESKTOP", b"CARDINAL", &[u32::MAX]);
    f.map(sticky);
    f.message(p, b"_NET_WM_DESKTOP", [4, 2, 0, 0, 0]);
    selected(&mut f, 4);
    let s = c.insert(s.revision, 1, "Inserted").unwrap();
    assert_eq!(s.settings.count, 6);
    assert_eq!(s.current, 5);
    assert_eq!(
        &s.settings.names[..6],
        ["A", "Inserted", "B", "C", "D", "E"]
    );
    assert_eq!(f.words(p, b"_NET_WM_DESKTOP"), [5]);
    assert_eq!(f.words(d, b"_NET_WM_DESKTOP"), [5]);
    assert_eq!(f.words(sticky, b"_NET_WM_DESKTOP"), [u32::MAX]);
    assert_eq!(f.root_words(b"_NET_WORKAREA").len(), 24);
    assert!(c.delete(s.revision - 1, 0).is_err());
    let s = c.delete(s.revision, 2).unwrap();
    assert_eq!(s.current, 4);
    assert_eq!(&s.settings.names[..5], ["A", "Inserted", "C", "D", "E"]);
    assert_eq!(f.words(p, b"_NET_WM_DESKTOP"), [4]);
    restart(&mut f);
    assert!(c.get().is_err());
    let mut c = desktops(&mut f);
    let resumed = c.get().unwrap();
    assert_eq!(resumed.settings, s.settings);
    assert_eq!(f.words(p, b"_NET_WM_DESKTOP"), [4]);
    assert_eq!(f.words(d, b"_NET_WM_DESKTOP"), [4]);
    let s = c.delete(resumed.revision, 4).unwrap();
    assert_eq!(s.settings.count, 4);
    assert_eq!(f.words(p, b"_NET_WM_DESKTOP"), [3]);
    assert_eq!(f.words(sticky, b"_NET_WM_DESKTOP"), [u32::MAX]);
}

#[test]
fn workspace_navigation_honors_layout_corners_holes_and_live_wrap_settings_with_real_keyboard() {
    let mut f = Fixture::new();
    f.start(120);
    let mut c = desktops(&mut f);
    let s = c.get().unwrap();
    c.apply(s.revision, WorkspaceSettings::new(5, vec![]).unwrap())
        .unwrap();
    let root = f.root();
    put(
        &mut f.x,
        root,
        b"_NET_DESKTOP_LAYOUT",
        b"CARDINAL",
        &[0, 3, 2, 0],
    );
    selected(&mut f, 2);
    assert_eq!(c.navigate(1).unwrap().current, 0);
    f.set("wrap_layout", V::Bool(false));
    assert_eq!(c.navigate(0).unwrap().current, 0);
    selected(&mut f, 4);
    assert_eq!(c.navigate(1).unwrap().current, 4);
    f.set("wrap_cycle", V::Bool(false));
    assert_eq!(c.navigate(5).unwrap().current, 4);
    f.set("wrap_cycle", V::Bool(true));
    assert_eq!(c.navigate(5).unwrap().current, 0);
    f.set("wrap_layout", V::Bool(true));
    f.tick();
    f.tool(&["key", "ctrl+alt+Left"]);
    f.until("keyboard wraps workspace row", |f| {
        f.root_words(b"_NET_CURRENT_DESKTOP") == [2]
    });
    put(
        &mut f.x,
        root,
        b"_NET_DESKTOP_LAYOUT",
        b"CARDINAL",
        &[1, 3, 2, 2],
    );
    let before = c.get().unwrap().current;
    assert!(c.navigate(9).is_err());
    assert_eq!(c.get().unwrap().current, before);
}

#[test]
fn pending_workspace_edit_receipt_recovers_once_after_manager_restart_and_invalid_edits_do_not_persist()
 {
    let mut f = Fixture::new();
    f.start(120);
    let mut c = desktops(&mut f);
    let s = c.get().unwrap();
    for index in [4, 99] {
        assert!(c.delete(s.revision, index).is_err());
    }
    assert!(c.insert(s.revision, 99, "X").is_err());
    assert!(c.insert(s.revision, 1, "").is_err());
    assert_eq!(c.get().unwrap(), s);
    let w = f.window(100, 140, false);
    f.map(w);
    f.message(w, b"_NET_WM_DESKTOP", [3, 2, 0, 0, 0]);
    f.until("last desktop", |f| f.words(w, b"_NET_WM_DESKTOP") == [3]);
    let mut store = XfconfChannel::connect(f.bus(), WORKSPACE_CHANNEL).unwrap();
    let revision = s.revision + 1;
    // Inject a persisted in-flight operation, as left between intent save and WM acknowledgement.
    let pending = V::Array(vec![
        V::U32(2),
        V::U64(revision),
        V::U32(5),
        V::U32(4),
        V::Bool(true),
        V::U32(1),
        V::String("Workspace 1".into()),
        V::String("Recovered".into()),
        V::String("Workspace 2".into()),
        V::String("Workspace 3".into()),
        V::String("Workspace 4".into()),
    ]);
    store
        .set(WORKSPACE_STATE_PROPERTY, pending.clone())
        .unwrap();
    f.until("pending topology applied and canonicalized",|f| {matches!(store.get(WORKSPACE_STATE_PROPERTY),Ok(Some(V::Array(ref a))) if a.first()==Some(&V::U32(1))) && f.words(w,b"_NET_WM_DESKTOP")==[4]});
    // A crash after acknowledgement but before clearing the saved descriptor must not shift twice.
    store.set(WORKSPACE_STATE_PROPERTY, pending).unwrap();
    restart(&mut f);
    let mut c = desktops(&mut f);
    let resumed = c.get().unwrap();
    assert_eq!(resumed.settings.count, 5);
    assert_eq!(resumed.settings.names[1], "Recovered");
    assert_eq!(f.words(w, b"_NET_WM_DESKTOP"), [4]);
    let child = f.manager.as_ref().unwrap().0.id().to_string();
    assert!(
        std::process::Command::new("kill")
            .args(["-STOP", &child])
            .status()
            .unwrap()
            .success()
    );
    let pending_delete = V::Array(vec![
        V::U32(2),
        V::U64(resumed.revision + 1),
        V::U32(4),
        V::U32(5),
        V::Bool(false),
        V::U32(1),
        V::String("Workspace 1".into()),
        V::String("Workspace 2".into()),
        V::String("Workspace 3".into()),
        V::String("Workspace 4".into()),
    ]);
    store.set(WORKSPACE_STATE_PROPERTY, pending_delete).unwrap();
    restart(&mut f);
    let mut c = desktops(&mut f);
    assert_eq!(c.get().unwrap().settings.count, 4);
    assert_eq!(f.words(w, b"_NET_WM_DESKTOP"), [3]);
}

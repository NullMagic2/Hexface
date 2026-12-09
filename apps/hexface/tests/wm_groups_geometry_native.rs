//! Module: hexface.tests.wm_groups_geometry_native
//! Purpose: Observe transient layers, dynamic relationships and interactive geometry in X11.
//! Created: 2026-12-07
//! Architecture: Private Xorg/Xfconf fixtures execute Hexface; independent clients measure actual
//! frame order, focus, mapped state, pixels, configure notifications and input-grab availability.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::x11::*;
use hexface::xfconf::XfconfValue as V;
use hexface::{PixelDimensions, PixelRect, ScaleFactor};
use std::time::{Duration, Instant};
use wm_contracts_support::*;

fn client_bounds(f: &mut Fixture, w: X11Window) -> PixelRect {
    let p = f.peer(w);
    let g = f.x.query_window_geometry(p).unwrap().geometry;
    let root = f.root();
    let xy = f.x.translate_window_coordinates(p, root, 0, 0).unwrap();
    PixelRect::new(
        i64::from(xy.x),
        i64::from(xy.y),
        u32::from(g.width),
        u32::from(g.height),
    )
    .unwrap()
}
fn stack(f: &mut Fixture, windows: &[X11Window]) -> Vec<u32> {
    let frames = windows
        .iter()
        .map(|w| (f.frame(*w).id(), w.id()))
        .collect::<Vec<_>>();
    let root = f.root();
    f.x.query_window_tree(root)
        .unwrap()
        .children
        .iter()
        .filter_map(|w| {
            frames
                .iter()
                .find(|(frame, _)| *frame == w.id())
                .map(|(_, id)| *id)
        })
        .collect()
}
fn order_matches(f: &mut Fixture, windows: &[X11Window]) {
    let actual = stack(f, windows);
    let ids = windows.iter().map(|w| w.id()).collect::<Vec<_>>();
    let published = f
        .root_words(b"_NET_CLIENT_LIST_STACKING")
        .into_iter()
        .filter(|id| ids.contains(id))
        .collect::<Vec<_>>();
    assert_eq!(actual, published);
}
fn transient(f: &mut Fixture, w: X11Window, parent: X11Window, modal: bool) {
    f.put(w, b"WM_TRANSIENT_FOR", b"WINDOW", &[parent.id()]);
    if modal {
        let a = atom(&mut f.x, b"_NET_WM_STATE_MODAL").id();
        f.put(w, b"_NET_WM_STATE", b"ATOM", &[a]);
    }
}
fn geometry(f: &mut Fixture, w: X11Window, x: i32, y: i32, width: u32, height: u32, gravity: u32) {
    f.message(
        w,
        b"_NET_MOVERESIZE_WINDOW",
        [
            gravity | (15 << 8) | (1 << 12),
            x as u32,
            y as u32,
            width,
            height,
        ],
    );
}
fn released(f: &mut Fixture) {
    let helper = f.window(10, 10, true);
    f.x.map_window(helper).unwrap();
    f.x.synchronize().unwrap();
    let root = f.root();
    f.until("all geometry grab channels released", |f| {
        let r =
            f.x.acquire_drag_grab(helper, root, Vec::new(), None)
                .unwrap();
        if let Some(lease) = r.lease {
            f.x.retire_drag_grab(lease).unwrap();
            true
        } else {
            false
        }
    });
    f.x.destroy_window(helper).unwrap();
}
fn fill(f: &mut Fixture, w: X11Window, color: RgbaPixel) {
    let b = client_bounds(f, w);
    let surface =
        CpuSurface::new(PixelDimensions::new(b.width(), b.height()).unwrap(), color).unwrap();
    let (gc, _) = f.x.create_graphics_context(w).unwrap();
    f.x.upload_surface(w, gc, &surface, X11ImagePosition { x: 0, y: 0 })
        .unwrap();
    f.x.free_graphics_context(gc).unwrap();
    f.x.synchronize().unwrap();
}

#[test]
fn nested_dialogs_center_follow_workspace_minimization_and_survive_parent_destruction() {
    let mut f = Fixture::new();
    f.start(90);
    let p = f.window(100, 140, false);
    f.map(p);
    geometry(&mut f, p, 100, 140, 600, 400, 10);
    f.until("owner geometry", |f| client_bounds(f, p).width() == 600);
    let child = f.window(20, 20, false);
    transient(&mut f, child, p, false);
    f.map(child);
    let nested = f.window(50, 50, false);
    transient(&mut f, nested, child, true);
    f.map(nested);
    let parent = client_bounds(&mut f, p);
    let cb = client_bounds(&mut f, child);
    assert_eq!(
        cb.x(),
        parent.x() + (i64::from(parent.width()) - i64::from(cb.width())) / 2
    );
    assert_eq!(
        cb.y(),
        parent.y() + (i64::from(parent.height()) - i64::from(cb.height())) / 2
    );
    f.message(p, b"_NET_WM_DESKTOP", [2, 1, 0, 0, 0]);
    f.until("nested workspace inheritance", |f| {
        [p, child, nested]
            .iter()
            .all(|w| f.words(*w, b"_NET_WM_DESKTOP") == [2])
    });
    f.message(p, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("nested modal receives parent activation", |f| {
        f.focus() == Some(nested.id())
    });
    f.message(p, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    let hidden = atom(&mut f.x, b"_NET_WM_STATE_HIDDEN").id();
    f.until("owner hides dependent dialogs", |f| {
        [p, child, nested]
            .iter()
            .all(|w| f.words(*w, b"_NET_WM_STATE").contains(&hidden))
    });
    f.message(nested, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("activation restores owner chain", |f| {
        [p, child, nested]
            .iter()
            .all(|w| !f.words(*w, b"_NET_WM_STATE").contains(&hidden))
            && f.focus() == Some(nested.id())
    });
    f.x.destroy_window(p).unwrap();
    f.x.synchronize().unwrap();
    f.until("owner destroyed without deleting dialogs", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&p.id())
            && f.root_words(b"_NET_CLIENT_LIST").contains(&nested.id())
    });
    order_matches(&mut f, &[child, nested]);
}

#[test]
fn late_parent_changes_cycles_missing_parents_and_explicit_positions_are_deterministic() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.start(90);
    let p = f.window(100, 180, false);
    f.map(p);
    let late = f.window(600, 350, false);
    f.map(late);
    transient(&mut f, late, p, false);
    f.until("late transient centers", |f| {
        client_bounds(f, late).x() == client_bounds(f, p).x()
    });
    f.put(p, b"WM_TRANSIENT_FOR", b"WINDOW", &[late.id()]);
    f.tick();
    let before = stack(&mut f, &[p, late]);
    f.tick();
    assert_eq!(stack(&mut f, &[p, late]), before);
    order_matches(&mut f, &[p, late]);
    let absent = 0x7fff0000;
    f.put(late, b"WM_TRANSIENT_FOR", b"WINDOW", &[absent]);
    f.tick();
    f.activate(p);
    assert_eq!(f.focus(), Some(p.id()));
    let positioned = f.window(700, 400, false);
    let mut hints = [0; 18];
    hints[0] = 1 | (1 << 9);
    hints[17] = 10;
    f.put(positioned, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    transient(&mut f, positioned, p, false);
    f.map(positioned);
    assert_eq!(
        (
            client_bounds(&mut f, positioned).x(),
            client_bounds(&mut f, positioned).y()
        ),
        (700, 400)
    );
    let unmapped = f.window(300, 250, false);
    let waiting = f.window(25, 25, false);
    transient(&mut f, waiting, unmapped, false);
    f.map(waiting);
    f.map(unmapped);
    f.until("created but late-mapped parent resolves", |f| {
        client_bounds(f, waiting).x() == client_bounds(f, unmapped).x()
    });
    order_matches(&mut f, &[unmapped, waiting]);
}

#[test]
fn group_modal_uses_window_group_hint_without_transient_and_tracks_late_group_changes() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.start(90);
    let leader = f.window(0, 0, true);
    let a = f.window(100, 140, false);
    let b = f.window(500, 140, false);
    let other = f.window(800, 400, false);
    for w in [a, b] {
        let mut hints = [0; 9];
        hints[0] = 1 << 6;
        hints[8] = leader.id();
        f.put(w, b"WM_HINTS", b"WM_HINTS", &hints);
        f.map(w);
    }
    f.map(other);
    let dialog = f.window(300, 300, false);
    let mut hints = [0; 9];
    hints[0] = 1 << 6;
    hints[8] = leader.id();
    f.put(dialog, b"WM_HINTS", b"WM_HINTS", &hints);
    let modal = atom(&mut f.x, b"_NET_WM_STATE_MODAL").id();
    f.map(dialog);
    let owner_bounds = client_bounds(&mut f, a);
    f.message(dialog, b"_NET_WM_STATE", [1, modal, 0, 1, 0]);
    f.until(
        "late modal state creates and centers the group relationship",
        |f| {
            let bounds = client_bounds(f, dialog);
            bounds.x() == owner_bounds.x() && bounds.y() == owner_bounds.y()
        },
    );
    for parent in [a, b] {
        f.message(parent, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        f.until("group root redirects to modal", |f| {
            f.focus() == Some(dialog.id())
        });
    }
    f.activate(other);
    assert_eq!(f.focus(), Some(other.id()));
    f.x.destroy_window(leader).unwrap();
    f.x.synchronize().unwrap();
    f.tick();
    f.activate(a);
    assert_eq!(f.focus(), Some(a.id()));
    hints[8] = other.id();
    f.put(dialog, b"WM_HINTS", b"WM_HINTS", &hints);
    f.tick();
    f.activate(a);
    assert_eq!(f.focus(), Some(a.id()));
    f.message(other, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("late group follows new owner", |f| {
        f.focus() == Some(dialog.id())
    });
    let noinput = f.window(300, 300, false);
    let mut nofocus = hints;
    nofocus[0] |= 1;
    nofocus[1] = 0;
    f.put(noinput, b"WM_HINTS", b"WM_HINTS", &nofocus);
    f.put(noinput, b"_NET_WM_STATE", b"ATOM", &[modal]);
    f.map(noinput);
    f.message(other, b"_NET_WM_DESKTOP", [2, 1, 0, 0, 0]);
    f.until(
        "no-input modal retains its group workspace relationship",
        |f| f.words(noinput, b"_NET_WM_DESKTOP") == [2],
    );
    let ordered = stack(&mut f, &[other, noinput]);
    assert_eq!(ordered, [other.id(), noinput.id()]);
    f.activate(a);
    f.message(other, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("no-input modal cannot block the focusable dialog", |f| {
        f.focus() == Some(dialog.id())
    });
    order_matches(&mut f, &[a, b, other, dialog]);
}

#[test]
fn family_raise_lower_preserves_descendant_order_and_fullscreen_respects_docks_and_focus() {
    let mut f = Fixture::new();
    f.start(90);
    let dock = f.window(0, 0, false);
    let kind = atom(&mut f.x, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    f.put(dock, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[kind]);
    f.map(dock);
    let p = f.window(100, 170, false);
    f.map(p);
    let d = f.window(200, 250, false);
    transient(&mut f, d, p, false);
    f.map(d);
    let nested = f.window(250, 300, false);
    transient(&mut f, nested, d, false);
    f.map(nested);
    let other = f.window(800, 500, false);
    f.map(other);
    f.message(p, b"_NET_RESTACK_WINDOW", [2, other.id(), 0, 0, 0]);
    f.tick();
    let s = stack(&mut f, &[p, d, nested, other]);
    assert_eq!(s, [other.id(), p.id(), d.id(), nested.id()]);
    f.message(nested, b"_NET_RESTACK_WINDOW", [2, other.id(), 1, 0, 0]);
    f.tick();
    assert_eq!(
        stack(&mut f, &[p, d, nested, other]),
        [p.id(), d.id(), nested.id(), other.id()]
    );
    let full = atom(&mut f.x, b"_NET_WM_STATE_FULLSCREEN").id();
    f.message(p, b"_NET_WM_STATE", [1, full, 0, 1, 0]);
    f.message(p, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("fullscreen requested", |f| {
        f.words(p, b"_NET_WM_STATE").contains(&full)
    });
    f.activate(d);
    fill(&mut f, p, RgbaPixel::new(0, 0, 200, 255));
    fill(&mut f, dock, RgbaPixel::new(200, 0, 200, 255));
    let root = f.x.screen().root;
    f.until("active fullscreen family covers dock pixels", |f| {
        f.pixel(root, 20, 20) == [0, 0, 200]
    });
    let s = stack(&mut f, &[dock, p, d, nested]);
    assert!(s.iter().position(|id| *id == dock.id()) < s.iter().position(|id| *id == p.id()));
    f.activate(other);
    // Ordinary X11 clients repaint exposed regions after a previously obscured draw.
    fill(&mut f, dock, RgbaPixel::new(200, 0, 200, 255));
    f.until("unfocused fullscreen permits dock pixels", |f| {
        f.pixel(root, 20, 20) == [200, 0, 200]
    });
    let below = atom(&mut f.x, b"_NET_WM_STATE_BELOW").id();
    f.message(p, b"_NET_WM_STATE", [1, below, 0, 1, 0]);
    f.activate(d);
    fill(&mut f, p, RgbaPixel::new(0, 0, 200, 255));
    f.until(
        "active fullscreen elevates its whole family above docks",
        |f| f.pixel(root, 20, 20) == [0, 0, 200],
    );
    order_matches(&mut f, &[dock, p, d, nested, other]);
}

#[test]
fn keyboard_move_resize_commits_cancels_and_obeys_physical_size_increments() {
    let mut f = Fixture::new();
    f.set("snap_to_border", V::Bool(false));
    f.start(90);
    let w = f.window(200, 240, false);
    let mut hints = [0; 18];
    hints[0] = (1 << 4) | (1 << 6) | (1 << 8) | (1 << 9);
    hints[5] = 100;
    hints[6] = 80;
    hints[9] = 17;
    hints[10] = 13;
    hints[15] = 15;
    hints[16] = 20;
    hints[17] = 10;
    f.put(w, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    f.map(w);
    let original = client_bounds(&mut f, w);
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 10, 0, 1]);
    f.tick();
    f.tool(&["key", "Right", "Down"]);
    f.until("keyboard move changes geometry", |f| {
        client_bounds(f, w).x() > original.x() && client_bounds(f, w).y() > original.y()
    });
    f.tool(&["key", "Escape"]);
    f.until("keyboard cancel restores exact snapshot", |f| {
        client_bounds(f, w) == original
    });
    released(&mut f);
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tick();
    f.tool(&["key", "Right", "Down", "Return"]);
    f.until("keyboard resize commits", |f| {
        client_bounds(f, w).width() > original.width()
            && client_bounds(f, w).height() > original.height()
    });
    let b = client_bounds(&mut f, w);
    assert_eq!((b.width() - 15) % 17, 0);
    assert_eq!((b.height() - 20) % 13, 0);
    released(&mut f);
    f.activate(w);
    let committed = client_bounds(&mut f, w);
    f.tool(&["key", "alt+F7"]);
    f.tick();
    f.tool(&["key", "Right"]);
    f.until("Alt F7 enters owned move", |f| {
        client_bounds(f, w).x() > committed.x()
    });
    f.tool(&["key", "Escape"]);
    f.until("Alt F7 cancels", |f| client_bounds(f, w) == committed);
    f.tool(&["key", "alt+F8"]);
    f.tick();
    f.tool(&["key", "Down", "Return"]);
    f.until("Alt F8 enters owned resize", |f| {
        client_bounds(f, w).height() > committed.height()
    });
    released(&mut f);
}

#[test]
fn modifier_client_area_drags_handoff_pointer_and_disabled_modifier_replays_normal_clicks() {
    let mut f = Fixture::new();
    f.set("snap_to_border", V::Bool(false));
    f.start(90);
    let w = f.window(180, 240, false);
    f.map(w);
    let b = client_bounds(&mut f, w);
    let x = b.x() + 80;
    let y = b.y() + 80;
    f.tool(&[
        "mousemove",
        &x.to_string(),
        &y.to_string(),
        "keydown",
        "Alt_L",
        "mousedown",
        "1",
    ]);
    std::thread::sleep(Duration::from_millis(150));
    f.tool(&[
        "mousemove",
        &(x + 90).to_string(),
        &(y + 45).to_string(),
        "mouseup",
        "1",
        "keyup",
        "Alt_L",
    ]);
    f.until("Alt client move changes origin", |f| {
        client_bounds(f, w).x() == b.x() + 90 && client_bounds(f, w).y() == b.y() + 45
    });
    released(&mut f);
    let b = client_bounds(&mut f, w);
    let x = b.right() - 25;
    let y = b.bottom() - 25;
    f.tool(&[
        "mousemove",
        &x.to_string(),
        &y.to_string(),
        "keydown",
        "Alt_L",
        "mousedown",
        "3",
    ]);
    std::thread::sleep(Duration::from_millis(150));
    f.tool(&[
        "mousemove",
        &(x + 41).to_string(),
        &(y + 27).to_string(),
        "mouseup",
        "3",
        "keyup",
        "Alt_L",
    ]);
    f.until("Alt secondary client resize", |f| {
        client_bounds(f, w).width() == b.width() + 41
            && client_bounds(f, w).height() == b.height() + 27
    });
    released(&mut f);
    f.set("easy_click", V::String("None".into()));
    f.tick();
    let b = client_bounds(&mut f, w);
    f.tool(&[
        "mousemove",
        &(b.x() + 40).to_string(),
        &(b.y() + 40).to_string(),
        "keydown",
        "Alt_L",
        "mousedown",
        "1",
        "mousemove",
        &(b.x() + 90).to_string(),
        &(b.y() + 90).to_string(),
        "mouseup",
        "1",
        "keyup",
        "Alt_L",
    ]);
    f.tick();
    assert_eq!(client_bounds(&mut f, w), b);
}

#[test]
fn refused_grabs_foreign_cancels_changed_hints_and_destroyed_targets_release_only_owned_interactions()
 {
    let mut f = Fixture::new();
    f.start(90);
    let w = f.window(150, 240, false);
    f.map(w);
    let other = f.window(700, 350, false);
    f.map(other);
    let original = client_bounds(&mut f, w);
    let helper = f.window(5, 5, true);
    f.x.map_window(helper).unwrap();
    f.x.synchronize().unwrap();
    let root = f.root();
    let lease =
        f.x.acquire_drag_grab(helper, root, Vec::new(), None)
            .unwrap()
            .lease
            .unwrap();
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 10, 0, 1]);
    f.tick();
    assert_eq!(client_bounds(&mut f, w), original);
    f.x.retire_drag_grab(lease).unwrap();
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 10, 0, 1]);
    f.tick();
    f.message(other, b"_NET_WM_MOVERESIZE", [0, 0, 11, 0, 1]);
    f.tool(&["key", "Right"]);
    f.until("foreign cancel cannot end another client's move", |f| {
        client_bounds(f, w).x() > original.x()
    });
    f.tool(&["key", "Escape"]);
    f.until("owner cancel restores geometry", |f| {
        client_bounds(f, w) == original
    });
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tick();
    f.tool(&["key", "Right"]);
    let mut hints = [0; 18];
    hints[0] = 1 << 4;
    hints[5] = 500;
    hints[6] = 100;
    f.put(w, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    f.until("new hints cancel and constrain", |f| {
        client_bounds(f, w).width() >= 500
    });
    released(&mut f);
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tick();
    f.x.destroy_window(w).unwrap();
    f.x.synchronize().unwrap();
    f.until("destroyed interactive target retired", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&w.id())
    });
    released(&mut f);
}

#[test]
fn all_explicit_gravities_apply_to_core_and_ewmh_requests_with_coherent_configure_notifications() {
    let mut f = Fixture::new();
    f.start(90);
    let w = f.window(200, 220, false);
    f.map(w);
    for gravity in 1..=10 {
        let mut hints = [0; 18];
        hints[0] = 1 << 9;
        hints[17] = gravity;
        f.put(w, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
        f.tick();
        let e = f.words(w, b"_NET_FRAME_EXTENTS");
        let ext = hexface::desktop_wm::DesktopFrameExtents {
            left: e[0],
            right: e[1],
            top: e[2],
            bottom: e[3],
        };
        let offset = hexface::window_geometry::WindowGravity::new(gravity)
            .unwrap()
            .offset(ext);
        geometry(&mut f, w, 350, 260, 310, 170, gravity);
        let wanted = PixelRect::new(350 + offset.0, 260 + offset.1, 310, 170).unwrap();
        f.until("EWMH gravity geometry", |f| client_bounds(f, w) == wanted);
        let p = f.peer(w);
        f.x.wm_configure(
            p,
            hexface::x11::wm::X11WmConfigure {
                x: Some(480),
                y: Some(400),
                width: Some(333),
                height: Some(180),
                ..Default::default()
            },
        )
        .unwrap();
        f.x.synchronize().unwrap();
        let wanted = PixelRect::new(480 + offset.0, 400 + offset.1, 333, 180).unwrap();
        f.until("ICCCM gravity geometry", |f| client_bounds(f, w) == wanted);
        let end = Instant::now() + WAIT;
        let mut notified = false;
        while Instant::now() < end && !notified {
            if let Some(X11ServerMessage::Event(X11Event {
                synthetic: true,
                kind:
                    X11EventKind::Configure {
                        window, geometry, ..
                    },
                ..
            })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
            {
                notified = window == w.id()
                    && i64::from(geometry.x) == wanted.x()
                    && i64::from(geometry.y) == wanted.y()
                    && u32::from(geometry.width) == wanted.width()
                    && u32::from(geometry.height) == wanted.height();
            }
        }
        assert!(notified, "gravity {gravity} configure notification");
    }
    let before = client_bounds(&mut f, w);
    geometry(&mut f, w, 40_000, 200, 320, 180, 10);
    f.tick();
    assert_eq!(client_bounds(&mut f, w), before);
    geometry(&mut f, w, 400, 300, 320, 180, 99);
    f.tick();
    assert_eq!(client_bounds(&mut f, w), before);
}

#[test]
fn keyboard_resize_keeps_physical_increments_at_fractional_and_double_density() {
    for (n, d) in [(5, 4), (2, 1)] {
        let mut f = Fixture::new();
        for o in f.x.discover_outputs(&Default::default()).unwrap().outputs {
            f.x.set_output_scale(o.id, ScaleFactor::new(n, d).unwrap())
                .unwrap();
        }
        f.set("snap_to_border", V::Bool(false));
        f.start(90);
        let w = f.window(200, 250, false);
        let mut hints = [0; 18];
        hints[0] = (1 << 6) | (1 << 8);
        hints[9] = 7;
        hints[10] = 11;
        hints[15] = 0;
        hints[16] = 0;
        f.put(w, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
        f.map(w);
        let before = client_bounds(&mut f, w);
        f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
        f.tick();
        f.tool(&["key", "Right", "Down", "Return"]);
        f.until("density-aware keyboard resize", |f| {
            client_bounds(f, w).width() > before.width()
                && client_bounds(f, w).height() > before.height()
        });
        let after = client_bounds(&mut f, w);
        assert_eq!(after.width() % 7, 0);
        assert_eq!(after.height() % 11, 0);
        assert_eq!((after.x(), after.y()), (before.x(), before.y()));
        released(&mut f);
    }
}

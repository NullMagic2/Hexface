//! Module: hex_toolkit.tests.verify_desktop_wm
//! Purpose: Verify native WM decorations, reservations, state placement and output recovery.
//! Created: 2026-11-27
//! Architecture: Policy checks cover physical/logical boundaries. A private dummy Xorg runs
//! the actual session executable; an independent Rust X11 client observes frames and geometry.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

use hex_toolkit::desktop_snap::*;
use hex_toolkit::desktop_wm::*;
use hex_toolkit::x11::*;
use hex_toolkit::{PixelRect, ScaleFactor};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_WORKAREAS_PROPERTY: &[u8] = b"_HEXTK_OUTPUT_WORKAREAS";
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const TIMEOUT: Duration = Duration::from_secs(15);
const STEP: Duration = Duration::from_millis(20);
const LEFT: &str = "DUMMY0";
const RIGHT: &str = "DUMMY1";

fn rect(x: i64, y: i64, width: u32, height: u32) -> PixelRect {
    PixelRect::new(x, y, width, height).unwrap()
}

#[test]
fn exact_frame_extents_and_inner_outer_geometry_agree_at_all_required_scales() {
    for (n, d, border, title) in [(1, 1, 4, 32), (5, 4, 5, 40), (3, 2, 6, 48), (2, 1, 8, 64)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let extents = DesktopFrameExtents::for_scale(scale, true, false);
        assert_eq!(
            (extents.left, extents.right, extents.top, extents.bottom),
            (border, border, title, border)
        );
        let client = rect(-100, 120, 300, 200);
        assert_eq!(extents.inner(extents.outer(client)), client);
        assert_eq!(
            DesktopFrameExtents::for_scale(scale, false, false),
            DesktopFrameExtents::default()
        );
        assert_eq!(
            DesktopFrameExtents::for_scale(scale, true, true),
            DesktopFrameExtents::default()
        );
    }
}

#[test]
fn reservations_stay_on_their_own_output_in_horizontal_and_vertical_layouts() {
    let left = rect(0, 0, 640, 480);
    let right = rect(640, 0, 640, 480);
    let lower = rect(0, 480, 640, 480);
    let reservations = [
        DesktopReservation {
            bounds: rect(0, 0, 640, 45),
            edge: DesktopReservationEdge::Top,
        },
        DesktopReservation {
            bounds: rect(640, 0, 640, 72),
            edge: DesktopReservationEdge::Top,
        },
        DesktopReservation {
            bounds: rect(0, 480, 640, 54),
            edge: DesktopReservationEdge::Top,
        },
    ];
    assert_eq!(desktop_workarea(left, &reservations), rect(0, 45, 640, 435));
    assert_eq!(
        desktop_workarea(right, &reservations),
        rect(640, 72, 640, 408)
    );
    assert_eq!(
        desktop_workarea(lower, &reservations),
        rect(0, 534, 640, 426)
    );
    let mut partial = [0; 12];
    partial[2] = 72;
    partial[8] = 640;
    partial[9] = 1279;
    let parsed = strut_reservations(rect(0, 0, 1280, 480), &partial);
    assert_eq!(desktop_workarea(left, &parsed), left);
    assert_eq!(desktop_workarea(right, &parsed), rect(640, 72, 640, 408));
    partial[8] = 900;
    partial[9] = 800;
    assert!(strut_reservations(left, &partial).is_empty());
}

#[test]
fn publication_rejects_partial_duplicate_and_out_of_bounds_workareas() {
    let bounds = rect(640, 0, 640, 480);
    let valid = [WORKAREA_VERSION, 640, 0, 640, 480, 640, 72, 640, 408];
    assert_eq!(
        published_workarea(&valid, bounds),
        Some(rect(640, 72, 640, 408))
    );
    assert!(published_workarea(&valid[..valid.len() - 1], bounds).is_none());
    let mut invalid = valid.to_vec();
    invalid[8] = 409;
    assert!(published_workarea(&invalid, bounds).is_none());
    let mut duplicate = valid.to_vec();
    duplicate.extend(&valid[1..]);
    assert!(published_workarea(&duplicate, bounds).is_none());
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hextk-wm-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

fn wm_message(
    connection: &mut X11Connection,
    window: X11PeerWindow,
    name: &[u8],
    payload: [u32; 5],
) {
    let message_type = atom(connection, name);
    let destination = connection.peer_window(connection.screen().root).unwrap();
    connection
        .desktop_operation(X11DesktopOperation::SelectedClientMessage {
            destination,
            window,
            message_type,
            payload,
            event_mask: X11EventMask::from_bits(
                X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
            )
            .unwrap(),
        })
        .unwrap();
    connection.synchronize().unwrap();
}

fn reset_drag_window(c: &mut X11Connection, peer: X11PeerWindow) {
    let home = rect(75, 80, 250, 205);
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(home).words().unwrap(),
    );
    until(c, "drag home placement", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(home).words()
    });
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(c, "drag home clear", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
}

fn pointer_to(server: &fakes::FakeXorg, x: i32, y: i32) {
    server.tool_ok("xdotool", &["mousemove", &x.to_string(), &y.to_string()]);
}

fn released_drag_channels(c: &mut X11Connection, window: X11Window) {
    let root = c.peer_window(c.screen().root).unwrap();
    until(c, "pointer or keyboard grab leaked", |c| {
        let report = c.acquire_drag_grab(window, root, Vec::new(), None).unwrap();
        if let Some(lease) = report.lease {
            c.retire_drag_grab(lease).unwrap();
            assert!(
                words(c, root, SNAP_PREVIEW_PROPERTY).is_empty(),
                "preview outlived its input grab"
            );
            assert!(
                words(c, root, SNAP_PICKER_PROPERTY).is_empty(),
                "picker outlived its input grab"
            );
            true
        } else {
            false
        }
    });
}

fn picker_shape(
    c: &mut X11Connection,
    peer: X11PeerWindow,
    root: X11PeerWindow,
) -> DesktopSnapPickerGeometry {
    let record = words(c, root, SNAP_PICKER_PROPERTY);
    assert_eq!(record.len(), 11);
    assert_eq!(record[1], peer.id());
    let parent = c.query_window_tree(peer).unwrap().parent.unwrap();
    let frame = bounds(c, parent);
    let extents = words(c, peer, b"_NET_FRAME_EXTENTS");
    let scale = ScaleFactor::new(record[7], record[8]).unwrap();
    let button = scale.snap_edge(32).unwrap() as u32;
    let anchor = rect(
        frame.right() - i64::from(button * 2),
        frame.y() + i64::from(extents[0]),
        button,
        extents[2] - extents[0],
    );
    let output = if frame.x() >= 640 {
        rect(640, 0, 640, 480)
    } else {
        rect(0, 0, 640, 480)
    };
    let area = published_workarea(&words(c, root, OUTPUT_WORKAREAS_PROPERTY), output).unwrap();
    let shape = DesktopSnapPickerGeometry::new(anchor, area, scale).unwrap();
    assert_eq!(
        shape.bounds,
        rect(
            i64::from(record[3] as i32),
            i64::from(record[4] as i32),
            record[5],
            record[6]
        )
    );
    let popup = c.peer_window(record[2]).unwrap();
    assert_eq!(bounds(c, popup), shape.bounds);
    shape
}

fn right_open_picker(
    c: &mut X11Connection,
    server: &fakes::FakeXorg,
    peer: X11PeerWindow,
    root: X11PeerWindow,
) {
    let parent = c.query_window_tree(peer).unwrap().parent.unwrap();
    let frame = bounds(c, parent);
    let extents = words(c, peer, b"_NET_FRAME_EXTENTS");
    let button = i64::from(extents[0]) * 8;
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            &(frame.right() - button * 3 / 2).to_string(),
            &(frame.y() + i64::from(extents[2] / 2)).to_string(),
            "click",
            "3",
        ],
    );
    until(c, "maximize layout picker did not open", |c| {
        let value = words(c, root, SNAP_PICKER_PROPERTY);
        value.len() == 11 && value[1] == peer.id()
    });
}

#[test]
fn picker_applies_all_regions_at_each_density_and_stays_out_of_the_client_list() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let probe = fixture.probe;
    let root = c.peer_window(c.screen().root).unwrap();
    let probe_peer = c.peer_window(probe.id()).unwrap();
    let left = c
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    for (n, d, border, title) in [(1, 1, 4, 32), (5, 4, 5, 40), (3, 2, 6, 48), (2, 1, 8, 64)] {
        c.set_output_scale(left, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        until(c, "picker density not observed", |c| {
            words(c, probe_peer, b"_NET_FRAME_EXTENTS") == [border, border, title, border]
        });
        for (index, layout) in DesktopSnapLayout::ALL.into_iter().enumerate() {
            reset_drag_window(c, peer);
            right_open_picker(c, server, peer, root);
            let shape = picker_shape(c, peer, root);
            let record = words(c, root, SNAP_PICKER_PROPERTY);
            assert_eq!(record[10], (1 << DesktopSnapLayout::ALL.len()) - 1);
            assert!(!words(c, root, b"_NET_CLIENT_LIST").contains(&record[2]));
            assert!(
                c.query_window_attributes(c.peer_window(record[2]).unwrap())
                    .unwrap()
                    .override_redirect
            );
            let cell = shape.cells[index];
            server.tool_ok(
                "xdotool",
                &[
                    "mousemove",
                    &(cell.x() + i64::from(cell.width() / 2)).to_string(),
                    &(cell.y() + i64::from(cell.height() / 2)).to_string(),
                    "click",
                    "1",
                ],
            );
            let expected = layout.region(rect(0, 45, 640, 435)).unwrap();
            until(c, "picker did not commit its selected layout", |c| {
                words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(expected).words()
                    && words(c, root, SNAP_PICKER_PROPERTY).is_empty()
            });
            released_drag_channels(c, probe);
        }
    }
    let right_home = rect(715, 96, 250, 205);
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(right_home).words().unwrap(),
    );
    until(c, "right output picker owner placement", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(right_home).words()
    });
    right_open_picker(c, server, peer, root);
    let shape = picker_shape(c, peer, root);
    assert_eq!(
        shape.bounds.intersection(rect(640, 72, 640, 408)),
        Some(shape.bounds)
    );
    let cell = shape.cells[7];
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            &(cell.x() + i64::from(cell.width() / 2)).to_string(),
            &(cell.y() + i64::from(cell.height() / 2)).to_string(),
            "click",
            "1",
        ],
    );
    until(
        c,
        "picker used the wrong output for its selected region",
        |c| {
            words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(960, 276, 320, 204)).words()
                && words(c, root, SNAP_PICKER_PROPERTY).is_empty()
        },
    );
    released_drag_channels(c, probe);
}

#[test]
fn picker_supports_hover_keyboard_disabled_choices_and_cancellation() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let window = fixture.window;
    let probe = fixture.probe;
    let root = c.peer_window(c.screen().root).unwrap();
    reset_drag_window(c, peer);
    pointer_to(server, 265, 100);
    until(c, "hover did not open layout picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).len() == 11
    });
    server.tool_ok("xdotool", &["key", "Escape"]);
    until(c, "Escape did not dismiss picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
    // Moving away before the deadline must not leave a stale hover timer.
    pointer_to(server, 265, 100);
    pointer_to(server, 400, 250);
    std::thread::sleep(Duration::from_millis(700));
    assert!(words(c, root, SNAP_PICKER_PROPERTY).is_empty());
    pointer_to(server, 265, 100);
    until(c, "second hover did not open picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).len() == 11
    });
    server.tool_ok("xdotool", &["click", "1"]);
    let maximized = atom(c, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    until(c, "maximize click was lost while picker was open", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
            && words(c, peer, b"_NET_WM_STATE").contains(&maximized)
    });
    released_drag_channels(c, probe);
    reset_drag_window(c, peer);
    wm_message(c, peer, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
    until(c, "picker keyboard owner not active", |c| {
        words(c, root, b"_NET_ACTIVE_WINDOW") == [window.id()]
    });
    server.tool_ok("xdotool", &["key", "Super_L+z"]);
    until(c, "Super+Z did not open picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).len() == 11
    });
    server.tool_ok("xdotool", &["key", "End", "Return"]);
    until(c, "keyboard picker did not maximize", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Placed(rect(0, 45, 640, 435)).words()
            && words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
    reset_drag_window(c, peer);
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = 1 << 4;
    hints[5] = 400;
    hints[6] = 100;
    set_words(c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    c.synchronize().unwrap();
    until(c, "new minimum applied before picker targeting", |c| {
        bounds(c, peer).width() >= 400
    });
    right_open_picker(c, server, peer, root);
    let shape = picker_shape(c, peer, root);
    assert_eq!(
        words(c, root, SNAP_PICKER_PROPERTY)[10],
        (1 << 2) | (1 << 3) | (1 << 8)
    );
    let cell = shape.cells[0];
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            &(cell.x() + i64::from(cell.width() / 2)).to_string(),
            &(cell.y() + i64::from(cell.height() / 2)).to_string(),
            "click",
            "1",
        ],
    );
    until(c, "disabled cell did not remain disabled", |c| {
        let value = words(c, root, SNAP_PICKER_PROPERTY);
        value.len() == 11 && value[9] == 0
    });
    server.tool_ok("xdotool", &["key", "Home", "Return"]);
    until(c, "picker failed to skip disabled regions", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Placed(rect(0, 45, 640, 217)).words()
            && words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
    right_open_picker(c, server, peer, root);
    server.tool_ok("xdotool", &["mousemove", "620", "470", "click", "1"]);
    until(c, "outside click did not dismiss picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
}

#[test]
fn picker_retires_on_hiding_owner_destruction_and_topology_changes() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let window = fixture.window;
    let probe = fixture.probe;
    let root = c.peer_window(c.screen().root).unwrap();
    reset_drag_window(c, peer);
    right_open_picker(c, server, peer, root);
    wm_message(c, peer, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    until(c, "hidden owner retained picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
            && words(c, peer, b"WM_STATE").first() == Some(&3)
    });
    released_drag_channels(c, probe);
    wm_message(c, peer, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
    until(c, "owner did not return", |c| {
        c.query_window_attributes(peer).unwrap().map_state == X11WindowMapState::Viewable
    });
    right_open_picker(c, server, peer, root);
    server.tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(c, "topology change retained picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
    right_open_picker(c, server, peer, root);
    c.destroy_window(window).unwrap();
    c.synchronize().unwrap();
    until(c, "destroyed owner retained picker", |c| {
        words(c, root, SNAP_PICKER_PROPERTY).is_empty()
    });
    released_drag_channels(c, probe);
}

fn preview_ids(c: &mut X11Connection, root: X11PeerWindow) -> Vec<u32> {
    words(c, root, SNAP_PREVIEW_PROPERTY)
        .get(8..)
        .unwrap_or_default()
        .to_vec()
}

fn preview_pixel(
    server: &fakes::FakeXorg,
    window: u32,
    x: usize,
    y: usize,
    path: &std::path::Path,
) -> [u8; 3] {
    const HEADER_BYTES: usize = 100;
    const COLOR_RECORD_BYTES: usize = 12;
    const HEADER_SIZE: usize = 0;
    const BYTE_ORDER: usize = 7;
    const BITS_PER_PIXEL: usize = 11;
    const BYTES_PER_LINE: usize = 12;
    const RED_MASK: usize = 14;
    const COLOR_COUNT: usize = 19;
    server.tool_ok(
        "xwd",
        &[
            "-silent",
            "-id",
            &window.to_string(),
            "-out",
            path.to_str().unwrap(),
        ],
    );
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() >= HEADER_BYTES);
    let word =
        |index: usize| u32::from_be_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
    assert_eq!(word(BITS_PER_PIXEL), 32);
    assert_eq!(word(BYTE_ORDER), 0);
    let offset = word(HEADER_SIZE) as usize
        + word(COLOR_COUNT) as usize * COLOR_RECORD_BYTES
        + y * word(BYTES_PER_LINE) as usize
        + x * 4;
    let pixel = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    [RED_MASK, RED_MASK + 1, RED_MASK + 2].map(|index| {
        let mask = word(index);
        ((pixel & mask) >> mask.trailing_zeros()) as u8
    })
}

#[test]
fn snap_preview_matches_constrained_target_pixels_and_retires_with_the_drag() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let window = fixture.window;
    let probe = fixture.probe;
    let root = c.peer_window(c.screen().root).unwrap();
    let probe_peer = c.peer_window(probe.id()).unwrap();
    let left_output = c
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    let capture = fixture._directory.0.join("preview.xwd");
    let target = rect(0, 45, 320, 435);
    for (n, d, border, title, stroke) in [
        (1, 1, 4, 32, 3),
        (5, 4, 5, 40, 4),
        (3, 2, 6, 48, 5),
        (2, 1, 8, 64, 6),
    ] {
        c.set_output_scale(left_output, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        until(c, "preview target density", |c| {
            words(c, probe_peer, b"_NET_FRAME_EXTENTS") == [border, border, title, border]
        });
        reset_drag_window(c, peer);
        server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
        pointer_to(server, 0, 240);
        until(c, "preview metadata not published", |c| {
            let value = words(c, root, SNAP_PREVIEW_PROPERTY);
            value.len() == 12
                && value[..8] == [SNAP_PROTOCOL_VERSION, window.id(), 0, 45, 320, 435, n, d]
        });
        let ids = preview_ids(c, root);
        let expected = DesktopSnapPreviewGeometry {
            frame: target,
            scale: ScaleFactor::new(n, d).unwrap(),
        }
        .strips()
        .unwrap();
        let clients = words(c, root, b"_NET_CLIENT_LIST");
        let center = DesktopSnapPoint { x: 160, y: 262 };
        for (&id, &area) in ids.iter().zip(&expected) {
            let native = c.peer_window(id).unwrap();
            let attributes = c.query_window_attributes(native).unwrap();
            assert!(attributes.override_redirect);
            assert_eq!(attributes.map_state, X11WindowMapState::Viewable);
            assert_eq!(bounds(c, native), area);
            assert!(!center.is_inside(area));
            assert!(!clients.contains(&id));
        }
        assert_eq!(words(c, root, b"_NET_ACTIVE_WINDOW"), [window.id()]);
        assert_eq!(
            preview_pixel(server, ids[0], 20, 0, &capture),
            [235, 242, 255]
        );
        assert_eq!(
            preview_pixel(server, ids[0], 20, stroke - 1, &capture),
            [45, 133, 245]
        );
        server.tool_ok("xrefresh", &[]);
        until(c, "exposed preview was not repainted", |_| {
            preview_pixel(server, ids[0], 20, stroke - 1, &capture) == [45, 133, 245]
        });
        assert_eq!(preview_ids(c, root), ids);
        pointer_to(server, 1, 240);
        until(c, "unchanged preview target lost", |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Pending(target).words()
        });
        assert_eq!(
            preview_ids(c, root),
            ids,
            "unchanged target reallocated native strips"
        );
        server.tool_ok("xdotool", &["mouseup", "1"]);
        until(c, "preview survived committed snap", |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(target).words()
                && words(c, root, SNAP_PREVIEW_PROPERTY).is_empty()
        });
        let children = c.query_window_tree(root).unwrap().children;
        assert!(
            ids.iter()
                .all(|id| children.iter().all(|child| child.id() != *id))
        );
        released_drag_channels(c, probe);
    }
    // A constrained application previews its legal frame, rather than the nominal region.
    c.set_output_scale(left_output, ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    until(c, "constraint preview density", |c| {
        words(c, probe_peer, b"_NET_FRAME_EXTENTS") == [5, 5, 40, 5]
    });
    reset_drag_window(c, peer);
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = (1 << 4) | (1 << 5) | (1 << 6);
    hints[5] = 80;
    hints[6] = 60;
    hints[7] = 205;
    hints[8] = 133;
    hints[9] = 10;
    hints[10] = 5;
    set_words(c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 1279, 479);
    let legal = rect(1064, 278, 216, 202);
    until(c, "constrained corner preview", |c| {
        let value = words(c, root, SNAP_PREVIEW_PROPERTY);
        value.len() == 12
            && value[..8]
                == [
                    SNAP_PROTOCOL_VERSION,
                    window.id(),
                    1064,
                    278,
                    216,
                    202,
                    2,
                    1,
                ]
    });
    let ids = preview_ids(c, root);
    pointer_to(server, 300, 240);
    until(c, "leaving target retained preview", |c| {
        words(c, root, SNAP_PREVIEW_PROPERTY).is_empty()
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    let children = c.query_window_tree(root).unwrap().children;
    assert!(
        ids.iter()
            .all(|id| children.iter().all(|child| child.id() != *id))
    );
    pointer_to(server, 1279, 479);
    until(c, "preview did not return", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Pending(legal).words()
            && !preview_ids(c, root).is_empty()
    });
    server.tool_ok("xdotool", &["key", "Escape"]);
    until(c, "Escape retained preview", |c| {
        words(c, root, SNAP_PREVIEW_PROPERTY).is_empty()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
}

// Fields retire the WM and client connection before its private server and files.
struct DragFixture {
    manager: Process,
    c: X11Connection,
    server: fakes::FakeXorg,
    window: X11Window,
    probe: X11Window,
    peer: X11PeerWindow,
    parent: X11PeerWindow,
    _directory: Directory,
}

impl DragFixture {
    fn new() -> Self {
        let directory = Directory::new();
        let server = fakes::FakeXorg::start_with_root(
            &[
                fakes::FakeXorgDevice::Keyboard,
                fakes::FakeXorgDevice::Mouse,
            ],
            &directory.0.join("server"),
        );
        server.tool_ok("xrandr", &["--addmode", RIGHT, "640x480"]);
        server.tool_ok(
            "xrandr",
            &[
                "--output", LEFT, "--mode", "640x480", "--pos", "0x0", "--output", RIGHT, "--mode",
                "640x480", "--pos", "640x0", "--fb", "1280x480",
            ],
        );
        let mut c =
            X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT)
                .unwrap();
        for output in c.discover_outputs(&Default::default()).unwrap().outputs {
            c.set_output_scale(
                output.id,
                if output.name == LEFT {
                    ScaleFactor::new(5, 4).unwrap()
                } else {
                    ScaleFactor::new(2, 1).unwrap()
                },
            )
            .unwrap();
        }
        let root = c.peer_window(c.screen().root).unwrap();
        let log = std::fs::File::create(directory.0.join("wm.log")).unwrap();
        let manager = Process(
            Command::new(
                std::env::var_os("HEXTK_TEST_WM_BINARY").unwrap_or_else(|| PROGRAM.into()),
            )
            .args([
                "--window-manager",
                "--display",
                &server.name(),
                "--duration",
                "120",
                "--config",
                directory.0.join("scales.json").to_str().unwrap(),
            ])
            .env("XAUTHORITY", directory.0.join("absent"))
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
        );
        until(&mut c, "drag manager initialization", |c| {
            !words(c, root, SNAP_LAYOUTS_PROPERTY).is_empty()
        });
        let _left_panel = panel(&mut c, 0, 0, 45);
        let _right_panel = panel(&mut c, 640, 0, 72);
        until(&mut c, "drag workareas", |c| {
            let values = words(c, root, OUTPUT_WORKAREAS_PROPERTY);
            published_workarea(&values, rect(0, 0, 640, 480)) == Some(rect(0, 45, 640, 435))
                && published_workarea(&values, rect(640, 0, 640, 480))
                    == Some(rect(640, 72, 640, 408))
        });
        let window = client(
            &mut c,
            X11WindowGeometry {
                x: 80,
                y: 120,
                width: 240,
                height: 160,
            },
            "Native edge drag subject",
        );
        let probe = client(
            &mut c,
            X11WindowGeometry {
                x: 400,
                y: 350,
                width: 100,
                height: 60,
            },
            "Native grab probe",
        );
        let peer = c.peer_window(window.id()).unwrap();
        until(&mut c, "edge client admission", |c| {
            !words(c, peer, SNAP_STATE_PROPERTY).is_empty()
        });
        let parent = c.query_window_tree(peer).unwrap().parent.unwrap();
        Self {
            manager,
            c,
            server,
            window,
            probe,
            peer,
            parent,
            _directory: directory,
        }
    }
}

#[test]
fn edge_dragging_commits_pointer_output_regions_and_withdraws_on_leaving() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let probe = fixture.probe;
    let parent = fixture.parent;
    let cases = [
        (0, 240, rect(0, 45, 320, 435)),
        (1279, 240, rect(960, 72, 320, 408)),
        (320, 0, rect(0, 45, 640, 435)),
        (320, 479, rect(0, 262, 640, 218)),
        (0, 0, rect(0, 45, 320, 217)),
        (639, 0, rect(320, 45, 320, 217)),
        (640, 479, rect(640, 276, 320, 204)),
        (1279, 479, rect(960, 276, 320, 204)),
        (639, 240, rect(320, 45, 320, 435)),
        (640, 240, rect(640, 72, 320, 408)),
    ];
    for (x, y, target) in cases {
        reset_drag_window(c, peer);
        server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
        pointer_to(server, x, y);
        let description = format!("edge/corner pending at {x},{y}");
        until(c, &description, |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Pending(target).words()
        });
        assert_ne!(
            bounds(c, parent),
            target,
            "drag placement committed before release"
        );
        server.tool_ok("xdotool", &["mouseup", "1"]);
        until(c, "released edge placement", |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(target).words()
                && bounds(c, parent) == target
        });
        released_drag_channels(c, probe);
    }
    // A single drag crosses the seam: the pointer output, rather than the client overlap, wins.
    reset_drag_window(c, peer);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 639, 240);
    until(c, "left seam candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(320, 45, 320, 435)).words()
    });
    pointer_to(server, 640, 240);
    until(c, "right seam candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(640, 72, 320, 408)).words()
    });
    server.tool_ok("xdotool", &["mousedown", "3", "mouseup", "3"]);
    assert_eq!(
        words(c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Pending(rect(640, 72, 320, 408)).words()
    );
    pointer_to(server, 300, 240);
    until(c, "leaving edge retained stale candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    assert_eq!(
        words(c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    assert_eq!(bounds(c, peer), rect(280, 260, 240, 160));
    let left_output = c
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    let probe_peer = c.peer_window(probe.id()).unwrap();
    for (n, d, border, title) in [(1, 1, 4, 32), (3, 2, 6, 48), (2, 1, 8, 64)] {
        c.set_output_scale(left_output, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        until(c, "native drag density change", |c| {
            words(c, probe_peer, b"_NET_FRAME_EXTENTS") == [border, border, title, border]
        });
        reset_drag_window(c, peer);
        server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
        pointer_to(server, 0, 240);
        until(c, "native scaled edge candidate", |c| {
            words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
        });
        server.tool_ok("xdotool", &["mouseup", "1"]);
        until(c, "scaled edge release was not fully placed", |c| {
            words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(0, 45, 320, 435)).words()
                && bounds(c, parent) == rect(0, 45, 320, 435)
        });
        released_drag_channels(c, probe);
        assert_eq!(bounds(c, parent), rect(0, 45, 320, 435));
    }
}

#[test]
fn drag_activation_resize_escape_and_refused_grabs_preserve_input_ownership() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let probe = fixture.probe;
    let parent = fixture.parent;
    // Escape discards the candidate, restores the drag snapshot and releases both channels.
    reset_drag_window(c, peer);
    let before = bounds(c, peer);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "escape candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
    });
    server.tool_ok("xdotool", &["key", "Escape"]);
    until(c, "escape failed to restore the original window", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
            && bounds(c, peer) == before
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    // Cancellation also restores the original maximize mode and its normal-size snapshot.
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: DesktopSnapLayout::Maximize,
            root_x: 100,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    let maximized_frame = rect(0, 45, 640, 435);
    until(c, "maximize before cancellation", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(maximized_frame).words()
    });
    let maximized_bounds = bounds(c, peer);
    let maximized = atom(c, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    server.tool_ok("xdotool", &["mousemove", "100", "65", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "maximized drag candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
    });
    server.tool_ok("xdotool", &["key", "Escape"]);
    until(c, "maximize cancellation was not fully published", |c| {
        bounds(c, peer) == maximized_bounds
            && words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(maximized_frame).words()
            && words(c, peer, b"_NET_WM_STATE").contains(&maximized)
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    // A click/tiny jitter in the edge band never becomes a snap drag.
    let edge_home = rect(0, 80, 250, 205);
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(edge_home).words().unwrap(),
    );
    until(c, "edge home", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(edge_home).words()
    });
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(c, "edge home clear", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "6",
            "100",
            "mousedown",
            "1",
            "mousemove",
            "7",
            "100",
            "mouseup",
            "1",
        ],
    );
    released_drag_channels(c, probe);
    assert_eq!(
        words(c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    assert_eq!(bounds(c, parent).width(), 250);
    // Border resizing uses the same grab lifetime but never arms a snap region.
    reset_drag_window(c, peer);
    server.tool_ok("xdotool", &["mousemove", "323", "283", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "resize was not delivered", |c| {
        bounds(c, peer).width() != 240
    });
    assert_eq!(
        words(c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    // Competing keyboard ownership must roll back the pointer grab without moving the window.
    reset_drag_window(c, peer);
    let before = bounds(c, peer);
    let result = c
        .desktop_operation(X11DesktopOperation::Native(
            X11NativeDesktopOperation::KeyboardGrab {
                window: probe,
                owner_events: false,
                time: X11FocusTime::current_time(),
            },
        ))
        .unwrap();
    assert!(
        matches!(result,X11DesktopResult::Native(X11NativeDesktopResult::Grab(grab)) if grab.status==X11CoreGrabStatus::Success)
    );
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    server.tool_ok("xdotool", &["mouseup", "1"]);
    // Wait for a WM response while the competing keyboard grab is still held.
    // This avoids racing the refusal against our subsequent UngrabKeyboard request.
    set_words(c, probe, SNAP_STATE_PROPERTY, b"CARDINAL", &[]);
    let probe_peer = c.peer_window(probe.id()).unwrap();
    wm_message(
        c,
        probe_peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(c, "WM did not process the refused grab", |c| {
        words(c, probe_peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    c.desktop_operation(X11DesktopOperation::UngrabKeyboard { time: 0 })
        .unwrap();
    released_drag_channels(c, probe);
    assert_eq!(bounds(c, peer), before);
}

#[test]
fn drag_constraints_hotplug_and_client_destruction_cannot_commit_stale_targets() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    let probe = fixture.probe;
    let window = fixture.window;
    // New constraints may make a previously valid candidate unavailable before release.
    reset_drag_window(c, peer);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "candidate before minimum change", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
    });
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = 1 << 4;
    hints[5] = 1000;
    hints[6] = 1000;
    set_words(c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    until(c, "new minimum did not withdraw candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    pointer_to(server, 1, 240);
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    assert_eq!(
        words(c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    set_words(
        c,
        window,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &[0; X11_NORMAL_SIZE_HINT_WORDS],
    );
    reset_drag_window(c, peer);
    // Topology replacement cancels the interaction, so its late release cannot snap elsewhere.
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 1279, 240);
    until(c, "hotplug candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(960, 72, 320, 408)).words()
    });
    server.tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(c, "topology change did not cancel drag", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    assert_eq!(bounds(c, peer), rect(80, 120, 240, 160));
    // Minimizing must restore the drag snapshot while keeping the requested hidden state.
    reset_drag_window(c, peer);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "minimize candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
    });
    wm_message(c, peer, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    until(c, "minimize did not cancel pending drag", |c| {
        words(c, peer, b"WM_STATE").first() == Some(&3)
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    assert_eq!(bounds(c, peer), rect(80, 120, 240, 160));
    wm_message(c, peer, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
    until(c, "minimized client could not be activated", |c| {
        c.query_window_attributes(peer).unwrap().map_state == X11WindowMapState::Viewable
    });
    // Destroying the grabbed client must also retire both channels.
    reset_drag_window(c, peer);
    server.tool_ok("xdotool", &["mousemove", "100", "100", "mousedown", "1"]);
    pointer_to(server, 0, 240);
    until(c, "withdrawal candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(0, 45, 320, 435)).words()
    });
    c.destroy_window(window).unwrap();
    c.synchronize().unwrap();
    let root = c.peer_window(c.screen().root).unwrap();
    until(c, "destroyed client retained drag ownership", |c| {
        !words(c, root, b"_NET_CLIENT_LIST").contains(&window.id())
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, probe);
    assert!(fixture.manager.0.try_wait().unwrap().is_none());
}

#[test]
fn baseline_layouts_use_target_output_workareas_density_and_legal_client_sizes() {
    use DesktopSnapLayout::*;
    let directory = Directory::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &directory.0.join("server"),
    );
    server.tool_ok("xrandr", &["--addmode", RIGHT, "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", LEFT, "--mode", "640x480", "--pos", "0x0", "--output", RIGHT, "--mode",
            "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let mut c =
        X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT).unwrap();
    let root = c.peer_window(c.screen().root).unwrap();
    let outputs = c.discover_outputs(&Default::default()).unwrap().outputs;
    let left_output = outputs
        .iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    for output in outputs {
        c.set_output_scale(
            output.id,
            if output.name == RIGHT {
                ScaleFactor::new(2, 1).unwrap()
            } else {
                ScaleFactor::default()
            },
        )
        .unwrap();
    }
    let log = std::fs::File::create(directory.0.join("wm.log")).unwrap();
    let mut manager = Process(
        Command::new(PROGRAM)
            .args([
                "--window-manager",
                "--display",
                &server.name(),
                "--duration",
                "90",
                "--config",
                directory.0.join("scales.json").to_str().unwrap(),
            ])
            .env("XAUTHORITY", directory.0.join("absent"))
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    until(&mut c, "layout capability not advertised", |c| {
        words(c, root, SNAP_LAYOUTS_PROPERTY).len() == DesktopSnapLayout::ALL.len() + 1
    });
    let _left_panel = panel(&mut c, 0, 0, 45);
    let _right_panel = panel(&mut c, 640, 0, 72);
    until(&mut c, "panel workareas not ready", |c| {
        let values = words(c, root, OUTPUT_WORKAREAS_PROPERTY);
        published_workarea(&values, rect(0, 0, 640, 480)) == Some(rect(0, 45, 640, 435))
            && published_workarea(&values, rect(640, 0, 640, 480)) == Some(rect(640, 72, 640, 408))
    });
    let window = client(
        &mut c,
        X11WindowGeometry {
            x: 80,
            y: 120,
            width: 200,
            height: 140,
        },
        "Layout subject",
    );
    let probe = client(
        &mut c,
        X11WindowGeometry {
            x: 400,
            y: 350,
            width: 100,
            height: 60,
        },
        "Density probe",
    );
    let peer = c.peer_window(window.id()).unwrap();
    let probe_peer = c.peer_window(probe.id()).unwrap();
    let maximize = atom(&mut c, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    for (n, d, border, title) in [(1, 1, 4, 32), (5, 4, 5, 40), (3, 2, 6, 48), (2, 1, 8, 64)] {
        c.set_output_scale(left_output, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        until(&mut c, "WM has not observed output density", |c| {
            words(c, probe_peer, b"_NET_FRAME_EXTENTS") == [border, border, title, border]
        });
        for (point_x, y, height, edge, top) in
            [(100, 45, 435, border, title), (740, 72, 408, 8, 64)]
        {
            let x = if point_x == 100 { 0 } else { 640 };
            let cases = [
                (LeftHalf, rect(x, y, 320, height)),
                (RightHalf, rect(x + 320, y, 320, height)),
                (TopHalf, rect(x, y, 640, height / 2)),
                (
                    BottomHalf,
                    rect(x, y + i64::from(height / 2), 640, height - height / 2),
                ),
                (TopLeft, rect(x, y, 320, height / 2)),
                (TopRight, rect(x + 320, y, 320, height / 2)),
                (
                    BottomLeft,
                    rect(x, y + i64::from(height / 2), 320, height - height / 2),
                ),
                (
                    BottomRight,
                    rect(x + 320, y + i64::from(height / 2), 320, height - height / 2),
                ),
                (Maximize, rect(x, y, 640, height)),
            ];
            for (layout, region) in cases {
                wm_message(
                    &mut c,
                    peer,
                    SNAP_REQUEST_PROPERTY,
                    DesktopSnapRequest::Layout {
                        layout,
                        root_x: point_x,
                        root_y: 100,
                    }
                    .words()
                    .unwrap(),
                );
                let inner = rect(
                    region.x() + i64::from(edge),
                    region.y() + i64::from(top),
                    region.width() - edge * 2,
                    region.height() - top - edge,
                );
                until(&mut c, "layout frame or client geometry diverged", |c| {
                    words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(region).words()
                        && bounds(c, peer) == inner
                });
                assert_eq!(
                    words(&mut c, peer, b"_NET_WM_STATE").contains(&maximize),
                    layout == Maximize
                );
            }
        }
    }
    // Small maximum sizes and increments leave spare space at the opposite tile edges.
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = (1 << 4) | (1 << 5) | (1 << 6);
    hints[5] = 80;
    hints[6] = 60;
    hints[7] = 205;
    hints[8] = 133;
    hints[9] = 10;
    hints[10] = 5;
    set_words(&mut c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    until(
        &mut c,
        "hint change reflows the existing named layout",
        |c| {
            bounds(c, peer).width() == 200
                && bounds(c, peer).height() == 130
                && words(c, peer, SNAP_STATE_PROPERTY).get(1) == Some(&2)
        },
    );
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: BottomRight,
            root_x: 740,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    let frame = rect(1064, 278, 216, 202);
    until(
        &mut c,
        "constrained corner lost its right/bottom anchors",
        |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(frame).words()
                && bounds(c, peer) == rect(1072, 342, 200, 130)
        },
    );
    // Explicit base is removed for aspect checks, independently of minimum/grid fallback.
    hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = (1 << 4) | (1 << 6) | (1 << 7) | (1 << 8);
    hints[5] = 40;
    hints[6] = 30;
    hints[9] = 7;
    hints[10] = 5;
    hints[11] = 4;
    hints[12] = 3;
    hints[13] = 4;
    hints[14] = 3;
    hints[15] = 10;
    hints[16] = 20;
    set_words(&mut c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    until(
        &mut c,
        "aspect hint change reflows the existing corner",
        |c| {
            bounds(c, peer) == rect(1122, 347, 150, 125)
                && words(c, peer, SNAP_STATE_PROPERTY).get(1) == Some(&2)
        },
    );
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: BottomRight,
            root_x: 740,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    until(&mut c, "explicit-base aspect grid was not honored", |c| {
        bounds(c, peer) == rect(1122, 347, 150, 125)
            && words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(1114, 283, 166, 197)).words()
    });
    hints[5] = 400;
    hints[6] = 100;
    set_words(&mut c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    until(&mut c, "large minimum not observed", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: Maximize,
            root_x: 740,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    let large_frame = rect(640, 72, 446, 407);
    until(
        &mut c,
        "large minimum cannot use legal maximize region",
        |c| words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(large_frame).words(),
    );
    let large_client = bounds(&mut c, peer);
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: RightHalf,
            root_x: 740,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    wm_message(
        &mut c,
        probe_peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(rect(200, 150, 200, 200))
            .words()
            .unwrap(),
    );
    until(&mut c, "rejected half request was not processed", |c| {
        words(c, probe_peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Placed(rect(200, 150, 200, 200)).words()
    });
    assert_eq!(bounds(&mut c, peer), large_client);
    assert_eq!(
        words(&mut c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Placed(large_frame).words()
    );
    assert!(words(&mut c, peer, b"_NET_WM_STATE").contains(&maximize));
    // An impossible minimum must leave geometry unchanged; a subsequent valid clear is a barrier.
    hints[5] = 1000;
    hints[6] = 1000;
    set_words(&mut c, window, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    until(&mut c, "minimum change not observed", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    let before = bounds(&mut c, peer);
    wm_message(
        &mut c,
        probe_peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(&mut c, "probe reset not observed", |c| {
        words(c, probe_peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: TopLeft,
            root_x: 100,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    wm_message(
        &mut c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    // Round-trip another request through the WM so rejection has definitely been processed.
    wm_message(
        &mut c,
        probe_peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(rect(200, 150, 200, 200))
            .words()
            .unwrap(),
    );
    until(&mut c, "WM failed after rejected layout", |c| {
        matches!(words(c, probe_peer, SNAP_STATE_PROPERTY).get(1), Some(2))
    });
    assert_eq!(bounds(&mut c, peer), before);
    assert_eq!(
        words(&mut c, peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    assert!(manager.0.try_wait().unwrap().is_none());
}

#[test]
fn snap_controller_is_wired_to_native_placement_pointer_cancel_and_decorations() {
    let directory = Directory::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &directory.0.join("server"),
    );
    let mut connection =
        X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT).unwrap();
    let root = connection.peer_window(connection.screen().root).unwrap();
    let log = std::fs::File::create(directory.0.join("wm.log")).unwrap();
    let mut manager = Process(
        Command::new(PROGRAM)
            .args([
                "--window-manager",
                "--display",
                &server.name(),
                "--duration",
                "60",
                "--config",
                directory.0.join("scales.json").to_str().unwrap(),
            ])
            .env("XAUTHORITY", directory.0.join("absent"))
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    until(&mut connection, "snap protocol not advertised", |c| {
        words(c, root, SNAP_REQUEST_PROPERTY) == [SNAP_PROTOCOL_VERSION]
    });
    let window = client(
        &mut connection,
        X11WindowGeometry {
            x: 80,
            y: 120,
            width: 240,
            height: 160,
        },
        "Explicit snap integration",
    );
    let peer = connection.peer_window(window.id()).unwrap();
    until(&mut connection, "client not managed", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    let target = rect(0, 40, 300, 300);
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(target).words().unwrap(),
    );
    until(&mut connection, "explicit snap geometry", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(target).words()
            && bounds(c, peer) == rect(4, 72, 292, 264)
    });
    let before = bounds(&mut connection, peer);
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        [1, 0, 0, 0, 200],
    );
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(&mut connection, "clear should retain geometry", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    assert_eq!(bounds(&mut connection, peer), before);
    let candidate = rect(320, 50, 300, 300);
    // Start an actual titlebar grab, then offer a region through the same WM dispatcher.
    server.tool_ok("xdotool", &["mousemove", "40", "55", "mousedown", "1"]);
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(candidate).words().unwrap(),
    );
    until(&mut connection, "move must arm rather than place", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Pending(candidate).words()
    });
    assert_eq!(bounds(&mut connection, peer), before);
    server.tool_ok("xdotool", &["mouseup", "1"]);
    until(
        &mut connection,
        "pointer release must commit candidate",
        |c| words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(candidate).words(),
    );
    server.tool_ok("xdotool", &["mousemove", "350", "65", "mousedown", "1"]);
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(target).words().unwrap(),
    );
    until(&mut connection, "second candidate never armed", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Pending(target).words()
    });
    wm_message(
        &mut connection,
        peer,
        b"_NET_WM_MOVERESIZE",
        [0, 0, 11, 0, 0],
    );
    until(&mut connection, "cancel must discard candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(candidate).words()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    assert_eq!(bounds(&mut connection, peer), rect(324, 82, 292, 264));
    // The existing maximize button is a decoration entry into the common controller path.
    server.tool_ok("xdotool", &["mousemove", "570", "65", "click", "1"]);
    let maximized = atom(&mut connection, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    until(
        &mut connection,
        "decoration command bypassed snap dispatcher",
        |c| words(c, peer, b"_NET_WM_STATE").contains(&maximized),
    );
    let dock = panel(&mut connection, 0, 0, 36);
    let dock_peer = connection.peer_window(dock.id()).unwrap();
    until(&mut connection, "dock not managed", |c| {
        !words(c, dock_peer, SNAP_STATE_PROPERTY).is_empty()
    });
    wm_message(
        &mut connection,
        dock_peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Place(target).words().unwrap(),
    );
    wm_message(
        &mut connection,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::ToggleMaximize.words().unwrap(),
    );
    until(
        &mut connection,
        "valid command after rejection was lost",
        |c| !words(c, peer, b"_NET_WM_STATE").contains(&maximized),
    );
    assert_eq!(
        words(&mut connection, dock_peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    assert!(manager.0.try_wait().unwrap().is_none());
    connection
        .window_core_operation(window, X11CoreWindowOperation::Unmap)
        .unwrap();
    until(
        &mut connection,
        "withdrawal leaves stale snap metadata",
        |c| words(c, peer, SNAP_STATE_PROPERTY).is_empty(),
    );
}
impl Drop for Directory {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "WM log: {}",
                std::fs::read_to_string(self.0.join("wm.log")).unwrap_or_default()
            );
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn atom(connection: &mut X11Connection, name: &[u8]) -> X11Atom {
    connection
        .intern_atom(&X11AtomName::new(name.to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}

fn words(connection: &mut X11Connection, window: X11PeerWindow, name: &[u8]) -> Vec<u32> {
    let property = atom(connection, name);
    connection
        .get_property(window, property, None, 0, 4096, false)
        .unwrap()
        .data
        .map(|data| {
            data.encoded()
                .chunks_exact(size_of::<u32>())
                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

fn set_words(
    connection: &mut X11Connection,
    window: X11Window,
    name: &[u8],
    kind: &[u8],
    words: &[u32],
) {
    let property = atom(connection, name);
    let kind = atom(connection, kind);
    connection
        .change_property(
            window,
            property,
            kind,
            &X11PropertyData::from_words(words.to_vec()).unwrap(),
        )
        .unwrap();
}

fn until(
    connection: &mut X11Connection,
    description: &str,
    mut condition: impl FnMut(&mut X11Connection) -> bool,
) {
    let start = Instant::now();
    while !condition(connection) {
        assert!(start.elapsed() < TIMEOUT, "{description}");
        std::thread::sleep(STEP);
    }
}

fn bounds(connection: &mut X11Connection, window: X11PeerWindow) -> PixelRect {
    let size = connection.query_window_geometry(window).unwrap().geometry;
    let root = connection.peer_window(connection.screen().root).unwrap();
    let position = connection
        .translate_window_coordinates(window, root, 0, 0)
        .unwrap();
    rect(
        i64::from(position.x),
        i64::from(position.y),
        u32::from(size.width),
        u32::from(size.height),
    )
}

fn client(connection: &mut X11Connection, geometry: X11WindowGeometry, title: &str) -> X11Window {
    let (window, _) = connection
        .create_window(geometry, X11EventMask::DEFAULT)
        .unwrap();
    connection
        .set_title(window, &X11WindowTitle::new(title.into()).unwrap())
        .unwrap();
    connection.register_delete_window(window).unwrap();
    connection.map_window(window).unwrap();
    window
}

fn panel(connection: &mut X11Connection, x: i16, y: i16, height: u16) -> X11Window {
    let (window, _) = connection
        .create_window(
            X11WindowGeometry {
                x,
                y,
                width: 640,
                height,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    let dock = atom(connection, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    set_words(connection, window, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[dock]);
    set_words(
        connection,
        window,
        PANEL_RESERVATION_PROPERTY,
        b"CARDINAL",
        &[x as u32, y as u32, 640, u32::from(height)],
    );
    connection.map_window(window).unwrap();
    window
}

#[test]
fn real_manager_tracks_mixed_dpi_panels_maximize_fullscreen_restore_and_hotplug() {
    let directory = Directory::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &directory.0.join("server"),
    );
    server.tool_ok("xrandr", &["--addmode", RIGHT, "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", LEFT, "--mode", "640x480", "--pos", "0x0", "--output", RIGHT, "--mode",
            "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let display = X11Display::parse(&server.name()).unwrap();
    let mut connection = X11Connection::connect(display, None, TIMEOUT).unwrap();
    let root = connection.peer_window(connection.screen().root).unwrap();
    for output in connection
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
    {
        let scale = if output.name == LEFT {
            ScaleFactor::new(5, 4).unwrap()
        } else {
            ScaleFactor::new(2, 1).unwrap()
        };
        connection.set_output_scale(output.id, scale).unwrap();
    }
    let log = std::fs::File::create(directory.0.join("wm.log")).unwrap();
    let mut manager = Process(
        Command::new(PROGRAM)
            .args([
                "--window-manager",
                "--display",
                &server.name(),
                "--duration",
                "90",
                "--config",
                directory.0.join("scales.json").to_str().unwrap(),
            ])
            .env("XAUTHORITY", directory.0.join("absent-authority"))
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    until(&mut connection, "WM never initialized", |c| {
        !words(c, root, OUTPUT_WORKAREAS_PROPERTY).is_empty()
    });
    assert!(manager.0.try_wait().unwrap().is_none());
    assert!(
        run_on(server.name(), Some(Duration::from_millis(100))).is_err(),
        "a competing WM must be refused"
    );
    let panel_left = panel(&mut connection, 0, 0, 45);
    let panel_right = panel(&mut connection, 640, 0, 72);
    let left = client(
        &mut connection,
        X11WindowGeometry {
            x: 80,
            y: 120,
            width: 240,
            height: 160,
        },
        "Native frame left",
    );
    let right = client(
        &mut connection,
        X11WindowGeometry {
            x: 720,
            y: 160,
            width: 240,
            height: 160,
        },
        "Native frame right",
    );
    let left_peer = connection.peer_window(left.id()).unwrap();
    let right_peer = connection.peer_window(right.id()).unwrap();
    until(&mut connection, "native frame density", |c| {
        words(c, left_peer, b"_NET_FRAME_EXTENTS") == [5, 5, 40, 5]
            && words(c, right_peer, b"_NET_FRAME_EXTENTS") == [8, 8, 64, 8]
    });
    until(&mut connection, "independent panel workareas", |c| {
        let values = words(c, root, OUTPUT_WORKAREAS_PROPERTY);
        published_workarea(&values, rect(0, 0, 640, 480)) == Some(rect(0, 45, 640, 435))
            && published_workarea(&values, rect(640, 0, 640, 480)) == Some(rect(640, 72, 640, 408))
    });
    let session = fakes::FakeSession::open_name(&server.name());
    session.refresh();
    for index in 0..session.display.get_n_monitors() {
        let monitor = session.display.get_monitor(index).unwrap();
        let snapshot = monitor.snapshot();
        let expected = if snapshot.plug_name == LEFT {
            rect(0, 45, 640, 435)
        } else {
            rect(640, 72, 640, 408)
        };
        assert_eq!(
            snapshot.workarea,
            hex_toolkit::geometry::LogicalRect::from_native(expected, snapshot.scale)
        );
    }
    let left_output = connection
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    for (n, d, border, title) in [(1, 1, 4, 32), (3, 2, 6, 48), (2, 1, 8, 64), (5, 4, 5, 40)] {
        connection
            .set_output_scale(left_output, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        until(
            &mut connection,
            "live frame geometry at all required densities",
            |c| words(c, left_peer, b"_NET_FRAME_EXTENTS") == [border, border, title, border],
        );
    }
    let before = bounds(&mut connection, right_peer);
    connection
        .request_window_control(left, X11WindowControl::Maximize)
        .unwrap();
    connection
        .request_window_control(right, X11WindowControl::Maximize)
        .unwrap();
    until(
        &mut connection,
        "maximized frames must fit individual reservations",
        |c| {
            bounds(c, left_peer) == rect(5, 85, 630, 390)
                && bounds(c, right_peer) == rect(648, 136, 624, 336)
        },
    );
    connection
        .request_window_control(
            right,
            X11WindowControl::State {
                state: X11WmStateHint::Fullscreen,
                enabled: true,
            },
        )
        .unwrap();
    until(
        &mut connection,
        "fullscreen ignores panel and decorations",
        |c| {
            bounds(c, right_peer) == rect(640, 0, 640, 480)
                && words(c, right_peer, b"_NET_FRAME_EXTENTS") == [0, 0, 0, 0]
        },
    );
    connection
        .request_window_control(
            right,
            X11WindowControl::State {
                state: X11WmStateHint::Fullscreen,
                enabled: false,
            },
        )
        .unwrap();
    until(&mut connection, "fullscreen restores maximization", |c| {
        bounds(c, right_peer) == rect(648, 136, 624, 336)
    });
    for output in connection
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
    {
        if output.name == RIGHT {
            connection
                .set_output_scale(output.id, ScaleFactor::new(3, 2).unwrap())
                .unwrap();
        }
    }
    set_words(
        &mut connection,
        panel_right,
        PANEL_RESERVATION_PROPERTY,
        b"CARDINAL",
        &[640, 0, 640, 54],
    );
    until(
        &mut connection,
        "live scale and panel update reflow the maximized frame",
        |c| {
            bounds(c, right_peer) == rect(646, 102, 628, 372)
                && words(c, right_peer, b"_NET_FRAME_EXTENTS") == [6, 6, 48, 6]
        },
    );
    connection
        .request_window_control(right, X11WindowControl::Restore)
        .unwrap();
    until(
        &mut connection,
        "normal restore preserves logical size",
        |c| {
            let restored = bounds(c, right_peer);
            restored.width() == before.width() * 3 / 4
                && restored.height() == before.height() * 3 / 4
        },
    );
    connection
        .request_window_control(right, X11WindowControl::Maximize)
        .unwrap();
    server.tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(
        &mut connection,
        "removed output must recover maximized client",
        |c| bounds(c, right_peer) == rect(5, 85, 630, 390),
    );
    server.tool_ok(
        "xrandr",
        &[
            "--output", RIGHT, "--mode", "640x480", "--pos", "0x480", "--fb", "640x960",
        ],
    );
    connection
        .configure_window(
            panel_right,
            X11WindowGeometry {
                x: 0,
                y: 480,
                width: 640,
                height: 54,
            },
        )
        .unwrap();
    set_words(
        &mut connection,
        panel_right,
        PANEL_RESERVATION_PROPERTY,
        b"CARDINAL",
        &[0, 480, 640, 54],
    );
    until(
        &mut connection,
        "internal-edge panel on vertically stacked output",
        |c| {
            published_workarea(
                &words(c, root, OUTPUT_WORKAREAS_PROPERTY),
                rect(0, 480, 640, 480),
            ) == Some(rect(0, 534, 640, 426))
        },
    );
    connection
        .request_window_control(right, X11WindowControl::Restore)
        .unwrap();
    connection
        .configure_window(
            right,
            X11WindowGeometry {
                x: 100,
                y: 650,
                width: 200,
                height: 120,
            },
        )
        .unwrap();
    until(&mut connection, "window moved onto lower output", |c| {
        bounds(c, right_peer).y() >= 534
    });
    connection
        .request_window_control(right, X11WindowControl::Maximize)
        .unwrap();
    until(
        &mut connection,
        "maximize respects internal-edge panel",
        |c| bounds(c, right_peer) == rect(6, 582, 628, 372),
    );
    connection.destroy_window(panel_right).unwrap();
    until(
        &mut connection,
        "destroyed panel releases its reservation",
        |c| bounds(c, right_peer) == rect(6, 528, 628, 426),
    );
    server.tool_ok("xdotool", &["mousemove", "520", "504", "click", "1"]);
    let hidden = atom(&mut connection, b"_NET_WM_STATE_HIDDEN").id();
    until(&mut connection, "native titlebar minimize button", |c| {
        words(c, right_peer, b"_NET_WM_STATE").contains(&hidden)
    });
    connection
        .request_window_control(
            right,
            X11WindowControl::Activate {
                time: X11FocusTime::current_time(),
            },
        )
        .unwrap();
    until(
        &mut connection,
        "task activation restores minimized frame",
        |c| c.query_window_attributes(right_peer).unwrap().map_state == X11WindowMapState::Viewable,
    );

    let (limited, _) = connection
        .create_window(
            X11WindowGeometry {
                x: 100,
                y: 650,
                width: 160,
                height: 120,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    const MIN_MAX_INCREMENTS: u32 = (1 << 4) | (1 << 5) | (1 << 6);
    hints[0] = MIN_MAX_INCREMENTS;
    hints[5] = 80;
    hints[6] = 60;
    hints[7] = 305;
    hints[8] = 203;
    hints[9] = 10;
    hints[10] = 5;
    set_words(
        &mut connection,
        limited,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &hints,
    );
    connection.map_window(limited).unwrap();
    let limited_peer = connection.peer_window(limited.id()).unwrap();
    until(&mut connection, "constrained application is managed", |c| {
        !words(c, limited_peer, b"_NET_FRAME_EXTENTS").is_empty()
    });
    connection
        .request_window_control(limited, X11WindowControl::Maximize)
        .unwrap();
    until(
        &mut connection,
        "maximize respects size limits and resize increments",
        |c| bounds(c, limited_peer) == rect(6, 528, 300, 200),
    );
    connection
        .request_window_control(
            limited,
            X11WindowControl::State {
                state: X11WmStateHint::Fullscreen,
                enabled: true,
            },
        )
        .unwrap();
    until(
        &mut connection,
        "fullscreen ignores application size hints",
        |c| bounds(c, limited_peer) == rect(0, 480, 640, 480),
    );
    connection.destroy_window(limited).unwrap();
    let appearance_path = hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile::path_for(
        &directory.0.join("scales.json"),
    );
    hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile {
        font_name: Some("Sans 24".into()),
        cursor_size: 32,
        ..Default::default()
    }
    .save(&appearance_path)
    .unwrap();
    until(
        &mut connection,
        "shared large font grows the titlebar inside the maximized workarea",
        |c| {
            let extents = words(c, right_peer, b"_NET_FRAME_EXTENTS");
            if extents.len() != 4 || extents[2] <= 48 {
                return false;
            }
            let actual = bounds(c, right_peer);
            actual.y() == 480 + i64::from(extents[2])
                && actual.bottom() == 960 - i64::from(extents[3])
        },
    );
    hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile::default()
        .save(&appearance_path)
        .unwrap();
    until(
        &mut connection,
        "appearance reset returns to baseline frame metrics",
        |c| words(c, right_peer, b"_NET_FRAME_EXTENTS") == [6, 6, 48, 6],
    );
    hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile {
        font_dpi: 192,
        ..Default::default()
    }
    .save(&appearance_path)
    .unwrap();
    until(
        &mut connection,
        "font DPI alone scales the default title font",
        |c| {
            words(c, right_peer, b"_NET_FRAME_EXTENTS")
                .get(2)
                .is_some_and(|top| *top > 48)
        },
    );
    hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile::default()
        .save(&appearance_path)
        .unwrap();
    until(
        &mut connection,
        "font DPI reset restores baseline frame metrics",
        |c| words(c, right_peer, b"_NET_FRAME_EXTENTS") == [6, 6, 48, 6],
    );
    let frame = connection
        .query_window_tree(right_peer)
        .unwrap()
        .parent
        .unwrap();
    until(
        &mut connection,
        "real native frame must repaint after fullscreen occlusion",
        |c| {
            c.read_image(
                frame,
                X11WindowGeometry {
                    x: 0,
                    y: 0,
                    width: 20,
                    height: 20,
                },
            )
            .unwrap()
            .pixels()
            .iter()
            .any(|pixel| *pixel != hex_toolkit::RgbaPixel::BLACK)
        },
    );
    manager.0.kill().unwrap();
    manager.0.wait().unwrap();
    until(
        &mut connection,
        "WM crash save set preserves clients",
        |c| c.query_window_tree(right_peer).unwrap().parent == Some(root),
    );
    assert_eq!(
        connection
            .query_window_attributes(right_peer)
            .unwrap()
            .map_state,
        X11WindowMapState::Viewable
    );
    connection.destroy_window(panel_left).unwrap();
    println!(
        "Mixed-output frame pixels, reservations, maximize/fullscreen/logical restore, hotplug, stacked panels and WM crash recovery passed."
    );
}

fn drag_input_barrier(c: &mut X11Connection, probe: X11Window) {
    set_words(c, probe, SNAP_STATE_PROPERTY, b"CARDINAL", &[]);
    let peer = c.peer_window(probe.id()).unwrap();
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(c, "WM processed preceding button input", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
}

fn place_layout(c: &mut X11Connection, peer: X11PeerWindow, layout: DesktopSnapLayout, x: i16) {
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout,
            root_x: x,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    until(c, "named snap placement", |c| {
        words(c, peer, SNAP_STATE_PROPERTY).get(1) == Some(&2)
    });
}

fn restore_window(c: &mut X11Connection, peer: X11PeerWindow, expected: PixelRect) {
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Restore.words().unwrap(),
    );
    until(c, "floating restore geometry", |c| {
        bounds(c, peer) == expected
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
}

#[test]
fn unsnap_retains_first_geometry_through_layouts_fullscreen_and_density_changes() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    let home = bounds(c, peer);
    for layout in [
        DesktopSnapLayout::LeftHalf,
        DesktopSnapLayout::TopRight,
        DesktopSnapLayout::Maximize,
        DesktopSnapLayout::BottomHalf,
    ] {
        place_layout(c, peer, layout, 100);
        let frame = layout.region(rect(0, 45, 640, 435)).unwrap();
        until(c, "layout sequence frame", |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(frame).words()
        });
    }
    restore_window(c, peer, home);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    let fullscreen = atom(c, b"_NET_WM_STATE_FULLSCREEN").id();
    wm_message(c, peer, b"_NET_WM_STATE", [1, fullscreen, 0, 0, 0]);
    until(c, "fullscreen entered", |c| {
        words(c, peer, b"_NET_WM_STATE").contains(&fullscreen)
    });
    wm_message(c, peer, b"_NET_WM_STATE", [0, fullscreen, 0, 0, 0]);
    until(c, "fullscreen restores snap", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Placed(rect(0, 45, 320, 435)).words()
    });
    restore_window(c, peer, home);
    // Odd dimensions distinguish exact ratio conversion from rounding through logical integers.
    c.configure_window(
        fixture.window,
        X11WindowGeometry {
            x: 80,
            y: 120,
            width: 242,
            height: 163,
        },
    )
    .unwrap();
    until(c, "odd floating size", |c| {
        bounds(c, peer) == rect(80, 120, 242, 163)
    });
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "source snapped", |c| bounds(c, peer).width() == 310);
    place_layout(c, peer, DesktopSnapLayout::RightHalf, 700);
    until(c, "destination snapped", |c| bounds(c, peer).x() == 968);
    restore_window(c, peer, rect(768, 192, 387, 261));
    // Standard EWMH restore also unsnaps a non-maximized layout.
    let baseline = bounds(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 700);
    until(c, "EWMH source snapped", |c| bounds(c, peer).width() == 304);
    c.request_window_control(fixture.window, X11WindowControl::Restore)
        .unwrap();
    until(c, "EWMH unsnap", |c| {
        bounds(c, peer) == baseline
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
}

#[test]
fn drag_out_waits_for_movement_keeps_pointer_grip_and_cancel_restores_history() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let server = &fixture.server;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    let home = bounds(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    let snapped = rect(5, 85, 310, 390);
    until(c, "drag-out source", |c| bounds(c, peer) == snapped);
    server.tool_ok("xdotool", &["mousemove", "160", "65", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 162, 66);
    server.tool_ok("xdotool", &["mouseup", "1"]);
    released_drag_channels(c, fixture.probe);
    until(c, "click preserves snapped geometry", |c| {
        bounds(c, peer) == snapped
            && words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(0, 45, 320, 435)).words()
    });
    server.tool_ok("xdotool", &["mousemove", "160", "65", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 1050, 180);
    until(c, "drag-out pointer grip at destination density", |c| {
        bounds(c, peer) == rect(858, 212, 384, 256)
    });
    server.tool_ok("xdotool", &["key", "Escape", "mouseup", "1"]);
    until(c, "escape restores original snap", |c| {
        bounds(c, peer) == snapped
            && words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(0, 45, 320, 435)).words()
    });
    released_drag_channels(c, fixture.probe);
    restore_window(c, peer, home);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "resnap drag source", |c| bounds(c, peer) == snapped);
    server.tool_ok("xdotool", &["mousemove", "160", "65", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 1279, 240);
    until(c, "resnap candidate", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Pending(rect(960, 72, 320, 408)).words()
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    until(c, "resnap placement", |c| {
        words(c, peer, SNAP_STATE_PROPERTY)
            == DesktopSnapState::Placed(rect(960, 72, 320, 408)).words()
    });
    released_drag_channels(c, fixture.probe);
    restore_window(c, peer, rect(768, 192, 384, 256));
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::Maximize, 100);
    until(c, "maximized drag source", |c| {
        bounds(c, peer) == rect(5, 85, 630, 390)
    });
    server.tool_ok("xdotool", &["mousemove", "320", "65", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 1050, 180);
    until(c, "maximized drag restores native dimensions", |c| {
        bounds(c, peer) == rect(858, 212, 384, 256)
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    until(c, "drag-out commits floating geometry", |c| {
        bounds(c, peer) == rect(858, 212, 384, 256)
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    released_drag_channels(c, fixture.probe);
    let floating = bounds(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 700);
    until(c, "new baseline snap", |c| bounds(c, peer).width() == 304);
    restore_window(c, peer, floating);
    // The pointer output owns the release even when the restored window overlaps its neighbor more.
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "seam drag source", |c| bounds(c, peer) == snapped);
    server.tool_ok("xdotool", &["mousemove", "190", "65", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 665, 180);
    until(c, "pointer density at seam", |c| {
        bounds(c, peer) == rect(435, 212, 384, 256)
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    // Border magnetism aligns the restored bottom edge with the target output after release.
    until(c, "release remains on pointer output", |c| {
        bounds(c, peer) == rect(648, 216, 384, 256)
            && words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    released_drag_channels(c, fixture.probe);
}

#[test]
fn live_density_restore_and_user_resize_use_distinct_floating_baselines() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    let server = &fixture.server;
    for (n, d, expected) in [
        (1, 1, rect(64, 96, 192, 128)),
        (5, 4, rect(80, 120, 240, 160)),
        (3, 2, rect(96, 144, 288, 192)),
        (2, 1, rect(128, 192, 384, 256)),
    ] {
        let left = c
            .discover_outputs(&Default::default())
            .unwrap()
            .outputs
            .into_iter()
            .find(|output| output.name == LEFT)
            .unwrap()
            .id;
        c.set_output_scale(left, ScaleFactor::new(5, 4).unwrap())
            .unwrap();
        until(c, "source density", |c| {
            words(c, peer, b"_NET_FRAME_EXTENTS") == [5, 5, 40, 5]
        });
        reset_drag_window(c, peer);
        place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
        until(c, "snap before density change", |c| {
            bounds(c, peer) == rect(5, 85, 310, 390)
        });
        c.set_output_scale(left, ScaleFactor::new(n, d).unwrap())
            .unwrap();
        let extents = DesktopFrameExtents::for_scale(ScaleFactor::new(n, d).unwrap(), true, false);
        until(c, "target density", |c| {
            words(c, peer, b"_NET_FRAME_EXTENTS")
                == [extents.left, extents.right, extents.top, extents.bottom]
        });
        restore_window(c, peer, expected);
    }
    let left = c
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == LEFT)
        .unwrap()
        .id;
    c.set_output_scale(left, ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    until(c, "resize source density", |c| {
        words(c, peer, b"_NET_FRAME_EXTENTS") == [5, 5, 40, 5]
    });
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "resize snap source", |c| {
        bounds(c, peer) == rect(5, 85, 310, 390)
    });
    server.tool_ok("xdotool", &["mousemove", "318", "300", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 370, 300);
    until(c, "snapped border resize", |c| {
        bounds(c, peer).width() == 362
    });
    server.tool_ok("xdotool", &["key", "Escape", "mouseup", "1"]);
    until(c, "resize cancellation restores placement", |c| {
        bounds(c, peer) == rect(5, 85, 310, 390)
            && words(c, peer, SNAP_STATE_PROPERTY)
                == DesktopSnapState::Placed(rect(0, 45, 320, 435)).words()
    });
    released_drag_channels(c, fixture.probe);
    restore_window(c, peer, rect(80, 120, 240, 160));
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "resize commit source", |c| {
        bounds(c, peer) == rect(5, 85, 310, 390)
    });
    server.tool_ok("xdotool", &["mousemove", "318", "300", "mousedown", "1"]);
    drag_input_barrier(c, fixture.probe);
    pointer_to(server, 370, 300);
    until(c, "resize commit motion", |c| {
        bounds(c, peer).width() == 362
    });
    server.tool_ok("xdotool", &["mouseup", "1"]);
    until(c, "resize commits free placement", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    released_drag_channels(c, fixture.probe);
    let baseline = bounds(c, peer);
    place_layout(c, peer, DesktopSnapLayout::RightHalf, 100);
    until(c, "resize baseline resnap", |c| bounds(c, peer).x() == 325);
    restore_window(c, peer, baseline);
}

#[test]
fn restore_revalidates_current_size_hints_without_losing_history_on_rejection() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    until(c, "constraint source snap", |c| {
        bounds(c, peer) == rect(5, 85, 310, 390)
    });
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = 1 << 4;
    hints[5] = 1000;
    hints[6] = 1000;
    set_words(
        c,
        fixture.window,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &hints,
    );
    until(c, "new hints retire layout", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    let before = bounds(c, peer);
    wm_message(
        c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Restore.words().unwrap(),
    );
    // A second client provides a WM-event barrier after the rejected request.
    let probe = c.peer_window(fixture.probe.id()).unwrap();
    set_words(c, fixture.probe, SNAP_STATE_PROPERTY, b"CARDINAL", &[]);
    wm_message(
        c,
        probe,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Clear.words().unwrap(),
    );
    until(c, "rejected restore processed", |c| {
        words(c, probe, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
    });
    assert_eq!(bounds(c, peer), before);
    hints[5] = 300;
    hints[6] = 200;
    set_words(
        c,
        fixture.window,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &hints,
    );
    restore_window(c, peer, rect(80, 120, 300, 200));
}

fn expect_snap_frame(
    c: &mut X11Connection,
    peer: X11PeerWindow,
    frame: PixelRect,
    scale: ScaleFactor,
) {
    let extents = DesktopFrameExtents::for_scale(scale, true, false);
    until(c, "snap frame and density", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(frame).words()
            && words(c, peer, b"_NET_FRAME_EXTENTS")
                == [extents.left, extents.right, extents.top, extents.bottom]
            && bounds(c, peer) == extents.inner(frame)
    });
}

fn set_connector_scale(c: &mut X11Connection, name: &str, scale: ScaleFactor) {
    let id = c
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|output| output.name == name)
        .unwrap()
        .id;
    c.set_output_scale(id, scale).unwrap();
}

#[test]
fn every_snap_layout_survives_live_density_and_panel_workarea_changes() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    let area = rect(640, 72, 640, 408);
    for layout in DesktopSnapLayout::ALL {
        reset_drag_window(c, peer);
        place_layout(c, peer, layout, 700);
        expect_snap_frame(
            c,
            peer,
            layout.region(area).unwrap(),
            ScaleFactor::new(2, 1).unwrap(),
        );
        for (n, d) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
            let scale = ScaleFactor::new(n, d).unwrap();
            set_connector_scale(c, RIGHT, scale);
            expect_snap_frame(c, peer, layout.region(area).unwrap(), scale);
        }
        restore_window(c, peer, rect(768, 192, 384, 256));
    }
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::BottomRight, 700);
    expect_snap_frame(
        c,
        peer,
        rect(960, 276, 320, 204),
        ScaleFactor::new(2, 1).unwrap(),
    );
    let _larger_panel = panel(c, 640, 0, 96);
    expect_snap_frame(
        c,
        peer,
        rect(960, 288, 320, 192),
        ScaleFactor::new(2, 1).unwrap(),
    );
    restore_window(c, peer, rect(768, 192, 384, 256));
}

#[test]
fn connector_reposition_fullscreen_disconnect_and_reconnect_preserve_snap_intent() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    let server = &fixture.server;
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::TopRight, 700);
    expect_snap_frame(
        c,
        peer,
        rect(960, 72, 320, 204),
        ScaleFactor::new(2, 1).unwrap(),
    );
    server.tool_ok(
        "xrandr",
        &["--output", RIGHT, "--pos", "0x480", "--fb", "640x960"],
    );
    expect_snap_frame(
        c,
        peer,
        rect(320, 480, 320, 240),
        ScaleFactor::new(2, 1).unwrap(),
    );
    let _lower_panel = panel(c, 0, 480, 54);
    expect_snap_frame(
        c,
        peer,
        rect(320, 534, 320, 213),
        ScaleFactor::new(2, 1).unwrap(),
    );
    let fullscreen = atom(c, b"_NET_WM_STATE_FULLSCREEN").id();
    wm_message(c, peer, b"_NET_WM_STATE", [1, fullscreen, 0, 0, 0]);
    until(c, "fullscreen on moved connector", |c| {
        bounds(c, peer) == rect(0, 480, 640, 480)
            && words(c, peer, b"_NET_WM_STATE").contains(&fullscreen)
    });
    server.tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(c, "fullscreen recovers to surviving connector", |c| {
        bounds(c, peer) == rect(0, 0, 640, 480)
            && words(c, peer, b"_NET_FRAME_EXTENTS") == [0, 0, 0, 0]
    });
    wm_message(c, peer, b"_NET_WM_STATE", [0, fullscreen, 0, 0, 0]);
    expect_snap_frame(
        c,
        peer,
        rect(320, 45, 320, 217),
        ScaleFactor::new(5, 4).unwrap(),
    );
    server.tool_ok(
        "xrandr",
        &[
            "--output", RIGHT, "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let root = c.peer_window(c.screen().root).unwrap();
    until(c, "connector reappears", |c| {
        published_workarea(
            &words(c, root, OUTPUT_WORKAREAS_PROPERTY),
            rect(640, 0, 640, 480),
        )
        .is_some()
    });
    drag_input_barrier(c, fixture.probe);
    expect_snap_frame(
        c,
        peer,
        rect(320, 45, 320, 217),
        ScaleFactor::new(5, 4).unwrap(),
    );
    place_layout(c, peer, DesktopSnapLayout::BottomLeft, 700);
    expect_snap_frame(
        c,
        peer,
        rect(640, 276, 320, 204),
        ScaleFactor::new(2, 1).unwrap(),
    );
    restore_window(c, peer, rect(768, 192, 384, 256));
}

#[test]
fn minimized_snap_recovers_without_unhiding_or_losing_floating_history() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    place_layout(c, peer, DesktopSnapLayout::BottomRight, 700);
    expect_snap_frame(
        c,
        peer,
        rect(960, 276, 320, 204),
        ScaleFactor::new(2, 1).unwrap(),
    );
    wm_message(c, peer, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    until(c, "minimized snap", |c| {
        words(c, peer, b"WM_STATE").first() == Some(&3)
    });
    fixture
        .server
        .tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    expect_snap_frame(
        c,
        peer,
        rect(320, 262, 320, 218),
        ScaleFactor::new(5, 4).unwrap(),
    );
    assert_eq!(words(c, peer, b"WM_STATE").first(), Some(&3));
    assert_eq!(
        c.query_window_attributes(peer).unwrap().map_state,
        X11WindowMapState::Unviewable
    );
    wm_message(c, peer, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
    until(c, "recovered snap activated", |c| {
        c.query_window_attributes(peer).unwrap().map_state == X11WindowMapState::Viewable
    });
    expect_snap_frame(
        c,
        peer,
        rect(320, 262, 320, 218),
        ScaleFactor::new(5, 4).unwrap(),
    );
    restore_window(c, peer, rect(80, 120, 240, 160));
}

#[test]
fn impossible_hotplug_layout_recovers_reachable_legal_size_and_keeps_restore_history() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = 1 << 4;
    hints[5] = 250;
    hints[6] = 100;
    set_words(
        c,
        fixture.window,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &hints,
    );
    drag_input_barrier(c, fixture.probe);
    place_layout(c, peer, DesktopSnapLayout::TopLeft, 700);
    expect_snap_frame(
        c,
        peer,
        rect(640, 72, 320, 204),
        ScaleFactor::new(2, 1).unwrap(),
    );
    let giant_panel = panel(c, 0, 0, 380);
    let root = c.peer_window(c.screen().root).unwrap();
    until(c, "small surviving workarea", |c| {
        published_workarea(
            &words(c, root, OUTPUT_WORKAREAS_PROPERTY),
            rect(0, 0, 640, 480),
        ) == Some(rect(0, 380, 640, 100))
    });
    fixture
        .server
        .tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(c, "unfittable layout recovered", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
            && bounds(c, peer) == rect(80, 420, 250, 160)
    });
    c.destroy_window(giant_panel).unwrap();
    until(c, "usable space recovered", |c| {
        published_workarea(
            &words(c, root, OUTPUT_WORKAREAS_PROPERTY),
            rect(0, 0, 640, 480),
        ) == Some(rect(0, 45, 640, 435))
    });
    restore_window(c, peer, rect(80, 120, 250, 160));
    released_drag_channels(c, fixture.probe);
}

#[test]
fn hotplug_overflow_preserves_minimum_and_aspect_constraints() {
    let mut fixture = DragFixture::new();
    let c = &mut fixture.c;
    let peer = fixture.peer;
    reset_drag_window(c, peer);
    let mut hints = [0; X11_NORMAL_SIZE_HINT_WORDS];
    hints[0] = (1 << 4) | (1 << 7);
    hints[5] = 100;
    hints[6] = 100;
    hints[11] = 1;
    hints[12] = 2;
    hints[13] = 1;
    hints[14] = 2;
    set_words(
        c,
        fixture.window,
        b"WM_NORMAL_HINTS",
        b"WM_SIZE_HINTS",
        &hints,
    );
    drag_input_barrier(c, fixture.probe);
    place_layout(c, peer, DesktopSnapLayout::Maximize, 700);
    expect_snap_frame(
        c,
        peer,
        rect(640, 72, 184, 408),
        ScaleFactor::new(2, 1).unwrap(),
    );
    let _giant_panel = panel(c, 0, 0, 380);
    let root = c.peer_window(c.screen().root).unwrap();
    until(c, "overflow workarea", |c| {
        published_workarea(
            &words(c, root, OUTPUT_WORKAREAS_PROPERTY),
            rect(0, 0, 640, 480),
        ) == Some(rect(0, 380, 640, 100))
    });
    fixture
        .server
        .tool_ok("xrandr", &["--output", RIGHT, "--off", "--fb", "640x480"]);
    until(c, "aspect-preserving overflow recovery", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
            && bounds(c, peer) == rect(80, 420, 160, 320)
    });
    let horizontal = atom(c, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    assert!(!words(c, peer, b"_NET_WM_STATE").contains(&horizontal));
    released_drag_channels(c, fixture.probe);
}

fn settle_toolkit(session: &fakes::FakeSession) {
    let queues = session.manager.event_queues();
    for _ in 0..32 {
        session.context.iteration().unwrap();
        session.run(session.display.sync()).unwrap();
        if session.run(session.display.has_pending()).unwrap() {
            match session.run(session.display.translate_next_native(&queues)) {
                Ok(_) | Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
                Err(error) => panic!("toolkit event: {error:?}"),
            }
        }
        std::thread::sleep(STEP);
    }
}

#[test]
fn native_hextk_client_keeps_wm_snap_geometry_and_scaled_size_hints() {
    let mut fixture = DragFixture::new();
    let session = fakes::FakeSession::open_name(&fixture.server.name());
    let environment = hex_toolkit::WindowEnvironment::new();
    environment.set_native_services(Some(hex_toolkit::WindowNativeServices {
        displays: session.manager.clone(),
        events: hex_toolkit::EventRuntime::new(session.context.clone()),
    }));
    let window = hex_toolkit::Window::with_environment(&environment).unwrap();
    window.set_default_size(192, 128).unwrap();
    window.widget().show().unwrap();
    settle_toolkit(&session);
    let native = window.widget().get_window().unwrap();
    let c = &mut fixture.c;
    let peer = c.peer_window(native.native_window().id()).unwrap();
    until(c, "HexTk client admitted", |c| {
        !words(c, peer, SNAP_STATE_PROPERTY).is_empty()
    });
    place_layout(c, peer, DesktopSnapLayout::LeftHalf, 100);
    expect_snap_frame(
        c,
        peer,
        rect(0, 45, 320, 435),
        ScaleFactor::new(5, 4).unwrap(),
    );
    settle_toolkit(&session);
    for (n, d) in [(2, 1), (3, 2), (1, 1), (5, 4)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        set_connector_scale(c, LEFT, scale);
        expect_snap_frame(c, peer, rect(0, 45, 320, 435), scale);
        session
            .run(session.display.refresh_outputs(Default::default()))
            .unwrap();
        native.set_scale_factor(scale).unwrap();
        settle_toolkit(&session);
        assert!(window.take_native_error().is_none());
        assert_eq!(
            words(c, peer, SNAP_STATE_PROPERTY),
            DesktopSnapState::Placed(rect(0, 45, 320, 435)).words(),
            "client reconciliation lost the layout at {n}/{d}"
        );
        expect_snap_frame(c, peer, rect(0, 45, 320, 435), scale);
    }
    window.widget().destroy();
}

//! Module: hexface.tests.wm_contracts
//! Purpose: Verify real WM lifecycle, ICCCM/EWMH focus, decoration and policy behavior.
//! Created: 2026-12-07
//! Architecture: Independent clients observe native parents, selections, properties, focus and
//! framebuffer pixels on private fixtures; tests never contact the host display or settings.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::ScaleFactor;
use hexface::x11::*;
use hexface::xfconf::XfconfValue as V;
use std::time::{Duration, Instant};
use wm_contracts_support::*;

#[test]
fn selection_announcement_adopts_existing_clients_refuses_second_wm_and_releases_cleanly() {
    let mut f = Fixture::new();
    let root = f.root();
    f.x.set_peer_event_mask(root, X11EventMask::STRUCTURE)
        .unwrap();
    let normal = f.window(100, 130, false);
    let popup = f.window(20, 20, true);
    f.x.map_window(normal).unwrap();
    f.x.map_window(popup).unwrap();
    f.x.synchronize().unwrap();
    f.start(4);
    f.until("preexisting application adopted", |f| {
        f.root_words(b"_NET_CLIENT_LIST") == [normal.id()]
    });
    let check = f.root_words(b"_NET_SUPPORTING_WM_CHECK")[0];
    let selection = atom(&mut f.x, b"WM_S0");
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        check
    );
    let manager = atom(&mut f.x, b"MANAGER").id();
    let mut announcement = None;
    let end = Instant::now() + WAIT;
    while Instant::now() < end && announcement.is_none() {
        if let Some(X11ServerMessage::Event(X11Event {
            kind: X11EventKind::ClientMessage {
                message_type, data, ..
            },
            ..
        })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
        {
            if message_type == manager {
                announcement = Some(
                    data.chunks_exact(4)
                        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                        .collect::<Vec<_>>(),
                );
            }
        }
    }
    let event = announcement.expect("MANAGER announcement");
    assert_ne!(event[0], 0);
    assert_eq!(event[1], selection.id());
    assert_eq!(event[2], check);
    let second = f.command().args(["--duration", "1"]).output().unwrap();
    assert!(!second.status.success());
    assert_eq!(f.root_words(b"_NET_SUPPORTING_WM_CHECK"), [check]);
    assert_eq!(
        f.x.query_window_tree(f.peer(popup))
            .unwrap()
            .parent
            .unwrap()
            .id(),
        root.id()
    );
    f.until("bounded WM shuts down", |f| {
        f.manager.as_mut().unwrap().0.try_wait().unwrap().is_some()
    });
    assert_eq!(
        f.x.query_window_tree(f.peer(normal))
            .unwrap()
            .parent
            .unwrap()
            .id(),
        root.id()
    );
    assert!(f.root_words(b"_NET_CLIENT_LIST").is_empty());
    assert!(f.x.get_selection_owner(selection).unwrap().window.is_none());
}

#[test]
fn withdrawal_external_reparent_destroy_and_wm_crash_preserve_live_applications() {
    let mut f = Fixture::new();
    f.start(60);
    let a = f.window(100, 120, false);
    let b = f.window(450, 120, false);
    f.map(a);
    f.map(b);
    f.x.window_core_operation(a, X11CoreWindowOperation::Unmap)
        .unwrap();
    f.x.synchronize().unwrap();
    f.until("withdrawn client removed", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&a.id())
    });
    let container = f.window(40, 40, true);
    let parent = f.peer(container);
    f.x.window_core_operation(b, X11CoreWindowOperation::Reparent { parent, x: 3, y: 4 })
        .unwrap();
    f.x.synchronize().unwrap();
    f.until("external reparent relinquished", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&b.id())
    });
    assert_eq!(
        f.x.query_window_tree(f.peer(b))
            .unwrap()
            .parent
            .unwrap()
            .id(),
        container.id()
    );
    let live = f.window(180, 230, false);
    let dead = f.window(600, 250, false);
    f.map(live);
    f.map(dead);
    f.x.destroy_window(dead).unwrap();
    f.x.synchronize().unwrap();
    f.until("crashed client retired", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&dead.id())
    });
    let survivor = f.window(700, 400, false);
    f.map(survivor);
    f.click_client(live);
    f.until("client clicks survive peer destruction", |f| {
        f.focus() == Some(live.id())
    });
    f.manager.as_mut().unwrap().0.kill().unwrap();
    f.manager.as_mut().unwrap().0.wait().unwrap();
    f.until("WM save set restores surviving app", |f| {
        f.x.query_window_tree(f.peer(live))
            .unwrap()
            .parent
            .unwrap()
            .id()
            == f.x.screen().root
    });
    f.manager = None;
    f.start(60);
    f.until("replacement adopts survivor", |f| {
        f.root_words(b"_NET_CLIENT_LIST").contains(&live.id())
    });
    assert!(!f.root_words(b"_NET_CLIENT_LIST").contains(&dead.id()));
}

#[test]
fn supported_protocols_filter_unknown_states_deduplicate_toggles_and_publish_allowed_actions() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.start(60);
    let a = f.window(100, 140, false);
    let unknown = atom(&mut f.x, b"_HEXFACE_UNSUPPORTED_STATE").id();
    f.put(a, b"_NET_WM_STATE", b"ATOM", &[unknown, unknown]);
    f.map(a);
    assert!(!f.words(a, b"_NET_WM_STATE").contains(&unknown));
    let supported = f.root_words(b"_NET_SUPPORTED");
    let unique = supported
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(unique.len(), supported.len());
    let actions = f.words(a, b"_NET_WM_ALLOWED_ACTIONS");
    assert!(actions.iter().all(|id| supported.contains(id)));
    assert!(actions.contains(&atom(&mut f.x, b"_NET_WM_ACTION_RESIZE").id()));
    let horizontal = atom(&mut f.x, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    f.message(a, b"_NET_WM_STATE", [2, horizontal, horizontal, 1, 0]);
    f.until("duplicate atom toggles once", |f| {
        f.words(a, b"_NET_WM_STATE").contains(&horizontal)
    });
    f.message(a, b"_NET_WM_STATE", [2, unknown, unknown, 1, 0]);
    f.tick();
    assert!(!f.words(a, b"_NET_WM_STATE").contains(&unknown));
    let above = atom(&mut f.x, b"_NET_WM_STATE_ABOVE").id();
    let below = atom(&mut f.x, b"_NET_WM_STATE_BELOW").id();
    f.message(a, b"_NET_WM_STATE", [1, above, below, 1, 0]);
    f.until("exclusive stacking state", |f| {
        let s = f.words(a, b"_NET_WM_STATE");
        s.contains(&below) && !s.contains(&above)
    });
    let b = f.window(500, 200, false);
    let mut hints = vec![0; 18];
    hints[0] = (1 << 4) | (1 << 5);
    hints[5] = 280;
    hints[6] = 160;
    hints[7] = 280;
    hints[8] = 160;
    f.put(b, b"WM_NORMAL_HINTS", b"WM_SIZE_HINTS", &hints);
    f.map(b);
    assert!(
        !f.words(b, b"_NET_WM_ALLOWED_ACTIONS")
            .contains(&atom(&mut f.x, b"_NET_WM_ACTION_RESIZE").id())
    );
    let order = f.root_words(b"_NET_CLIENT_LIST");
    f.message(a, b"_NET_RESTACK_WINDOW", [2, b.id(), 0, 0, 0]);
    f.tick();
    assert_eq!(f.root_words(b"_NET_CLIENT_LIST"), order);
    for mode in 0..=4 {
        f.message(a, b"_NET_RESTACK_WINDOW", [2, b.id(), mode, 0, 0]);
        f.tick();
        let frames = [(f.frame(a).id(), a.id()), (f.frame(b).id(), b.id())];
        let root = f.root();
        let actual =
            f.x.query_window_tree(root)
                .unwrap()
                .children
                .iter()
                .filter_map(|w| {
                    frames
                        .iter()
                        .find(|(frame, _)| *frame == w.id())
                        .map(|(_, client)| *client)
                })
                .collect::<Vec<_>>();
        assert_eq!(
            actual,
            f.root_words(b"_NET_CLIENT_LIST_STACKING"),
            "stacking property must match actual layers for mode {mode}"
        );
    }
    f.message(a, b"_NET_WM_DESKTOP", [999, 1, 0, 0, 0]);
    f.message(a, b"_NET_WM_STATE", [999, horizontal, 0, 1, 0]);
    f.tick();
    assert!(f.words(a, b"_NET_WM_STATE").contains(&horizontal));
}

#[test]
fn every_icccm_input_model_uses_actual_focus_and_nonzero_take_focus_timestamps() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.start(60);
    let base = f.window(50, 120, false);
    f.map(base);
    f.activate(base);
    f.until("baseline native focus", |f| f.focus() == Some(base.id()));
    for (input, takes) in [(true, false), (true, true), (false, true), (false, false)] {
        let w = f.window(420, 180, false);
        let take = atom(&mut f.x, b"WM_TAKE_FOCUS").id();
        let mut hints = vec![0; 9];
        hints[0] = 1;
        hints[1] = u32::from(input);
        f.put(w, b"WM_HINTS", b"WM_HINTS", &hints);
        if takes {
            f.put(w, b"WM_PROTOCOLS", b"ATOM", &[take]);
        }
        f.map(w);
        f.message(w, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        if !input && !takes {
            f.tick();
            assert_ne!(f.root_words(b"_NET_ACTIVE_WINDOW"), [w.id()]);
            continue;
        }
        f.until("WM accepts input model", |f| {
            f.root_words(b"_NET_ACTIVE_WINDOW") == [w.id()]
        });
        if takes {
            let end = Instant::now() + WAIT;
            let mut timestamp = None;
            while Instant::now() < end && timestamp.is_none() {
                if let Some(X11ServerMessage::Event(X11Event {
                    kind: X11EventKind::ClientMessage { window, data, .. },
                    ..
                })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
                {
                    if window == w.id() && u32::from_le_bytes(data[..4].try_into().unwrap()) == take
                    {
                        timestamp = Some(u32::from_le_bytes(data[4..8].try_into().unwrap()));
                    }
                }
            }
            let time = timestamp.expect("TAKE_FOCUS offered");
            assert_ne!(time, 0);
            if !input {
                f.x.set_input_focus(
                    X11FocusDestination::Peer(f.peer(w)),
                    X11FocusRevert::PointerRoot,
                    X11FocusTime::timestamp(time).unwrap(),
                )
                .unwrap();
                f.x.synchronize().unwrap();
            }
        }
        f.until("actual native input focus", |f| f.focus() == Some(w.id()));
        f.activate(base);
    }
}

#[test]
fn activation_uses_user_timestamps_helper_windows_pager_requests_and_modal_redirects() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.set("prevent_focus_stealing", V::Bool(true));
    f.start(60);
    let a = f.window(80, 120, false);
    let b = f.window(480, 120, false);
    f.map(a);
    f.map(b);
    f.activate(a);
    f.click_client(a);
    f.tick();
    let now = f.time();
    let attention = atom(&mut f.x, b"_NET_WM_STATE_DEMANDS_ATTENTION").id();
    for time in [0, now.wrapping_sub(10_000), now.wrapping_add(100_000)] {
        f.message(b, b"_NET_ACTIVE_WINDOW", [1, time, 0, 0, 0]);
        f.tick();
        assert_eq!(f.root_words(b"_NET_ACTIVE_WINDOW"), [a.id()]);
        assert!(f.words(b, b"_NET_WM_STATE").contains(&attention));
    }
    let helper = f.window(0, 0, true);
    let time = f.time();
    f.put(helper, b"_NET_WM_USER_TIME", b"CARDINAL", &[time]);
    f.put(b, b"_NET_WM_USER_TIME_WINDOW", b"WINDOW", &[helper.id()]);
    f.message(b, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
    f.until("fresh helper timestamp accepted", |f| {
        f.focus() == Some(b.id())
    });
    assert!(!f.words(b, b"_NET_WM_STATE").contains(&attention));
    f.activate(a);
    let modal = f.window(160, 220, false);
    let modal_atom = atom(&mut f.x, b"_NET_WM_STATE_MODAL").id();
    f.put(modal, b"_NET_WM_STATE", b"ATOM", &[modal_atom]);
    f.put(modal, b"WM_TRANSIENT_FOR", b"WINDOW", &[a.id()]);
    f.map(modal);
    f.message(a, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("parent activation resolves visible modal", |f| {
        f.focus() == Some(modal.id())
    });
    let group = f.window(240, 280, false);
    let root = f.x.screen().root;
    f.put(a, b"WM_CLIENT_LEADER", b"WINDOW", &[a.id()]);
    f.put(b, b"WM_CLIENT_LEADER", b"WINDOW", &[b.id()]);
    f.put(group, b"WM_CLIENT_LEADER", b"WINDOW", &[a.id()]);
    f.put(group, b"WM_TRANSIENT_FOR", b"WINDOW", &[root]);
    f.put(group, b"_NET_WM_STATE", b"ATOM", &[modal_atom]);
    f.map(group);
    f.activate(b);
    f.until("unrelated leader remains independently focusable", |f| {
        f.focus() == Some(b.id())
    });
    f.message(a, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    f.until("leader-group modal redirects focus", |f| {
        f.focus() == Some(group.id())
    });
}

#[test]
fn click_focus_replays_client_click_and_sloppy_focus_obeys_delay_and_raise_policy() {
    let mut f = Fixture::new();
    f.set("focus_new", V::Bool(false));
    f.start(60);
    let a = f.window(80, 140, false);
    let b = f.window(500, 140, false);
    f.map(a);
    f.map(b);
    f.activate(a);
    let area = f.frame_bounds(b);
    f.tool(&[
        "mousemove",
        &(area.x() + 70).to_string(),
        &(area.y() + 90).to_string(),
    ]);
    f.tick();
    assert_eq!(f.focus(), Some(a.id()));
    f.click_client(b);
    f.until("client click grants focus", |f| f.focus() == Some(b.id()));
    let end = Instant::now() + WAIT;
    let mut press = false;
    let mut release = false;
    while Instant::now() < end && !(press && release) {
        if let Some(X11ServerMessage::Event(X11Event {
            synthetic: false,
            kind: X11EventKind::Input(e),
            ..
        })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
        {
            if e.window == b.id() && e.detail == 1 {
                press |= e.kind == X11InputKind::ButtonPress;
                release |= e.kind == X11InputKind::ButtonRelease;
            }
        }
    }
    assert!(
        press && release,
        "focus acquisition swallowed the client's click"
    );
    f.set("click_to_focus", V::Bool(false));
    f.set("focus_delay", V::I32(250));
    f.set("raise_on_focus", V::Bool(true));
    f.set("raise_delay", V::I32(250));
    f.tick();
    let area = f.frame_bounds(a);
    f.tool(&[
        "mousemove",
        &(area.x() + 90).to_string(),
        &(area.y() + 90).to_string(),
    ]);
    std::thread::sleep(Duration::from_millis(75));
    assert_eq!(f.focus(), Some(b.id()));
    f.until("delayed sloppy focus", |f| f.focus() == Some(a.id()));
    f.until("separate delayed raise", |f| {
        f.root_words(b"_NET_CLIENT_LIST_STACKING").last() == Some(&a.id())
    });
}

#[test]
fn titlebar_buttons_double_middle_click_actions_and_native_menu_operate_live() {
    let mut f = Fixture::new();
    f.set("button_layout", V::String("OTSHMC|".into()));
    f.set("middle_click_action", V::String("shade".into()));
    f.set("double_click_action", V::String("maximize".into()));
    f.start(60);
    let w = f.window(100, 140, false);
    let delete = atom(&mut f.x, b"WM_DELETE_WINDOW").id();
    f.put(w, b"WM_PROTOCOLS", b"ATOM", &[delete]);
    f.map(w);
    let click = |f: &mut Fixture, index: i64| {
        let b = f.frame_bounds(w);
        let e = f.words(w, b"_NET_FRAME_EXTENTS");
        f.tool(&[
            "mousemove",
            &(b.x() + index * 32 + 16).to_string(),
            &(b.y() + i64::from(e[2] / 2)).to_string(),
            "click",
            "1",
        ]);
        f.tick();
    };
    click(&mut f, 1);
    assert_eq!(f.words(w, b"_NET_WM_DESKTOP"), [u32::MAX]);
    click(&mut f, 1);
    assert_ne!(f.words(w, b"_NET_WM_DESKTOP"), [u32::MAX]);
    let shade = atom(&mut f.x, b"_NET_WM_STATE_SHADED").id();
    click(&mut f, 2);
    assert!(f.words(w, b"_NET_WM_STATE").contains(&shade));
    click(&mut f, 2);
    assert!(!f.words(w, b"_NET_WM_STATE").contains(&shade));
    click(&mut f, 3);
    let hidden = atom(&mut f.x, b"_NET_WM_STATE_HIDDEN").id();
    assert!(f.words(w, b"_NET_WM_STATE").contains(&hidden));
    f.activate(w);
    click(&mut f, 4);
    let max = atom(&mut f.x, b"_NET_WM_STATE_MAXIMIZED_VERT").id();
    assert!(f.words(w, b"_NET_WM_STATE").contains(&max));
    click(&mut f, 4);
    assert!(!f.words(w, b"_NET_WM_STATE").contains(&max));
    click(&mut f, 0);
    f.tool(&["key", "Escape"]);
    f.until("menu exit restores client focus", |f| {
        f.focus() == Some(w.id())
    });
    f.set("button_layout", V::String("|HMC".into()));
    f.tick();
    f.click_title(w, "2");
    f.until("configured middle click shades", |f| {
        f.words(w, b"_NET_WM_STATE").contains(&shade)
    });
    f.click_title(w, "2");
    f.until("middle click unshades", |f| {
        !f.words(w, b"_NET_WM_STATE").contains(&shade)
    });
    let b = f.frame_bounds(w);
    let e = f.words(w, b"_NET_FRAME_EXTENTS");
    f.tool(&[
        "mousemove",
        &(b.x() + 70).to_string(),
        &(b.y() + i64::from(e[2] / 2)).to_string(),
        "click",
        "--repeat",
        "2",
        "--delay",
        "100",
        "1",
    ]);
    f.until("double click maximizes", |f| {
        f.words(w, b"_NET_WM_STATE").contains(&max)
    });
    f.set("button_layout", V::String("C|".into()));
    f.tick();
    click(&mut f, 0);
    let end = Instant::now() + WAIT;
    let mut closed = false;
    while Instant::now() < end && !closed {
        if let Some(X11ServerMessage::Event(X11Event {
            kind: X11EventKind::ClientMessage { window, data, .. },
            ..
        })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
        {
            closed =
                window == w.id() && u32::from_le_bytes(data[..4].try_into().unwrap()) == delete;
        }
    }
    assert!(closed, "close control omitted WM_DELETE_WINDOW");
}

#[test]
fn title_is_centered_on_the_frame_and_all_three_layered_controls_are_visible() {
    use hexface::{PixelDimensions, RgbProfile, surface::RgbaPixel};
    let shade = hexface::png::encode_png_rgba(
        PixelDimensions::new(3, 3).unwrap(),
        &[RgbaPixel::new(0, 0, 0, 32); 9],
        RgbProfile::Srgb,
        Default::default(),
    )
    .unwrap();
    for (n, d) in [(1, 1), (5, 4), (2, 1)] {
        let mut f = Fixture::new();
        let theme = f.directory.join("data/themes/Layered/xfwm4");
        std::fs::create_dir_all(&theme).unwrap();
        for part in ["hide", "maximize", "close"] {
            std::fs::write(theme.join(format!("{part}-active.xpm")), r##"/* XPM */
static char *a[]={"3 3 2 1",". c #C0C0FF s active_mid_2","# c #000000 s active_text_color","...",".#.","..."};
"##).unwrap();
            std::fs::write(theme.join(format!("{part}-active.png")), shade.bytes()).unwrap();
        }
        f.set("theme", V::String("Layered".into()));
        f.set("button_layout", V::String("|HMC".into()));
        let scale = ScaleFactor::new(n, d).unwrap();
        for o in f.x.discover_outputs(&Default::default()).unwrap().outputs {
            f.x.set_output_scale(o.id, scale).unwrap();
        }
        f.start(60);
        let w = f.window(100, 180, false);
        f.x.configure_window(
            w,
            X11WindowGeometry {
                x: 100,
                y: 180,
                width: 800,
                height: 160,
            },
        )
        .unwrap();
        f.map(w);
        f.until("active title", |f| f.focus() == Some(w.id()));
        let width = f.frame_bounds(w).width() as usize;
        let height = f.words(w, b"_NET_FRAME_EXTENTS")[2] as usize;
        let button = scale.snap_edge(32).unwrap() as usize;
        let frame = f.frame(w);
        let pixel = f.capture(frame.id());
        for index in 0..3 {
            // The white symbolic glyph should be dimmed by the PNG.
            let rgb = pixel(width - index * button - button / 2, height / 2);
            assert!(
                rgb.iter().all(|c| (210..=235).contains(c)),
                "button {index} at {n}/{d}: {rgb:?}"
            );
        }
        let rows: Vec<_> = (0..height)
            .filter(|&y| (0..width - 3 * button).any(|x| pixel(x, y).iter().all(|c| *c > 165)))
            .collect();
        let columns: Vec<_> = (0..width - 3 * button)
            .filter(|&x| rows.iter().any(|&y| pixel(x, y).iter().all(|c| *c > 165)))
            .collect();
        let left = *columns.first().expect("missing title");
        let right = width - 1 - columns.last().unwrap();
        assert!(
            left.abs_diff(right) <= 5,
            "off-center at {n}/{d}: {left} left, {right} right"
        );
        let top = *rows.first().expect("missing title");
        let bottom = height - 1 - rows.last().unwrap();
        assert!(
            top > 0 && bottom > 0 && top.abs_diff(bottom) <= height / 4,
            "unbalanced title padding at {n}/{d}: {top} above, {bottom} below"
        );
    }
}

#[test]
fn live_theme_assets_inactive_frames_and_borderless_maximize_render_across_densities() {
    for (n, d) in [(1, 1), (5, 4), (2, 1)] {
        let mut f = Fixture::new();
        let theme = f.directory.join("data/themes/Fixture/xfwm4");
        std::fs::create_dir_all(&theme).unwrap();
        let xpm = |color: &str| {
            format!("/* XPM */\nstatic char *a[]={{\"1 1 1 1\",\"x c {color}\",\"x\"}};\n")
        };
        std::fs::write(theme.join("title-3-active.xpm"), xpm("#225544")).unwrap();
        std::fs::write(theme.join("title-3-inactive.xpm"), xpm("#552244")).unwrap();
        std::fs::write(theme.join("close-pressed.xpm"), xpm("#0044cc")).unwrap();
        f.set("theme", V::String("Fixture".into()));
        f.set("button_layout", V::String("|".into()));
        for o in f.x.discover_outputs(&Default::default()).unwrap().outputs {
            f.x.set_output_scale(o.id, ScaleFactor::new(n, d).unwrap())
                .unwrap();
        }
        f.start(60);
        let w = f.window(100, 180, false);
        f.map(w);
        f.until("themed frame drawn", |f| {
            let frame = f.frame(w);
            f.pixel(frame.id(), 40, 4) == [0x22, 0x55, 0x44]
        });
        let other = f.window(650, 220, false);
        f.map(other);
        f.until("inactive themed frame", |f| {
            let frame = f.frame(w);
            f.pixel(frame.id(), 40, 4) == [0x55, 0x22, 0x44]
        });
        f.activate(w);
        f.set("button_layout", V::String("|C".into()));
        f.tick();
        let b = f.frame_bounds(w);
        let frame = f.frame(w);
        let e = f.words(w, b"_NET_FRAME_EXTENTS");
        let button = ScaleFactor::new(n, d).unwrap().snap_edge(32).unwrap();
        let px = b.right() - button / 2;
        let py = b.y() + i64::from(e[2] / 2);
        f.tool(&[
            "mousemove",
            &px.to_string(),
            &py.to_string(),
            "mousedown",
            "1",
        ]);
        f.until("pressed button theme feedback", |f| {
            f.pixel(
                frame.id(),
                (i64::from(b.width()) - button / 2) as usize,
                (e[2] / 2) as usize,
            ) == [0x00, 0x44, 0xcc]
        });
        f.tool(&[
            "mousemove",
            &(b.x() + 80).to_string(),
            &(b.y() + i64::from(e[2]) + 70).to_string(),
            "mouseup",
            "1",
        ]);
        f.tick();
        assert!(
            f.root_words(b"_NET_CLIENT_LIST").contains(&w.id()),
            "release outside close must cancel"
        );
        f.set("borderless_maximize", V::Bool(true));
        f.set("titleless_maximize", V::Bool(true));
        f.tick();
        let h = atom(&mut f.x, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
        let v = atom(&mut f.x, b"_NET_WM_STATE_MAXIMIZED_VERT").id();
        f.message(w, b"_NET_WM_STATE", [1, h, v, 1, 0]);
        f.until("borderless titleless geometry", |f| {
            f.words(w, b"_NET_FRAME_EXTENTS") == [0, 0, 0, 0]
        });
        f.message(w, b"_NET_WM_STATE", [0, h, v, 1, 0]);
        f.until("normal decoration restored", |f| {
            f.words(w, b"_NET_FRAME_EXTENTS")
                .get(2)
                .is_some_and(|top| *top > 0)
        });
        std::fs::write(theme.join("title-3-active.xpm"), xpm("#336655")).unwrap();
        f.until("live theme asset replacement", |f| {
            let frame = f.frame(w);
            f.pixel(frame.id(), 40, 4) == [0x33, 0x66, 0x55]
        });
        std::fs::write(theme.join("title-3-active.xpm"), "invalid image").unwrap();
        std::thread::sleep(Duration::from_millis(2200));
        let frame = f.frame(w);
        assert_eq!(f.pixel(frame.id(), 40, 4), [0x33, 0x66, 0x55]);
    }
}

#[test]
fn manager_selection_converts_required_targets_and_relinquishes_without_clearing_new_owner() {
    let mut f = Fixture::new();
    f.start(60);
    let application = f.window(90, 120, false);
    f.map(application);
    let requestor = f.window(0, 0, true);
    let selection = atom(&mut f.x, b"WM_S0");
    for (target, expected) in [
        ("VERSION", Some(vec![2, 0])),
        ("TIMESTAMP", None),
        ("TARGETS", None),
    ] {
        let target_atom = atom(&mut f.x, target.as_bytes());
        let property = atom(&mut f.x, b"_HEXFACE_SELECTION_REPLY");
        f.x.convert_selection(requestor, selection, target_atom, Some(property), 0)
            .unwrap();
        f.x.synchronize().unwrap();
        let end = Instant::now() + WAIT;
        let mut notified = false;
        while Instant::now() < end && !notified {
            if let Some(X11ServerMessage::Event(X11Event {
                kind: X11EventKind::SelectionNotified(e),
                ..
            })) = f.x.poll_message(Duration::from_millis(20)).unwrap()
            {
                if e.requestor_window == requestor.id() && e.target == target_atom.id() {
                    assert_eq!(e.property, Some(property.id()));
                    notified = true;
                }
            }
        }
        assert!(notified, "{target} conversion");
        let result = f.words(requestor, b"_HEXFACE_SELECTION_REPLY");
        if let Some(expected) = expected {
            assert_eq!(result, expected);
        } else {
            assert!(!result.is_empty());
            assert!(result.iter().all(|n| *n != 0));
        }
    }
    let timestamp = f.time();
    f.x.set_selection_owner(selection, Some(requestor), timestamp)
        .unwrap();
    f.x.synchronize().unwrap();
    f.until("old manager releases on selection handover", |f| {
        f.manager.as_mut().unwrap().0.try_wait().unwrap().is_some()
    });
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        requestor.id()
    );
    assert_eq!(
        f.x.query_window_tree(f.peer(application))
            .unwrap()
            .parent
            .unwrap()
            .id(),
        f.x.screen().root
    );
}

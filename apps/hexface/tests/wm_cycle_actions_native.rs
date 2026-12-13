//! Module: hexface.tests.wm_cycle_actions_native
//! Purpose: Observe native switcher, menus, urgency and configurable exact WM grabs.
//! Created: 2026-12-08
//! Architecture: Private Xorg, D-Bus and temporary XDG fixtures run the installed-SDK build.
//! Independent clients inspect real focus/stack/pixels/geometry and contend for exact grants.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::PixelDimensions;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::workspaces::{WorkspaceClient, WorkspaceSettings};
use hexface::x11::*;
use hexface::xfconf::{XfconfChannel, XfconfValue as V};
use wm_contracts_support::*;
const SWITCHER: &[u8] = b"_HEXFACE_WM_SWITCHER";
const MENU: &[u8] = b"_HEXFACE_WM_MENU";
const SHORTCUTS: &[u8] = b"_HEXFACE_WM_SHORTCUTS";
fn configured(f: &Fixture) -> XfconfChannel {
    let mut c = XfconfChannel::connect(f.bus(), "xfce4-keyboard-shortcuts").unwrap();
    c.set("/xfwm4/custom/override", V::Bool(true)).unwrap();
    c
}
fn bind(c: &mut XfconfChannel, key: &str, action: &str) {
    c.set(&format!("/xfwm4/custom/{key}"), V::String(action.into()))
        .unwrap();
}
fn press_cycle(f: &mut Fixture) {
    f.tool(&["keydown", "Alt_L", "key", "Tab"]);
    f.until("switcher visible", |f| f.root_words(SWITCHER).len() >= 8);
}
fn cancel_cycle(f: &mut Fixture) {
    f.tool(&["key", "Escape", "keyup", "Alt_L"]);
    f.until("switcher cancelled", |f| f.root_words(SWITCHER).is_empty());
}
fn open_menu(f: &mut Fixture) {
    f.tool(&["key", "alt+space"]);
    f.until("native menu visible", |f| f.root_words(MENU).len() > 8);
}
fn state(f: &mut Fixture, w: X11Window, name: &[u8], op: u32) {
    let a = atom(&mut f.x, name).id();
    f.message(w, b"_NET_WM_STATE", [op, a, 0, 2, 0]);
}
fn has(f: &mut Fixture, w: X11Window, name: &[u8]) -> bool {
    let a = atom(&mut f.x, name).id();
    f.words(w, b"_NET_WM_STATE").contains(&a)
}
fn class(f: &mut Fixture, w: X11Window, name: &str) {
    let p = f.peer(w);
    let a = atom(&mut f.x, b"WM_CLASS");
    let kind = atom(&mut f.x, b"STRING");
    f.x.change_peer_property(
        p,
        a,
        kind,
        &X11PropertyData::from_bytes(format!("instance\0{name}\0").into_bytes()).unwrap(),
    )
    .unwrap();
}
fn released(f: &mut Fixture) {
    let w = f.window(0, 0, true);
    f.x.map_window(w).unwrap();
    f.x.synchronize().unwrap();
    let root = f.root();
    f.until("both popup input channels released", |f| {
        let r = f.x.acquire_drag_grab(w, root, Vec::new(), None).unwrap();
        if let Some(lease) = r.lease {
            f.x.retire_drag_grab(lease).unwrap();
            true
        } else {
            false
        }
    });
    f.x.destroy_window(w).unwrap();
}
fn click_row(f: &mut Fixture, index: usize) {
    let words = f.root_words(MENU);
    let window = f.x.peer_window(words[1]).unwrap();
    let b = f.x.query_window_geometry(window).unwrap().geometry;
    let first = words[5] as usize;
    assert!(index >= first);
    let x = i64::from(b.x) + 10;
    let y = i64::from(b.y) + (index - first) as i64 * i64::from(words[6]) + i64::from(words[6] / 2);
    f.tool(&["mousemove", &x.to_string(), &y.to_string(), "click", "1"]);
}
fn ready_shortcuts(f: &mut Fixture) {
    f.until("WM shortcut grants", |f| {
        f.root_words(SHORTCUTS).get(1).is_some_and(|n| *n > 0)
    });
}

fn native_key(f: &mut Fixture, name: &str) {
    let epoch = f.root_words(SHORTCUTS).get(3).copied();
    f.server.with_device(
        wm_contracts_support::fakes::FakeXorgDevice::Keyboard,
        |keyboard| {
            keyboard.key(50, true);
            keyboard.key(50, false);
        },
    );
    f.until("physical keymap reconciled", |f| {
        f.root_words(SHORTCUTS).get(3).copied() != epoch
    });
    let map = f.x.keyboard_mapping().unwrap();
    let modifiers = f.x.modifier_mapping().unwrap();
    let code = hexface::shortcut_bindings::resolve(name, &map, &modifiers)
        .unwrap()
        .keys[0]
        .keycode;
    f.server.with_device(
        wm_contracts_support::fakes::FakeXorgDevice::Keyboard,
        |keyboard| {
            keyboard.key(i32::from(code), true);
            keyboard.key(i32::from(code), false);
        },
    );
}

fn fill(f: &mut Fixture, w: X11Window, color: RgbaPixel) {
    let peer = f.peer(w);
    let geometry = f.x.query_window_geometry(peer).unwrap().geometry;
    let surface = CpuSurface::new(
        PixelDimensions::new(geometry.width.into(), geometry.height.into()).unwrap(),
        color,
    )
    .unwrap();
    let (gc, _) = f.x.create_graphics_context(w).unwrap();
    f.x.upload_surface(w, gc, &surface, X11ImagePosition { x: 0, y: 0 })
        .unwrap();
    f.x.free_graphics_context(gc).unwrap();
    f.x.synchronize().unwrap();
}

#[test]
fn quick_alt_tab_switches_individual_windows_and_releases_the_grab() {
    let mut f = Fixture::new();
    f.start(120);
    let a = f.window(20, 100, false);
    let b = f.window(400, 100, false);
    let c = f.window(800, 100, false);
    for w in [a, b, c] {
        class(&mut f, w, "editor");
        f.map(w);
    }
    for w in [a, b, c] {
        f.activate(w);
    }
    for (key, expected) in [("Tab", b), ("Tab", c), ("shift+Tab", a)] {
        f.tool(&[
            "keydown", "--delay", "0", "Alt_L", "key", "--delay", "0", key, "keyup", "--delay",
            "0", "Alt_L",
        ]);
        f.until("quick switch committed", |f| {
            f.focus() == Some(expected.id()) && f.root_words(SWITCHER).is_empty()
        });
    }
    released(&mut f);
}

#[test]
fn switcher_mru_preview_cancel_and_commit_preserve_real_focus_stack_and_client_visibility() {
    let mut f = Fixture::new();
    f.set("cycle_raise", V::Bool(true));
    f.start(120);
    let a = f.window(20, 100, false);
    let b = f.window(400, 100, false);
    let c = f.window(800, 100, false);
    for w in [a, b, c] {
        f.map(w);
    }
    fill(&mut f, b, RgbaPixel::new(30, 170, 210, 255));
    f.activate(a);
    f.activate(b);
    f.activate(c);
    let original = f.root_words(b"_NET_CLIENT_LIST_STACKING");
    press_cycle(&mut f);
    let info = f.root_words(SWITCHER);
    assert_eq!(info[2], b.id());
    assert_eq!(f.focus(), Some(c.id()));
    assert!(!f.root_words(b"_NET_CLIENT_LIST").contains(&info[1]));
    let index = info[7..].iter().position(|n| *n == info[2]).unwrap();
    assert_eq!(
        f.pixel(
            info[1],
            1,
            (info[6] + (index - info[4] as usize) as u32 * info[5] + 1) as usize
        ),
        [45, 76, 115]
    );
    assert_eq!(
        f.pixel(info[1], 309, 37),
        [30, 170, 210],
        "selected visible client readback preview"
    );
    let pixel = f.capture(info[1]);
    let has_text = |top: u32, height: u32| {
        (top + 3..top + height - 3).any(|y| (8..270).any(|x| pixel(x, y as usize)[0] > 135))
    };
    assert!(has_text(0, info[6]), "switcher heading");
    for row in 0..3 {
        assert!(
            has_text(info[6] + row * info[5], info[5]),
            "window title {row}"
        );
    }
    assert!(has_text(info[6] + 3 * info[5], 28), "key hints");
    assert_ne!(f.root_words(b"_NET_CLIENT_LIST_STACKING"), original);
    cancel_cycle(&mut f);
    assert_eq!(f.focus(), Some(c.id()));
    assert_eq!(f.root_words(b"_NET_CLIENT_LIST_STACKING"), original);
    released(&mut f);
    press_cycle(&mut f);
    f.tool(&["keyup", "Alt_L"]);
    f.until("selected client committed", |f| {
        f.focus() == Some(b.id()) && f.root_words(SWITCHER).is_empty()
    });
    released(&mut f);
    press_cycle(&mut f);
    f.tool(&["key", "shift+Tab"]);
    f.until("reverse selects original active client", |f| {
        f.root_words(SWITCHER).get(2) == Some(&b.id())
    });
    f.tool(&["key", "Return", "keyup", "Alt_L"]);
    f.until("explicit commit", |f| f.root_words(SWITCHER).is_empty());
    assert_eq!(f.focus(), Some(b.id()));
}

#[test]
fn cycle_filters_minimized_other_workspaces_skip_clients_and_application_groups_with_modal_redirects()
 {
    let mut f = Fixture::new();
    let mut shortcuts = configured(&f);
    bind(&mut shortcuts, "<Alt>Tab", "cycle_windows_key");
    bind(
        &mut shortcuts,
        "<Alt><Shift>Tab",
        "cycle_reverse_windows_key",
    );
    bind(&mut shortcuts, "<Alt>F2", "switch_window_key");
    f.set("cycle_hidden", V::Bool(false));
    f.set("focus_new", V::Bool(false));
    f.start(120);
    let a = f.window(20, 100, false);
    class(&mut f, a, "Editor");
    f.map(a);
    let b = f.window(400, 100, false);
    class(&mut f, b, "Editor");
    f.map(b);
    let hidden = f.window(20, 350, false);
    f.map(hidden);
    f.message(hidden, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    let other = f.window(400, 350, false);
    f.put(other, b"_NET_WM_DESKTOP", b"CARDINAL", &[1]);
    f.map(other);
    let skip = f.window(800, 350, false);
    f.map(skip);
    state(&mut f, skip, b"_NET_WM_STATE_SKIP_TASKBAR", 1);
    let parent = f.window(800, 100, false);
    f.map(parent);
    let modal = f.window(800, 150, false);
    f.put(modal, b"WM_TRANSIENT_FOR", b"WINDOW", &[parent.id()]);
    let m = atom(&mut f.x, b"_NET_WM_STATE_MODAL").id();
    let s = atom(&mut f.x, b"_NET_WM_STATE_SKIP_TASKBAR").id();
    f.put(modal, b"_NET_WM_STATE", b"ATOM", &[m, s]);
    f.map(modal);
    f.activate(a);
    press_cycle(&mut f);
    let ids = f.root_words(SWITCHER)[7..].to_vec();
    assert!(ids.contains(&modal.id()));
    assert!(!ids.contains(&parent.id()));
    for w in [hidden, other, skip] {
        assert!(!ids.contains(&w.id()));
    }
    cancel_cycle(&mut f);
    f.set("cycle_hidden", V::Bool(true));
    f.set("cycle_workspaces", V::Bool(true));
    f.set("cycle_apps_only", V::Bool(true));
    f.tick();
    press_cycle(&mut f);
    let ids = f.root_words(SWITCHER)[7..].to_vec();
    assert_eq!(
        ids.iter()
            .filter(|n| **n == a.id() || **n == b.id())
            .count(),
        1
    );
    assert!(ids.contains(&hidden.id()) && ids.contains(&other.id()));
    cancel_cycle(&mut f);
    f.set("cycle_apps_only", V::Bool(false));
    f.tick();
    f.activate(a);
    native_key(&mut f, "Shift_L");
    let map = f.x.keyboard_mapping().unwrap();
    let modifiers = f.x.modifier_mapping().unwrap();
    let code = |name| {
        i32::from(
            hexface::shortcut_bindings::resolve(name, &map, &modifiers)
                .unwrap()
                .keys[0]
                .keycode,
        )
    };
    let alt = code("Alt_L");
    let cycle = code("F2");
    f.server.with_device(
        wm_contracts_support::fakes::FakeXorgDevice::Keyboard,
        |keyboard| {
            keyboard.key(alt, true);
            keyboard.key(cycle, true);
            keyboard.key(cycle, false);
        },
    );
    f.until("within application switcher", |f| {
        f.root_words(SWITCHER).get(2) == Some(&b.id())
    });
    let ids = f.root_words(SWITCHER)[7..].to_vec();
    assert_eq!(ids.len(), 2);
    f.server.with_device(
        wm_contracts_support::fakes::FakeXorgDevice::Keyboard,
        |keyboard| keyboard.key(alt, false),
    );
    f.until("application window selected", |f| f.focus() == Some(b.id()));
    assert_eq!(f.words(hidden, b"WM_STATE").first(), Some(&3));
}

#[test]
fn highlighted_destruction_and_keyboard_mapping_changes_cancel_or_repair_owned_switchers() {
    let mut f = Fixture::new();
    f.start(120);
    let a = f.window(20, 100, false);
    let b = f.window(400, 100, false);
    let c = f.window(800, 100, false);
    for w in [a, b, c] {
        f.map(w);
    }
    f.activate(a);
    f.activate(b);
    f.activate(c);
    press_cycle(&mut f);
    assert_eq!(f.root_words(SWITCHER)[2], b.id());
    f.x.destroy_window(b).unwrap();
    f.x.synchronize().unwrap();
    f.until("destroyed selection removed", |f| {
        let d = f.root_words(SWITCHER);
        d.len() > 7 && d[2] != b.id() && !d[7..].contains(&b.id())
    });
    assert_eq!(f.focus(), Some(c.id()));
    cancel_cycle(&mut f);
    released(&mut f);
    press_cycle(&mut f);
    f.server.tool_ok("xmodmap", &["-e", "keycode 24 = q Q"]);
    f.until("mapping change retires switcher lease", |f| {
        f.root_words(SWITCHER).is_empty()
    });
    f.tool(&["keyup", "Alt_L"]);
    released(&mut f);
}

#[test]
fn urgency_attention_acknowledges_focus_without_overwriting_client_hints_or_unrelated_state() {
    let mut f = Fixture::new();
    f.start(120);
    let a = f.window(20, 100, false);
    f.map(a);
    let b = f.window(400, 100, false);
    f.map(b);
    f.activate(b);
    state(&mut f, a, b"_NET_WM_STATE_STICKY", 1);
    let hints = [257, 1, 0, 0, 0, 0, 0, 0, 0];
    f.put(a, b"WM_HINTS", b"WM_HINTS", &hints);
    f.until("ICCCM urgency reflected in native attention", |f| {
        has(f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION")
    });
    assert_eq!(f.focus(), Some(b.id()));
    let frame = f.frame(a);
    let geometry = f.frame_bounds(a);
    let extents = f.words(a, b"_NET_FRAME_EXTENTS");
    assert_eq!(
        f.pixel(
            frame.id(),
            (geometry.width() / 2) as usize,
            (extents[2] - 1) as usize
        ),
        [245, 162, 44]
    );
    f.activate(a);
    assert_eq!(f.words(a, b"WM_HINTS"), hints);
    assert!(!has(&mut f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION"));
    assert!(has(&mut f, a, b"_NET_WM_STATE_STICKY"));
    f.activate(b);
    f.tick();
    assert!(!has(&mut f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION"));
    let mut cleared = hints;
    cleared[0] &= !256;
    f.put(a, b"WM_HINTS", b"WM_HINTS", &cleared);
    f.tick();
    f.put(a, b"WM_HINTS", b"WM_HINTS", &hints);
    f.until("new urgency transition reasserts attention", |f| {
        has(f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION")
    });
    f.put(a, b"WM_HINTS", b"WM_HINTS", &cleared);
    f.until("client urgency clear removes only urgency attention", |f| {
        !has(f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION")
    });
    state(&mut f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION", 1);
    f.until("explicit attention request", |f| {
        has(f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION")
    });
    f.activate(a);
    state(&mut f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION", 1);
    f.tick();
    assert!(!has(&mut f, a, b"_NET_WM_STATE_DEMANDS_ATTENTION"));
    assert!(has(&mut f, a, b"_NET_WM_STATE_STICKY"));
}

#[test]
fn menu_and_external_state_requests_share_motif_fixed_fullscreen_and_shade_restrictions() {
    let mut f = Fixture::new();
    f.start(120);
    let a = f.window(100, 140, false);
    f.put(a, b"_MOTIF_WM_HINTS", b"_MOTIF_WM_HINTS", &[1, 32, 0, 0, 0]);
    f.map(a);
    f.activate(a);
    let close = atom(&mut f.x, b"_NET_WM_ACTION_CLOSE").id();
    let resize = atom(&mut f.x, b"_NET_WM_ACTION_RESIZE").id();
    let allowed = f.words(a, b"_NET_WM_ALLOWED_ACTIONS");
    assert!(allowed.contains(&close) && !allowed.contains(&resize));
    open_menu(&mut f);
    let words = f.root_words(MENU);
    assert!(words[8..12].iter().all(|n| n & 1 == 0));
    assert_eq!(words[8 + 7] & 1, 1);
    let original = f.frame_bounds(a);
    f.message(a, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    state(&mut f, a, b"_NET_WM_STATE_MAXIMIZED_HORZ", 1);
    f.tick();
    assert_eq!(f.words(a, b"WM_STATE").first(), Some(&1));
    assert!(!has(&mut f, a, b"_NET_WM_STATE_MAXIMIZED_HORZ"));
    click_row(&mut f, 2);
    f.tick();
    assert!(!f.root_words(MENU).is_empty());
    assert_eq!(f.frame_bounds(a), original);
    f.tool(&["key", "Home", "Return"]);
    f.until("shade menu action", |f| has(f, a, b"_NET_WM_STATE_SHADED"));
    let extents = f.words(a, b"_NET_FRAME_EXTENTS");
    assert_eq!(f.frame_bounds(a).height(), extents[2] + extents[3]);
    released(&mut f);
    state(&mut f, a, b"_NET_WM_STATE_SHADED", 0);
    f.put(a, b"_MOTIF_WM_HINTS", b"_MOTIF_WM_HINTS", &[2, 0, 0, 0, 0]);
    f.tick();
    state(&mut f, a, b"_NET_WM_STATE_SHADED", 1);
    f.tick();
    assert!(!has(&mut f, a, b"_NET_WM_STATE_SHADED"));
    state(&mut f, a, b"_NET_WM_STATE_FULLSCREEN", 1);
    f.until("fullscreen", |f| has(f, a, b"_NET_WM_STATE_FULLSCREEN"));
    open_menu(&mut f);
    assert_eq!(f.root_words(MENU)[8 + 4] & 1, 0);
    f.tool(&["key", "Escape"]);
    released(&mut f);
    open_menu(&mut f);
    f.x.destroy_window(a).unwrap();
    f.x.synchronize().unwrap();
    f.until("destroyed menu owner retires popup", |f| {
        f.root_words(MENU).is_empty()
    });
    released(&mut f);
}

#[test]
fn high_dpi_menu_scrolls_all_workspace_actions_into_reachable_native_bounds() {
    let mut f = Fixture::new();
    for output in f.x.discover_outputs(&Default::default()).unwrap().outputs {
        f.x.set_output_scale(output.id, hexface::ScaleFactor::new(2, 1).unwrap())
            .unwrap();
    }
    f.start(120);
    f.until("workspace service", |f| {
        WorkspaceClient::connect(f.bus(), &f.server.name())
            .and_then(|mut c| c.get())
            .is_ok()
    });
    let mut c = WorkspaceClient::connect(f.bus(), &f.server.name()).unwrap();
    let s = c.get().unwrap();
    c.apply(s.revision, WorkspaceSettings::new(3, vec![]).unwrap())
        .unwrap();
    let a = f.window(100, 140, false);
    f.map(a);
    f.activate(a);
    open_menu(&mut f);
    f.tool(&["key", "End"]);
    f.until("last menu row scrolled into view", |f| {
        let d = f.root_words(MENU);
        d.len() > 8 && d[5] > 0 && d[4] + 1 == d[3]
    });
    let d = f.root_words(MENU);
    let w = f.x.peer_window(d[1]).unwrap();
    let g = f.x.query_window_geometry(w).unwrap().geometry;
    assert!(u32::from(g.height) <= 800);
    assert_eq!(d[6], 52);
    f.tool(&["key", "Return"]);
    f.until("last workspace menu action", |f| {
        f.words(a, b"_NET_WM_DESKTOP") == [2] && f.root_words(MENU).is_empty()
    });
    released(&mut f);
}

#[test]
fn configured_wm_actions_dispatch_states_fill_workspaces_and_modifierless_cycling() {
    let mut f = Fixture::new();
    let mut cfg = configured(&f);
    for (key, action) in [
        ("F2", "cycle_windows_key"),
        ("F3", "shade_window_key"),
        ("F4", "stick_window_key"),
        ("F5", "fill_horiz_key"),
        ("F6", "maximize_vert_key"),
        ("F7", "workspace_2_key"),
        ("F8", "move_window_workspace_2_key"),
        ("F9", "add_workspace_key"),
        ("F10", "above_key"),
        ("F11", "cancel_key"),
        ("F12", "right_key"),
        ("<Alt>F1", "move_window_key"),
    ] {
        bind(&mut cfg, key, action);
    }
    f.start(120);
    ready_shortcuts(&mut f);
    let a = f.window(100, 140, false);
    f.map(a);
    let b = f.window(700, 140, false);
    f.map(b);
    f.activate(a);
    f.activate(b);
    native_key(&mut f, "F2");
    f.until("modifierless cycle commits immediately", |f| {
        f.focus() == Some(a.id())
    });
    assert!(f.root_words(SWITCHER).is_empty());
    native_key(&mut f, "F3");

    f.until("configured shade", |f| has(f, a, b"_NET_WM_STATE_SHADED"));
    native_key(&mut f, "F3");
    native_key(&mut f, "F4");

    f.until("configured stick", |f| {
        f.words(a, b"_NET_WM_DESKTOP") == [u32::MAX]
    });
    native_key(&mut f, "F4");
    native_key(&mut f, "F5");

    f.until("fill stops at neighboring frame", |f| {
        f.frame_bounds(a).x() == 0
    });
    assert!(f.frame_bounds(a).right() <= f.frame_bounds(b).x());
    native_key(&mut f, "F6");

    f.until("configured vertical maximize", |f| {
        has(f, a, b"_NET_WM_STATE_MAXIMIZED_VERT")
    });
    native_key(&mut f, "F6");
    native_key(&mut f, "F10");

    f.until("configured layer", |f| has(f, a, b"_NET_WM_STATE_ABOVE"));
    native_key(&mut f, "F8");

    f.until("configured client desktop", |f| {
        f.words(a, b"_NET_WM_DESKTOP") == [1]
    });
    native_key(&mut f, "F7");

    f.until("configured workspace selection", |f| {
        f.root_words(b"_NET_CURRENT_DESKTOP") == [1]
    });
    // Leave room for the add action under the three-desktop limit.
    let mut client = WorkspaceClient::connect(f.bus(), &f.server.name()).unwrap();
    let current = client.get().unwrap();
    client
        .apply(current.revision, WorkspaceSettings::new(2, vec![]).unwrap())
        .unwrap();
    f.until("two workspaces before add", |f| {
        f.root_words(b"_NET_NUMBER_OF_DESKTOPS") == [2]
    });
    native_key(&mut f, "F9");

    f.until("workspace edit dispatched off WM thread", |f| {
        f.root_words(b"_NET_NUMBER_OF_DESKTOPS") == [3]
    });
    f.activate(a);
    let original = f.frame_bounds(a);
    f.tool(&["key", "alt+F1"]);
    native_key(&mut f, "F12");
    f.until("configured interactive direction", |f| {
        f.frame_bounds(a).x() > original.x()
    });
    native_key(&mut f, "F11");
    f.until("configured interactive cancel restores snapshot", |f| {
        f.frame_bounds(a) == original
    });
    released(&mut f);
}

#[test]
fn foreign_conflicts_roll_back_all_lock_variants_retry_and_retire_only_owned_configured_grants() {
    let mut f = Fixture::new();
    let mut cfg = configured(&f);
    bind(&mut cfg, "<Alt>F4", "shade_window_key");
    let map = f.x.keyboard_mapping().unwrap();
    let modifiers = f.x.modifier_mapping().unwrap();
    let keys = hexface::shortcut_bindings::resolve("<Alt>F4", &map, &modifiers)
        .unwrap()
        .keys;
    let root = f.root();
    assert!(f.x.wm_grab_key(root, keys[0]).unwrap());
    f.start(120);
    f.until("conflict reported", |f| {
        f.root_words(SHORTCUTS).get(2).is_some_and(|n| *n > 0)
    });
    assert_eq!(f.root_words(SHORTCUTS)[1], 0);
    for key in keys.iter().skip(1) {
        assert!(f.x.wm_grab_key(root, *key).unwrap());
        f.x.wm_ungrab_key(root, *key).unwrap();
    }
    f.x.wm_ungrab_key(root, keys[0]).unwrap();
    ready_shortcuts(&mut f);
    assert!(!f.x.wm_grab_key(root, keys[0]).unwrap());
    let a = f.window(100, 140, false);
    f.map(a);
    f.activate(a);
    f.tool(&["key", "alt+F4"]);
    f.until("retried shortcut dispatches", |f| {
        has(f, a, b"_NET_WM_STATE_SHADED")
    });
    bind(&mut cfg, "<Alt>F4", "");
    f.until("disabled binding retired", |f| {
        f.root_words(SHORTCUTS).get(1) == Some(&0)
    });
    for key in keys {
        assert!(f.x.wm_grab_key(root, key).unwrap());
        f.x.wm_ungrab_key(root, key).unwrap();
    }
}

#[test]
fn shortcut_live_rebinding_invalid_updates_and_semantic_alt_remap_preserve_typed_dispatch() {
    let mut f = Fixture::new();
    let mut cfg = configured(&f);
    bind(&mut cfg, "<Alt>F4", "shade_window_key");
    f.start(120);
    ready_shortcuts(&mut f);
    let a = f.window(100, 140, false);
    f.map(a);
    f.activate(a);
    bind(&mut cfg, "<Alt>F4", "not a WM action; /bin/true");
    f.tick();
    f.tool(&["key", "alt+F4"]);
    f.until("invalid config retained last model", |f| {
        has(f, a, b"_NET_WM_STATE_SHADED")
    });
    f.tool(&["key", "alt+F4"]);
    f.until("unshade", |f| !has(f, a, b"_NET_WM_STATE_SHADED"));
    bind(&mut cfg, "<Alt>F4", "maximize_window_key");
    f.tick();
    f.tool(&["key", "alt+F4"]);
    f.until("same tuple action changed", |f| {
        has(f, a, b"_NET_WM_STATE_MAXIMIZED_HORZ")
    });
    f.tool(&["key", "alt+F4"]);
    f.until("restore", |f| !has(f, a, b"_NET_WM_STATE_MAXIMIZED_HORZ"));
    f.server.tool_ok(
        "xmodmap",
        &[
            "-e",
            "clear mod1",
            "-e",
            "clear mod3",
            "-e",
            "add mod3 = Alt_L Alt_R",
        ],
    );
    f.tick();
    f.tool(&["key", "Alt_L+F4"]);
    f.until("semantic Alt follows actual map", |f| {
        has(f, a, b"_NET_WM_STATE_MAXIMIZED_HORZ")
    });
    bind(&mut cfg, "<Alt>F4", "");
    f.until("all configured grants removed", |f| {
        f.root_words(SHORTCUTS).get(1) == Some(&0)
    });
    released(&mut f);
}

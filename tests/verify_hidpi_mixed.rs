//! Module: hex_toolkit.tests.verify_hidpi_mixed
//! Purpose: Verify fractional window coordinates and live transitions between different outputs.
//! Created: 2026-11-24
//! Architecture: Private Xvfb covers local/root coordinates. A sandboxed dummy Xorg exposes two
//! real RandR outputs with independent toolkit scales, without GPU or real input access.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

#[path = "verify_v10_menus/harness.rs"]
mod menu_harness;

#[path = "verify_hidpi_input/scenarios.rs"]
mod hidpi_input;

use fakes::{FakeSession, FakeX, FakeXorg, FakeXorgDevice};
use hex_toolkit::gdk_window::{GdkNativeWindowType, GdkWindowAttr, GdkWindowParent};
use hex_toolkit::x11::outputs::{X11OutputOptions, X11OutputRule};
use hex_toolkit::{
    EventRuntime, GdkWindow, GdkWindowDisplay, ScaleFactor, Window, WindowEnvironment,
    WindowNativeServices,
};

const OUTPUT_WIDTH: i32 = 640;
const WINDOW_WIDTH: i32 = 240;
const WINDOW_HEIGHT: i32 = 80;
const MAX_SETTLE_EVENTS: usize = 512;
const OUTPUT_MODE: &str = "640x480";

fn scale(n: u32, d: u32) -> ScaleFactor {
    ScaleFactor::new(n, d).unwrap()
}

fn mixed() -> (FakeXorg, FakeSession, X11OutputOptions) {
    let path = std::env::temp_dir().join(format!("hextk-hidpi-mixed-{}", std::process::id()));
    let server =
        FakeXorg::start_with_root(&[FakeXorgDevice::Keyboard, FakeXorgDevice::Mouse], &path);
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", OUTPUT_MODE]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            OUTPUT_MODE,
            "--pos",
            "0x0",
            "--output",
            "DUMMY1",
            "--mode",
            OUTPUT_MODE,
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let session = FakeSession::open_name(&server.name());
    let options = X11OutputOptions {
        rules: [("DUMMY0", scale(5, 4)), ("DUMMY1", scale(2, 1))]
            .into_iter()
            .map(|(name, scale)| X11OutputRule {
                name: name.into(),
                scale: Some(scale),
                profile: None,
                root_icc_property: None,
            })
            .collect(),
        ..X11OutputOptions::default()
    };
    session
        .run(session.display.refresh_outputs(options.clone()))
        .unwrap();
    assert_eq!(session.display.get_n_monitors(), 2);
    (server, session, options)
}

fn host(session: &FakeSession) -> Window {
    host_with_events(session, EventRuntime::new(session.context.clone()))
}

fn host_with_events(session: &FakeSession, events: EventRuntime) -> Window {
    let environment = WindowEnvironment::new();
    environment.set_native_services(Some(WindowNativeServices {
        displays: session.manager.clone(),
        events,
    }));
    let window = Window::with_environment(&environment).unwrap();
    window
        .set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .unwrap();
    window.widget().show().unwrap();
    assert!(window.take_native_error().is_none());
    window
}

fn settle(session: &FakeSession) {
    let queues = session.manager.event_queues();
    session.run(session.display.sync()).unwrap();
    for _ in 0..MAX_SETTLE_EVENTS {
        session.context.iteration().unwrap();
        if !session.run(session.display.has_pending()).unwrap() {
            return;
        }
        // The attached source may supersede this helper's monitor refresh during its wait.
        match session.run(session.display.translate_next_native(&queues)) {
            Ok(_) | Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
            Err(error) => panic!("native event translation: {error:?}"),
        }
    }
    panic!("native event queue did not settle");
}

#[test]
fn root_coordinates_stay_shared_when_window_backing_scales_differ() {
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let window = session.toplevel(400, 60, 100, 80);
    for factor in [scale(5, 4), scale(3, 2), scale(2, 1)] {
        window.set_scale_factor(factor).unwrap();
        let origin = session.run(window.get_origin()).unwrap();
        assert_eq!((origin.x, origin.y), (400.0, 60.0));
        let point = session.run(window.get_root_coords(20.0, 12.0)).unwrap();
        assert_eq!(
            point.x,
            400.0 + 20.0 * f64::from(factor.numerator()) / f64::from(factor.denominator())
        );
        assert_eq!(
            point.y,
            60.0 + 12.0 * f64::from(factor.numerator()) / f64::from(factor.denominator())
        );
        assert_eq!(
            session.run(window.get_root_origin()).unwrap(),
            (400.0, 60.0)
        );
        let geometry = session.run(window.get_geometry()).unwrap();
        assert_eq!((geometry.x, geometry.y), (400.0, 60.0));
    }
    session
        .run(window.move_resize(350.0, 50.0, 120.0, 40.0))
        .unwrap();
    let geometry = session.run(window.get_geometry()).unwrap().native.geometry;
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (350, 50, 240, 80)
    );
    let windows = GdkWindowDisplay::from_native(&session.display).unwrap();
    let child = session
        .run(GdkWindow::new(
            &windows,
            Some(&GdkWindowParent::Window(window.clone())),
            &GdkWindowAttr {
                x: Some(10),
                y: Some(8),
                width: 20,
                height: 10,
                window_type: GdkNativeWindowType::Child,
                ..GdkWindowAttr::default()
            },
        ))
        .unwrap();
    session.run(child.move_window(20.0, 12.0)).unwrap();
    let point = session.run(child.get_root_coords(4.0, 3.0)).unwrap();
    assert_eq!((point.x, point.y), (398.0, 80.0));
}

#[test]
fn two_outputs_keep_window_size_and_position_stable_across_scale_transitions() {
    let (_server, session, _options) = mixed();
    let window = host(&session);
    let native = window.widget().get_window().unwrap();
    settle(&session);
    for _ in 0..3 {
        for (x, factor) in [(OUTPUT_WIDTH + 60, scale(2, 1)), (40, scale(5, 4))] {
            session.run(native.move_window(f64::from(x), 60.0)).unwrap();
            settle(&session);
            assert_eq!(native.get_scale_factor(), factor);
            let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
            assert_eq!((geometry.x, geometry.y), (x as i16, 60));
            assert_eq!(
                i64::from(geometry.width),
                factor.snap_edge(i64::from(WINDOW_WIDTH)).unwrap()
            );
            assert_eq!(
                i64::from(geometry.height),
                factor.snap_edge(i64::from(WINDOW_HEIGHT)).unwrap()
            );
            assert_eq!(window.widget().allocation().width, WINDOW_WIDTH);
            assert!(window.take_native_error().is_none());
        }
    }
    window.widget().destroy();
}

#[test]
fn disconnecting_the_high_dpi_output_rebinds_an_existing_window_to_the_remaining_output() {
    let (server, session, options) = mixed();
    let window = host(&session);
    let native = window.widget().get_window().unwrap();
    session.run(native.move_window(700.0, 40.0)).unwrap();
    settle(&session);
    assert_eq!(native.get_scale_factor(), scale(2, 1));
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    session
        .run(session.display.refresh_outputs(options))
        .unwrap();
    settle(&session);
    assert_eq!(session.display.get_n_monitors(), 1);
    assert_eq!(native.get_scale_factor(), scale(5, 4));
    assert_eq!(window.widget().allocation().width, WINDOW_WIDTH);
    assert!(window.take_native_error().is_none());
    window.widget().destroy();
}

#[test]
fn anchored_popups_adopt_the_anchor_monitor_scale_before_constraining_size() {
    use hex_toolkit::gdk_window::{GdkAnchorHints, GdkGravity};
    use hex_toolkit::geometry::GdkRectangle;
    let (_server, session, _options) = mixed();
    let parent = session.toplevel(580, 80, 80, 80);
    parent.set_scale_factor(scale(5, 4)).unwrap();
    let windows = GdkWindowDisplay::from_native(&session.display).unwrap();
    let popup = session
        .run(GdkWindow::new(
            &windows,
            None,
            &GdkWindowAttr {
                x: Some(500),
                y: Some(80),
                width: 125,
                height: 75,
                window_type: GdkNativeWindowType::Temporary,
                ..GdkWindowAttr::default()
            },
        ))
        .unwrap();
    session.run(popup.set_transient_for(Some(&parent))).unwrap();
    session.run(popup.set_follow_output_scale(true)).unwrap();
    assert_eq!(popup.get_scale_factor(), scale(5, 4));
    let anchor = GdkRectangle {
        x: 48,
        y: 20,
        width: 16,
        height: 16,
    };
    session
        .run(popup.move_to_rect(
            anchor,
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
            GdkAnchorHints::SLIDE,
            0,
            0,
        ))
        .unwrap();
    assert_eq!(popup.get_scale_factor(), scale(2, 1));
    let geometry = session.run(popup.get_geometry()).unwrap().native.geometry;
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (640, 125, 200, 120)
    );
    session.run(parent.move_window(40.0, 80.0)).unwrap();
    session
        .run(popup.move_to_rect(
            anchor,
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
            GdkAnchorHints::SLIDE,
            0,
            0,
        ))
        .unwrap();
    assert_eq!(popup.get_scale_factor(), scale(5, 4));
    let geometry = session.run(popup.get_geometry()).unwrap().native.geometry;
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (100, 125, 125, 75)
    );
    popup.set_scale_factor(scale(1, 1)).unwrap();
    session.run(parent.move_window(580.0, 80.0)).unwrap();
    session
        .run(popup.move_to_rect(
            anchor,
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
            GdkAnchorHints::SLIDE,
            0,
            0,
        ))
        .unwrap();
    assert_eq!(
        popup.get_scale_factor(),
        scale(1, 1),
        "an explicit scale remains pinned"
    );
}

#[test]
fn child_window_and_core_device_cursors_refresh_without_property_notifications() {
    use hex_toolkit::gdk_desktop::{GdkCursor, GdkCursorSurface};
    use hex_toolkit::surface::RgbaPixel;
    use std::cell::Cell;
    use std::rc::Rc;
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let owner = host(&session);
    let root = owner.widget().get_window().unwrap();
    let windows = GdkWindowDisplay::from_native(&session.display).unwrap();
    let child = session
        .run(GdkWindow::new(
            &windows,
            Some(&GdkWindowParent::Window(root.clone())),
            &GdkWindowAttr {
                x: Some(10),
                y: Some(8),
                width: 40,
                height: 30,
                window_type: GdkNativeWindowType::Child,
                ..GdkWindowAttr::default()
            },
        ))
        .unwrap();
    let make_cursor = |color| {
        GdkCursor::new_from_surface(
            &session.display.identity(),
            GdkCursorSurface::new(8, 8, &vec![color; 64], [1.0, 1.0], [1.0, 1.0]).unwrap(),
        )
        .unwrap()
    };
    let regular = make_cursor(RgbaPixel::new(255, 0, 0, 255));
    let override_cursor = make_cursor(RgbaPixel::new(0, 255, 0, 255));
    let pointer = session
        .display
        .get_default_seat()
        .unwrap()
        .get_pointer()
        .unwrap();
    session.run(child.set_cursor(Some(&regular))).unwrap();
    session
        .run(child.set_device_cursor(&pointer, Some(&override_cursor)))
        .unwrap();
    let notifications = Rc::new(Cell::new(0));
    let sink = notifications.clone();
    child.connect_cursor_notify(move |_| sink.set(sink.get() + 1));
    for factor in [scale(5, 4), scale(3, 2), scale(2, 1)] {
        root.set_scale_factor(factor).unwrap();
        assert!(owner.take_native_error().is_none());
        assert_eq!(child.get_scale_factor(), factor);
        let effective = session
            .run(override_cursor.prepare_native_at_scale(&windows, factor))
            .unwrap();
        assert_eq!(effective.output_scale(), factor);
        assert!(
            Rc::strong_count(&effective) >= 3,
            "the cache, caller and child window retain the installed native cursor"
        );
        assert_eq!(
            notifications.get(),
            0,
            "DPI refresh does not change cursor policy"
        );
    }
    session
        .run(child.set_device_cursor(&pointer, None))
        .unwrap();
    root.set_scale_factor(scale(5, 4)).unwrap();
    let effective = session
        .run(regular.prepare_native_at_scale(&windows, scale(5, 4)))
        .unwrap();
    assert!(
        Rc::strong_count(&effective) >= 3,
        "removing the override restores the window cursor"
    );
    assert_eq!(notifications.get(), 0);
    owner.widget().destroy();
}

#[test]
fn registered_child_input_offsets_follow_native_geometry_after_scale_changes() {
    use hex_toolkit::x11::{X11Event, X11EventKind, X11InputEvent, X11InputKind};
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let owner = host(&session);
    let native = owner.widget().get_window().unwrap();
    let windows = GdkWindowDisplay::from_native(&session.display).unwrap();
    let child = session
        .run(GdkWindow::new(
            &windows,
            Some(&GdkWindowParent::Window(native.clone())),
            &GdkWindowAttr {
                x: Some(20),
                y: Some(10),
                width: 40,
                height: 30,
                window_type: GdkNativeWindowType::Child,
                ..GdkWindowAttr::default()
            },
        ))
        .unwrap();
    let coordinates = owner
        .environment()
        .native_services()
        .unwrap()
        .events
        .event_coordinates();
    session
        .run(coordinates.register_native_window(&child, &owner.widget()))
        .unwrap();
    let event = || X11Event {
        sequence: Some(1),
        synthetic: false,
        kind: X11EventKind::Input(X11InputEvent {
            kind: X11InputKind::Motion,
            detail: 0,
            time_ms: 10,
            root: session.display.get_default_screen().get_root_window().id(),
            window: child.native_window().id(),
            child: 0,
            root_x: 30,
            root_y: 20,
            x: 10,
            y: 10,
            state: 0,
            same_screen: true,
        }),
    };
    native.set_scale_factor(scale(2, 1)).unwrap();
    let translated = child.translate_motion_event(&event()).unwrap().unwrap();
    let point = coordinates.point(&translated, &owner.widget()).unwrap();
    assert_eq!((point.x, point.y), (15.0, 10.0));
    session.run(child.move_window(30.0, 20.0)).unwrap();
    let point = coordinates.point(&translated, &owner.widget()).unwrap();
    assert_eq!((point.x, point.y), (35.0, 25.0));
    child.set_scale_factor(scale(1, 1)).unwrap();
    assert!(
        coordinates.point(&translated, &owner.widget()).is_err(),
        "a manually mixed-scale child refuses an ambiguous local coordinate mapping"
    );
    owner.widget().destroy();
}

#[test]
fn maximized_and_fullscreen_windows_keep_physical_bounds_when_scale_changes() {
    use hex_toolkit::gdk_window::{GDK_WINDOW_STATE_FULLSCREEN, GDK_WINDOW_STATE_MAXIMIZED};
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let window = host(&session);
    let native = window.widget().get_window().unwrap();
    let queues = session.manager.event_queues();
    for state in [GDK_WINDOW_STATE_MAXIMIZED, GDK_WINDOW_STATE_FULLSCREEN] {
        native.synthesize_window_state(&queues, 0, state).unwrap();
        let before = session.run(native.get_geometry()).unwrap().native.geometry;
        native.set_scale_factor(scale(2, 1)).unwrap();
        let after = session.run(native.get_geometry()).unwrap().native.geometry;
        assert_eq!(
            before, after,
            "the WM's constrained rectangle remains authoritative"
        );
        assert_eq!(
            window.widget().allocation().width,
            i32::from(after.width) / 2
        );
        assert_eq!(
            window.widget().allocation().height,
            i32::from(after.height) / 2
        );
        native.synthesize_window_state(&queues, state, 0).unwrap();
        native.set_scale_factor(scale(1, 1)).unwrap();
        assert!(window.take_native_error().is_none());
    }
    window.widget().destroy();
}

#[test]
fn explicitly_registered_coordinate_offsets_remain_caller_controlled() {
    use hex_toolkit::gdk_device::GdkDeviceWindow;
    use hex_toolkit::gdk_event::GdkEventPoint;
    use hex_toolkit::x11::{X11Event, X11EventKind, X11InputEvent, X11InputKind};
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let owner = host(&session);
    let native = owner.widget().get_window().unwrap();
    let coordinates = owner
        .environment()
        .native_services()
        .unwrap()
        .events
        .event_coordinates();
    let id = GdkDeviceWindow::new(
        &session.display.identity(),
        u64::from(native.native_window().id()),
    )
    .unwrap();
    assert!(coordinates.unregister_window(&id));
    coordinates
        .register_window(id, &owner.widget(), None, GdkEventPoint { x: 9.0, y: 7.0 })
        .unwrap();
    native.set_scale_factor(scale(2, 1)).unwrap();
    let event = X11Event {
        sequence: Some(1),
        synthetic: false,
        kind: X11EventKind::Input(X11InputEvent {
            kind: X11InputKind::Motion,
            detail: 0,
            time_ms: 10,
            root: session.display.get_default_screen().get_root_window().id(),
            window: native.native_window().id(),
            child: 0,
            root_x: 10,
            root_y: 10,
            x: 10,
            y: 10,
            state: 0,
            same_screen: true,
        }),
    };
    let event = native.translate_motion_event(&event).unwrap().unwrap();
    let point = coordinates.point(&event, &owner.widget()).unwrap();
    assert_eq!((point.x, point.y), (14.0, 12.0));
    owner.widget().destroy();
}

const MENU_SCENARIO_STACK_BYTES: usize = 8 * 1024 * 1024;
// Matches the existing menu harness: a popup performs several native round trips and layouts.
const MENU_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
const MENU_ROW_WIDTH: i32 = 96;
const MENU_ROW_HEIGHT: i32 = 32;

fn menu_scenario(scenario: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new()
        .stack_size(MENU_SCENARIO_STACK_BYTES)
        .spawn(scenario)
        .unwrap();
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

fn menu_for(
    owner: &Window,
    rows: usize,
) -> (hex_toolkit::menu::Menu, Vec<hex_toolkit::menu::MenuItem>) {
    use hex_toolkit::menu::{Menu, MenuEnvironment, MenuItem};
    let environment = MenuEnvironment::default();
    environment.set_window_environment(&owner.environment());
    let menu = Menu::new(&environment).unwrap();
    menu.attach_to_widget(&owner.widget(), None).unwrap();
    let items = (0..rows)
        .map(|_| {
            let item = MenuItem::new_with_label("Item").unwrap();
            item.widget()
                .set_size_request(MENU_ROW_WIDTH, MENU_ROW_HEIGHT)
                .unwrap();
            item.widget().show().unwrap();
            menu.shell().append(&item).unwrap();
            item
        })
        .collect();
    (menu, items)
}

#[track_caller]
fn pump_until(session: &FakeSession, condition: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < MENU_DEADLINE,
            "menu operation did not settle"
        );
        settle(session);
        std::thread::yield_now();
    }
}

fn shown_menu(session: &FakeSession, menu: &hex_toolkit::menu::Menu) -> GdkWindow {
    pump_until(session, || {
        let error = menu.shell().take_class_error();
        assert!(error.is_none(), "opening menu: {error:?}");
        menu.widget().get_mapped() && menu.widget().has_grab().unwrap_or(false)
    });
    let error = menu.shell().take_class_error();
    assert!(error.is_none(), "menu class error: {error:?}");
    let owner = menu.toplevel().unwrap();
    assert!(owner.take_native_error().is_none());
    owner.widget().get_window().unwrap()
}

#[test]
fn automatic_menu_popups_use_the_anchor_output_scale_and_deliver_scaled_clicks() {
    menu_scenario(|| {
        use hex_toolkit::gdk_window::GdkGravity;
        use hex_toolkit::menu::MenuNativePopupAnchor;
        use std::cell::Cell;
        use std::rc::Rc;
        let (server, session, _) = mixed();
        let owner = host(&session);
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(400.0, 60.0)).unwrap();
        settle(&session);
        assert_eq!(parent.get_scale_factor(), scale(5, 4));
        let services = owner.environment().native_services().unwrap();
        let events = services.events.downgrade();
        session
            .manager
            .event_queues()
            .handler_set(Some(Rc::new(move |event| {
                if let Some(events) = events.upgrade() {
                    let _ = events.main_do_event(event);
                }
            })));
        assert!(session.manager.attach_event_context(&session.context));
        let (menu, items) = menu_for(&owner, 2);
        for (position, anchor_x, expected) in [(400.0, 200, scale(2, 1)), (40.0, 16, scale(5, 4))] {
            session.run(parent.move_window(position, 60.0)).unwrap();
            settle(&session);
            menu.popup_at_rect(MenuNativePopupAnchor {
                rect: hex_toolkit::geometry::GdkRectangle {
                    x: anchor_x,
                    y: 8,
                    width: 8,
                    height: 8,
                },
                rect_anchor: GdkGravity::SouthWest,
                menu_anchor: GdkGravity::NorthWest,
            })
            .unwrap();
            let native = shown_menu(&session, &menu);
            assert_eq!(native.get_scale_factor(), expected);
            assert!(native.follows_output_scale());
            assert_eq!(menu.widget().get_scale_factor().unwrap(), expected);
            assert_eq!(items[1].widget().get_scale_factor().unwrap(), expected);
            let allocation = menu.widget().allocation();
            let physical = session.run(native.get_geometry()).unwrap().native.geometry;
            assert_eq!(
                i64::from(physical.width),
                expected.snap_edge(i64::from(allocation.width)).unwrap()
            );
            assert_eq!(
                i64::from(physical.height),
                expected.snap_edge(i64::from(allocation.height)).unwrap()
            );
            let activated = Rc::new(Cell::new(0));
            let sink = activated.clone();
            let handler = items[1].connect_activate(move |_| sink.set(sink.get() + 1));
            let target = items[1].button().get_event_window().unwrap();
            let geometry = session.run(target.get_geometry()).unwrap().native.geometry;
            server.tool_ok(
                "xdotool",
                &[
                    "mousemove",
                    "--window",
                    &target.native_window().id().to_string(),
                    &(geometry.width / 2).to_string(),
                    &(geometry.height / 2).to_string(),
                    "click",
                    "1",
                ],
            );
            pump_until(&session, || activated.get() == 1);
            items[1].disconnect(handler);
            pump_until(&session, || !menu.widget().get_mapped());
            let error = menu.shell().take_class_error();
            assert!(error.is_none(), "menu class error: {error:?}");
        }
        menu.widget().destroy();
        owner.widget().destroy();
    });
}

#[test]
fn legacy_menu_positions_use_root_units_and_scroll_offsets_use_local_units() {
    menu_scenario(|| {
        use hex_toolkit::menu::MenuPosition;
        use std::rc::Rc;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let (menu, _) = menu_for(&owner, 8);
        // Bind before pinning so this isolates legacy coordinate conversion from output policy.
        menu.popup(
            None,
            None,
            Some(Rc::new(|_| MenuPosition {
                x: 700,
                y: 50,
                push_in: false,
            })),
            0,
            0,
        )
        .unwrap();
        let native = menu.toplevel().unwrap().widget().get_window().unwrap();
        native.set_scale_factor(scale(2, 1)).unwrap();
        shown_menu(&session, &menu);
        let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
        assert_eq!((geometry.x, geometry.y), (700, 50));
        menu.popdown().unwrap();
        pump_until(&session, || !menu.widget().get_mapped());
        menu.popup(
            None,
            None,
            Some(Rc::new(|_| MenuPosition {
                x: 700,
                y: -20,
                push_in: false,
            })),
            0,
            0,
        )
        .unwrap();
        shown_menu(&session, &menu);
        let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
        assert_eq!((geometry.x, geometry.y), (700, 0));
        let arrow = menu.scroll_arrows().unwrap()[0]
            .as_ref()
            .map_or(0, |arrow| arrow.allocation.height);
        assert_eq!(
            menu.scroll_offset(),
            10 + arrow,
            "20 root pixels are ten local units at 200%"
        );
        assert_eq!(
            native.get_scale_factor(),
            scale(2, 1),
            "legacy placement respects a scale pin"
        );
        menu.widget().destroy();
        owner.widget().destroy();
    });
}

#[test]
fn open_menus_reanchor_and_relayout_when_the_output_scale_changes() {
    menu_scenario(|| {
        use hex_toolkit::gdk_window::GdkGravity;
        use hex_toolkit::menu::MenuNativePopupAnchor;
        let (_server, session, mut options) = mixed();
        let owner = host(&session);
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(40.0, 60.0)).unwrap();
        settle(&session);
        let (menu, items) = menu_for(&owner, 2);
        menu.popup_at_rect(MenuNativePopupAnchor {
            rect: hex_toolkit::geometry::GdkRectangle {
                x: 16,
                y: 8,
                width: 8,
                height: 8,
            },
            rect_anchor: GdkGravity::SouthWest,
            menu_anchor: GdkGravity::NorthWest,
        })
        .unwrap();
        let native = menu.toplevel().unwrap().widget().get_window().unwrap();
        session.run(native.set_follow_output_scale(true)).unwrap();
        shown_menu(&session, &menu);
        options.rules[0].scale = Some(scale(3, 2));
        session
            .run(session.display.refresh_outputs(options))
            .unwrap();
        pump_until(&session, || {
            let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
            geometry.x == 64 && geometry.y == 84
        });
        assert_eq!(native.get_scale_factor(), scale(3, 2));
        assert_eq!(menu.widget().get_scale_factor().unwrap(), scale(3, 2));
        assert_eq!(items[1].widget().get_scale_factor().unwrap(), scale(3, 2));
        assert!(menu.widget().has_grab().unwrap());
        let error = menu.shell().take_class_error();
        assert!(error.is_none(), "menu class error: {error:?}");
        assert!(menu.toplevel().unwrap().take_native_error().is_none());
        menu.widget().destroy();
        owner.widget().destroy();
    });
}

#[test]
fn legacy_menus_select_the_requested_monitor_scale_before_clamping() {
    menu_scenario(|| {
        use hex_toolkit::menu::MenuPosition;
        use std::rc::Rc;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let (menu, _) = menu_for(&owner, 2);
        menu.popup(
            None,
            None,
            Some(Rc::new(|_| MenuPosition {
                x: 700,
                y: 50,
                push_in: false,
            })),
            0,
            0,
        )
        .unwrap();
        let native = shown_menu(&session, &menu);
        assert_eq!(native.get_scale_factor(), scale(2, 1));
        let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
        assert_eq!((geometry.x, geometry.y), (700, 50));
        menu.set_monitor(0).unwrap();
        pump_until(&session, || native.get_scale_factor() == scale(5, 4));
        // A scale notification starts a fresh placement pass; wait for its final clamped origin.
        pump_until(&session, || {
            let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
            i32::from(geometry.x) + i32::from(geometry.width) == OUTPUT_WIDTH
        });
        assert_eq!(native.get_scale_factor(), scale(5, 4));
        let error = menu.shell().take_class_error();
        assert!(error.is_none(), "menu class error: {error:?}");
        menu.widget().destroy();
        owner.widget().destroy();
    });
}

#[test]
fn persisted_scale_preferences_publish_to_independent_live_clients() {
    use hex_toolkit::display_scaling::OutputScaleConfig;
    let (server, controller, _) = mixed();
    controller
        .run(
            controller
                .display
                .refresh_outputs(X11OutputOptions::default()),
        )
        .unwrap();
    let client = FakeSession::open_name(&server.name());
    let owner = host(&client);
    let native = owner.widget().get_window().unwrap();
    client.run(native.move_window(40.0, 60.0)).unwrap();
    settle(&client);
    assert_eq!(native.get_scale_factor(), scale(1, 1));
    let mut config = OutputScaleConfig::default();
    config.set("DUMMY0", Some(scale(5, 4))).unwrap();
    config.set("DUMMY1", Some(scale(2, 1))).unwrap();
    config.set("NOT-CONNECTED", Some(scale(3, 2))).unwrap();
    let report = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert_eq!(report.outputs.len(), 2);
    assert!(report.outputs.iter().all(|output| output.changed));
    assert_eq!(report.unavailable, ["NOT-CONNECTED"]);
    settle(&client);
    assert_eq!(native.get_scale_factor(), scale(5, 4));
    assert_eq!(owner.widget().allocation().width, WINDOW_WIDTH);
    client.run(native.move_window(700.0, 60.0)).unwrap();
    settle(&client);
    assert_eq!(native.get_scale_factor(), scale(2, 1));
    let repeated = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert!(repeated.outputs.iter().all(|output| !output.changed));
    let later = FakeSession::open_name(&server.name());
    assert_eq!(
        later.display.get_monitor(0).unwrap().get_scale_factor(),
        scale(5, 4)
    );
    assert_eq!(
        later.display.get_monitor(1).unwrap().get_scale_factor(),
        scale(2, 1)
    );
    later.run(later.display.watch_output_changes()).unwrap();
    settle(&later);
    hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    later.run(later.display.sync()).unwrap();
    assert!(
        !later.run(later.display.has_pending()).unwrap(),
        "unchanged preferences must not produce native property notifications"
    );
    assert!(owner.take_native_error().is_none());
    owner.widget().destroy();
}

#[test]
fn saved_scales_survive_reconnects_and_explicit_resets_restore_defaults() {
    use hex_toolkit::display_scaling::OutputScaleConfig;
    let (server, controller, _) = mixed();
    controller
        .run(
            controller
                .display
                .refresh_outputs(X11OutputOptions::default()),
        )
        .unwrap();
    let mut config = OutputScaleConfig::default();
    config.set("DUMMY0", Some(scale(5, 4))).unwrap();
    config.set("DUMMY1", Some(scale(2, 1))).unwrap();
    hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    let missing = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert_eq!(missing.unavailable, ["DUMMY1"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY1",
            "--mode",
            OUTPUT_MODE,
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    let client = FakeSession::open_name(&server.name());
    let owner = host(&client);
    let native = owner.widget().get_window().unwrap();
    client.run(native.move_window(700.0, 60.0)).unwrap();
    settle(&client);
    assert_eq!(native.get_scale_factor(), scale(2, 1));
    config.set("DUMMY1", None).unwrap();
    let report = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert!(
        report
            .outputs
            .iter()
            .any(|output| output.name == "DUMMY1" && output.changed && output.preference.is_none())
    );
    settle(&client);
    assert_eq!(native.get_scale_factor(), scale(1, 1));
    let repeated = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert!(repeated.outputs.iter().all(|output| !output.changed));
    owner.widget().destroy();
}

#[test]
fn published_preferences_respect_application_local_output_rules() {
    use hex_toolkit::display_scaling::OutputScaleConfig;
    let (server, controller, _) = mixed();
    let mut config = OutputScaleConfig::default();
    config.set("DUMMY0", Some(scale(3, 2))).unwrap();
    hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert_eq!(
        controller
            .display
            .get_monitor(0)
            .unwrap()
            .get_scale_factor(),
        scale(5, 4)
    );
    let client = FakeSession::open_name(&server.name());
    assert_eq!(
        client.display.get_monitor(0).unwrap().get_scale_factor(),
        scale(3, 2)
    );
}

#[test]
fn scale_publication_targets_the_selected_x11_screen() {
    use fakes::FakeXOptions;
    use hex_toolkit::display_scaling::OutputScaleConfig;
    let server = FakeX::start(FakeXOptions::default().with_screen(640, 480, 24));
    let controller = FakeSession::open_name(&server.screen_name(1));
    let name = controller
        .display
        .get_monitor(0)
        .unwrap()
        .snapshot()
        .plug_name;
    let mut config = OutputScaleConfig::default();
    config.set(&name, Some(scale(3, 2))).unwrap();
    let report = hexface_display::publish::Publisher::connect(controller.display.get_name())
        .unwrap()
        .apply(&config)
        .unwrap();
    assert_eq!(report.outputs[0].screen, 1);
    let first = FakeSession::open_name(&server.screen_name(0));
    let second = FakeSession::open_name(&server.screen_name(1));
    assert_eq!(
        first.display.get_monitor(0).unwrap().get_scale_factor(),
        scale(1, 1)
    );
    assert_eq!(
        second.display.get_monitor(0).unwrap().get_scale_factor(),
        scale(3, 2)
    );
}

#[test]
fn visible_keyboard_tooltips_follow_the_anchor_between_outputs() {
    menu_scenario(|| {
        use hex_toolkit::widget::WidgetTooltipService;
        use hex_toolkit::{Button, OwnedWidget};
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let anchor = Button::new("tooltip anchor");
        anchor.widget().set_size_request(120, 32).unwrap();
        anchor
            .widget()
            .set_tooltip_text(Some("Mixed DPI tooltip"))
            .unwrap();
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(40.0, 40.0)).unwrap();
        settle(&session);
        let services = owner.environment().native_services().unwrap();
        let tooltip =
            WidgetTooltipService::new(&session.display.identity(), &services.events, |_| {
                Ok(Some((8, 8)))
            })
            .unwrap();
        owner.widget().bind_tooltip_service(Some(&tooltip)).unwrap();
        // Explicit natural size avoids relying on a host-installed theme/font for this geometry test.
        tooltip
            .tooltip_window()
            .widget()
            .set_size_request(120, 24)
            .unwrap();
        tooltip.toggle(&anchor.widget()).unwrap();
        pump_until(&session, || tooltip.tooltip_window().widget().get_mapped());
        let popup = tooltip.tooltip_window().widget().get_window().unwrap();
        assert_eq!(popup.get_scale_factor(), scale(5, 4));
        session.run(parent.move_window(700.0, 40.0)).unwrap();
        pump_until(&session, || parent.get_scale_factor() == scale(2, 1));
        pump_until(&session, || popup.get_scale_factor() == scale(2, 1));
        let origin = session.run(popup.get_origin()).unwrap();
        assert!(
            origin.x >= f64::from(OUTPUT_WIDTH),
            "visible tooltip stays beside its moved anchor: {origin:?}"
        );
        assert!(tooltip.take_error().is_none());
        tooltip.hide();
        owner.widget().destroy();
    });
}

#[test]
fn visible_popovers_preserve_shape_and_scaled_input_between_outputs() {
    menu_scenario(|| {
        use hex_toolkit::popover::{Popover, PopoverPosition};
        use hex_toolkit::{Button, OwnedWidget};
        use std::cell::Cell;
        use std::rc::Rc;
        let (server, session, _) = mixed();
        let owner = host(&session);
        owner.set_default_size(240, 180).unwrap();
        let anchor = Button::new("popover anchor");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let services = owner.environment().native_services().unwrap();
        let events = services.events.downgrade();
        session
            .manager
            .event_queues()
            .handler_set(Some(Rc::new(move |event| {
                if let Some(events) = events.upgrade() {
                    let _ = events.main_do_event(event);
                }
            })));
        assert!(session.manager.attach_event_context(&session.context));
        let popover = Popover::new(Some(&anchor.widget())).unwrap();
        popover.set_transitions_enabled(false).unwrap();
        popover.set_position(PopoverPosition::Bottom).unwrap();
        popover
            .set_pointing_to(Some(hex_toolkit::geometry::GdkRectangle {
                x: 16,
                y: 8,
                width: 8,
                height: 8,
            }))
            .unwrap();
        let inside = Button::new("inside");
        inside.widget().set_size_request(80, 32).unwrap();
        inside.widget().show().unwrap();
        popover
            .set_child(Some(&OwnedWidget::new(inside.clone())))
            .unwrap();
        let clicked = Rc::new(Cell::new(0));
        let sink = clicked.clone();
        inside
            .connect_clicked(move |_| sink.set(sink.get() + 1))
            .unwrap();
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(40.0, 40.0)).unwrap();
        settle(&session);
        popover.popup().unwrap();
        pump_until(&session, || popover.widget().get_mapped());
        for (position, expected) in [
            (40.0, scale(5, 4)),
            (700.0, scale(2, 1)),
            (40.0, scale(5, 4)),
        ] {
            session.run(parent.move_window(position, 40.0)).unwrap();
            pump_until(&session, || parent.get_scale_factor() == expected);
            pump_until(&session, || {
                popover.widget().get_scale_factor().unwrap() == expected
            });
            assert!(popover.take_error().is_none());
            let native = popover.widget().get_window().unwrap();
            let geometry = session.run(native.get_geometry()).unwrap().native.geometry;
            let allocation = popover.widget().allocation();
            assert_eq!(
                i64::from(geometry.width),
                expected.snap_edge(i64::from(allocation.width)).unwrap()
            );
            let target = inside.get_event_window().unwrap();
            let physical = session.run(target.get_geometry()).unwrap().native.geometry;
            let old = clicked.get();
            server.tool_ok(
                "xdotool",
                &[
                    "mousemove",
                    "--window",
                    &target.native_window().id().to_string(),
                    &(physical.width / 2).to_string(),
                    &(physical.height / 2).to_string(),
                    "click",
                    "1",
                ],
            );
            pump_until(&session, || clicked.get() == old + 1);
            assert!(popover.widget().get_mapped());
        }
        popover.popdown().unwrap();
        owner.widget().destroy();
    });
}

#[test]
fn custom_tooltips_refresh_fractional_scale_and_stay_hidden_after_pending_placement() {
    menu_scenario(|| {
        use hex_toolkit::widget::WidgetTooltipService;
        use hex_toolkit::window::WindowType;
        use hex_toolkit::{Button, OwnedWidget};
        let (_server, session, mut options) = mixed();
        let owner = host(&session);
        let anchor = Button::new("custom tooltip");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let custom =
            Window::with_type_environment(WindowType::Popup, &owner.environment()).unwrap();
        let content = Button::new("custom content");
        content.widget().set_size_request(120, 24).unwrap();
        content.widget().show().unwrap();
        custom.set_child(Some(&OwnedWidget::new(content))).unwrap();
        anchor.widget().set_tooltip_window(Some(&custom)).unwrap();
        anchor.widget().connect_query_tooltip(|_| true).unwrap();
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(40.0, 40.0)).unwrap();
        settle(&session);
        let services = owner.environment().native_services().unwrap();
        let tooltip =
            WidgetTooltipService::new(&session.display.identity(), &services.events, |_| {
                Ok(Some((8, 8)))
            })
            .unwrap();
        owner.widget().bind_tooltip_service(Some(&tooltip)).unwrap();
        tooltip.toggle(&anchor.widget()).unwrap();
        pump_until(&session, || {
            let error = tooltip.take_error();
            assert!(
                error.is_none(),
                "custom tooltip placement: {error:?}; window={:?}",
                custom.take_native_error()
            );
            custom.widget().get_mapped()
        });
        let popup = custom.widget().get_window().unwrap();
        assert_eq!(popup.get_scale_factor(), scale(5, 4));
        options.rules[0].scale = Some(scale(3, 2));
        for _ in 0..3 {
            match session.run(session.display.refresh_outputs(options.clone())) {
                Ok(()) => break,
                Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
                Err(error) => panic!("refresh output scale: {error:?}"),
            }
        }
        pump_until(&session, || parent.get_scale_factor() == scale(3, 2));
        pump_until(&session, || popup.get_scale_factor() == scale(3, 2));
        assert_eq!(content_scale(&custom), scale(3, 2));
        session.run(parent.move_window(700.0, 40.0)).unwrap();
        pump_until(&session, || popup.get_scale_factor() == scale(2, 1));
        tooltip.focus_in(&anchor.widget()).unwrap();
        tooltip.hide();
        pump_until(&session, || !custom.widget().get_mapped());
        session.run(parent.move_window(40.0, 40.0)).unwrap();
        settle(&session);
        assert!(
            !custom.widget().get_mapped(),
            "a canceled placement cannot resurrect a hidden tooltip"
        );
        assert!(!tooltip.is_visible());
        assert!(tooltip.take_error().is_none());
        owner.widget().destroy();
    });
}

fn content_scale(window: &Window) -> ScaleFactor {
    window
        .child()
        .unwrap()
        .widget_state()
        .get_scale_factor()
        .unwrap()
}

#[test]
fn realized_menu_images_replace_without_rebuilding_the_caption_at_each_scale() {
    menu_scenario(|| {
        use hex_toolkit::image::{Image, ImagePixels};
        use hex_toolkit::surface::CpuSurface;
        use hex_toolkit::{ImageMenuItem, OwnedWidget, PixelDimensions, RgbProfile, RgbaPixel};
        use std::sync::Arc;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let item = ImageMenuItem::new_with_label("Replaceable icon").unwrap();
        menu_harness::bind_text_services(&owner.widget());
        item.widget().set_name(Some("replacement-item")).unwrap();
        item.set_always_show_image(true).unwrap();
        item.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(item.clone())))
            .unwrap();
        pump_until(&session, || item.widget().get_mapped());
        let caption = item.item().button().get_child().unwrap();
        caption
            .widget_state()
            .set_name(Some("retained-caption"))
            .unwrap();
        let native = owner.widget().get_window().unwrap();
        let mut retired: Vec<Image> = Vec::new();
        for target in [
            scale(1, 1),
            scale(5, 4),
            scale(3, 2),
            scale(2, 1),
            scale(1, 1),
        ] {
            native.set_scale_factor(target).unwrap();
            if target == scale(3, 2) {
                item.widget().hide().unwrap();
            }
            let image = Image::new();
            image
                .set_from_pixels(Some(Arc::new(ImagePixels::new(
                    CpuSurface::new(
                        PixelDimensions::new(16, 16).unwrap(),
                        RgbaPixel::new(180, 80, 40, 255),
                    )
                    .unwrap(),
                    RgbProfile::Srgb,
                ))))
                .unwrap();
            item.set_image(Some(&image)).unwrap();
            if !item.widget().is_visible() {
                assert!(image.widget().get_realized());
                assert!(!image.widget().get_mapped());
                item.widget().show().unwrap();
            }
            pump_until(&session, || image.widget().get_mapped());
            assert_eq!(
                &*item
                    .item()
                    .button()
                    .get_child()
                    .unwrap()
                    .widget_state()
                    .get_name(),
                "retained-caption"
            );
            assert_eq!(
                &*image.widget().container_parent().unwrap().get_name(),
                "replacement-item"
            );
            assert_eq!(image.widget().get_scale_factor().unwrap(), target);
            assert!(image.prepare_snapshot().unwrap().storage.pixels().is_some());
            for old in &retired {
                assert!(!old.widget().has_container_parent());
                assert!(!old.widget().get_realized());
                assert!(!old.widget().get_mapped());
            }
            retired.push(image);
            let error = owner.take_native_error();
            assert!(error.is_none(), "menu image layout: {error:?}");
        }
        item.set_image(None).unwrap();
        assert!(item.get_image().is_none());
        assert!(
            retired
                .iter()
                .all(|image| !image.widget().has_container_parent()
                    && !image.widget().get_realized())
        );
        assert!(caption.widget_state().get_mapped());
        owner.widget().destroy();
    });
}

#[test]
fn shown_popovers_reanchor_across_scaled_windows_without_closing_or_stale_grabs() {
    menu_scenario(|| {
        use hex_toolkit::popover::Popover;
        use hex_toolkit::{Button, OwnedWidget};
        use std::cell::Cell;
        use std::rc::Rc;
        let (_server, session, _) = mixed();
        let first = host(&session);
        let second = host(&session);
        let anchor = Button::new("first anchor");
        let other = Button::new("second anchor");
        anchor.widget().set_name(Some("first-default")).unwrap();
        other.widget().set_name(Some("second-default")).unwrap();
        for (window, button, x) in [(&first, &anchor, 40.0), (&second, &other, 700.0)] {
            button.widget().set_can_default(true).unwrap();
            button.widget().show().unwrap();
            window
                .set_child(Some(&OwnedWidget::new(button.clone())))
                .unwrap();
            window
                .set_default_widget(Some(&OwnedWidget::new(button.clone())))
                .unwrap();
            session
                .run(window.widget().get_window().unwrap().move_window(x, 40.0))
                .unwrap();
        }
        pump_until(&session, || {
            anchor.widget().get_mapped() && other.widget().get_mapped()
        });
        pump_until(&session, || {
            other.widget().get_scale_factor().unwrap() == scale(2, 1)
        });
        let popover = Popover::new(Some(&anchor.widget())).unwrap();
        popover.set_transitions_enabled(false).unwrap();
        let content = Button::new("popup content");
        content.widget().set_name(Some("popover-default")).unwrap();
        content.widget().set_can_default(true).unwrap();
        content.widget().show().unwrap();
        popover
            .set_child(Some(&OwnedWidget::new(content.clone())))
            .unwrap();
        popover
            .set_default_widget(Some(&OwnedWidget::new(content.clone())))
            .unwrap();
        let default_name = |window: &Window| {
            window.get_default_widget().map_or_else(
                || "<none>".to_owned(),
                |target| target.widget_state().get_name().to_string(),
            )
        };
        let closed = Rc::new(Cell::new(0));
        let sink = closed.clone();
        popover.connect_closed(move |_| sink.set(sink.get() + 1));
        popover.popup().unwrap();
        pump_until(&session, || popover.widget().get_mapped());
        let old_native = popover.widget().get_window().unwrap();
        assert!(first.get_group().has_grab(&popover.widget()));
        assert_eq!(default_name(&first), "popover-default");
        popover.set_relative_to(Some(&other.widget())).unwrap();
        pump_until(&session, || popover.widget().get_mapped());
        assert!(popover.widget().is_visible());
        assert_eq!(popover.widget().get_scale_factor().unwrap(), scale(2, 1));
        assert_eq!(content.widget().get_scale_factor().unwrap(), scale(2, 1));
        assert!(old_native.is_destroyed());
        assert!(!first.get_group().has_grab(&popover.widget()));
        assert!(second.get_group().has_grab(&popover.widget()));
        assert_eq!(default_name(&first), "first-default");
        assert_eq!(default_name(&second), "popover-default");
        assert_eq!(closed.get(), 0);
        anchor.widget().hide().unwrap();
        settle(&session);
        assert!(
            popover.widget().is_visible(),
            "retired anchor callbacks must not close the popup"
        );
        popover.set_relative_to(None).unwrap();
        assert!(popover.widget().is_visible());
        assert!(!popover.widget().get_mapped());
        assert!(!popover.widget().get_realized());
        assert!(!second.get_group().has_grab(&popover.widget()));
        assert_eq!(default_name(&second), "second-default");
        assert_eq!(closed.get(), 0);
        anchor.widget().show().unwrap();
        // Hiding a selected default clears it. Restore the caller's choice before the next
        // showing so the popover must preserve it again on popdown.
        first
            .set_default_widget(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        popover.set_relative_to(Some(&anchor.widget())).unwrap();
        pump_until(&session, || popover.widget().get_mapped());
        assert_eq!(popover.widget().get_scale_factor().unwrap(), scale(5, 4));
        assert!(first.get_group().has_grab(&popover.widget()));
        assert_eq!(default_name(&first), "popover-default");
        assert!(popover.take_error().is_none());
        popover.popdown().unwrap();
        assert_eq!(closed.get(), 1);
        assert!(!first.get_group().has_grab(&popover.widget()));
        assert_eq!(default_name(&first), "first-default");
        first.widget().destroy();
        second.widget().destroy();
    });
}

fn custom_tooltip_for(
    session: &FakeSession,
    owner: &Window,
    anchor: &hex_toolkit::Button,
) -> (hex_toolkit::widget::WidgetTooltipService, Window) {
    use hex_toolkit::widget::WidgetTooltipService;
    let custom = new_tooltip_window(owner);
    anchor.widget().set_tooltip_window(Some(&custom)).unwrap();
    anchor.widget().connect_query_tooltip(|_| true).unwrap();
    let services = owner.environment().native_services().unwrap();
    let tooltip = WidgetTooltipService::new(&session.display.identity(), &services.events, |_| {
        Ok(Some((8, 8)))
    })
    .unwrap();
    owner.widget().bind_tooltip_service(Some(&tooltip)).unwrap();
    (tooltip, custom)
}

fn new_tooltip_window(owner: &Window) -> Window {
    use hex_toolkit::{Button, OwnedWidget};
    let custom =
        Window::with_type_environment(hex_toolkit::window::WindowType::Popup, &owner.environment())
            .unwrap();
    let child = Button::new("custom tooltip content");
    child.widget().set_size_request(120, 24).unwrap();
    child.widget().show().unwrap();
    custom.set_child(Some(&OwnedWidget::new(child))).unwrap();
    custom
}

#[test]
fn tooltip_retirement_clears_pending_hidden_and_destroyed_custom_windows() {
    menu_scenario(|| {
        use hex_toolkit::{Button, OwnedWidget};
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let anchor = Button::new("tooltip lifetime");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let (tooltip, custom) = custom_tooltip_for(&session, &owner, &anchor);
        tooltip.toggle(&anchor.widget()).unwrap();
        tooltip.hide();
        assert!(
            tooltip.current_window().is_none(),
            "hiding pending placement clears its window"
        );
        assert!(tooltip.tooltip_widget().is_none());
        settle(&session);
        assert!(!custom.widget().get_mapped());
        tooltip.focus_in(&anchor.widget()).unwrap();
        pump_until(&session, || custom.widget().get_mapped());
        custom.widget().hide().unwrap();
        assert!(
            tooltip.current_window().is_none(),
            "an external hide retires service tracking"
        );
        assert!(tooltip.tooltip_widget().is_none());
        let replacement = new_tooltip_window(&owner);
        anchor
            .widget()
            .set_tooltip_window(Some(&replacement))
            .unwrap();
        tooltip.focus_in(&anchor.widget()).unwrap();
        pump_until(&session, || replacement.widget().get_mapped());
        replacement.widget().destroy();
        assert!(tooltip.current_window().is_none());
        assert!(tooltip.tooltip_widget().is_none());
        session
            .run(
                owner
                    .widget()
                    .get_window()
                    .unwrap()
                    .move_window(700.0, 40.0),
            )
            .unwrap();
        settle(&session);
        assert!(!tooltip.is_visible());
        assert!(!custom.widget().get_mapped());
        assert!(tooltip.take_error().is_none());
        owner.widget().destroy();
    });
}

// One settle step: run the context once and translate one pending native event, so a test can
// stop while an asynchronous popup creation is still between its awaits.
fn step(session: &FakeSession) {
    let queues = session.manager.event_queues();
    session.context.iteration().unwrap();
    if session.run(session.display.has_pending()).unwrap() {
        match session.run(session.display.translate_next_native(&queues)) {
            Ok(_) | Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
            Err(error) => panic!("native event translation: {error:?}"),
        }
    }
}

#[test]
fn tooltip_placement_superseded_or_hidden_during_popup_creation_keeps_the_window() {
    menu_scenario(|| {
        use hex_toolkit::{Button, OwnedWidget};
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let anchor = Button::new("tooltip creation");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        settle(&session);
        let (tooltip, custom) = custom_tooltip_for(&session, &owner, &anchor);
        // A new placement while the first one is still creating the popup supersedes it without
        // destroying the half-created window or re-entering the service.
        tooltip.toggle(&anchor.widget()).unwrap();
        let start = std::time::Instant::now();
        while custom.widget().get_window().is_none() {
            assert!(
                start.elapsed() < MENU_DEADLINE,
                "popup creation did not bind"
            );
            step(&session);
        }
        assert!(!custom.widget().get_mapped());
        tooltip.focus_in(&anchor.widget()).unwrap();
        pump_until(&session, || {
            let error = tooltip.take_error();
            assert!(error.is_none(), "superseded placement: {error:?}");
            custom.widget().get_mapped()
        });
        assert!(!custom.widget().is_destroyed());
        assert!(tooltip.is_visible());
        tooltip.hide();
        pump_until(&session, || !custom.widget().get_mapped());

        // Hiding while a fresh popup is being created leaves the window usable for the next show.
        let replacement = new_tooltip_window(&owner);
        anchor
            .widget()
            .set_tooltip_window(Some(&replacement))
            .unwrap();
        tooltip.focus_in(&anchor.widget()).unwrap();
        let start = std::time::Instant::now();
        while replacement.widget().get_window().is_none() {
            assert!(
                start.elapsed() < MENU_DEADLINE,
                "popup creation did not bind"
            );
            step(&session);
        }
        tooltip.hide();
        settle(&session);
        assert!(!replacement.widget().is_destroyed());
        assert!(!replacement.widget().get_mapped());
        assert!(!tooltip.is_visible());
        tooltip.focus_in(&anchor.widget()).unwrap();
        pump_until(&session, || replacement.widget().get_mapped());
        let error = tooltip.take_error();
        assert!(error.is_none(), "after hidden creation: {error:?}");
        owner.widget().destroy();
    });
}

#[test]
fn tooltip_reclamps_after_output_removal_without_a_density_change() {
    menu_scenario(|| {
        use hex_toolkit::{Button, OwnedWidget};
        let (server, session, mut options) = mixed();
        options.rules[1].scale = Some(scale(5, 4));
        session
            .run(session.display.refresh_outputs(options.clone()))
            .unwrap();
        let owner = host(&session);
        let anchor = Button::new("output removal tooltip");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        session
            .run(
                owner
                    .widget()
                    .get_window()
                    .unwrap()
                    .move_window(700.0, 40.0),
            )
            .unwrap();
        settle(&session);
        let (tooltip, custom) = custom_tooltip_for(&session, &owner, &anchor);
        tooltip.toggle(&anchor.widget()).unwrap();
        pump_until(&session, || custom.widget().get_mapped());
        let popup = custom.widget().get_window().unwrap();
        assert_eq!(popup.get_scale_factor(), scale(5, 4));
        assert!(session.run(popup.get_origin()).unwrap().x >= f64::from(OUTPUT_WIDTH));
        server.tool_ok(
            "xrandr",
            &["--output", "DUMMY1", "--off", "--fb", "640x480"],
        );
        session
            .run(session.display.refresh_outputs(options))
            .unwrap();
        pump_until(&session, || {
            let geometry = session.run(popup.get_geometry()).unwrap().native.geometry;
            i32::from(geometry.x) >= 0
                && i32::from(geometry.x) + i32::from(geometry.width) <= OUTPUT_WIDTH
        });
        assert_eq!(popup.get_scale_factor(), scale(5, 4));
        assert!(tooltip.is_visible());
        assert!(tooltip.take_error().is_none());
        tooltip.hide();
        owner.widget().destroy();
    });
}

#[test]
fn open_menu_cascades_follow_anchor_motion_and_remain_clipped_after_hotplug() {
    menu_scenario(|| {
        use hex_toolkit::gdk_window::GdkGravity;
        use hex_toolkit::{Button, OwnedWidget};
        let (server, session, options) = mixed();
        let main_loop = hex_toolkit::context::MainLoop::new(session.context.clone());
        session.context.set_default_main_loop(&main_loop).unwrap();
        let owner = host_with_events(&session, EventRuntime::with_main_loop(main_loop));
        menu_harness::bind_text_services(&owner.widget());
        let anchor = Button::new("cascade anchor");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let parent = owner.widget().get_window().unwrap();
        session.run(parent.move_window(40.0, 40.0)).unwrap();
        settle(&session);
        let (menu, items) = menu_for(&owner, 2);
        let (submenu, _) = menu_for(&owner, 20);
        submenu.detach().unwrap();
        items[0].set_submenu(Some(&submenu)).unwrap();
        menu.popup_at_widget(
            &anchor.widget(),
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
        )
        .unwrap();
        let outer = shown_menu(&session, &menu);
        items[0].activate_item().unwrap();
        let inner = shown_menu(&session, &submenu);
        let first = session.run(outer.get_origin()).unwrap();
        let child_first = session.run(inner.get_origin()).unwrap();
        session.run(parent.move_window(120.0, 40.0)).unwrap();
        pump_until(&session, || {
            session.run(outer.get_origin()).unwrap().x == first.x + 80.0
        });
        pump_until(&session, || {
            session.run(inner.get_origin()).unwrap().x == child_first.x + 80.0
        });
        session.run(parent.move_window(700.0, 40.0)).unwrap();
        pump_until(&session, || {
            outer.get_scale_factor() == scale(2, 1) && inner.get_scale_factor() == scale(2, 1)
        });
        for popup in [&outer, &inner] {
            let geometry = session.run(popup.get_geometry()).unwrap().native.geometry;
            assert!(i32::from(geometry.x) >= OUTPUT_WIDTH);
            assert!(i32::from(geometry.x) + i32::from(geometry.width) <= OUTPUT_WIDTH * 2);
            assert!(i32::from(geometry.y) >= 0);
            assert!(i32::from(geometry.y) + i32::from(geometry.height) <= 480);
        }
        server.tool_ok(
            "xrandr",
            &["--output", "DUMMY1", "--off", "--fb", "640x480"],
        );
        session
            .run(session.display.refresh_outputs(options))
            .unwrap();
        pump_until(&session, || {
            [&outer, &inner].into_iter().all(|popup| {
                let geometry = session.run(popup.get_geometry()).unwrap().native.geometry;
                popup.get_scale_factor() == scale(5, 4)
                    && i32::from(geometry.x) >= 0
                    && i32::from(geometry.x) + i32::from(geometry.width) <= OUTPUT_WIDTH
                    && i32::from(geometry.y) + i32::from(geometry.height) <= 480
            })
        });
        assert!(menu.shell().take_class_error().is_none());
        assert!(submenu.shell().take_class_error().is_none());
        menu.popdown().unwrap();
        pump_until(&session, || {
            !menu.widget().get_mapped() && !submenu.widget().get_mapped()
        });
        owner.widget().destroy();
    });
}

#[test]
fn submenus_follow_scrolled_bins_and_close_when_their_anchor_is_hidden() {
    menu_scenario(|| {
        use hex_toolkit::gdk_window::GdkGravity;
        use hex_toolkit::{Button, OwnedWidget};
        let (_server, session, _) = mixed();
        let main_loop = hex_toolkit::context::MainLoop::new(session.context.clone());
        session.context.set_default_main_loop(&main_loop).unwrap();
        let owner = host_with_events(&session, EventRuntime::with_main_loop(main_loop));
        menu_harness::bind_text_services(&owner.widget());
        let anchor = Button::new("scrolling cascade");
        anchor.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(anchor.clone())))
            .unwrap();
        let (menu, items) = menu_for(&owner, 20);
        let (submenu, _) = menu_for(&owner, 2);
        submenu.detach().unwrap();
        items[3].set_submenu(Some(&submenu)).unwrap();
        menu.popup_at_widget(
            &anchor.widget(),
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
        )
        .unwrap();
        shown_menu(&session, &menu);
        items[3].activate_item().unwrap();
        let popup = shown_menu(&session, &submenu);
        let item_window = items[3].button().get_event_window().unwrap();
        let before = session.run(item_window.get_origin()).unwrap();
        let popup_before = session.run(popup.get_origin()).unwrap();
        menu.scroll_to(64).unwrap();
        settle(&session);
        let after = session.run(item_window.get_origin()).unwrap();
        assert_ne!(
            before.y, after.y,
            "the native clipping bin must actually scroll"
        );
        pump_until(&session, || {
            session.run(popup.get_origin()).unwrap().y == popup_before.y + after.y - before.y
        });
        items[3].widget().hide().unwrap();
        pump_until(&session, || !submenu.widget().get_mapped());
        items[3].widget().show().unwrap();
        menu.scroll_to(0).unwrap();
        settle(&session);
        assert!(
            !submenu.widget().is_visible(),
            "retired tracking must not reopen a closed submenu"
        );
        assert!(submenu.shell().take_class_error().is_none());
        menu.popdown().unwrap();
        owner.widget().destroy();
    });
}

#[test]
fn popovers_track_scroll_clip_edges_at_fractional_scales() {
    menu_scenario(|| {
        use hex_toolkit::fixed::LayoutCanvas;
        use hex_toolkit::popover::Popover;
        use hex_toolkit::{Button, OwnedWidget};
        const ANCHOR_TOP: i32 = 200;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        menu_harness::bind_text_services(&owner.widget());
        let layout = LayoutCanvas::new(None, None).unwrap();
        layout.set_size(320, 400).unwrap();
        let anchor = Button::new("scroll clip anchor");
        anchor.widget().set_size_request(120, 32).unwrap();
        anchor.widget().show().unwrap();
        layout
            .put(&OwnedWidget::new(anchor.clone()), 0, ANCHOR_TOP)
            .unwrap();
        layout.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(layout.clone())))
            .unwrap();
        pump_until(&session, || anchor.widget().allocated_height() == 32);
        let popover = Popover::new(Some(&anchor.widget())).unwrap();
        popover.set_transitions_enabled(false).unwrap();
        popover.set_modal(false).unwrap();
        let child = Button::new("clipped popup");
        child.widget().set_size_request(80, 24).unwrap();
        child.widget().show().unwrap();
        popover.set_child(Some(&OwnedWidget::new(child))).unwrap();
        let native = owner.widget().get_window().unwrap();
        for target in [scale(5, 4), scale(3, 2), scale(2, 1)] {
            native.set_scale_factor(target).unwrap();
            let clip_height = owner.widget().allocation().height;
            let anchor_height = anchor.widget().allocation().height;
            let bottom = ANCHOR_TOP - clip_height;
            let top = ANCHOR_TOP + anchor_height;
            layout
                .get_vadjustment()
                .set_value(f64::from(bottom + 1))
                .unwrap();
            popover.popup().unwrap();
            for (offset, visible) in [
                (bottom + 1, true),
                (bottom, true),
                (bottom - 1, false),
                (ANCHOR_TOP, true),
                (top, true),
                (top + 1, false),
                (top - 1, true),
            ] {
                layout
                    .get_vadjustment()
                    .set_value(f64::from(offset))
                    .unwrap();
                assert_eq!(
                    popover.widget().is_child_visible(),
                    visible,
                    "clip at offset {offset}, scale {target:?}"
                );
                pump_until(&session, || popover.widget().get_mapped() == visible);
            }
            assert!(popover.take_error().is_none());
            popover.popdown().unwrap();
        }
        owner.widget().destroy();
    });
}

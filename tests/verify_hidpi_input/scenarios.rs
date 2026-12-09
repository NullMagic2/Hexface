//! Module: hex_toolkit.tests.verify_hidpi_input
//! Purpose: Verify drag presentation, inherited cursors and native IM anchors at fractional DPI.
//! Created: 2026-11-25
//! Architecture: The parent mixed-output fixture owns private servers and bounded waits;
//! public toolkit APIs expose native geometry, raster readback and provider observations.

use super::*;
use hex_toolkit::gdk_device::GdkDeviceWindow;
use hex_toolkit::gdk_drag::{GdkDragAction, GdkDragActions, GdkDragContext};
use hex_toolkit::geometry::{GdkRectangle, PixelDimensions};
use hex_toolkit::im_context::{ImContext, ImContextClass, ImError};
use hex_toolkit::image::{ImageError, ImageIconProvider, ImageIconRequest, ImagePixels};
use hex_toolkit::{CpuSurface, OwnedWidget, RgbProfile, RgbaPixel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

fn begin_drag(session: &FakeSession, source: &GdkWindow, x: i32, y: i32) -> GdkDragContext {
    let pointer = session
        .display
        .get_default_seat()
        .unwrap()
        .get_pointer()
        .unwrap();
    session
        .run(GdkDragContext::begin_native_from_point(
            source,
            &pointer,
            vec![],
            None,
            x,
            y,
        ))
        .unwrap()
}

fn move_drag(session: &FakeSession, drag: &GdkDragContext, x: i32, y: i32) {
    session
        .run(drag.motion_with_actions(
            None,
            None,
            x,
            y,
            Some(GdkDragAction::Copy),
            GdkDragActions::new([GdkDragAction::Copy]),
            0,
        ))
        .unwrap();
}

#[derive(Default)]
struct Icons(RefCell<Vec<(u32, u32)>>);
impl ImageIconProvider for Icons {
    fn load(&self, request: &ImageIconRequest) -> Result<Option<Arc<ImagePixels>>, ImageError> {
        self.0.borrow_mut().push((request.width, request.height));
        Ok(Some(Arc::new(ImagePixels::new(
            CpuSurface::new(
                PixelDimensions::new(request.width, request.height)?,
                RgbaPixel::new(request.width as u8, 80, 160, 255),
            )?,
            RgbProfile::Srgb,
        ))))
    }
}

#[test]
fn drag_icons_and_hotspots_follow_pointer_output_density_and_removal() {
    menu_scenario(|| {
        let (server, session, mut options) = mixed();
        let owner = host(&session);
        let source = owner.widget().get_window().unwrap();
        let drag = begin_drag(&session, &source, 100, 100);
        let icons = Rc::new(Icons::default());
        session
            .run(hex_toolkit::widget::drag_set_icon_name(
                &drag,
                "native-drag",
                Some(icons.clone()),
                (3, -2),
            ))
            .unwrap();
        let icon = drag.get_drag_window().unwrap();
        for (x, factor) in [(100, scale(5, 4)), (800, scale(2, 1)), (100, scale(5, 4))] {
            move_drag(&session, &drag, x, 100);
            let geometry = session.run(icon.get_geometry()).unwrap().native.geometry;
            let side = factor.snap_edge(32).unwrap() as u16;
            assert_eq!((geometry.width, geometry.height), (side, side));
            assert_eq!(
                i64::from(geometry.x),
                i64::from(x) - factor.snap_edge(3).unwrap()
            );
            assert_eq!(i64::from(geometry.y), 100 - factor.snap_edge(-2).unwrap());
            let pixels = session
                .run(icon.read_image(hex_toolkit::x11::X11WindowGeometry {
                    x: 0,
                    y: 0,
                    ..geometry
                }))
                .unwrap();
            assert_eq!(
                pixels.pixel(0, 0).unwrap().red,
                side as u8,
                "native-detail provider survives painting"
            );
        }
        move_drag(&session, &drag, -10, 100);
        move_drag(&session, &drag, 100, 100);
        let geometry = session.run(icon.get_geometry()).unwrap().native.geometry;
        let pixels = session
            .run(icon.read_image(hex_toolkit::x11::X11WindowGeometry {
                x: 0,
                y: 0,
                ..geometry
            }))
            .unwrap();
        assert_eq!(
            pixels.pixel(39, 39).unwrap().red,
            40,
            "revealed portions retain the drag raster"
        );
        options.rules[0].scale = Some(scale(3, 2));
        session
            .run(session.display.refresh_outputs(options.clone()))
            .unwrap();
        move_drag(&session, &drag, 100, 100);
        assert_eq!(
            session
                .run(icon.get_geometry())
                .unwrap()
                .native
                .geometry
                .width,
            48
        );
        server.tool_ok(
            "xrandr",
            &["--output", "DUMMY1", "--off", "--fb", "640x480"],
        );
        session
            .run(session.display.refresh_outputs(options))
            .unwrap();
        move_drag(&session, &drag, 800, 100);
        assert_eq!(
            session
                .run(icon.get_geometry())
                .unwrap()
                .native
                .geometry
                .width,
            48
        );
        session
            .run(drag.abort(hex_toolkit::gdk_drag::GdkDragCancelReason::User, 0))
            .unwrap();
        owner.widget().destroy();
    });
}

#[test]
fn scaled_external_drag_window_keeps_physical_root_hotspot_position() {
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let source = session.toplevel(10, 10, 40, 30);
    let icon = session.toplevel(0, 0, 20, 20);
    icon.set_scale_factor(scale(2, 1)).unwrap();
    let pointer = session
        .display
        .get_default_seat()
        .unwrap()
        .get_pointer()
        .unwrap();
    let drag = session
        .run(GdkDragContext::begin(
            &source,
            &pointer,
            vec![hex_toolkit::gdk_drag::GdkDragOffer {
                target: hex_toolkit::gdk_values::GdkAtomTable::new()
                    .intern("text/plain", false)
                    .unwrap(),
                property_type: hex_toolkit::gdk_values::GdkAtomTable::new()
                    .intern("text/plain", false)
                    .unwrap(),
                data: hex_toolkit::x11::X11PropertyData::from_bytes(b"drag".to_vec()).unwrap(),
            }],
            GdkDragActions::new([GdkDragAction::Copy]),
            Some(&icon),
            0,
        ))
        .unwrap();
    let surface = CpuSurface::new(
        PixelDimensions::new(20, 16).unwrap(),
        RgbaPixel::new(10, 90, 30, 255),
    )
    .unwrap();
    session
        .run(drag.set_icon_surface(&surface, (4, 6)))
        .unwrap();
    move_drag(&session, &drag, 200, 180);
    let geometry = session.run(icon.get_geometry()).unwrap().native.geometry;
    assert_eq!((geometry.x, geometry.y), (196, 174));
    assert_eq!((geometry.width, geometry.height), (20, 16));
}

#[test]
fn toplevel_default_cursor_scales_without_changing_inheritance_or_notifications() {
    menu_scenario(|| {
        use hex_toolkit::gdk_desktop::{GdkCursor, GdkCursorTheme, GdkCursorType};
        use std::cell::Cell;
        let server = FakeX::plain();
        let session = FakeSession::open(&server);
        let owner = host(&session);
        let window = owner.widget().get_window().unwrap();
        let windows = window.native_display();
        let default = GdkCursor::new_for_display(
            &window.get_display(),
            GdkCursorType::LEFT_PTR,
            &GdkCursorTheme::default(),
        )
        .unwrap();
        let calls = Rc::new(Cell::new(0));
        let sink = calls.clone();
        window.connect_cursor_notify(move |_| sink.set(sink.get() + 1));
        for factor in [scale(5, 4), scale(3, 2), scale(2, 1)] {
            window.set_scale_factor(factor).unwrap();
            assert!(window.get_cursor().unwrap().is_none());
            let native = session
                .run(default.prepare_native_at_scale(&windows, factor))
                .unwrap();
            assert!(
                Rc::strong_count(&native) >= 3,
                "cache, caller and installed default retain native cursor"
            );
        }
        assert_eq!(calls.get(), 0);
        let blank = GdkCursor::new_for_display(
            &window.get_display(),
            GdkCursorType::BLANK,
            &GdkCursorTheme::default(),
        )
        .unwrap();
        let pointer = session
            .display
            .get_default_seat()
            .unwrap()
            .get_pointer()
            .unwrap();
        session
            .run(window.set_device_cursor(&pointer, Some(&blank)))
            .unwrap();
        session
            .run(window.set_device_cursor(&pointer, None))
            .unwrap();
        let native = session
            .run(default.prepare_native_at_scale(&windows, scale(2, 1)))
            .unwrap();
        assert!(
            Rc::strong_count(&native) >= 3,
            "clearing device override restores the scaled default"
        );
        assert!(window.get_cursor().unwrap().is_none());
        assert_eq!(calls.get(), 0);
        owner.widget().destroy();
    });
}

#[derive(Default)]
struct InputLog {
    clients: RefCell<Vec<Option<u64>>>,
    carets: RefCell<Vec<GdkRectangle>>,
}
impl ImContextClass for InputLog {
    fn set_client_window(
        &self,
        _: &ImContext,
        window: Option<&GdkDeviceWindow>,
    ) -> Result<(), ImError> {
        self.clients
            .borrow_mut()
            .push(window.map(GdkDeviceWindow::native_id));
        Ok(())
    }
    fn set_cursor_location(&self, _: &ImContext, rectangle: GdkRectangle) -> Result<(), ImError> {
        self.carets.borrow_mut().push(rectangle);
        Ok(())
    }
}

fn assert_native_anchor(
    session: &FakeSession,
    context: &ImContext,
    window: &GdkWindow,
    logical: GdkRectangle,
) {
    let anchor = session
        .run(context.native_cursor_location())
        .unwrap()
        .unwrap();
    let origin = session.run(window.get_origin()).unwrap();
    let scale = window.get_scale_factor();
    assert_eq!(
        anchor.client.native_id(),
        u64::from(window.native_window().id())
    );
    assert_eq!(anchor.logical, logical);
    assert_eq!(anchor.scale, scale);
    let edge = |v| scale.snap_edge(v).unwrap() as i32;
    assert_eq!(
        anchor.physical_root,
        GdkRectangle {
            x: origin.native_x as i32 + edge(i64::from(logical.x)),
            y: origin.native_y as i32 + edge(i64::from(logical.y)),
            width: edge(i64::from(logical.x) + i64::from(logical.width))
                - edge(i64::from(logical.x)),
            height: edge(i64::from(logical.y) + i64::from(logical.height))
                - edge(i64::from(logical.y)),
        }
    );
}

#[test]
fn entry_im_client_and_caret_follow_scale_move_replacement_and_unrealize() {
    menu_scenario(|| {
        use hex_toolkit::Entry;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        menu_harness::bind_text_services(&owner.widget());
        let entry = Entry::new("scale-aware caret").unwrap();
        let log = Rc::new(InputLog::default());
        let context = ImContext::with_class(log.clone());
        entry.set_input_method(&context).unwrap();
        entry.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(entry.clone())))
            .unwrap();
        let root = owner.widget().get_window().unwrap();
        for factor in [scale(5, 4), scale(3, 2), scale(2, 1)] {
            root.set_scale_factor(factor).unwrap();
            settle(&session);
            let id = log
                .clients
                .borrow()
                .last()
                .copied()
                .flatten()
                .expect("realized text-area client");
            let window = session
                .run(root.get_children())
                .unwrap()
                .into_iter()
                .find(|window| u64::from(window.native_window().id()) == id)
                .unwrap();
            let caret = *log.carets.borrow().last().expect("logical caret");
            assert!(caret.height > 0);
            assert_native_anchor(&session, &context, &window, caret);
            session.run(root.move_window(700.0, 40.0)).unwrap();
            settle(&session);
            assert_native_anchor(&session, &context, &window, caret);
        }
        let next = ImContext::new();
        entry.set_input_method(&next).unwrap();
        assert!(
            session
                .run(context.native_cursor_location())
                .unwrap()
                .is_none()
        );
        session.run(entry.widget().unrealize()).unwrap();
        assert!(
            session
                .run(next.native_cursor_location())
                .unwrap()
                .is_none()
        );
        owner.widget().destroy();
    });
}

#[test]
fn im_native_anchor_rejects_superseded_queries_and_invalid_native_extents() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    let server = FakeX::plain();
    let session = FakeSession::open(&server);
    let window = session.toplevel(20, 30, 40, 30);
    window.set_scale_factor(scale(5, 4)).unwrap();
    let context = ImContext::new();
    let client = GdkDeviceWindow::new(
        &window.get_display(),
        u64::from(window.native_window().id()),
    )
    .unwrap();
    context.set_client_window(Some(&client)).unwrap();
    let logical = GdkRectangle {
        x: -2,
        y: 3,
        width: 1,
        height: 11,
    };
    context.set_cursor_location(logical).unwrap();
    assert_native_anchor(&session, &context, &window, logical);
    let mut query = Box::pin(context.native_cursor_location());
    server.while_paused(|| {
        let mut task = Context::from_waker(Waker::noop());
        assert!(matches!(query.as_mut().poll(&mut task), Poll::Pending));
        context.set_client_window(None).unwrap();
    });
    assert!(matches!(session.run(query), Err(ImError::StaleLocation)));
    context.set_client_window(Some(&client)).unwrap();
    let mut unchanged = Box::pin(context.native_cursor_location());
    server.while_paused(|| {
        let mut task = Context::from_waker(Waker::noop());
        assert!(matches!(unchanged.as_mut().poll(&mut task), Poll::Pending));
        context.set_client_window(Some(&client)).unwrap();
        context.set_cursor_location(logical).unwrap();
    });
    assert!(
        session.run(unchanged).unwrap().is_some(),
        "unchanged layout notifications preserve an in-flight anchor"
    );
    let mut rescaled = Box::pin(context.native_cursor_location());
    server.while_paused(|| {
        let mut task = Context::from_waker(Waker::noop());
        assert!(matches!(rescaled.as_mut().poll(&mut task), Poll::Pending));
        window.set_scale_factor(scale(3, 2)).unwrap();
    });
    assert!(matches!(session.run(rescaled), Err(ImError::StaleLocation)));
    context
        .set_cursor_location(GdkRectangle {
            width: -1,
            ..logical
        })
        .unwrap();
    assert!(matches!(
        session.run(context.native_cursor_location()),
        Err(ImError::InvalidRectangle)
    ));
    session.run(window.destroy()).unwrap();
    assert!(
        session
            .run(context.native_cursor_location())
            .unwrap()
            .is_none()
    );
}

struct ViewClass;
impl hex_toolkit::text_view::TextViewClass for ViewClass {}

#[test]
fn text_view_im_anchor_tracks_logical_caret_scroll_and_native_scale() {
    menu_scenario(|| {
        use hex_toolkit::text_view::TextViewWindowType;
        use hex_toolkit::{TextBuffer, TextView};
        let server = FakeX::plain();
        let session = FakeSession::open(&server);
        let owner = host(&session);
        menu_harness::bind_text_services(&owner.widget());
        let log = Rc::new(InputLog::default());
        let context = ImContext::with_class(log.clone());
        let buffer = TextBuffer::new();
        buffer
            .set_text("first line\nsecond line\nthird line\nfourth line\nfifth line\nsixth line")
            .unwrap();
        let view = TextView::with_class(Some(buffer), context.clone(), Rc::new(ViewClass)).unwrap();
        view.widget().show().unwrap();
        owner
            .set_child(Some(&OwnedWidget::new(view.clone())))
            .unwrap();
        let root = owner.widget().get_window().unwrap();
        for factor in [scale(5, 4), scale(3, 2), scale(2, 1)] {
            root.set_scale_factor(factor).unwrap();
            settle(&session);
            view.styled_layout(240.0).unwrap();
            let window = view.get_window(TextViewWindowType::Text).unwrap();
            let caret = *log.carets.borrow().last().unwrap();
            assert!(caret.height > 0);
            assert_native_anchor(&session, &context, &window, caret);
            let value = view.get_vadjustment().get_value();
            view.get_vadjustment().set_value(value + 10.0).unwrap();
            let scrolled = *log.carets.borrow().last().unwrap();
            assert_eq!(
                scrolled.y,
                caret.y - (view.get_vadjustment().get_value() as i32 - value as i32)
            );
            assert_native_anchor(&session, &context, &window, scrolled);
        }
        session.run(view.widget().unrealize()).unwrap();
        assert!(
            session
                .run(context.native_cursor_location())
                .unwrap()
                .is_none()
        );
        owner.widget().destroy();
    });
}

#[test]
fn widget_drag_images_render_at_native_density_with_stable_logical_size() {
    menu_scenario(|| {
        use hex_toolkit::Image;
        use hex_toolkit::icon_set::IconSize;
        let (_server, session, _) = mixed();
        let owner = host(&session);
        let source = owner.widget().get_window().unwrap();
        let drag = begin_drag(&session, &source, 100, 100);
        let provider = Rc::new(Icons::default());
        let image = Image::new_from_icon_name(Some("widget-native-drag"), IconSize::MENU, provider)
            .unwrap();
        image.set_pixel_size(16).unwrap();
        session
            .run(hex_toolkit::widget::drag_set_icon_widget(
                &drag,
                &OwnedWidget::new(image.clone()),
                (0, 0),
            ))
            .unwrap();
        let icon = drag.get_drag_window().unwrap();
        for (x, factor) in [(100, scale(5, 4)), (800, scale(2, 1)), (100, scale(5, 4))] {
            move_drag(&session, &drag, x, 100);
            assert_eq!(image.widget().get_scale_factor().unwrap(), factor);
            assert_eq!(
                (
                    image.widget().allocation().width,
                    image.widget().allocation().height
                ),
                (16, 16)
            );
            let geometry = session.run(icon.get_geometry()).unwrap().native.geometry;
            let side = factor.snap_edge(16).unwrap() as u16;
            assert_eq!((geometry.width, geometry.height), (side, side));
            let pattern = icon.get_background_pattern().unwrap();
            assert_eq!(
                pattern.surface_source().unwrap().0.pixel(0, 0).unwrap().red,
                side as u8
            );
            let pixels = session
                .run(icon.read_image(hex_toolkit::x11::X11WindowGeometry {
                    x: 0,
                    y: 0,
                    ..geometry
                }))
                .unwrap();
            assert_eq!(pixels.pixel(0, 0).unwrap().red, side as u8);
        }
        session
            .run(hex_toolkit::widget::drag_set_icon_name(
                &drag,
                "replacement",
                Some(Rc::new(Icons::default())),
                (0, 0),
            ))
            .unwrap();
        assert!(!image.widget().has_container_parent());
        session
            .run(drag.abort(hex_toolkit::gdk_drag::GdkDragCancelReason::User, 0))
            .unwrap();
        owner.widget().destroy();
    });
}

#[test]
fn managed_drag_reacts_to_output_density_and_hotplug_without_pointer_motion() {
    menu_scenario(|| {
        use hex_toolkit::gdk_drag::{GdkDragCancelReason, GdkDragPhase};
        use hex_toolkit::{MainContext, gdk_desktop::GdkNativeDisplayManager};
        let (server, previous, mut options) = mixed();
        drop(previous);
        let manager = GdkNativeDisplayManager::new();
        assert!(manager.program().disable_multidevice());
        let context = MainContext::new();
        let display = context
            .wait_future(
                manager.open_display(&server.name(), None, fakes::NATIVE_TIMEOUT),
                fakes::NATIVE_TIMEOUT,
            )
            .unwrap()
            .unwrap();
        let session = FakeSession {
            manager,
            context,
            display,
        };
        session
            .run(session.display.refresh_outputs(options.clone()))
            .unwrap();
        let runtime = EventRuntime::new(session.context.clone());
        assert!(session.manager.attach_event_context(&session.context));
        let events = runtime.downgrade();
        session.manager.event_queues().handler_set(Some(Rc::new(
            move |event: &hex_toolkit::gdk_event::GdkEvent| {
                if let Some(runtime) = events.upgrade() {
                    let _ = runtime.main_do_event(event);
                }
            },
        )));
        let owner = host_with_events(&session, runtime.clone());
        let source = owner.widget().get_window().unwrap();
        server.tool_ok("xdotool", &["mousemove", "100", "100"]);
        let drag = begin_drag(&session, &source, 100, 100);
        session
            .run(hex_toolkit::widget::drag_set_icon_name(
                &drag,
                "managed-native-drag",
                Some(Rc::new(Icons::default())),
                (3, -2),
            ))
            .unwrap();
        session
            .run(
                source.set_events(
                    source
                        .get_events()
                        .union(hex_toolkit::gdk_event::GdkEventMask::POINTER_MOTION),
                ),
            )
            .unwrap();
        session
            .run(drag.bind_event_runtime(&session.display, &runtime))
            .unwrap();
        assert!(
            session
                .run(drag.manage_dnd(&source, GdkDragActions::new([GdkDragAction::Copy])))
                .unwrap()
        );
        let icon = drag.get_drag_window().unwrap();
        options.rules[0].scale = Some(scale(3, 2));
        session
            .run(session.display.refresh_outputs(options.clone()))
            .unwrap();
        pump_until(&session, || {
            session
                .run(icon.get_geometry())
                .unwrap()
                .native
                .geometry
                .width
                == 48
        });
        server.tool_ok("xdotool", &["mousemove", "800", "100"]);
        pump_until(&session, || {
            session
                .run(icon.get_geometry())
                .unwrap()
                .native
                .geometry
                .width
                == 64
        });
        server.tool_ok(
            "xrandr",
            &["--output", "DUMMY1", "--off", "--fb", "640x480"],
        );
        let mut refreshed = false;
        for _ in 0..3 {
            match session.run(session.display.refresh_outputs(options.clone())) {
                Ok(()) => {
                    refreshed = true;
                    break;
                }
                Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
                Err(error) => panic!("refresh after output removal: {error:?}"),
            }
        }
        assert!(refreshed, "RandR and explicit refreshes converge");
        pump_until(&session, || {
            session
                .run(icon.get_geometry())
                .unwrap()
                .native
                .geometry
                .width
                == 48
        });
        assert!(session.run(icon.get_geometry()).unwrap().native.geometry.x < 640);
        assert!(drag.request_managed_cancel(GdkDragCancelReason::User, 0));
        pump_until(&session, || drag.phase() == GdkDragPhase::Cancelled);
        owner.widget().destroy();
    });
}

#[test]
fn fractional_offscreen_targets_keep_logical_size_and_density_during_clock_repaints() {
    menu_scenario(|| {
        use hex_toolkit::{Image, OffscreenWindow};
        let logical = PixelDimensions::new(17, 11).unwrap();
        let image = Image::new_from_surface(
            CpuSurface::new(logical, RgbaPixel::new(100, 50, 25, 255)).unwrap(),
            RgbProfile::Srgb,
        );
        image.widget().show().unwrap();
        let window = OffscreenWindow::new().unwrap();
        window
            .set_child(Some(&OwnedWidget::new(image.clone())))
            .unwrap();
        for factor in [scale(5, 4), scale(3, 2), scale(2, 1), scale(1, 1)] {
            window.render_at_scale(factor).unwrap();
            assert_eq!(window.get_window().unwrap().dimensions(), logical);
            assert_eq!(image.widget().get_scale_factor().unwrap(), factor);
            assert_eq!(window.get_surface().unwrap().device_scale(), factor);
            let native = factor.damage_rect(logical.bounds()).unwrap();
            assert_eq!(
                window.get_pixbuf().unwrap().unwrap().dimensions().bounds(),
                native
            );
            let clock = hex_toolkit::frame_pacing::GdkFrameClock::new();
            window.attach_frame_clock(&clock).unwrap();
            image.widget().queue_draw().unwrap();
            clock.drive_at(1000).unwrap();
            assert_eq!(window.get_surface().unwrap().device_scale(), factor);
            assert_eq!(
                window.get_pixbuf().unwrap().unwrap().dimensions().bounds(),
                native
            );
            assert_eq!(
                window
                    .get_pixbuf()
                    .unwrap()
                    .unwrap()
                    .surface()
                    .pixel(1, 1)
                    .unwrap()
                    .red,
                100
            );
        }
        window.widget().destroy();
    });
}

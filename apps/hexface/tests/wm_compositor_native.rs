//! Module: hexface.tests.wm_compositor_native
//! Purpose: Observe real composed pixels, native ownership and presentation/resource lifetimes.
//! Created: 2026-12-08
//! Architecture: Independent SDK clients draw on private Xorg/Xvfb servers. The application
//! compositor owns a separate wire connection; assertions sample its real output and server state.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::compositor::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::x11::*;
use hexface::xfconf::XfconfValue as V;
use hexface::{PixelDimensions, PixelRect};
use std::time::{Duration, Instant};
use wm_contracts_support::*;
const BLUE: RgbaPixel = RgbaPixel::new(0, 0, 240, 255);
const RED: RgbaPixel = RgbaPixel::new(240, 0, 0, 255);
const GREEN: RgbaPixel = RgbaPixel::new(0, 240, 0, 255);
fn config() -> CompositorPreferences {
    CompositorPreferences {
        enabled: true,
        vblank: Vblank::Off,
        frame_shadow: false,
        dock_shadow: false,
        popup_shadow: false,
        unredirect: false,
        ..Default::default()
    }
}

fn map(f: &mut Fixture, w: X11Window) {
    f.x.map_window(w).unwrap();
    f.x.synchronize().unwrap();
}

fn fill(f: &mut Fixture, w: X11Window, color: RgbaPixel) {
    let g = f.x.query_window_geometry(f.peer(w)).unwrap().geometry;
    let surface = CpuSurface::new(
        PixelDimensions::new(g.width.into(), g.height.into()).unwrap(),
        color,
    )
    .unwrap();
    let (gc, _) = f.x.create_graphics_context(w).unwrap();
    f.x.upload_surface(w, gc, &surface, X11ImagePosition { x: 0, y: 0 })
        .unwrap();
    f.x.free_graphics_context(gc).unwrap();
    f.x.synchronize().unwrap();
}

fn pixel(f: &mut Fixture, id: u32, x: i64, y: i64) -> RgbaPixel {
    let w = f.x.peer_window(id).unwrap();
    f.x.read_image(
        w,
        X11WindowGeometry {
            x: x as i16,
            y: y as i16,
            width: 1,
            height: 1,
        },
    )
    .unwrap()
    .pixel(0, 0)
    .unwrap()
}

#[track_caller]
fn settle(
    f: &mut Fixture,
    c: &mut DesktopCompositor,
    p: &CompositorPreferences,
    mut done: impl FnMut(&mut Fixture, &DesktopCompositor) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        c.tick(p).unwrap();
        if done(f, c) {
            return;
        }
        assert!(
            Instant::now() < end,
            "compositor did not converge; status {:?}",
            f.root_words(STATUS)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn near(actual: RgbaPixel, expected: (u8, u8, u8)) {
    assert!(
        (i16::from(actual.red) - i16::from(expected.0)).abs() <= 3
            && (i16::from(actual.green) - i16::from(expected.1)).abs() <= 3
            && (i16::from(actual.blue) - i16::from(expected.2)).abs() <= 3,
        "pixel {actual:?}, expected {expected:?}"
    );
}

#[test]
fn selection_conflicts_replacement_and_drop_release_only_owned_scene_resources() {
    let mut f = Fixture::new();
    let p = config();
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    let selection = atom(&mut f.x, b"_NET_WM_CM_S0");
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        c.owner_window()
    );
    assert!(DesktopCompositor::connect(&f.server.name()).is_err());
    let w = f.window(40, 60, true);
    map(&mut f, w);
    fill(&mut f, w, RED);
    settle(&mut f, &mut c, &p, |_, c| c.window_count() == 1);
    let replacement = f.window(0, 0, true);
    f.x.set_selection_owner(selection, Some(replacement), 0)
        .unwrap();
    f.x.synchronize().unwrap();
    assert!(c.tick(&p).is_err());
    drop(c);
    assert!(f.root_words(STATUS).is_empty());
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        replacement.id()
    );
    assert!(f.x.query_window_geometry(f.peer(w)).is_ok());
    f.x.set_selection_owner(selection, None, 0).unwrap();
    let mut new = DesktopCompositor::connect(&f.server.name()).unwrap();
    settle(&mut f, &mut new, &p, |_, c| c.window_count() == 1);
    drop(new);
    assert!(f.x.get_selection_owner(selection).unwrap().window.is_none());
    assert!(f.root_words(STATUS).is_empty());
}

#[test]
fn damage_repaints_override_stack_unmap_resize_and_destroy_without_stale_pixels_or_resource_growth()
{
    let mut f = Fixture::new();
    let p = config();
    let a = f.window(10, 20, true);
    let b = f.window(100, 80, true);
    map(&mut f, a);
    map(&mut f, b);
    fill(&mut f, a, BLUE);
    fill(&mut f, b, RED);
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    fill(&mut f, a, BLUE);
    fill(&mut f, b, RED);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 120, 100).red > 230
    });
    near(pixel(&mut f, c.output_window(), 30, 40), (0, 0, 240));
    fill(&mut f, b, GREEN);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 120, 100).green > 230
    });
    // Counters alone are published at most twice a second.
    settle(&mut f, &mut c, &p, |f, _| f.root_words(STATUS)[6] > 0);
    let bp = f.peer(b);
    f.x.desktop_operation(X11DesktopOperation::Native(
        X11NativeDesktopOperation::PeerCore {
            window: bp,
            operation: X11PeerCoreOperation::Unmap,
        },
    ))
    .unwrap();
    f.x.synchronize().unwrap();
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 120, 100).blue > 230
    });
    map(&mut f, b);
    f.x.configure_window(
        b,
        X11WindowGeometry {
            x: 500,
            y: 300,
            width: 100,
            height: 80,
        },
    )
    .unwrap();
    fill(&mut f, b, RED);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 520, 320).red > 230
    });
    near(pixel(&mut f, c.output_window(), 120, 100), (0, 0, 240));
    for _ in 0..8 {
        let w = f.window(700, 400, true);
        map(&mut f, w);
        fill(&mut f, w, GREEN);
        settle(&mut f, &mut c, &p, |_, c| c.window_count() == 3);
        f.x.destroy_window(w).unwrap();
        f.x.synchronize().unwrap();
        settle(&mut f, &mut c, &p, |_, c| c.window_count() == 2);
    }
    let before = f.root_words(STATUS)[9];
    assert!(before < 32, "resource count {before}");
    f.x.destroy_window(b).unwrap();
    f.x.synchronize().unwrap();
    settle(&mut f, &mut c, &p, |_, c| c.window_count() == 1);
    near(pixel(&mut f, c.output_window(), 520, 320), (0, 0, 0));
}

#[test]
fn native_shapes_opacity_argb_and_input_passthrough_preserve_background_and_live_updates() {
    let mut f = Fixture::new();
    let p = config();
    let a = f.window(20, 20, true);
    map(&mut f, a);
    fill(&mut f, a, BLUE);
    let b = f.window(20, 20, true);
    map(&mut f, b);
    fill(&mut f, b, RED);
    f.put(b, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[0x80000000]);
    f.x.desktop_operation(X11DesktopOperation::Native(
        X11NativeDesktopOperation::ShapeSet {
            window: b,
            kind: X11ShapeKind::Bounding,
            rectangles: Some(vec![PixelRect::new(0, 0, 80, 160).unwrap()]),
            x: 0,
            y: 0,
        },
    ))
    .unwrap();
    f.x.synchronize().unwrap();
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    fill(&mut f, a, BLUE);
    fill(&mut f, b, RED);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 40, 40).red > 100
    });
    near(pixel(&mut f, c.output_window(), 40, 40), (120, 0, 120));
    near(pixel(&mut f, c.output_window(), 150, 40), (0, 0, 240));
    let overlay = f.x.peer_window(c.output_window()).unwrap();
    let r =
        f.x.desktop_operation(X11DesktopOperation::Native(
            X11NativeDesktopOperation::ShapeRectangles {
                window: overlay,
                kind: X11ShapeKind::Input,
            },
        ))
        .unwrap();
    assert!(format!("{r:?}").contains("[]"));
    f.put(b, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[u32::MAX]);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 40, 40).red > 230
    });
    f.put(b, b"_NET_WM_WINDOW_OPACITY", b"ATOM", &[0]);
    let frame = c.frame_count();
    settle(&mut f, &mut c, &p, |_, c| c.frame_count() > frame);
    near(pixel(&mut f, c.output_window(), 40, 40), (240, 0, 0));
    f.put(b, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[u32::MAX]);
    let visual = f.x.setup().screen_metadata[0]
        .visuals
        .iter()
        .copied()
        .find(|v| {
            v.depth == 32
                && v.class == 4
                && v.red_mask == 0xff0000
                && v.green_mask == 0xff00
                && v.blue_mask == 0xff
        })
        .unwrap();
    let root = f.root();
    let (argb, _, _) =
        f.x.create_output_window_with_visual(
            root,
            X11WindowGeometry {
                x: 20,
                y: 20,
                width: 100,
                height: 100,
            },
            X11EventMask::DEFAULT,
            visual,
            true,
        )
        .unwrap();
    map(&mut f, argb);
    fill(&mut f, argb, RgbaPixel::new(0, 120, 0, 128));
    settle(&mut f, &mut c, &p, |_, c| c.window_count() == 3);
    let actual = pixel(&mut f, c.output_window(), 40, 40);
    assert!(
        actual.green > 40 && actual.red > 40 && actual.red < 200,
        "ARGB blend {actual:?}"
    );
}

#[test]
fn effects_apply_shadow_popup_opacity_zoom_and_restore_physical_scene() {
    let mut f = Fixture::new();
    let mut p = config();
    let a = f.window(100, 100, true);
    map(&mut f, a);
    fill(&mut f, a, BLUE);
    let background = f.window(0, 0, true);
    let desktop = atom(&mut f.x, b"_NET_WM_WINDOW_TYPE_DESKTOP").id();
    f.put(background, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[desktop]);
    f.x.configure_window(
        background,
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        },
    )
    .unwrap();
    map(&mut f, background);
    fill(&mut f, background, RgbaPixel::new(240, 240, 240, 255));
    f.x.stack_window(background, None, X11StackMode::Below)
        .unwrap();
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    fill(&mut f, background, RgbaPixel::new(240, 240, 240, 255));
    fill(&mut f, a, BLUE);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 150, 150).blue > 230
    });
    let outside = pixel(&mut f, c.output_window(), 95, 140).red;
    p.popup_shadow = true;
    p.shadow_opacity = 90;
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 95, 140).red < outside
    });
    let outputs =
        f.x.discover_outputs(&hexface::x11::outputs::X11OutputOptions::default())
            .unwrap();
    for output in outputs.outputs {
        f.x.set_output_scale(output.id, hexface::ScaleFactor::new(2, 1).unwrap())
            .unwrap();
    }
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 80, 140).red < 235
    });
    p.popup_shadow = false;
    p.popup_opacity = 50;
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 150, 150).red > 100
    });
    p.popup_opacity = 100;
    p.zoom_pointer = false;
    p.zoom_percent = 200;
    settle(&mut f, &mut c, &p, |f, c| {
        let blue = pixel(f, c.output_window(), 220, 220);
        blue.blue > 230 && blue.red < 5 && pixel(f, c.output_window(), 150, 150).red > 200
    });
    p.zoom_percent = 100;
    settle(&mut f, &mut c, &p, |f, c| {
        let pixel = pixel(f, c.output_window(), 150, 150);
        pixel.blue > 230 && pixel.red < 5 && f.root_words(STATUS)[10] == 100
    });
    assert_eq!(f.root_words(STATUS)[10], 100);
    f.tool(&["keydown", "Alt_L", "click", "4", "keyup", "Alt_L"]);
    settle(&mut f, &mut c, &p, |f, _| f.root_words(STATUS)[10] == 125);
    f.tool(&["keydown", "Alt_L", "click", "5", "keyup", "Alt_L"]);
    settle(&mut f, &mut c, &p, |f, _| f.root_words(STATUS)[10] == 100);
}

#[test]
fn present_and_off_modes_report_real_completion_and_glx_has_explicit_fallback() {
    let mut f = Fixture::new();
    let mut p = config();
    p.vblank = Vblank::Present;
    let a = f.window(20, 30, true);
    map(&mut f, a);
    fill(&mut f, a, RED);
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    settle(&mut f, &mut c, &p, |_, c| c.present_completions() > 0);
    assert_eq!(f.root_words(STATUS)[7], 1);
    fill(&mut f, a, GREEN);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 50, 50).green > 230
    });
    p.vblank = Vblank::Off;
    fill(&mut f, a, BLUE);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 50, 50).blue > 230 && f.root_words(STATUS)[7] == 0
    });
    p.vblank = Vblank::Glx;
    settle(&mut f, &mut c, &p, |f, _| f.root_words(STATUS)[11] & 1 == 1);
    assert_eq!(f.root_words(STATUS)[7], 0);
}

#[test]
fn fullscreen_bypass_recomposes_overlays_and_opacity_and_restores_direct_only_when_safe() {
    let mut f = Fixture::new();
    let mut p = config();
    p.unredirect = true;
    let full = f.window(0, 0, true);
    f.x.configure_window(
        full,
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        },
    )
    .unwrap();
    f.put(full, b"_NET_WM_BYPASS_COMPOSITOR", b"CARDINAL", &[1]);
    map(&mut f, full);
    fill(&mut f, full, BLUE);
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    settle(&mut f, &mut c, &p, |f, _| {
        f.root_words(STATUS).get(8) == Some(&1)
    });
    let overlay = f.window(100, 100, true);
    map(&mut f, overlay);
    fill(&mut f, overlay, RED);
    settle(&mut f, &mut c, &p, |f, c| {
        f.root_words(STATUS).get(8) == Some(&0) && pixel(f, c.output_window(), 120, 120).red > 230
    });
    f.x.destroy_window(overlay).unwrap();
    f.x.synchronize().unwrap();
    settle(&mut f, &mut c, &p, |f, _| {
        f.root_words(STATUS).get(8) == Some(&1)
    });
    f.put(full, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[0x80000000]);
    settle(&mut f, &mut c, &p, |f, _| {
        f.root_words(STATUS).get(8) == Some(&0)
    });
    fill(&mut f, full, BLUE);
    settle(&mut f, &mut c, &p, |f, c| {
        pixel(f, c.output_window(), 300, 300).blue > 100
    });
    near(pixel(&mut f, c.output_window(), 300, 300), (0, 0, 120));
    f.put(full, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[u32::MAX]);
    f.put(full, b"_NET_WM_BYPASS_COMPOSITOR", b"CARDINAL", &[2]);
    settle(&mut f, &mut c, &p, |f, _| {
        f.root_words(STATUS).get(8) == Some(&0)
    });
}

#[test]
fn missing_composite_refuses_before_claiming_and_keeps_the_server_and_foreign_clients_alive() {
    use wm_contracts_support::fakes::{FakeX, FakeXOptions};
    for extension in ["Composite"] {
        let x = FakeX::start(
            FakeXOptions::default()
                .without_extension(extension)
                .without_extension("Composite"),
        );
        let mut observer = X11Connection::connect(
            X11Display::parse(&x.name()).unwrap(),
            None,
            Duration::from_secs(2),
        )
        .unwrap();
        assert!(
            DesktopCompositor::connect(&x.name()).is_err(),
            "{extension}"
        );
        let a = atom(&mut observer, b"_NET_WM_CM_S0");
        assert!(observer.get_selection_owner(a).unwrap().window.is_none());
    }
}

#[test]
fn wm_service_reconciles_preferences_decorated_clients_and_disable_without_sdk_mutation() {
    let mut f = Fixture::new();
    f.set("use_compositing", V::Bool(true));
    f.set("vblank_mode", V::String("off".into()));
    f.set("show_frame_shadow", V::Bool(false));
    f.start(90);
    f.until("native compositor service", |f| {
        f.root_words(STATUS).get(1) == Some(&1)
    });
    let a = f.window(80, 120, false);
    f.map(a);
    fill(&mut f, a, RED);
    let b = f.window(500, 120, false);
    f.map(b);
    fill(&mut f, b, BLUE);
    f.activate(b);
    let origin =
        f.x.translate_window_coordinates(f.peer(a), f.root(), 20, 20)
            .unwrap();
    f.until("decorated client composed", |f| {
        let s = f.root_words(STATUS);
        pixel(f, s[3], origin.x.into(), origin.y.into()).red > 230
    });
    f.set("inactive_opacity", V::I32(50));
    f.tick();
    f.until("inactive preference repaints", |f| {
        let s = f.root_words(STATUS);
        let p = pixel(f, s[3], origin.x.into(), origin.y.into());
        p.red > 100 && p.red < 140
    });
    f.set("inactive_opacity", V::String("bad".into()));
    f.tick();
    let s = f.root_words(STATUS);
    near(
        pixel(&mut f, s[3], origin.x.into(), origin.y.into()),
        (120, 0, 0),
    );
    f.set("inactive_opacity", V::I32(100));
    f.until("inactive alpha restored", |f| {
        let s = f.root_words(STATUS);
        pixel(f, s[3], origin.x.into(), origin.y.into()).red > 230
    });
    let bounds = f.frame_bounds(a);
    let title = (bounds.x() + 10, bounds.y() + 10);
    let current = f.root_words(STATUS);
    let original = pixel(&mut f, current[3], title.0, title.1);
    f.set("frame_opacity", V::I32(50));
    f.until("frame alpha is independent of content", |f| {
        let s = f.root_words(STATUS);
        let title = pixel(f, s[3], title.0, title.1);
        (i16::from(title.blue) * 2 - i16::from(original.blue)).abs() <= 3
            && pixel(f, s[3], origin.x.into(), origin.y.into()).red > 230
    });
    f.set("frame_opacity", V::I32(100));
    f.set("move_opacity", V::I32(25));
    f.set("resize_opacity", V::I32(75));
    f.tick();
    for (direction, expected) in [(10, 60), (9, 180)] {
        f.message(a, b"_NET_WM_MOVERESIZE", [0, 0, direction, 0, 1]);
        f.until(
            "interaction opacity follows actual move/resize owner",
            |f| {
                let s = f.root_words(STATUS);
                let v = pixel(f, s[3], origin.x.into(), origin.y.into()).red;
                (i32::from(v) - expected).abs() < 4
            },
        );
        f.tool(&["key", "Escape"]);
        f.until("interactive alpha restored after cancellation", |f| {
            let s = f.root_words(STATUS);
            pixel(f, s[3], origin.x.into(), origin.y.into()).red > 230
        });
    }
    f.activate(b);
    f.put(a, b"_NET_WM_WINDOW_OPACITY_LOCKED", b"CARDINAL", &[1]);
    f.set("inactive_opacity", V::I32(25));
    f.tick();
    let s = f.root_words(STATUS);
    near(
        pixel(&mut f, s[3], origin.x.into(), origin.y.into()),
        (240, 0, 0),
    );
    f.put(a, b"_NET_WM_WINDOW_OPACITY_LOCKED", b"CARDINAL", &[0]);
    f.until("unlock restores selected inactive policy", |f| {
        let s = f.root_words(STATUS);
        let p = pixel(f, s[3], origin.x.into(), origin.y.into());
        p.red > 55 && p.red < 65
    });
    f.set("inactive_opacity", V::I32(100));
    f.set("use_compositing", V::Bool(false));
    f.until("compositor retired", |f| f.root_words(STATUS).is_empty());
    assert!(f.root_words(b"_NET_CLIENT_LIST").contains(&a.id()));
    assert!(f.x.query_window_geometry(f.peer(a)).is_ok());
}

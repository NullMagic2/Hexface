//! Module: hexface.tests.density_resources_native
//! Purpose: Qualify the installed development SDK backing identity under queued and stale work.
//! Created: 2026-12-08
//! Architecture: Private Xvfb servers are paused to force asynchronous frame overlap. Independent
//! server readback checks that old-scale/cancelled/reparented frames cannot overwrite current pixels.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use fakes::{FakeSession, FakeX};
use hexface::gdk_window::{GdkWindowError, GdkWindowRegion};
use hexface::surface::RgbaPixel;
use hexface::x11::X11WindowGeometry;
use hexface::{GdkWindow, PixelRect, ScaleFactor};
use std::future::Future;
use std::task::{Context, Poll, Waker};
const RED: RgbaPixel = RgbaPixel::new(255, 0, 0, 255);
const GREEN: RgbaPixel = RgbaPixel::new(0, 255, 0, 255);
fn mapped(s: &FakeSession, x: i32) -> GdkWindow {
    let w = s.toplevel(x, 10, 40, 40);
    s.run(w.show()).unwrap();
    s.run(s.display.sync()).unwrap();
    w
}
fn region() -> GdkWindowRegion {
    GdkWindowRegion::new([PixelRect::new(0, 0, 40, 40).unwrap()])
}
fn green(s: &FakeSession, w: &GdkWindow) {
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    frame
        .fill(PixelRect::new(0, 0, 40, 40).unwrap(), GREEN)
        .unwrap();
    s.run(w.end_draw_frame(frame)).unwrap();
    s.run(w.sync_rendering()).unwrap();
    let image = s
        .run(w.read_image(X11WindowGeometry {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        }))
        .unwrap();
    assert_eq!(image.pixel(0, 0), Some(GREEN));
}

#[test]
fn queued_old_density_upload_is_rejected_after_backing_rebind_and_fresh_pixels_win() {
    let x = FakeX::plain();
    let s = FakeSession::open(&x);
    let w = mapped(&s, 10);
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    frame
        .fill(PixelRect::new(0, 0, 40, 40).unwrap(), RED)
        .unwrap();
    let mut upload = Box::pin(w.end_draw_frame(frame));
    x.while_paused(|| {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(upload.as_mut().poll(&mut cx), Poll::Pending));
        w.set_scale_factor(ScaleFactor::new(5, 4).unwrap()).unwrap();
    });
    assert!(matches!(
        s.run(upload),
        Err(GdkWindowError::InvalidDrawingContext)
    ));
    s.run(w.resize(32.0, 32.0)).unwrap();
    green(&s, &w);
}

#[test]
fn cancelled_inflight_frame_releases_backing_and_cannot_submit_late_red_pixels() {
    let x = FakeX::plain();
    let s = FakeSession::open(&x);
    let w = mapped(&s, 10);
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    frame
        .fill(PixelRect::new(0, 0, 40, 40).unwrap(), RED)
        .unwrap();
    let mut upload = Box::pin(w.end_draw_frame(frame));
    x.while_paused(|| {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(upload.as_mut().poll(&mut cx), Poll::Pending));
        drop(upload);
    });
    green(&s, &w);
    s.run(w.sync_rendering()).unwrap();
    green(&s, &w);
}

#[test]
fn reparent_resize_and_destroy_retire_previous_frame_authority() {
    let x = FakeX::plain();
    let s = FakeSession::open(&x);
    let w = mapped(&s, 10);
    let parent = mapped(&s, 100);
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    s.run(w.reparent(&parent, 0.0, 0.0)).unwrap();
    assert!(!frame.is_valid());
    assert!(s.run(w.end_draw_frame(frame)).is_err());
    green(&s, &w);
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    s.run(w.resize(30.0, 30.0)).unwrap();
    assert!(!frame.is_valid());
    assert!(s.run(w.end_draw_frame(frame)).is_err());
    green(&s, &w);
    let frame = s.run(w.begin_draw_frame(&region())).unwrap();
    s.run(w.destroy()).unwrap();
    assert!(!frame.is_valid());
    assert!(s.run(w.end_draw_frame(frame)).is_err());
}

#[test]
fn already_queued_native_upload_completion_cannot_regain_revoked_backing_authority() {
    let x = FakeX::plain();
    let s = FakeSession::open(&x);
    let w = mapped(&s, 10);
    s.run(w.resize(1000.0, 800.0)).unwrap();
    green(&s, &w);
    let area = PixelRect::new(0, 0, 1000, 800).unwrap();
    let frame = s
        .run(w.begin_draw_frame(&GdkWindowRegion::new([area])))
        .unwrap();
    frame.fill(area, RED).unwrap();
    let mut upload = Box::pin(w.end_draw_frame(frame));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(upload.as_mut().poll(&mut cx), Poll::Pending));
    s.run(s.display.sync()).unwrap();
    // The multi-megabyte write cannot finish in the socket while the server is stopped.
    x.while_paused(|| {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(upload.as_mut().poll(&mut cx), Poll::Pending));
        w.set_scale_factor(ScaleFactor::new(2, 1).unwrap()).unwrap();
    });
    assert!(matches!(
        s.run(upload),
        Err(GdkWindowError::InvalidDrawingContext)
    ));
    green(&s, &w);
    std::thread::sleep(std::time::Duration::from_millis(100));
    s.run(w.sync_rendering()).unwrap();
    let image = s
        .run(w.read_image(X11WindowGeometry {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        }))
        .unwrap();
    assert_eq!(image.pixel(0, 0), Some(GREEN));
}

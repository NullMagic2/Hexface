//! Module: hexface.tests.sunset_clock
//! Purpose: Verify the date of the sunset clock in several languages and its place under the time.
//! Created: 2026-12-23
//! Architecture: The place is measured in the finished raster: time and date lie in two rings
//! around one pivot, and the visible part of each ring must have the same middle.

use hexface::geometry::PixelDimensions;
use hexface::image::ImagePixels;
use hexface::local_time::{CivilDate, LocaleTime};
use hexface::scaling::ScaleFactor;
use hexface::sunset_clock::{clock_width, date_label, landscape, landscape_width, words};
use hexface_core::utils::locale::Languages;

/// The height of the design, which gives rasters in its own units.
const HEIGHT: i32 = 116;
/// The pivot of both arcs, from the right end and from the top.
const PIVOT: [f64; 2] = [12.0, 161.8];
const DATE_RING: std::ops::Range<f64> = 88.0..118.0;
const TIME_RING: std::ops::Range<f64> = 119.5..146.0;
const VISIBLE: u8 = 128;

fn label(day: u32, month: u32, languages: &str, system: &LocaleTime) -> String {
    let date = CivilDate {
        year: 2026,
        month,
        day,
    };
    date_label(date, &Languages::new(languages), system)
}

fn size(width: i32, height: i32) -> PixelDimensions {
    PixelDimensions::new(width as u32, height as u32).unwrap()
}

fn drawn(time: [u32; 2], date: &str, scale: ScaleFactor) -> ImagePixels {
    words(time, date, size(clock_width(HEIGHT), HEIGHT), scale).unwrap()
}

/// The first and the last visible angle in a ring around the pivot, in radians.
fn extent(image: &ImagePixels, scale: f64, ring: &std::ops::Range<f64>) -> [f64; 2] {
    let surface = image.surface();
    let (width, height) = (surface.dimensions().width(), surface.dimensions().height());
    let mut extent = [f64::INFINITY, f64::NEG_INFINITY];
    for y in 0..height {
        for x in 0..width {
            if surface.pixel(x, y).unwrap().alpha < VISIBLE {
                continue;
            }
            let across = (f64::from(x) + 0.5 - f64::from(width)) / scale + PIVOT[0];
            let up = PIVOT[1] - (f64::from(y) + 0.5) / scale;
            if ring.contains(&across.hypot(up)) {
                let angle = across.atan2(up);
                extent = [extent[0].min(angle), extent[1].max(angle)];
            }
        }
    }
    extent
}

#[test]
fn the_date_follows_the_first_language() {
    let mut system = LocaleTime::c_locale();
    for (languages, expected) in [
        ("pt_BR.UTF-8", "18 ago"),
        ("el_GR", "18 Αυγ"),
        ("es_ES", "18 ago"),
        ("en_GB", "18 Aug"),
        ("en_US.UTF-8", "Aug 18"),
        ("C", "Aug 18"),
        ("", "Aug 18"),
        ("fr_FR:en", "Aug 18"),
    ] {
        assert_eq!(label(18, 8, languages, &system), expected, "{languages}");
    }
    assert_eq!(label(1, 9, "es_ES", &system), "1 sept");
    for (month, expected) in [
        ("août", "18 août"),
        ("Aug.", "18 Aug"),
        ("авг", "18 авг"),
        ("8月", "8月 18"),
        // Joined letters cannot turn one by one.
        ("أغسطس", "Aug 18"),
        ("", "Aug 18"),
    ] {
        system.abbreviated_months[7] = month.into();
        assert_eq!(label(18, 8, "xx_XX:en_GB", &system), expected);
    }
}

#[test]
fn the_date_stands_in_the_middle_of_the_time() {
    const DENSITY: u32 = 4;
    // Less than a third of a pixel of the design along the arc of the date.
    const TOLERANCE: f64 = 0.003;
    let scale = ScaleFactor::new(DENSITY, 1).unwrap();
    for (time, date) in [
        ([8, 58], "Aug 18"),
        ([11, 11], "1 jan"),
        ([20, 7], "23 dez"),
        ([23, 41], "30 sept"),
        ([0, 0], "11 Ιουλ"),
        ([14, 34], "28 mai"),
    ] {
        let image = drawn(time, date, scale);
        let middle = |ring| {
            let [start, end] = extent(&image, f64::from(DENSITY), ring);
            assert!(start < end, "{time:?} {date}");
            (start + end) / 2.0
        };
        let difference = middle(&TIME_RING) - middle(&DATE_RING);
        println!("{time:?} {date}: {difference:.5}");
        assert!(
            difference.abs() < TOLERANCE,
            "{time:?} {date}: {difference}"
        );
    }
}

#[test]
fn rasters_have_the_pixels_of_the_screen_and_the_landscape_ends_at_its_right() {
    for (numerator, denominator) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
        let scale = ScaleFactor::new(numerator, denominator).unwrap();
        for height in [24, 48, 64, 96] {
            let device = |logical: i32| (logical as u32 * numerator).div_ceil(denominator);
            let image = landscape(size(landscape_width(height), height), scale).unwrap();
            let surface = image.surface();
            let (width, rows) = (surface.dimensions().width(), surface.dimensions().height());
            assert_eq!(
                [width, rows],
                [device(landscape_width(height)), device(height)]
            );
            assert_eq!(surface.pixel(0, 0).unwrap().alpha, 0);
            for row in [0, rows - 1] {
                assert_eq!(surface.pixel(width - 1, row).unwrap().alpha, u8::MAX);
            }
            assert!(clock_width(height) < landscape_width(height));
        }
    }
}

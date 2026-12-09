//! Module: hexface.tests.hexdesktop_backdrop
//! Purpose: Qualify physical color/placement/orientation contracts independently of UI layout.
//! Created: 2026-12-09
//! Architecture: Fixed geometry/pixel goldens cover source rounding, exact linear-light
//! interpolation and Exif transforms; private native fixtures separately observe publication.
use hexface::hexdesktop::backdrop::*;
use hexface::{
    color::RgbProfile,
    image::ImagePixels,
    surface::{CpuSurface, RgbaPixel},
};
#[test]
fn gradients_use_linear_light_source_axis_endpoints_and_source_opaque_alpha() {
    let black = Color::new([0.0, 0.0, 0.0, 0.0]).unwrap();
    let white = Color::new([1.0, 1.0, 1.0, 0.1]).unwrap();
    let expected = [0, 137, 188, 225];
    for (i, value) in expected.into_iter().enumerate() {
        assert_eq!(
            gradient_sample(black, white, i as u32, 4).unwrap(),
            RgbaPixel::new(value, value, value, 255)
        );
    }
    for style in [ColorStyle::Horizontal, ColorStyle::Vertical] {
        let bytes = gradient_png(style, black, white, 4, 4).unwrap();
        let image = hexface::png::decode_png_rgba(&bytes, Default::default()).unwrap();
        assert_eq!(image.pixels().len(), 4);
        assert_eq!(image.pixels()[0], RgbaPixel::BLACK);
        assert_eq!(image.pixels()[2].red, 188);
    }
    assert_eq!(
        gradient_sample(black, white, 0, 1).unwrap(),
        RgbaPixel::BLACK
    );
    assert!(gradient_sample(black, white, 1, 1).is_err());
}
#[test]
fn colors_modes_alpha_and_large_geometry_remain_admitted_and_bounded() {
    let red = Color::new([1.0, 0.0, 0.0, 0.5]).unwrap();
    assert_eq!(red.pixel(), RgbaPixel::new(255, 0, 0, 128));
    assert_eq!(ColorStyle::try_from(3).unwrap(), ColorStyle::Transparent);
    assert!(ColorStyle::try_from(99).is_err());
    assert!(Color::new([f64::NAN, 0.0, 0.0, 1.0]).is_err());
    let bytes = gradient_png(ColorStyle::Horizontal, red, red, 16384, 512).unwrap();
    assert!(bytes.len() < 300_000);
    assert!(dimensions(16384, 16384).is_err());
    assert!(dimensions(0, 1).is_err());
    assert!(
        ImageStyle::try_from(6)
            .unwrap_err()
            .to_string()
            .contains("XD10")
    );
}
#[test]
fn checked_placement_matches_fixed_source_rounding_for_all_six_modes() {
    let table = [
        (
            ImageStyle::Centered,
            [5, 3],
            [800, 600],
            Some((397, 298, 5, 3, false)),
        ),
        (
            ImageStyle::Centered,
            [7, 5],
            [4, 2],
            Some((-1, -1, 7, 5, false)),
        ),
        (
            ImageStyle::Tiled,
            [5, 3],
            [800, 600],
            Some((0, 0, 5, 3, true)),
        ),
        (
            ImageStyle::Stretched,
            [5, 3],
            [800, 600],
            Some((0, 0, 800, 600, false)),
        ),
        (
            ImageStyle::Scaled,
            [5, 3],
            [800, 600],
            Some((0, 60, 800, 480, false)),
        ),
        (
            ImageStyle::Scaled,
            [3, 5],
            [800, 600],
            Some((220, 0, 360, 600, false)),
        ),
        (
            ImageStyle::Zoomed,
            [5, 3],
            [800, 600],
            Some((-100, 0, 1000, 600, false)),
        ),
        (
            ImageStyle::Zoomed,
            [3, 5],
            [800, 600],
            Some((0, -366, 800, 1333, false)),
        ),
        (
            ImageStyle::Scaled,
            [7, 3],
            [11, 7],
            Some((0, 1, 11, 4, false)),
        ),
        (
            ImageStyle::Zoomed,
            [7, 3],
            [11, 7],
            Some((-2, 0, 16, 7, false)),
        ),
        (ImageStyle::None, [0, 0], [11, 7], None),
    ];
    for (style, source, target, expected) in table {
        let actual = Placement::solve(style, source, target)
            .unwrap()
            .map(|p| (p.x, p.y, p.width, p.height, p.tiled));
        assert_eq!(actual, expected, "{style:?}: {source:?} -> {target:?}");
    }
    let extreme = Placement::solve(ImageStyle::Zoomed, [1, 16384], [16384, 1])
        .unwrap()
        .unwrap();
    assert_eq!(extreme.height, 268_435_456);
    assert!(Placement::solve(ImageStyle::Scaled, [0, 1], [5, 5]).is_err());
}
#[test]
fn every_embedded_orientation_has_the_expected_non_square_and_square_pixels() {
    let mut surface = CpuSurface::new(dimensions(3, 2).unwrap(), RgbaPixel::TRANSPARENT).unwrap();
    for i in 0..6 {
        surface
            .set_pixel(i % 3, i / 3, RgbaPixel::new((i + 1) as u8, 0, 0, 255))
            .unwrap();
    }
    let source = ImagePixels::new(surface, RgbProfile::Srgb);
    let goldens = [
        vec![1, 2, 3, 4, 5, 6],
        vec![3, 2, 1, 6, 5, 4],
        vec![6, 5, 4, 3, 2, 1],
        vec![4, 5, 6, 1, 2, 3],
        vec![1, 4, 2, 5, 3, 6],
        vec![4, 1, 5, 2, 6, 3],
        vec![6, 3, 5, 2, 4, 1],
        vec![3, 6, 2, 5, 1, 4],
    ];
    for value in 1..=8 {
        let image = oriented(&source, value).unwrap();
        assert_eq!(
            image
                .surface()
                .pixels()
                .iter()
                .map(|p| p.red)
                .collect::<Vec<_>>(),
            goldens[value as usize - 1]
        );
        assert_eq!(
            [image.dimensions().width(), image.dimensions().height()],
            if value >= 5 { [2, 3] } else { [3, 2] }
        );
    }
    let mut surface = CpuSurface::new(dimensions(2, 2).unwrap(), RgbaPixel::TRANSPARENT).unwrap();
    for i in 0..4 {
        surface
            .set_pixel(i % 2, i / 2, RgbaPixel::new((i + 1) as u8, 0, 0, 255))
            .unwrap();
    }
    let source = ImagePixels::new(surface, RgbProfile::Srgb);
    assert_eq!(
        oriented(&source, 6)
            .unwrap()
            .surface()
            .pixels()
            .iter()
            .map(|p| p.red)
            .collect::<Vec<_>>(),
        [3, 1, 4, 2]
    );
}
#[test]
fn bounded_exif_metadata_accepts_both_byte_orders_and_rejects_bad_offsets() {
    for little in [true, false] {
        for value in 1u16..=8 {
            let short = |n: u16| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            let word = |n: u32| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            let mut tiff = if little {
                b"II".to_vec()
            } else {
                b"MM".to_vec()
            };
            tiff.extend(short(42));
            tiff.extend(word(8));
            tiff.extend(short(1));
            tiff.extend(short(0x112));
            tiff.extend(short(3));
            tiff.extend(word(1));
            tiff.extend(short(value));
            tiff.extend([0; 6]);
            let mut jpeg = vec![255, 216, 255, 225];
            jpeg.extend(((tiff.len() + 8) as u16).to_be_bytes());
            jpeg.extend(b"Exif\0\0");
            jpeg.extend(&tiff);
            jpeg.extend([255, 217]);
            assert_eq!(orientation(&jpeg).unwrap(), value);
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            png.extend((tiff.len() as u32).to_be_bytes());
            png.extend(b"eXIf");
            png.extend(&tiff);
            png.extend([0; 4]);
            assert_eq!(orientation(&png).unwrap(), value);
        }
    }
    assert!(orientation(&[255, 216, 255, 225, 255, 255, 1]).is_err());
    assert!(orientation(b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffeXIf").is_err());
}

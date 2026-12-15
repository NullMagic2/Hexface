use hextk_wayland::Geometry;
#[test]
fn wayland_geometry_scales_rounds_and_transforms_without_x11_coordinates() {
    for scale in [120, 150, 180, 210, 240] {
        for transform in 0..8 {
            let g = Geometry::new([8, 4], scale, transform, true).unwrap();
            let w = 8 * scale / 120;
            let h = 4 * scale / 120;
            assert_eq!(g.pixels, if transform % 2 == 1 { [h, w] } else { [w, h] });
            let mut points = std::collections::BTreeSet::new();
            for y in 0..h {
                for x in 0..w {
                    let p = g.buffer_point(x, y).unwrap();
                    assert!(p[0] < g.pixels[0] && p[1] < g.pixels[1]);
                    assert!(points.insert(p));
                }
            }
        }
    }
    assert_eq!(
        Geometry::new([101, 51], 150, 0, true).unwrap().pixels,
        [126, 64]
    );
    for args in [
        ([0, 1], 120, 0, true),
        ([1, 1], 0, 0, true),
        ([1, 1], 150, 0, false),
        ([1, 1], 120, 8, true),
        ([16384, 16384], 240, 0, true),
    ] {
        assert!(Geometry::new(args.0, args.1, args.2, args.3).is_err());
    }
}

#[test]
fn invalid_display_names_cannot_fall_back_to_the_default_display() {
    assert!(!hextk_wayland::probe_wayland_display(Some("invalid\0display")));
}

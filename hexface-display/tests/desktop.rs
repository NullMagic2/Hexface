use hexface_display::{
    color::{Target, WorkingImage},
    placement::{Output, contains},
    profile::working_srgb_icc,
    publish::Publisher,
    scale::OutputScaleConfig,
};
use hextk::{
    PixelRect as Rect, RgbProfile, ScaleFactor, geometry::PixelDimensions, png::encode_png_rgba,
    surface::RgbaPixel,
};
use std::io::BufRead;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn mixed_outputs_and_bottom_panel() -> Result<()> {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1), (1, 1)] {
        let scale = ScaleFactor::new(n, d)?;
        let large = Output {
            bounds: Rect::new(-3835, -210, 3835, 2021)?,
            scale,
        };
        let small = Output {
            bounds: Rect::new(0, 0, 1280, 800)?,
            scale: ScaleFactor::new(2, 1)?,
        };
        for o in [large, small] {
            let panel = o.bottom_panel(66)?;
            assert_eq!(panel.bottom(), o.bounds.bottom());
            let menu = o.start_menu(panel, panel.x(), 240, 36, 25)?;
            let v = menu.viewport;
            assert_eq!(v.bottom(), panel.y());
            assert_eq!(menu.hit(v.x(), v.y(), 0), Some(0));
            assert_eq!(
                menu.hit(v.right() - 1, panel.y() - 1, menu.scroll_limit()),
                Some(24)
            );
            assert_eq!(menu.hit(v.x(), panel.y(), 0), None);
            let area = Rect::new(
                o.bounds.x(),
                o.bounds.y(),
                o.bounds.width(),
                o.bounds.height() - panel.height(),
            )?;
            let cells = o.shortcuts(area, 4)?;
            assert!(cells.iter().all(|c| c.bottom() <= panel.y()));
            if o == small {
                assert_eq!(cells[3].y(), cells[0].y());
                assert!(cells[3].x() > cells[0].x());
            }
            let a = o.physical(Rect::new(1, 2, 95, 64)?)?;
            let b = o.physical(Rect::new(96, 2, 45, 64)?)?;
            assert_eq!(a.right(), b.x());
            assert!(!contains(a, b.x(), b.y()) && contains(b, b.x(), b.y()));
            let [x, _] = o.logical(b.x(), b.y()).unwrap();
            assert!((x - 96.).abs() < 0.51);
        }
        assert!(large.logical(0, 0).is_none());
    }
    Ok(())
}
#[test]
fn preview_and_final_use_the_same_working_pixels() -> Result<()> {
    let px = [
        RgbaPixel::new(180, 65, 35, 0),
        RgbaPixel::new(180, 65, 35, 103),
        RgbaPixel::new(180, 65, 35, 255),
    ];
    let png = encode_png_rgba(
        PixelDimensions::new(3, 1)?,
        &px,
        RgbProfile::Srgb,
        Default::default(),
    )?;
    let image = WorkingImage::decode(png.bytes())?;
    let thumb = image.preview(6, 2)?;
    let mut target = Target::default();
    assert_eq!(target.encode(&image)?.pixels(), px);
    let mut profile = working_srgb_icc();
    // Different TRC to make a doubled or skipped conversion observable.
    let curve = profile.windows(4).position(|w| w == b"para").unwrap();
    profile[curve + 12..curve + 16].copy_from_slice(&(2u32 << 16).to_be_bytes());
    target.replace(Some(&profile))?;
    let encoded = target.encode(&image)?;
    let preview = target.encode(&thumb)?;
    assert_ne!(encoded.pixels()[1].red, px[1].red);
    for (i, p) in encoded.pixels().iter().enumerate() {
        assert_eq!(p.alpha, px[i].alpha);
        assert_eq!(*p, preview.pixels()[2 * i]);
    }
    assert!(target.replace(Some(b"invalid")).is_err());
    assert_eq!(target.encode(&image)?.pixels(), encoded.pixels());
    assert!(WorkingImage::decode(b"invalid").is_err());
    assert!(image.preview(u32::MAX, u32::MAX).is_err());
    target.replace(None)?;
    assert_eq!(target.encode(&image)?.pixels(), px);
    Ok(())
}
struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[test]
fn live_scale_roundtrip() -> Result<()> {
    let mut server = Server(
        std::process::Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "3835x2021x24",
                "-noreset",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut number = String::new();
    std::io::BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut number)?;
    let mut publisher = Publisher::connect(&format!(":{}", number.trim().parse::<u16>()?))?;
    let output = publisher.outputs()?.remove(0);
    let mut prefs = OutputScaleConfig::default();
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1), (1, 1)] {
        let ratio = ScaleFactor::new(n, d)?;
        prefs.set(&output.name, Some(ratio))?;
        let parsed = OutputScaleConfig::parse(&prefs.encode()?)?;
        publisher.apply(&parsed)?;
        assert_eq!(publisher.outputs()?[0].scale, ratio);
        assert!(!publisher.apply(&parsed)?.outputs[0].changed);
    }
    prefs.set(&output.name, None)?;
    publisher.apply(&prefs)?;
    assert_eq!(publisher.outputs()?[0].scale_source, output.scale_source);
    Ok(())
}
#[test]
fn embedded_linear_pixels_are_converted_once() -> Result<()> {
    let image = WorkingImage::decode(include_bytes!(
        "../../apps/hexface/tests/fixtures/hex-desktop-linear-icc.png"
    ))?;
    let p = image.pixels()[0];
    for c in [p.red, p.green, p.blue] {
        assert!(c.abs_diff(188) <= 1, "{p:?}");
    }
    assert_eq!(p.alpha, 96);
    assert_eq!(
        Target::default().encode(&image.preview(2, 2)?)?.pixels()[0],
        p
    );
    assert!(
        WorkingImage::decode(include_bytes!(
            "../../apps/hexface/tests/fixtures/hex-desktop-unsupported-icc.png"
        ))
        .is_err()
    );
    Ok(())
}

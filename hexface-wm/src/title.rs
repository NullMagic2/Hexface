//! Shape and rasterize titles using the installed font map at the output scale.
use hextk::{
    ProfiledColor, RgbProfile, ScaleFactor,
    font_chooser::FontMap,
    geometry::PixelDimensions,
    surface::RgbaPixel,
    text_layout::{ItemizedTextLine, ItemizedTextLineOptions},
    text_run::{MissingGlyphPolicy, TextShapingConfig},
    vector_path::PathPoint,
    vector_render::{VectorCoverage, VectorScene},
};
pub struct Title {
    pub width: u16,
    pub height: u16,
    pub x: i16,
    pub y: i16,
    pub data: Vec<u8>,
}
pub fn render(
    fonts: &FontMap,
    text: &str,
    width: u32,
    height: u32,
    cell: u32,
    scale: ScaleFactor,
    active: bool,
) -> Result<Option<Title>, Box<dyn std::error::Error>> {
    let limit = width.saturating_sub(3 * cell + 12).min(8192);
    if text.is_empty() || limit < 10 || height == 0 {
        return Ok(None);
    }
    let desc = hextk::text_attributes::TextFontDescription {
        family: Some("Sans".into()),
        ..Default::default()
    };
    let mut options = ItemizedTextLineOptions::new(
        PathPoint::new(0.0, 0.0)?,
        14. * f64::from(scale.numerator()) / f64::from(scale.denominator()),
    );
    options.missing_glyphs = MissingGlyphPolicy::Notdef;
    options.width = Some(f64::from(limit));
    let line = ItemizedTextLine::from_text(
        fonts,
        &desc,
        text,
        options,
        &TextShapingConfig::new(*b"Latn"),
    )?;
    let w = (line.width().ceil() as u32).clamp(1, limit);
    let h = (line.height().ceil() as u32).clamp(1, height);
    let x = ((width - w) / 2).min(width - 3 * cell - 6 - w);
    let y = (height - h) / 2;
    let fills = line.vector_fills(
        Default::default(),
        ProfiledColor::from_pixel(RgbaPixel::WHITE, RgbProfile::Srgb),
    )?;
    let bg = if active {
        RgbaPixel::new(41, 69, 100, 255)
    } else {
        RgbaPixel::new(86, 90, 98, 255)
    };
    let scene = VectorScene::prepare(
        PixelDimensions::new(w, h)?,
        bg,
        RgbProfile::Srgb,
        VectorCoverage::FourSamples,
        &fills,
    )?;
    let image = hextk::render_vector_cpu(&scene)?;
    let data = image
        .pixels()
        .iter()
        .flat_map(|p| [p.blue, p.green, p.red, 0])
        .collect();
    Ok(Some(Title {
        width: w as u16,
        height: h as u16,
        x: x as i16,
        y: y as i16,
        data,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn centered_at_fractional_scale() {
        let fonts = hextk::system_fonts::default_font_map();
        for (n, d) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
            let scale = ScaleFactor::new(n, d).unwrap();
            let h = scale.snap_edge(30).unwrap() as u32;
            let title = render(&fonts, "Máquina – Hexface", 801, h, h, scale, true)
                .unwrap()
                .unwrap();
            assert!((2 * i32::from(title.x) + i32::from(title.width) - 801).abs() <= 1);
            assert!((2 * i32::from(title.y) + i32::from(title.height) - h as i32).abs() <= 1);
            assert!(title.data.chunks_exact(4).any(|p| p[2] > 120));
        }
    }
}

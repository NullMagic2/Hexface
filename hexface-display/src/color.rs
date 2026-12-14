//! Normalize the source once. Preview and final output both read straight
//! working-space pixels. Device-encoded pixels cannot be passed back as a frame.
use hextk::{
    ProfiledColor, RgbProfile,
    icc::IccProfile,
    png::{PngDecodeOptions, decode_png_rgba},
    surface::RgbaPixel,
};
use std::{io, sync::Arc};
#[derive(Clone)]
pub struct WorkingImage {
    pub width: u32,
    pub height: u32,
    pixels: Vec<RgbaPixel>,
}
pub struct EncodedImage(Vec<RgbaPixel>);
impl EncodedImage {
    pub fn pixels(&self) -> &[RgbaPixel] {
        &self.0
    }
}
pub fn normalize(p: RgbaPixel, icc: &IccProfile) -> io::Result<RgbaPixel> {
    let result = icc
        .to_color(
            [p.red, p.green, p.blue].map(|n| f64::from(n) / 255.),
            f64::from(p.alpha) / 255.,
            RgbProfile::Srgb,
        )
        .map_err(io::Error::other)?
        .color
        .to_pixel();
    Ok(RgbaPixel::new(
        result.red,
        result.green,
        result.blue,
        p.alpha,
    ))
}
pub fn device_rgb(p: RgbaPixel, source: RgbProfile, icc: &IccProfile) -> io::Result<[u8; 3]> {
    let c = icc
        .from_color(ProfiledColor::from_pixel(p, source))
        .map_err(io::Error::other)?;
    Ok(c.channels.map(|n| (n.clamp(0., 1.) * 255.).round() as u8))
}
#[derive(Clone, Default)]
pub struct Target(Option<Arc<IccProfile>>);
impl Target {
    pub fn from_profile(profile: Option<Arc<IccProfile>>) -> Self {
        Self(profile)
    }
    pub fn replace(&mut self, bytes: Option<&[u8]>) -> io::Result<()> {
        let parsed = bytes
            .map(IccProfile::parse)
            .transpose()
            .map_err(io::Error::other)?;
        self.0 = parsed.map(Arc::new);
        Ok(())
    }
    pub fn pixel(&self, p: RgbaPixel) -> io::Result<RgbaPixel> {
        let Some(profile) = self.0.as_ref() else {
            return Ok(p);
        };
        let [r, g, b] = device_rgb(p, RgbProfile::Srgb, profile)?;
        Ok(RgbaPixel::new(r, g, b, p.alpha))
    }
    pub fn encode(&self, image: &WorkingImage) -> io::Result<EncodedImage> {
        if let Some(profile) = &self.0 {
            profile
                .admit_inverse_work(image.pixels.len() as u64)
                .map_err(io::Error::other)?;
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(image.pixels.len())
            .map_err(io::Error::other)?;
        for p in &image.pixels {
            pixels.push(self.pixel(*p)?);
        }
        Ok(EncodedImage(pixels))
    }
}
impl WorkingImage {
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let decoded = decode_png_rgba(
            bytes,
            PngDecodeOptions {
                unmarked_profile: Some(RgbProfile::Srgb),
                ..Default::default()
            },
        )
        .map_err(io::Error::other)?;
        let dimensions = decoded.dimensions();
        // HexTk converts iCCP pixels to sRGB during scanline reconstruction.
        // embedded_icc() describes the original input, not the returned pixels.
        let pixels = decoded.into_pixels();
        Ok(Self {
            width: dimensions.width(),
            height: dimensions.height(),
            pixels,
        })
    }
    pub fn pixels(&self) -> &[RgbaPixel] {
        &self.pixels
    }
    pub fn preview(&self, width: u32, height: u32) -> io::Result<Self> {
        let count = u64::from(width) * u64::from(height);
        if count == 0 || count > 16_777_216 {
            return Err(io::Error::other("Invalid preview size"));
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count as usize)
            .map_err(io::Error::other)?;
        for y in 0..height {
            let row = u64::from(y) * u64::from(self.height) / u64::from(height);
            for x in 0..width {
                let col = u64::from(x) * u64::from(self.width) / u64::from(width);
                pixels.push(self.pixels[(row * u64::from(self.width) + col) as usize]);
            }
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

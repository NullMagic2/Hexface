//! Module: hexface.snappy.image_export
//! Purpose: Encode pictures as PNG, JPEG, BMP or GIF for files, the clipboard and the portal.
//! Created: 2026-12-22
//! Architecture: Workers receive immutable pixels and return the exact bytes that are saved.
//! JPEG uses the toolkit's encoder; FFmpeg compresses the other formats.
use crate::capture::Picture;
use hextk::{geometry::PixelDimensions, jpeg::encode_jpeg, surface::RgbaPixel};
use std::{
    io::Write,
    process::{Command, Stdio},
};

pub type Result<T> = std::result::Result<T, String>;

const JPEG_HIGH: u8 = 90;
const JPEG_SMALL: u8 = 70;
/// One palette made for this picture, so few colours are lost.
const GIF_PALETTE: &str =
    "split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=dither=sierra2_4a";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    SmallJpeg,
    Bmp,
    Gif,
}

impl Format {
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::SmallJpeg, Self::Bmp, Self::Gif];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg | Self::SmallJpeg => "jpg",
            Self::Bmp => "bmp",
            Self::Gif => "gif",
        }
    }
}

pub fn encode(picture: &Picture, format: Format) -> Result<Vec<u8>> {
    match format {
        Format::Jpeg => jpeg(picture, JPEG_HIGH),
        Format::SmallJpeg => jpeg(picture, JPEG_SMALL),
        Format::Png => ffmpeg(picture, &["-c:v", "png", "-pix_fmt", "rgb24"]),
        Format::Bmp => ffmpeg(picture, &["-c:v", "bmp", "-pix_fmt", "bgr24"]),
        Format::Gif => ffmpeg(picture, &["-filter_complex", GIF_PALETTE, "-c:v", "gif"]),
    }
}

fn jpeg(picture: &Picture, quality: u8) -> Result<Vec<u8>> {
    let size = PixelDimensions::new(picture.width, picture.height).map_err(|e| e.to_string())?;
    let pixels: Vec<RgbaPixel> = picture
        .rgba
        .chunks_exact(4)
        .map(|p| RgbaPixel {
            red: p[0],
            green: p[1],
            blue: p[2],
            alpha: p[3],
        })
        .collect();
    encode_jpeg(size, &pixels, quality).map_err(|e| e.to_string())
}

/// Sends the raw pixels through FFmpeg. A thread writes them, since FFmpeg answers meanwhile.
fn ffmpeg(picture: &Picture, encoder: &[&str]) -> Result<Vec<u8>> {
    let size = format!("{}x{}", picture.width, picture.height);
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "rawvideo"])
        .args(["-pix_fmt", "rgba", "-video_size", &size, "-i", "pipe:0"])
        .args(encoder)
        .args(["-frames:v", "1", "-f", "image2pipe", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot start ffmpeg: {e}"))?;
    let input = child.stdin.take();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || input.map(|mut input| input.write_all(&picture.rgba)));
        child.wait_with_output()
    })
    .map_err(|e| e.to_string())?;
    if output.status.success() && !output.stdout.is_empty() {
        return Ok(output.stdout);
    }
    Err(format!(
        "Cannot save capture: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

//! Visible-only thumbnails. Requests carry raw paths, revision and physical size.
use super::*;
use hextk::{
    color::{ProfiledColor, RgbProfile},
    geometry::PixelDimensions,
    image::{ImagePixels, decode_image_bytes},
    png::PngDecodeOptions,
    surface::{CpuSurface, RgbaPixel},
};
use std::{io::Read, os::unix::fs::OpenOptionsExt};
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub path: PathBuf,
    pub identity: (u64, u64),
    pub size: u64,
    pub modified: SystemTime,
    pub edge: u32,
}
impl Key {
    pub fn for_row(dir: &Path, e: &Entry, edge: u32) -> Option<Self> {
        if e.directory || e.link || e.size? > hextk::png::MAX_PNG_BYTES as u64 {
            return None;
        }
        let path = dir.join(&e.name);
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "xpm" | "svg" => (),
            _ => return None,
        }
        Some(Self {
            path,
            identity: e.identity?,
            size: e.size?,
            modified: e.modified?,
            edge: edge.clamp(1, 1024),
        })
    }
    fn matches(&self, m: &fs::Metadata) -> bool {
        m.is_file()
            && (m.dev(), m.ino()) == self.identity
            && m.len() == self.size
            && m.modified().ok() == Some(self.modified)
    }
    pub fn for_target(item: &crate::jobs::Target, edge: u32) -> Option<Self> {
        item.check().ok()?;
        let path = &item.path;
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let key = Self::for_row(
            path.parent()?,
            &Entry {
                identity: Some((item.stamp.dev, item.stamp.ino)),
                name: path.file_name()?.into(),
                directory: false,
                link: false,
                size: Some(meta.len()),
                modified: meta.modified().ok(),
                hidden: false,
            },
            edge,
        )?;
        item.check().ok()?;
        Some(key)
    }
    pub fn current(&self) -> bool {
        self.path.symlink_metadata().is_ok_and(|m| self.matches(&m))
    }
    fn original(&self) -> Option<Arc<ImagePixels>> {
        let f = fs::File::options()
            .read(true)
            .custom_flags(0x20000 | 0x800)
            .open(&self.path)
            .ok()?;
        if !self.matches(&f.metadata().ok()?) {
            return None;
        }
        let mut bytes = vec![];
        f.take(self.size + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 != self.size {
            return None;
        }
        let opts = PngDecodeOptions {
            unmarked_profile: Some(RgbProfile::Srgb),
            ..Default::default()
        };
        Some(decode_image_bytes(&bytes, opts).ok()?.first_frame())
    }
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        let image = self.original()?;
        Some((image.dimensions().width(), image.dimensions().height()))
    }
    pub fn decode(&self) -> Option<Arc<ImagePixels>> {
        let image = self.original()?;
        let (w, h) = (image.dimensions().width(), image.dimensions().height());
        let n = self.edge.clamp(1, 1024);
        let side = u64::from(w.max(h));
        let extent = |v: u32| ((u64::from(v) * u64::from(n) + side / 2) / side).max(1) as u32;
        let (width, height) = (extent(w), extent(h));
        // Sample across each source footprint with bounded work even for
        // large photos. Accumulate premultiplied color to avoid dark edges.
        let samples = w.max(h).div_ceil(n).clamp(1, 4);
        let coordinate = |pos: u32, i: u32, src: u32, dst: u32| {
            ((u64::from(2 * (pos * samples + i) + 1) * u64::from(src))
                / u64::from(2 * dst * samples)) as u32
        };
        let mut surface =
            CpuSurface::new(PixelDimensions::new(n, n).ok()?, RgbaPixel::TRANSPARENT).ok()?;
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0u32; 4];
                for j in 0..samples {
                    for i in 0..samples {
                        let px = image
                            .surface()
                            .pixel(coordinate(x, i, w, width), coordinate(y, j, h, height))?;
                        let alpha = u32::from(px.alpha);
                        sum[0] += u32::from(px.red) * alpha;
                        sum[1] += u32::from(px.green) * alpha;
                        sum[2] += u32::from(px.blue) * alpha;
                        sum[3] += alpha;
                    }
                }
                if sum[3] == 0 {
                    continue;
                }
                let channel = |v: u32| ((v + sum[3] / 2) / sum[3]) as u8;
                let count = samples * samples;
                let pixel = RgbaPixel::new(
                    channel(sum[0]),
                    channel(sum[1]),
                    channel(sum[2]),
                    ((sum[3] + count / 2) / count) as u8,
                );
                let color = ProfiledColor::from_pixel(pixel, image.profile())
                    .convert(RgbProfile::Srgb)
                    .color
                    .to_pixel();
                surface
                    .set_pixel(x + (n - width) / 2, y + (n - height) / 2, color)
                    .ok()?;
            }
        }
        self.current()
            .then(|| Arc::new(ImagePixels::new(surface, RgbProfile::Srgb)))
    }
}

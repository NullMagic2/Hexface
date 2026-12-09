//! Module: hexface.window_decoration
//! Purpose: Discover bounded Xfwm theme assets and composite native-density decoration parts.
//! Created: 2026-12-07
//! Architecture: Hexface owns theme selection and layout; installed SDK Rust image decoders and
//! pixels supply PNG/XPM assets. Missing parts retain native controls, and invalid themes are
//! diagnosed without publishing a partially decoded replacement.
use crate::geometry::PixelRect;
use crate::surface::{CpuSurface, RgbaPixel};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
const MAX_ASSET_BYTES: u64 = 1024 * 1024;
const MAX_THEME_BYTES: u64 = 32 * MAX_ASSET_BYTES;
const MAX_PART_EDGE: u32 = 1024;
const MAX_RESOURCE_NAME: usize = 255;
const PARTS: &[&str] = &[
    "title-1",
    "title-2",
    "title-3",
    "title-4",
    "title-5",
    "left",
    "right",
    "bottom",
    "top-left",
    "top-right",
    "bottom-left",
    "bottom-right",
    "menu",
    "hide",
    "maximize",
    "maximize-toggled",
    "close",
    "shade",
    "shade-toggled",
    "stick",
    "stick-toggled",
];
#[derive(Default)]
pub struct DecorationTheme {
    pub path: Option<PathBuf>,
    pub revision: u64,
    pub active_text: Option<RgbaPixel>,
    pub inactive_text: Option<RgbaPixel>,
    assets: BTreeMap<String, CpuSurface>,
}
impl DecorationTheme {
    pub fn roots() -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".themes"));
        }
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
        if let Some(path) = data.filter(|p| p.is_absolute()) {
            roots.push(path.join("themes"));
        }
        let system = std::env::var_os("XDG_DATA_DIRS")
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        roots.extend(
            std::env::split_paths(&system)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("themes")),
        );
        roots
    }

    pub fn load(name: &str, roots: &[PathBuf]) -> io::Result<Self> {
        if name.is_empty()
            || name.len() > MAX_RESOURCE_NAME
            || matches!(name, "." | "..")
            || name.contains(['/', '\\', '\0'])
        {
            return Err(io::Error::other("Invalid decoration theme name"));
        }
        let Some(path) = roots
            .iter()
            .map(|r| r.join(name).join("xfwm4"))
            .find(|p| p.is_dir())
        else {
            if name == "Default" {
                return Ok(Self::default());
            }
            return Err(io::Error::other(
                "WM theme is not installed; native theme retained",
            ));
        };
        let mut this = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        let mut total = 0;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        for part in PARTS {
            for state in ["active", "inactive", "pressed", "prelight"] {
                let key = format!("{part}-{state}");
                let asset = ["png", "xpm"]
                    .into_iter()
                    .map(|e| path.join(format!("{key}.{e}")))
                    .find(|p| p.exists());
                if let Some(asset) = asset {
                    let bytes = read(&asset, &mut total)?;
                    key.hash(&mut hash);
                    bytes.hash(&mut hash);
                    let options = crate::png::PngDecodeOptions {
                        max_bytes: MAX_ASSET_BYTES as usize,
                        max_decoded_bytes: MAX_ASSET_BYTES as usize,
                        ..crate::png::PngDecodeOptions::pixbuf()
                    };
                    let image = crate::image::load_image_file_pixels(&asset, options)
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    let dimensions = image.dimensions();
                    if dimensions.width() > MAX_PART_EDGE || dimensions.height() > MAX_PART_EDGE {
                        return Err(io::Error::other("WM theme part dimensions exceeded"));
                    }
                    this.assets.insert(key, image.surface().clone());
                }
            }
        }
        let rc = path.join("themerc");
        if rc.exists() {
            let bytes = read(&rc, &mut total)?;
            bytes.hash(&mut hash);
            for line in String::from_utf8(bytes).map_err(io::Error::other)?.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    match key.trim() {
                        "active_text_color" => this.active_text = color(value.trim()),
                        "inactive_text_color" => this.inactive_text = color(value.trim()),
                        _ => (),
                    }
                }
            }
        }
        this.revision = hash.finish();
        Ok(this)
    }

    pub fn overlay(
        &self,
        target: &mut CpuSurface,
        part: &str,
        active: bool,
        toggled: bool,
        destination: PixelRect,
    ) -> bool {
        if destination.is_empty() {
            return false;
        }
        let state = if active { "active" } else { "inactive" };
        let key = if toggled {
            format!("{part}-toggled-{state}")
        } else {
            format!("{part}-{state}")
        };
        let Some(source) = self
            .assets
            .get(&key)
            .or_else(|| self.assets.get(&format!("{part}-{state}")))
        else {
            return false;
        };
        composite(target, source, destination)
    }

    pub fn overlay_button(
        &self,
        target: &mut CpuSurface,
        part: &str,
        active: bool,
        toggled: bool,
        pressed: bool,
        hovered: bool,
        destination: PixelRect,
    ) -> bool {
        if pressed || hovered {
            let state = if pressed { "pressed" } else { "prelight" };
            let key = if toggled {
                format!("{part}-toggled-{state}")
            } else {
                format!("{part}-{state}")
            };
            if let Some(source) = self.assets.get(&key) {
                if !destination.is_empty() {
                    return composite(target, source, destination);
                }
            }
        }
        self.overlay(target, part, active, toggled, destination)
    }
}

fn composite(target: &mut CpuSurface, source: &CpuSurface, destination: PixelRect) -> bool {
    let d = source.dimensions();
    let Some(clipped) = destination.intersection(target.dimensions().bounds()) else {
        return true;
    };
    for y in clipped.y()..clipped.bottom() {
        for x in clipped.x()..clipped.right() {
            let sx = ((x - destination.x()) as u64 * u64::from(d.width())
                / u64::from(destination.width())) as u32;
            let sy = ((y - destination.y()) as u64 * u64::from(d.height())
                / u64::from(destination.height())) as u32;
            if let (Some(pixel), Some(old)) =
                (source.pixel(sx, sy), target.pixel(x as u32, y as u32))
            {
                let _ = target.set_pixel(x as u32, y as u32, pixel.source_over(old));
            }
        }
    }
    true
}
fn read(path: &Path, total: &mut u64) -> io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_ASSET_BYTES {
        return Err(io::Error::other(
            "WM theme asset must be a bounded regular file",
        ));
    }
    *total += meta.len();
    if *total > MAX_THEME_BYTES {
        return Err(io::Error::other("WM theme size limit"));
    }
    let bytes = std::fs::read(path)?;
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(io::Error::other("WM asset changed beyond bound"));
    }
    Ok(bytes)
}
fn color(value: &str) -> Option<RgbaPixel> {
    let s = value.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(s, 16).ok()?;
    Some(RgbaPixel::new(
        (n >> 16) as u8,
        (n >> 8) as u8,
        n as u8,
        u8::MAX,
    ))
}

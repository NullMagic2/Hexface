//! Load only the configured background, never a capture of the unlocked session.
//! File access and image decoding run independently of the lock handshake.
use super::*;
use hextk::{image::ImagePixels, png::PngDecodeOptions};
use std::{path::Path, sync::Arc};

#[derive(Default)]
pub(super) struct Artwork {
    pub avatar: Option<Arc<ImagePixels>>,
    pub wallpaper: Option<Arc<ImagePixels>>,
    pub labels: BTreeMap<String, String>,
}

fn desktop() -> Option<Arc<ImagePixels>> {
    use hexface_core::config::{XfconfChannel, XfconfValue as V};
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    let mut channel = XfconfChannel::connect_address(&address, "xfce4-desktop").ok()?;
    channel.refresh().ok()?;
    let props = channel.cached_properties();
    let mut paths = props.iter().filter_map(|(key, value)| {
        let prefix = key
            .strip_prefix("/backdrop/")?
            .strip_suffix("/last-image")?;
        let V::String(path) = value else { return None };
        if matches!(
            props.get(&format!("/backdrop/{prefix}/image-style")),
            Some(V::I32(0) | V::U32(0))
        ) || path.is_empty()
        {
            return None;
        }
        Some(path)
    });
    let path = paths.next()?;
    if paths.any(|other| other != path) {
        return None;
    }
    visual::decode(Path::new(path))
}

pub(super) fn verano() -> Option<Arc<ImagePixels>> {
    let bytes: &[u8] = match std::env::var("HEXFACE_VERANO")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "brisa" => include_bytes!("../../../../../apps/hexface/assets/verano/brisa.png"),
        "mango" => include_bytes!("../../../../../apps/hexface/assets/verano/mango.png"),
        _ => include_bytes!("../../../../../apps/hexface/assets/verano/ocaso.png"),
    };
    ImagePixels::from_png(bytes, PngDecodeOptions::pixbuf())
        .ok()
        .map(Arc::new)
}

impl Artwork {
    pub fn load(login: &str) -> Self {
        let avatar = (!login.contains('/') && !login.is_empty())
            .then(|| visual::decode(&Path::new("/var/lib/AccountsService/icons").join(login)))
            .flatten()
            .or_else(|| visual::decode(&Path::new(&std::env::var_os("HOME")?).join(".face")));
        Self {
            avatar,
            wallpaper: desktop().or_else(verano),
            labels: keyboard::keyway_labels().unwrap_or_default(),
        }
    }
}

// Blend packed RGB with a weight in 0..=256. Both result and background are opaque.
pub(super) fn mix(a: u32, b: u32, t: u32) -> u32 {
    let pair = |mask: u32| (((a & mask) * (256 - t) + (b & mask) * t) >> 8) & mask;
    0xff000000u32 | pair(0xff00ff) | pair(0xff00)
}

pub(super) fn frost(image: Option<&ImagePixels>, width: u32, height: u32) -> Vec<u32> {
    let mut out = vec![0xff241d42; (width * height) as usize];
    let Some(image) = image else { return out };
    // Blur at a small, bounded resolution, then interpolate once per output size.
    let w = (192 * width / width.max(height)).max(2);
    let h = (192 * height / width.max(height)).max(2);
    let mut pixels = vec![0xff241d42; (w * h) as usize];
    visual::blit(&mut pixels, w, image, [0, 0, w, h], true);
    for pass in 0..2 {
        let src = pixels.clone();
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 3];
                let mut n = 0;
                for j in y.saturating_sub(2)..=(y + 2).min(h - 1) {
                    for i in x.saturating_sub(2)..=(x + 2).min(w - 1) {
                        let p = src[(j * w + i) as usize];
                        for (ch, shift) in sum.iter_mut().zip([16, 8, 0]) {
                            *ch += (p >> shift) & 255;
                        }
                        n += 1;
                    }
                }
                let rgb = (sum[0] / n) << 16 | (sum[1] / n) << 8 | sum[2] / n;
                pixels[(y * w + x) as usize] = if pass == 0 {
                    rgb
                } else {
                    mix(rgb, 0x1b1335, 109 + 35 * y / h)
                };
            }
        }
    }
    let coords = |i: u32, size: u32, steps: u32| {
        let f = i * 256 * (steps - 1) / size;
        ((f / 256) as usize, f % 256)
    };
    let columns: Vec<_> = (0..width).map(|x| coords(x, width, w)).collect();
    let mut line = vec![0; w as usize];
    for (y, row) in out.chunks_exact_mut(width as usize).enumerate() {
        let (j, t) = coords(y as u32, height, h);
        for (x, p) in line.iter_mut().enumerate() {
            let k = j * w as usize + x;
            *p = mix(pixels[k], pixels[k + w as usize], t);
        }
        for (p, &(x, t)) in row.iter_mut().zip(&columns) {
            *p = mix(line[x], line[x + 1], t);
        }
    }
    out
}

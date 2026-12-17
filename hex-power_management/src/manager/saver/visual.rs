//! Shared, bounded renderers for the native saver and the preferences preview.
//! Neither engine interprets command lines from the settings database.
use super::*;
use XfconfValue as V;
use hextk::{
    color::{ProfiledColor, RgbProfile},
    image::{ImagePixels, decode_image_bytes},
    png::PngDecodeOptions,
};
use std::{
    env, fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

pub const FLOATERS: &str = "hexface-floaters";
pub const SLIDESHOW: &str = "hexface-slideshow";
pub const SQUARES: &str = "hexface-popsquares";
pub const BUILTINS: [&str; 3] = [SQUARES, FLOATERS, SLIDESHOW];
pub const IMAGE: &str = "/screensavers/floaters/image";
pub const COUNT: &str = "/screensavers/floaters/count";
pub const SPEED: &str = "/screensavers/floaters/speed";
pub const FOLDER: &str = "/screensavers/slideshow/folder";
pub const INTERVAL: &str = "/screensavers/slideshow/interval";
pub const SHUFFLE: &str = "/screensavers/slideshow/shuffle";
pub const FILL: &str = "/screensavers/slideshow/fill";
pub const KEYS: [&str; 7] = [IMAGE, COUNT, SPEED, FOLDER, INTERVAL, SHUFFLE, FILL];

pub fn valid(key: &str, value: &V) -> bool {
    match (key, value) {
        (IMAGE | FOLDER, V::String(s)) => {
            s.len() <= 4096
                && !s.chars().any(char::is_control)
                && (s.is_empty() || Path::new(s).is_absolute())
        }
        (SHUFFLE | FILL, V::Bool(_)) => true,
        (COUNT | SPEED | INTERVAL, V::I32(_) | V::U32(_)) => {
            let n = super::super::preferences::uint(Some(value), 0);
            (1..=match key {
                COUNT => 32,
                SPEED => 10,
                _ => 3600,
            })
                .contains(&n)
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    image: String,
    folder: String,
    count: u32,
    speed: u32,
    seconds: u32,
    shuffle: bool,
    fill: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self::read(&BTreeMap::new())
    }
}
impl Options {
    pub fn read(values: &BTreeMap<String, V>) -> Self {
        let get = |key: &str| values.get(key).filter(|v| valid(key, v));
        let path = |key: &str| match get(key) {
            Some(V::String(s)) => s.clone(),
            _ => String::new(),
        };
        let num = |k, d| super::super::preferences::uint(get(k), d);
        Self {
            image: path(IMAGE),
            folder: path(FOLDER),
            count: num(COUNT, 5),
            speed: num(SPEED, 3),
            seconds: num(INTERVAL, 10),
            shuffle: matches!(get(SHUFFLE), Some(V::Bool(true))),
            fill: matches!(get(FILL), Some(V::Bool(true))),
        }
    }
    // The private renderer receives only the relevant, validated options.
    pub fn export(&self, c: &mut Command, name: &str) {
        if name == FLOATERS {
            c.env("HEXFACE_FLOAT_IMAGE", &self.image)
                .env("HEXFACE_FLOAT_COUNT", self.count.to_string())
                .env("HEXFACE_FLOAT_SPEED", self.speed.to_string());
        } else if name == SLIDESHOW {
            c.env("HEXFACE_SLIDES_FOLDER", &self.folder)
                .env("HEXFACE_SLIDES_INTERVAL", self.seconds.to_string())
                .env("HEXFACE_SLIDES_SHUFFLE", self.shuffle.to_string())
                .env("HEXFACE_SLIDES_FILL", self.fill.to_string());
        }
    }
    pub(super) fn environment() -> Self {
        let mut map = BTreeMap::new();
        for (k, var) in [
            (IMAGE, "HEXFACE_FLOAT_IMAGE"),
            (COUNT, "HEXFACE_FLOAT_COUNT"),
            (SPEED, "HEXFACE_FLOAT_SPEED"),
            (FOLDER, "HEXFACE_SLIDES_FOLDER"),
            (INTERVAL, "HEXFACE_SLIDES_INTERVAL"),
            (SHUFFLE, "HEXFACE_SLIDES_SHUFFLE"),
            (FILL, "HEXFACE_SLIDES_FILL"),
        ] {
            if let Ok(v) = env::var(var) {
                let val = match k {
                    IMAGE | FOLDER => V::String(v),
                    FILL | SHUFFLE => V::Bool(v == "true"),
                    _ => V::U32(v.parse().unwrap_or_default()),
                };
                map.insert(k.into(), val);
            }
        }
        Self::read(&map)
    }
}
const MAX_FILE: u64 = hextk::png::MAX_PNG_BYTES as u64;
pub(super) fn decode(path: &Path) -> Option<Arc<ImagePixels>> {
    if !path.is_absolute() || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    // O_NOFOLLOW and O_NONBLOCK also cover a replacement between stat and open.
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x20000 | 0x800)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE
        || !(bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[255, 216, 255]))
    {
        return None;
    }
    let limits = PngDecodeOptions {
        unmarked_profile: Some(RgbProfile::Srgb),
        ..PngDecodeOptions::default()
    };
    decode_image_bytes(&bytes, limits)
        .ok()
        .map(|v| v.first_frame())
}
type Picture = Option<Arc<ImagePixels>>;
struct Loader {
    cancel: Arc<AtomicBool>,
    request: mpsc::SyncSender<()>,
    result: mpsc::Receiver<Picture>,
}
impl Drop for Loader {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
static LOADERS: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        LOADERS.fetch_sub(1, Ordering::Relaxed);
    }
}
impl Loader {
    fn new(path: PathBuf, slides: bool, shuffle: bool) -> io::Result<Self> {
        if LOADERS.fetch_add(1, Ordering::Relaxed) >= 4 {
            LOADERS.fetch_sub(1, Ordering::Relaxed);
            return Err(other("Image workers busy"));
        }
        let slot = Slot;
        let (request, incoming) = mpsc::sync_channel(1);
        let (send, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("saver-image".into())
            .spawn(move || {
                let _slot = slot;
                let mut last = PathBuf::new();
                let mut seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64;
                while incoming.recv().is_ok() && !stop.load(Ordering::Acquire) {
                    let mut files = if !slides {
                        vec![path.clone()]
                    } else {
                        fs::read_dir(&path)
                            .into_iter()
                            .flatten()
                            .take(2048)
                            .flatten()
                            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                            .map(|e| e.path())
                            .filter(|p| {
                                p.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                                    matches!(
                                        s.to_ascii_lowercase().as_str(),
                                        "jpg" | "png" | "jpeg"
                                    )
                                })
                            })
                            .collect()
                    };
                    files.sort();
                    if !files.is_empty() {
                        if shuffle {
                            for i in (1..files.len()).rev() {
                                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                                files.swap(i, (seed >> 24) as usize % (i + 1))
                            }
                            if files[0] == last && files.len() > 1 {
                                files.swap(0, 1)
                            }
                        } else {
                            let start = files.partition_point(|p| p <= &last);
                            files.rotate_left(start);
                        }
                    }
                    let mut next = None;
                    for p in files {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                        if let Some(image) = decode(&p) {
                            last = p;
                            next = Some(image);
                            break;
                        }
                    }
                    if send.send(next).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            cancel,
            request,
            result,
        })
    }
}

pub struct Visual {
    name: &'static str,
    options: Options,
    loader: Option<Loader>,
    picture: Picture,
    began: Instant,
    next: Instant,
    pending: bool,
    revision: u64,
}
impl Visual {
    pub fn new(name: &str, options: Options) -> io::Result<Self> {
        let name = BUILTINS
            .into_iter()
            .find(|s| *s == name)
            .ok_or_else(|| invalid("Unknown native theme"))?;
        let loader = match name {
            FLOATERS if !options.image.is_empty() => {
                Some(Loader::new(options.image.clone().into(), false, false)?)
            }
            SLIDESHOW => {
                let folder = if options.folder.is_empty() {
                    env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_default()
                        .join("Pictures")
                } else {
                    options.folder.clone().into()
                };
                if !folder.is_absolute() {
                    return Err(other("Missing pictures folder"));
                }
                Some(Loader::new(folder, true, options.shuffle)?)
            }
            _ => None,
        };
        let began = Instant::now();
        Ok(Self {
            name,
            options,
            loader,
            picture: None,
            began,
            next: began,
            pending: false,
            revision: 0,
        })
    }
    pub fn name(&self) -> &str {
        self.name
    }
    pub fn advance(&mut self) -> u64 {
        if let Some(loader) = &self.loader {
            if !self.pending && Instant::now() >= self.next {
                self.pending = loader.request.try_send(()).is_ok()
            }
            if let Ok(image) = loader.result.try_recv() {
                self.picture = image;
                self.pending = false;
                self.next = Instant::now() + Duration::from_secs(self.options.seconds as u64);
                self.revision += 1;
                if self.name == FLOATERS {
                    self.loader = None
                }
            }
        }
        if self.name == SLIDESHOW {
            self.revision
        } else {
            (self.began.elapsed().as_millis() / 80) as u64
        }
    }
    pub fn frame(&self, w: u32, h: u32) -> io::Result<Vec<u32>> {
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 33554432 {
            return Err(invalid("theme dimensions"));
        }
        let mut pixels = vec![0xff000000; (w * h) as usize];
        let elapsed = self.began.elapsed().as_secs_f64();
        match self.name {
            SQUARES => {
                let phase = ((elapsed * 10.) as u32) % 100;
                for (i, p) in pixels.iter_mut().enumerate() {
                    let n = i as u32;
                    *p = surface::square_color(n % w * 10 / w + n / w * 10 / h * 10, phase)
                }
            }
            SLIDESHOW => {
                if let Some(image) = &self.picture {
                    blit(&mut pixels, w, image, [0, 0, w, h], self.options.fill);
                }
            }
            _ => {
                pixels.fill(0xff11142b);
                for n in 0..self.options.count {
                    let phase =
                        elapsed * self.options.speed as f64 * (0.08 + 0.01 * (n % 5) as f64)
                            + n as f64 * 2.4;
                    let size = ((w.min(h) as f64 * (0.14 + 0.07 * phase.sin())) as u32).max(1);
                    let x = ((w - size) as f64 * (0.5 + 0.49 * phase.cos())) as u32;
                    let y = ((h - size) as f64 * (0.5 + 0.49 * (phase * 1.43).sin())) as u32;
                    if let Some(image) = &self.picture {
                        blit(&mut pixels, w, image, [x, y, size, size], false)
                    } else {
                        for j in 0..size {
                            let pad = j.abs_diff(size / 2) / 2;
                            let start = ((y + j) * w + x) as usize;
                            pixels[start + pad as usize..start + (size - pad) as usize].fill(
                                [0xffff826c, 0xffec397f, 0xff7953ce, 0xffffbd76][n as usize % 4],
                            );
                        }
                    }
                }
            }
        }
        Ok(pixels)
    }
}
pub(super) fn blit(pixels: &mut [u32], stride: u32, image: &ImagePixels, [x, y, w, h]: [u32; 4], fill: bool) {
    let (iw, ih) = (image.dimensions().width(), image.dimensions().height());
    let (sx, sy) = (w as f64 / iw as f64, h as f64 / ih as f64);
    let scale = if fill { sx.max(sy) } else { sx.min(sy) };
    let (dw, dh) = (
        (iw as f64 * scale).round().max(1.) as u32,
        (ih as f64 * scale).round().max(1.) as u32,
    );
    for j in 0..dh.min(h) {
        let row = y + j + h.saturating_sub(dh) / 2;
        let b = (u64::from(j + dh.saturating_sub(h) / 2) * u64::from(ih) / u64::from(dh)) as u32;
        for i in 0..dw.min(w) {
            let a =
                (u64::from(i + dw.saturating_sub(w) / 2) * u64::from(iw) / u64::from(dw)) as u32;
            let Some(mut color) = image.surface().pixel(a, b) else {
                continue;
            };
            if image.profile() != RgbProfile::Srgb {
                color = ProfiledColor::from_pixel(color, image.profile())
                    .convert(RgbProfile::Srgb)
                    .color
                    .to_pixel();
            }
            let dst = &mut pixels[(row * stride + x + i + w.saturating_sub(dw) / 2) as usize];
            let alpha = u32::from(color.alpha);
            let blend = |v: u8, n: u32| {
                ((u32::from(v) * alpha + ((*dst >> n) & 255) * (255 - alpha) + 127) / 255) << n
            };
            *dst = 0xff000000 | blend(color.red, 16) | blend(color.green, 8) | blend(color.blue, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_options_and_bounds() {
        let mut values = BTreeMap::from([
            (COUNT.into(), V::I32(15)),
            (SPEED.into(), V::I32(1)),
            (INTERVAL.into(), V::U32(30)),
            (FILL.into(), V::Bool(true)),
            (
                "/screensavers/other/unknown".into(),
                V::String("keep".into()),
            ),
        ]);
        for bad in [V::I32(-1), V::U32(33), V::String("2".into())] {
            assert!(!valid(COUNT, &bad))
        }
        assert!(!valid(FOLDER, &V::String("relative".into())));
        assert!(!valid(IMAGE, &V::String("/bad\npath".into())));
        let options = Options::read(&values);
        assert_eq!(
            (options.count, options.seconds, options.fill),
            (15, 30, true)
        );
        values.remove(COUNT);
        let reset = Options::read(&values);
        assert_eq!((reset.count, reset.speed, reset.seconds), (5, 1, 30));
        let scene = Visual::new(FLOATERS, options).unwrap();
        assert!(scene.frame(0, 20).is_err());
        assert!(scene.frame(u32::MAX, 2).is_err());
        assert_eq!(scene.frame(80, 40).unwrap().len(), 3200);
    }
}

//! Module: hexface.hexdesktop.backdrop_resources
//! Purpose: Publish qualified working images and physical placement through installed SDK CSS.
//! Created: 2026-12-09
//! Architecture: A bounded in-memory resource namespace avoids temporary wallpaper files.
//! Source pixels/gradient strips feed native Fixed/DrawingArea layers; the SDK owns
//! final output-profile encoding. Publication restores the previous resource set on failure.
use super::{
    Result,
    backdrop::{self, Color, ColorStyle, ImageStyle, Placement},
};
use crate::image::{ImageResourceNamespace, ImageResourceProvider};
use crate::{ScaleFactor, css::CssProvider};
use std::os::unix::fs::MetadataExt;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::SystemTime,
};
const MAX_BYTES: usize = crate::png::MAX_PNG_BYTES;
const MAX_ACTIVE: usize = 256 * 1024 * 1024;
const MAX_CACHE: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 128;
type Resources = BTreeMap<String, Arc<[u8]>>;
#[derive(Default)]
struct Provider(RefCell<Resources>);
impl ImageResourceProvider for Provider {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read>> {
        let bytes = self
            .0
            .borrow()
            .get(path)
            .cloned()
            .ok_or(io::ErrorKind::NotFound)?;
        Ok(Box::new(Cursor::new(bytes)))
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: SystemTime,
}
fn stamp(path: &Path) -> Result<Stamp> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err("Desktop image is not a bounded regular file".into());
    }
    Ok(Stamp {
        device: metadata.dev(),
        inode: metadata.ino(),
        len: metadata.len(),
        modified: metadata.modified()?,
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    File(PathBuf, Stamp),
    Gradient(ColorStyle, [u64; 4], [u64; 4], u32),
}
#[derive(Clone)]
struct Entry {
    key: Key,
    path: String,
    bytes: Arc<[u8]>,
    size: [u32; 2],
    pixels: Option<Arc<crate::image::ImagePixels>>,
}
impl Entry {
    fn cost(&self) -> usize {
        self.bytes.len()
            + self
                .pixels
                .as_ref()
                .map_or(0, |p| p.surface().pixels().len() * 4)
    }
}
pub(super) struct Input {
    pub key: String,
    pub index: usize,
    pub size: [u32; 2],
    pub scale: ScaleFactor,
    pub color_style: ColorStyle,
    pub colors: [Color; 2],
    pub image_style: ImageStyle,
    pub image: Option<PathBuf>,
}
pub(super) struct Prepared {
    pub css: String,
    resources: Resources,
    layers: Vec<(String, [i32; 2], Vec<crate::drawing_area::DrawingArea>)>,
}
pub(super) struct Renderer {
    provider: Rc<Provider>,
    namespace: ImageResourceNamespace,
    cache: RefCell<VecDeque<Entry>>,
    sequence: RefCell<u64>,
    layers: RefCell<BTreeMap<String, crate::fixed::WeakFixed>>,
}
impl Renderer {
    pub fn new() -> Self {
        let provider = Rc::new(Provider::default());
        let namespace = ImageResourceNamespace::new(provider.clone());
        Self {
            provider,
            namespace,
            cache: RefCell::new(VecDeque::new()),
            sequence: RefCell::new(0),
            layers: RefCell::new(BTreeMap::new()),
        }
    }
    pub fn namespace(&self) -> ImageResourceNamespace {
        self.namespace.clone()
    }
    fn cached(&self, key: &Key) -> Option<Entry> {
        let mut cache = self.cache.borrow_mut();
        let position = cache.iter().position(|entry| &entry.key == key)?;
        let entry = cache.remove(position)?;
        cache.push_back(entry.clone());
        Some(entry)
    }
    fn insert(
        &self,
        key: Key,
        bytes: Vec<u8>,
        size: [u32; 2],
        pixels: Option<Arc<crate::image::ImagePixels>>,
    ) -> Result<Entry> {
        if bytes.len() > MAX_CACHE {
            return Err("Desktop working image exceeds its resource budget".into());
        }
        let mut sequence = self.sequence.borrow_mut();
        *sequence = sequence
            .checked_add(1)
            .ok_or("Desktop resource generation exhausted")?;
        let entry = Entry {
            key,
            path: format!("/hexdesktop/working-{}.png", *sequence),
            bytes: bytes.into(),
            size,
            pixels,
        };
        let mut cache = self.cache.borrow_mut();
        while cache.len() >= MAX_ENTRIES
            || cache.iter().map(Entry::cost).sum::<usize>() + entry.cost() > MAX_CACHE
        {
            cache.pop_front();
        }
        cache.push_back(entry.clone());
        Ok(entry)
    }
    fn image(&self, path: &Path) -> Result<Entry> {
        let before = stamp(path)?;
        let key = Key::File(path.into(), before.clone());
        if let Some(entry) = self.cached(&key) {
            return Ok(entry);
        }
        let bytes = crate::panel_applications::read_bounded(path, MAX_BYTES)?;
        // The installed decoder already bounds PNG/JPEG/GIF/pixdata. Preflight SVG's
        // intrinsic dimensions before its public renderer allocates the source raster.
        if std::str::from_utf8(&bytes).is_ok_and(|s| s.trim_start().starts_with('<')) {
            let document = crate::svg::SvgDocument::parse(&bytes)?;
            let (w, h) = document.intrinsic_size();
            if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
                return Err("Invalid SVG wallpaper dimensions".into());
            }
            backdrop::dimensions(w.round().max(1.0) as u32, h.round().max(1.0) as u32)?;
        }
        let pixels = crate::image::decode_image_bytes(
            &bytes,
            crate::png::PngDecodeOptions {
                max_bytes: MAX_BYTES,
                max_decoded_bytes: MAX_BYTES,
                ..Default::default()
            },
        )?
        .first_frame();
        backdrop::dimensions(pixels.dimensions().width(), pixels.dimensions().height())?;
        let orientation = backdrop::orientation(&bytes)?;
        let pixels = if orientation == 1 {
            pixels
        } else {
            Arc::new(backdrop::oriented(&pixels, orientation)?)
        };
        let size = [pixels.dimensions().width(), pixels.dimensions().height()];
        let encoded = if orientation == 1 && pixels.profile() == crate::color::RgbProfile::Srgb {
            bytes // Keep the already-qualified source encoding; no needless PNG expansion.
        } else {
            crate::png::encode_png_rgba(
                pixels.dimensions(),
                pixels.surface().pixels(),
                pixels.profile(),
                crate::png::PngEncodeOptions {
                    max_bytes: MAX_BYTES,
                },
            )?
            .into_bytes()
        };
        if stamp(path)? != before {
            return Err("Desktop image changed while being decoded".into());
        }
        self.insert(key, encoded, size, Some(pixels))
    }
    pub fn layer(&self, key: &str) -> Result<crate::fixed::Fixed> {
        let layer = crate::fixed::Fixed::new();
        self.layers
            .borrow_mut()
            .insert(key.into(), layer.downgrade());
        Ok(layer)
    }
    // Each child submits one bounded source crop. This keeps high-resolution wallpapers
    // inside the installed renderer's per-draw texel cap without downsampling the source.
    fn image_layers(
        &self,
        input: &Input,
        source: &Entry,
    ) -> Result<Vec<crate::drawing_area::DrawingArea>> {
        use crate::drawing_area::{DrawingArea, DrawingAreaDrawControl, DrawingAreaWindowPolicy};
        use crate::geometry::PixelRect;
        use crate::vector_path::{
            FlattenOptions, PathBuilder, PathCommand, PathFillRule, PathPoint,
        };
        use crate::vector_render::{
            VectorClipRect, VectorImageExtend, VectorImageFilter, VectorImageInterpolation,
            VectorImagePaint, VectorPaint, VectorPaintFill,
        };
        use crate::vector_transform::VectorTransform;
        let place = Placement::solve(input.image_style, source.size, input.size)?
            .ok_or("Desktop placement missing")?;
        let pixels = source
            .pixels
            .as_ref()
            .ok_or("Desktop source pixels retired")?;
        let nearest = matches!(input.image_style, ImageStyle::Centered | ImageStyle::Tiled);
        let repeat = place.tiled
            && u64::from(source.size[0]) * u64::from(source.size[1])
                <= crate::vector_render::MAX_VECTOR_IMAGE_TEXELS as u64;
        let ratio = input.scale.denominator() as f64 / input.scale.numerator() as f64;
        let fx = place.width as f64 / source.size[0] as f64;
        let fy = place.height as f64 / source.size[1] as f64;
        let mut layers = vec![];
        let mut ty = place.y;
        loop {
            let mut tx = place.x;
            loop {
                let step = if repeat {
                    source.size[0].max(source.size[1]) as usize
                } else {
                    512
                };
                for sy in (0..source.size[1]).step_by(step) {
                    for sx in (0..source.size[0]).step_by(step) {
                        let w = (source.size[0] - sx).min(step as u32);
                        let h = (source.size[1] - sy).min(step as u32);
                        let bounds = if repeat {
                            [0.0, 0.0, input.size[0] as f64, input.size[1] as f64]
                        } else {
                            [
                                tx as f64 + sx as f64 * fx,
                                ty as f64 + sy as f64 * fy,
                                tx as f64 + (sx + w) as f64 * fx,
                                ty as f64 + (sy + h) as f64 * fy,
                            ]
                        };
                        let [l, t, r, b] = [
                            bounds[0].max(0.0),
                            bounds[1].max(0.0),
                            bounds[2].min(input.size[0] as f64),
                            bounds[3].min(input.size[1] as f64),
                        ]
                        .map(|n| n * ratio);
                        if r <= l || b <= t {
                            continue;
                        }
                        if layers.len() >= 4096 {
                            return Err(
                                "Desktop image layer count exceeds its rendering budget".into()
                            );
                        }
                        // Bilinear patches include a neighbor on each side, then clip to the
                        // unexpanded destination. Interpolation stays continuous at seams.
                        let guard = u32::from(!nearest);
                        let cx = sx.saturating_sub(guard);
                        let cy = sy.saturating_sub(guard);
                        let cr = (sx + w + guard).min(source.size[0]);
                        let cb = (sy + h + guard).min(source.size[1]);
                        let crop = PixelRect::new(cx as i64, cy as i64, cr - cx, cb - cy)?;
                        let transform = VectorTransform::new(
                            fx * ratio,
                            0.0,
                            0.0,
                            fy * ratio,
                            (tx as f64 + cx as f64 * fx) * ratio,
                            (ty as f64 + cy as f64 * fy) * ratio,
                        )?;
                        let image = VectorImagePaint::new(
                            pixels.clone(),
                            crop,
                            transform,
                            if repeat {
                                VectorImageExtend::Repeat
                            } else {
                                VectorImageExtend::Pad
                            },
                            if nearest {
                                VectorImageFilter::Nearest
                            } else {
                                VectorImageFilter::Bilinear
                            },
                            VectorImageInterpolation::EncodedSource,
                        )?;
                        let mut builder = PathBuilder::new();
                        for command in [
                            PathCommand::Move(PathPoint::new(l, t)?),
                            PathCommand::Line(PathPoint::new(r, t)?),
                            PathCommand::Line(PathPoint::new(r, b)?),
                            PathCommand::Line(PathPoint::new(l, b)?),
                            PathCommand::Close,
                        ] {
                            builder.push(command)?;
                        }
                        let fill = VectorPaintFill {
                            path: Arc::new(builder.snapshot().flatten(FlattenOptions::default())?),
                            paint: VectorPaint::Image(image),
                            rule: PathFillRule::NonZero,
                        }
                        .with_clip(VectorClipRect::new(l, t, r, b)?);
                        let area = DrawingArea::new();
                        area.set_window_policy(DrawingAreaWindowPolicy::ParentWindow)?;
                        area.connect_draw(move |_, canvas| {
                            canvas.append_paints(vec![fill.clone()])?;
                            Ok(DrawingAreaDrawControl::Handled)
                        });
                        layers.push(area);
                    }
                }
                if !place.tiled || repeat {
                    break;
                }
                tx += i64::from(place.width);
                if tx >= i64::from(input.size[0]) {
                    break;
                }
            }
            if !place.tiled || repeat {
                break;
            }
            ty += i64::from(place.height);
            if ty >= i64::from(input.size[1]) {
                break;
            }
        }
        Ok(layers)
    }
    pub fn validate(&self, path: &Path) -> Result<()> {
        self.image(path).map(|_| ())
    }
    pub fn prepare(&self, inputs: &[Input]) -> Result<Prepared> {
        if inputs.len() > 64 {
            return Err("Desktop output resource count exceeds its budget".into());
        }
        let mut resources = Resources::new();
        let mut css = String::new();
        let mut layers = vec![];
        let active_bytes = std::cell::Cell::new(0usize);
        let mut active_images = std::collections::BTreeSet::new();
        let mut add = |entry: &Entry| -> Result<String> {
            if !resources.contains_key(&entry.path) {
                let total = active_bytes
                    .get()
                    .checked_add(entry.bytes.len())
                    .ok_or("Desktop resource byte overflow")?;
                if total > MAX_ACTIVE {
                    return Err("Active desktop resources exceed their byte budget".into());
                }
                active_bytes.set(total);
            }
            resources.insert(entry.path.clone(), entry.bytes.clone());
            Ok(format!("url(\"resource://{}\")", entry.path))
        };
        for input in inputs {
            backdrop::dimensions(input.size[0], input.size[1])?;
            let mut images = vec![];
            let mut positions: Vec<String> = vec![];
            let mut sizes = vec![];
            let mut repeats = vec![];
            let drawing = if input.image_style != ImageStyle::None {
                match &input.image {
                    Some(path) => {
                        let entry = self.image(path)?;
                        if active_images.insert(entry.path.clone()) {
                            let total = active_bytes
                                .get()
                                .checked_add(entry.cost())
                                .ok_or("Desktop image byte overflow")?;
                            if total > MAX_ACTIVE {
                                return Err("Active desktop images exceed their byte budget".into());
                            }
                            active_bytes.set(total);
                        }
                        self.image_layers(input, &entry)?
                    }
                    None => vec![],
                }
            } else {
                vec![]
            };
            layers.push((
                input.key.clone(),
                input
                    .size
                    .map(|n| backdrop::logical(n as f64, input.scale).ceil() as i32),
                drawing,
            ));
            if matches!(
                input.color_style,
                ColorStyle::Horizontal | ColorStyle::Vertical
            ) {
                let length = if input.color_style == ColorStyle::Horizontal {
                    input.size[0]
                } else {
                    input.size[1]
                };
                let key = Key::Gradient(
                    input.color_style,
                    input.colors[0].0.map(f64::to_bits),
                    input.colors[1].0.map(f64::to_bits),
                    length,
                );
                let entry = match self.cached(&key) {
                    Some(entry) => entry,
                    None => {
                        let bytes = backdrop::gradient_png(
                            input.color_style,
                            input.colors[0],
                            input.colors[1],
                            input.size[0],
                            input.size[1],
                        )?;
                        self.insert(
                            key,
                            bytes,
                            if input.color_style == ColorStyle::Horizontal {
                                [length, 1]
                            } else {
                                [1, length]
                            },
                            None,
                        )?
                    }
                };
                images.push(add(&entry)?);
                positions.push("0px 0px".into());
                sizes.push(
                    Placement {
                        x: 0,
                        y: 0,
                        width: input.size[0],
                        height: input.size[1],
                        tiled: false,
                    }
                    .size_css(input.scale),
                );
                repeats.push("no-repeat");
            }
            let color = match input.color_style {
                ColorStyle::Solid => input.colors[0].css(),
                _ => "rgba(0,0,0,0)".into(),
            };
            if images.is_empty() {
                images.push("none".into());
                positions.push("0px 0px".into());
                sizes.push("auto".into());
                repeats.push("no-repeat");
            }
            css.push_str(&format!("#hexdesktop-surface.hexdesktop-output-{} {{ background-color: {color}; background-image: {}; background-size: {}; background-position: {}; background-repeat: {}; background-origin: border-box; background-clip: border-box; }}",input.index,images.join(","),sizes.join(","),positions.join(","),repeats.join(",")));
        }
        Ok(Prepared {
            css,
            resources,
            layers,
        })
    }
    pub fn publish(&self, style: &CssProvider, source: &str, prepared: Prepared) -> Result<()> {
        let old = self.provider.0.replace(prepared.resources);
        if let Err(error) = style.load_from_data(source, 600) {
            self.provider.0.replace(old);
            return Err(error.into());
        }
        let mut known = self.layers.borrow_mut();
        known.retain(|_, layer| layer.upgrade().is_some());
        for (key, size, areas) in prepared.layers {
            if let Some(layer) = known.get(&key).and_then(|l| l.upgrade()) {
                for child in layer.children() {
                    layer.remove(layer.child_id(&child).ok_or("Desktop layer disappeared")?)?;
                }
                layer.widget().set_size_request(size[0], size[1])?;
                for area in areas {
                    area.widget().set_size_request(size[0], size[1])?;
                    layer.put(&crate::widget_object::OwnedWidget::new(area.clone()), 0, 0)?;
                    area.widget().show_all()?;
                }
                layer.widget().queue_draw()?;
            }
        }
        Ok(())
    }
    pub fn take_error(&self) -> Option<String> {
        self.layers
            .borrow()
            .values()
            .filter_map(|l| l.upgrade())
            .find_map(|l| l.take_class_error())
            .map(|e| e.to_string())
    }
    pub fn retire(&self) {
        self.provider.0.borrow_mut().clear();
        self.cache.borrow_mut().clear();
        self.layers.borrow_mut().clear();
    }
}

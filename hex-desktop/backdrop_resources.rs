//! Module: hexface.hex_desktop.backdrop_resources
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
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    io::{self, Cursor, Read},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};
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
enum Key {
    Gradient(ColorStyle, [u64; 4], [u64; 4], u32),
}
#[derive(Clone)]
struct Entry {
    key: Key,
    path: String,
    bytes: Arc<[u8]>,
}
impl Entry {
    fn cost(&self) -> usize {
        self.bytes.len()
    }
}
#[derive(Clone, PartialEq)]
pub(super) struct Input {
    pub verano: bool,
    pub key: String,
    pub primary_index: Option<usize>,
    pub selection: Option<String>,
    pub canvas: [u32; 2],
    pub crop: [u32; 2],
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
    pub generation: u64,
    pub diagnostics: Vec<serde_json::Value>,
    pub publication: Option<super::publication::Frame>,
    resources: Resources,
    layers: Vec<(String, [i32; 2], Vec<crate::OwnedWidget>)>,
}
pub(super) struct Renderer {
    provider: Rc<Provider>,
    namespace: ImageResourceNamespace,
    cache: RefCell<VecDeque<Entry>>,
    sequence: RefCell<u64>,
    layers: RefCell<BTreeMap<String, crate::fixed::WeakFixed>>,
    worker: super::backdrop_loader::Worker,
    requested: RefCell<Option<(Vec<Input>, String)>>,
    published: std::cell::Cell<u64>,
    diagnostics: RefCell<Vec<serde_json::Value>>,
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
            worker: super::backdrop_loader::Worker::new(),
            requested: RefCell::new(None),
            published: std::cell::Cell::new(0),
            diagnostics: RefCell::new(vec![]),
        }
    }
    pub fn receipt(&self, generation: u64) -> super::backdrop_loader::PublicationReceipt {
        self.worker.receipt(generation)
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
    fn insert(&self, key: Key, bytes: Vec<u8>) -> Result<Entry> {
        if bytes.len() > MAX_CACHE {
            return Err("Desktop working image exceeds its resource budget".into());
        }
        let mut sequence = self.sequence.borrow_mut();
        *sequence = sequence
            .checked_add(1)
            .ok_or("Desktop resource generation exhausted")?;
        let entry = Entry {
            key,
            path: format!("/hex-desktop/working-{}.png", *sequence),
            bytes: bytes.into(),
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
        pixels: &Arc<crate::image::ImagePixels>,
    ) -> Result<Vec<crate::OwnedWidget>> {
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
        let source_size = [pixels.dimensions().width(), pixels.dimensions().height()];
        let mut place = Placement::solve(input.image_style, source_size, input.canvas)?
            .ok_or("Desktop placement missing")?;
        place.x -= i64::from(input.crop[0]);
        place.y -= i64::from(input.crop[1]);
        let nearest = matches!(input.image_style, ImageStyle::Centered | ImageStyle::Tiled);
        let repeat = place.tiled
            && u64::from(source_size[0]) * u64::from(source_size[1])
                <= crate::vector_render::MAX_VECTOR_IMAGE_TEXELS as u64;
        let ratio = input.scale.denominator() as f64 / input.scale.numerator() as f64;
        let fx = place.width as f64 / source_size[0] as f64;
        let fy = place.height as f64 / source_size[1] as f64;
        let mut layers = vec![];
        let mut ty = place.y;
        loop {
            let mut tx = place.x;
            loop {
                let step = if repeat {
                    source_size[0].max(source_size[1]) as usize
                } else {
                    512
                };
                for sy in (0..source_size[1]).step_by(step) {
                    for sx in (0..source_size[0]).step_by(step) {
                        let w = (source_size[0] - sx).min(step as u32);
                        let h = (source_size[1] - sy).min(step as u32);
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
                        let cr = (sx + w + guard).min(source_size[0]);
                        let cb = (sy + h + guard).min(source_size[1]);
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
                        layers.push(crate::OwnedWidget::new(area));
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
    pub fn probe_revisions(
        &self,
        paths: Vec<PathBuf>,
        expected: Vec<Option<super::backdrop_loader::Revision>>,
    ) -> Result<super::backdrop_loader::ProbeTicket> {
        self.worker.probe_revisions(paths, expected)
    }
    pub fn invalidate(&self) {
        self.worker.cancel();
        self.requested.borrow_mut().take();
    }
    pub fn request(&self, inputs: Vec<Input>, extra: String) -> Result<Option<Prepared>> {
        let mut requested = self.requested.borrow_mut();
        if requested.as_ref() != Some(&(inputs.clone(), extra.clone())) {
            let paths = inputs
                .iter()
                .filter(|i| i.image_style != ImageStyle::None)
                .filter_map(|i| i.image.clone())
                .collect();
            let edge = if inputs
                .iter()
                .any(|i| matches!(i.image_style, ImageStyle::Centered | ImageStyle::Tiled))
            {
                None
            } else {
                inputs
                    .iter()
                    .map(|i| {
                        i.canvas[0]
                            .max(i.canvas[1])
                            .min(super::assets::MAX_RASTER_EDGE)
                    })
                    .max()
            };
            self.worker.submit_at_edge(paths, edge)?;
            *requested = Some((inputs, extra));
        }
        drop(requested);
        self.poll()
    }
    pub fn poll(&self) -> Result<Option<Prepared>> {
        let Some(completion) = self.worker.poll() else {
            return Ok(None);
        };
        let requested = self.requested.borrow();
        let Some((inputs, extra)) = requested.as_ref() else {
            return Ok(None);
        };
        let mut prepared = match self.prepare(inputs, &completion) {
            Ok(prepared) => prepared,
            Err(error) => {
                let fallback = super::backdrop_loader::Completion {
                    generation: completion.generation,
                    images: completion
                        .images
                        .iter()
                        .map(|image| super::backdrop_loader::ImageResult {
                            path: image.path.clone(),
                            revision: image.revision.clone(),
                            result: Err(super::backdrop_loader::Failure {
                                kind: super::backdrop_loader::FailureKind::Bounds,
                                message: format!("Wallpaper preparation refused: {error}"),
                            }),
                        })
                        .collect(),
                };
                self.prepare(inputs, &fallback)?
            }
        };
        prepared.css.push_str(extra);
        Ok(Some(prepared))
    }
    pub fn status(&self) -> serde_json::Value {
        let [generation, requested, completed, cancelled, invalidated] = self.worker.status();
        serde_json::json!({"generation":generation,"published_generation":self.published.get(),"pending":self.requested.borrow().is_some() && generation!=self.published.get(),"requested":requested,"completed":completed,"cancelled":cancelled,"file_invalidations":invalidated,"images":*self.diagnostics.borrow(),"working_color":"sRGB","output_encode":"shared compositor final pass only","codecs":super::backdrop_loader::CODECS,"unsupported_codecs":["WebP","BMP","TIFF","HEIF"],"animated_images":"first frame","cancellation":"cooperative between bounded reads and codec calls"})
    }
    pub fn prepare(
        &self,
        inputs: &[Input],
        completion: &super::backdrop_loader::Completion,
    ) -> Result<Prepared> {
        if inputs.len() > 64 {
            return Err("Desktop output resource count exceeds its budget".into());
        }
        let mut resources = Resources::new();
        let mut css = String::new();
        let mut layers = vec![];
        let mut diagnostics = vec![];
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
            backdrop::dimensions(input.canvas[0], input.canvas[1])?;
            let mut images = vec![];
            let mut positions: Vec<String> = vec![];
            let mut sizes = vec![];
            let mut repeats = vec![];
            let drawing = if input.image_style != ImageStyle::None {
                match &input.image {
                    Some(path) => {
                        let result = completion
                            .images
                            .iter()
                            .find(|i| &i.path == path)
                            .ok_or("Wallpaper completion lacks requested image")?;
                        match &result.result {
                            Ok(pixels) => {
                                if active_images.insert(path.clone()) {
                                    let total = active_bytes
                                        .get()
                                        .checked_add(pixels.surface().pixels().len() * 4)
                                        .ok_or("Desktop image byte overflow")?;
                                    if total > MAX_ACTIVE {
                                        return Err(
                                            "Active desktop images exceed their byte budget".into(),
                                        );
                                    }
                                    active_bytes.set(total);
                                }
                                diagnostics.push(serde_json::json!({"output":input.key,"selection":input.selection,"path":path,"state":"loaded","working_color":format!("{:?}",pixels.profile()),"raster":[pixels.dimensions().width(),pixels.dimensions().height()],"error":null,"revision":format!("{:?}",result.revision),"canvas":input.canvas,"crop":input.crop}));
                                self.image_layers(input, pixels)?
                            }
                            Err(error) => {
                                diagnostics.push(serde_json::json!({"output":input.key,"selection":input.selection,"path":path,"state":"color-canvas","kind":format!("{:?}",error.kind),"error":error.to_string(),"revision":format!("{:?}",result.revision),"canvas":input.canvas,"crop":input.crop}));
                                vec![]
                            }
                        }
                    }
                    // Match the standalone shell. Each vector patch used to cover
                    // the entire monitor, even when only an icon needed repainting.
                    None if input.verano && u64::from(input.size[0]) * u64::from(input.size[1]) <= 16_777_216
                        && active_bytes.get() + input.size[0] as usize * input.size[1] as usize * 4 <= MAX_ACTIVE => {
                        let size = backdrop::dimensions(input.size[0], input.size[1])?;
                        let logical = input.size.map(|n| backdrop::logical(n as f64, input.scale).ceil() as u32);
                        let pixels = crate::panel_navigation::artwork::landscape(size, false)?;
                        active_bytes.set(active_bytes.get() + pixels.pixels().len() * 4);
                        let image = crate::image::Image::new_from_scaled_pixels(
                            Arc::new(crate::image::ImagePixels::new(pixels, crate::color::RgbProfile::Srgb)),
                            crate::geometry::PixelDimensions::new(logical[0], logical[1])?,
                        )?;
                        vec![crate::OwnedWidget::new(image)]
                    }
                    None if input.verano => match crate::panel_navigation::verano::image() {
                        Some(pixels) => self.image_layers(input, pixels)?,
                        None => vec![],
                    },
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
                    input.canvas[0]
                } else {
                    input.canvas[1]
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
                            input.canvas[0],
                            input.canvas[1],
                        )?;
                        self.insert(key, bytes)?
                    }
                };
                images.push(add(&entry)?);
                positions.push(
                    Placement {
                        x: -i64::from(input.crop[0]),
                        y: -i64::from(input.crop[1]),
                        width: input.canvas[0],
                        height: input.canvas[1],
                        tiled: false,
                    }
                    .position_css(input.scale),
                );
                sizes.push(
                    Placement {
                        x: 0,
                        y: 0,
                        width: input.canvas[0],
                        height: input.canvas[1],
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
            css.push_str(&format!("#hex-desktop-surface.hex-desktop-output-{} {{ background-color: {color}; background-image: {}; background-size: {}; background-position: {}; background-repeat: {}; background-origin: border-box; background-clip: border-box; }}",input.index,images.join(","),sizes.join(","),positions.join(","),repeats.join(",")));
        }
        let publication = inputs.iter().find_map(|input| {
            let index = input.primary_index?;
            let pixels = if input.verano {
                crate::panel_navigation::verano::image().cloned()
            } else if input.image_style == ImageStyle::None {
                None
            } else {
                input
                    .image
                    .as_ref()
                    .and_then(|p| completion.images.iter().find(|i| &i.path == p))
                    .and_then(|i| i.result.as_ref().ok())
                    .cloned()
            };
            Some(super::publication::Frame {
                output: input.key.clone(),
                index,
                canvas: input.canvas,
                crop: [0, 0],
                size: input.canvas,
                color_style: input.color_style,
                colors: input.colors,
                image_style: input.image_style,
                file: pixels.as_ref().and(input.image.clone()),
                revision: input
                    .image
                    .as_ref()
                    .and_then(|p| completion.images.iter().find(|i| &i.path == p))
                    .map(|i| i.revision.clone()),
                pixels,
            })
        });
        Ok(Prepared {
            publication,
            css,
            generation: completion.generation,
            diagnostics,
            resources,
            layers,
        })
    }
    pub fn publish(&self, style: &CssProvider, source: &str, prepared: Prepared) -> Result<()> {
        self.worker
            .publish_if_current(prepared.generation, || {
                self.publish_current(style, source, prepared)
            })
            .map(drop)
    }
    fn publish_current(&self, style: &CssProvider, source: &str, prepared: Prepared) -> Result<()> {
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
                    area.widget_state().set_size_request(size[0], size[1])?;
                    layer.put(&area, 0, 0)?;
                    area.widget_state().show_all()?;
                }
                layer.widget().queue_draw()?;
            }
        }
        self.published.set(prepared.generation);
        for error in prepared
            .diagnostics
            .iter()
            .filter_map(|d| d["error"].as_str())
        {
            eprintln!("hex-desktop wallpaper: {error}");
        }
        *self.diagnostics.borrow_mut() = prepared.diagnostics;
        Ok(())
    }
    pub fn take_error(&self) -> Option<String> {
        self.layers
            .borrow()
            .values()
            .filter_map(|l| l.upgrade())
            .find_map(|l| l.widget().take_native_draw_error())
            .map(|e| e.to_string())
    }
    pub fn retire(&self) -> Result<()> {
        let result = self.worker.shutdown();
        self.requested.borrow_mut().take();
        self.provider.0.borrow_mut().clear();
        self.cache.borrow_mut().clear();
        self.layers.borrow_mut().clear();
        result
    }
}

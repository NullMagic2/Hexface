//! Module: hexface.color_policy.render
//! Purpose: Resolve coherent output bindings and encode working content exactly once at presentation.
//! Created: 2026-12-08
//! Architecture: Installed ICC/managed-renderer APIs own color math. Immutable policy snapshots
//! bind physical output geometry, exact scale and profile revision; desktop composition is per output.
use super::*;
use crate::color::{ProfiledColor, RgbProfile};
use crate::managed_renderer::{ManagedVectorFinalCache, ManagedVectorFinalPolicy};
use crate::renderer::Renderer;
use crate::surface::{CpuSurface, RgbaPixel};
use crate::vector_render::VectorScene;
use std::collections::HashMap;
use std::sync::Weak;
const CHANNEL_MAX: f64 = u8::MAX as f64;
const MAX_CACHED_COLORS: usize = 65536;
// CSS D50 and ICC D50 source matrices differ slightly. Three codes bound the independent CMM
// comparison at a gamma-2 gamut boundary; alpha remains exact and no scanout accuracy is inferred.
pub const COLOR_SAMPLE_TOLERANCE_RGB8: u8 = 3;
pub const COLOR_CAPTURE_STAGE: &str = "compositor-output-before-scanout-gamma";
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FinalBackend {
    #[default]
    Cpu,
    Auto,
    Gpu,
}
impl FinalBackend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Auto => "auto",
            Self::Gpu => "gpu",
        }
    }
    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "cpu" => Ok(Self::Cpu),
            "auto" => Ok(Self::Auto),
            "gpu" => Ok(Self::Gpu),
            _ => Err(invalid("Color renderer requires cpu, auto or gpu")),
        }
    }
    fn policy(self) -> ManagedVectorFinalPolicy {
        match self {
            Self::Cpu => ManagedVectorFinalPolicy::CpuFinal,
            Self::Auto => ManagedVectorFinalPolicy::PreferGpuFinal,
            Self::Gpu => ManagedVectorFinalPolicy::RequireGpuFinal,
        }
    }
}
#[derive(Clone, Debug)]
pub struct OutputBinding {
    pub token: PolicyToken,
    pub output: u32,
    pub bounds: PixelRect,
    pub scale: ScaleFactor,
    pub profile: Option<Arc<IccProfile>>,
}
impl OutputBinding {
    pub fn current(&self, snapshot: &ColorSnapshot) -> bool {
        snapshot.token == self.token
            && snapshot.plan.outputs.iter().any(|o| {
                o.output.id == self.output
                    && o.output.bounds == self.bounds
                    && o.output.scale == self.scale
            })
    }
}
impl ColorSnapshot {
    pub fn bind_output(&self, id: u32) -> io::Result<OutputBinding> {
        let o = self
            .plan
            .outputs
            .iter()
            .find(|o| o.output.id == id)
            .ok_or_else(|| invalid("Color output disappeared"))?;
        Ok(OutputBinding {
            token: self.token,
            output: id,
            bounds: o.output.bounds,
            scale: o.output.scale,
            profile: self.profile_for(id)?.cloned(),
        })
    }
    /// A straddling desktop is encoded per physical output, never by a window's dominant monitor.
    /// Overlapping clone outputs must agree on profile; a single framebuffer cannot encode two ways.
    pub fn output_at(&self, x: i64, y: i64) -> io::Result<Option<&OutputPolicy>> {
        let mut candidates = self.plan.outputs.iter().filter(|o| {
            x >= o.output.bounds.x()
                && x < o.output.bounds.right()
                && y >= o.output.bounds.y()
                && y < o.output.bounds.bottom()
        });
        let first = candidates.next();
        if let Some(a) = first {
            for b in candidates {
                if a.profile != b.profile {
                    return Err(invalid(
                        "Overlapping outputs require the same color profile",
                    ));
                }
            }
        }
        Ok(first)
    }
    pub fn matches_outputs(&self, live: &[LiveOutput]) -> bool {
        self.plan.outputs.len() == live.len()
            && self.plan.outputs.iter().all(|p| {
                live.iter().any(|o| {
                    o.id == p.output.id
                        && o.name == p.output.name
                        && o.bounds == p.output.bounds
                        && o.scale == p.output.scale
                        && o.identity == p.output.identity
                })
            })
    }
    pub fn needs_final_pass(&self) -> bool {
        self.plan.outputs.iter().any(|o| o.profile.is_some())
    }
}
/// Working pixels are straight-alpha and tagged with a built-in source profile. Encoded output
/// cannot be passed back without an explicit conversion to working space by its producer.
pub struct WorkingFrame {
    pub pixels: CpuSurface,
    pub source: RgbProfile,
}
impl WorkingFrame {
    /// Normalize a supported explicitly profiled image before working-space operations.
    /// Opacity and hidden RGB stay independent; final device encoding belongs to FinalPass.
    pub fn from_icc(mut pixels: CpuSurface, source: &IccProfile) -> io::Result<Self> {
        let dimensions = pixels.dimensions();
        for y in 0..dimensions.height() {
            for x in 0..dimensions.width() {
                let pixel = pixels.pixel(x, y).unwrap();
                let color = source
                    .to_color(
                        [pixel.red, pixel.green, pixel.blue].map(|v| f64::from(v) / CHANNEL_MAX),
                        f64::from(pixel.alpha) / CHANNEL_MAX,
                        RgbProfile::Srgb,
                    )
                    .map_err(io::Error::other)?
                    .color
                    .to_pixel();
                pixels
                    .set_pixel(
                        x,
                        y,
                        RgbaPixel::new(color.red, color.green, color.blue, pixel.alpha),
                    )
                    .map_err(io::Error::other)?;
            }
        }
        Ok(Self {
            pixels,
            source: RgbProfile::Srgb,
        })
    }
}
pub struct EncodedFrame {
    pub pixels: CpuSurface,
    pub token: PolicyToken,
    pub output: u32,
    pub execution: &'static str,
}
pub struct FinalPass {
    cache: HashMap<u32, [u8; 3]>,
    profile: Option<Arc<IccProfile>>,
    renderer: Option<Renderer>,
    packing: ManagedVectorFinalCache,
    epoch: Option<(PolicyToken, FinalBackend)>,
    outputs: BTreeMap<u32, CachedOutput>,
    generation: u64,
}
struct CachedOutput {
    bounds: PixelRect,
    scale: ScaleFactor,
    profile: Option<Weak<IccProfile>>,
}
impl CachedOutput {
    fn matches(&self, binding: &OutputBinding) -> bool {
        self.bounds == binding.bounds
            && self.scale == binding.scale
            && match (&self.profile, &binding.profile) {
                (None, None) => true,
                (Some(old), Some(current)) => old.ptr_eq(&Arc::downgrade(current)),
                _ => false,
            }
    }
}
/// Storage observed at the final stage, not an assertion about physical monitor calibration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalCacheState {
    pub generation: u64,
    pub colors: usize,
    pub packed_profiles: usize,
    pub retained_profile: bool,
}
impl Default for FinalPass {
    fn default() -> Self {
        Self {
            cache: HashMap::new(),
            profile: None,
            renderer: None,
            packing: ManagedVectorFinalCache::new(),
            epoch: None,
            outputs: BTreeMap::new(),
            generation: 0,
        }
    }
}
impl FinalPass {
    /// Policy replacement retires both decoded-pixel and packed GPU transforms. A missing or
    /// rejected owner must release retained assets even when no later ICC frame is encoded.
    pub fn synchronize(&mut self, snapshot: Option<&ColorSnapshot>) {
        if let Some(snapshot) = snapshot {
            self.select_epoch(snapshot.token, snapshot.plan.renderer);
        } else {
            self.retire();
        }
    }
    pub fn retire(&mut self) {
        if self.epoch.is_some() || self.profile.is_some() || !self.packing.is_empty() {
            self.generation = self.generation.saturating_add(1);
        }
        self.cache.clear();
        self.profile = None;
        self.packing.clear();
        self.outputs.clear();
        self.epoch = None;
    }
    pub fn cache_state(&self) -> FinalCacheState {
        FinalCacheState {
            generation: self.generation,
            colors: self.cache.len(),
            packed_profiles: self.packing.len(),
            retained_profile: self.profile.is_some(),
        }
    }
    fn select_epoch(&mut self, token: PolicyToken, backend: FinalBackend) {
        if self.epoch != Some((token, backend)) {
            self.retire();
            self.epoch = Some((token, backend));
        }
    }
    fn prepare_binding(&mut self, binding: &OutputBinding, backend: FinalBackend) {
        self.select_epoch(binding.token, backend);
        if self
            .outputs
            .get(&binding.output)
            .is_some_and(|old| !old.matches(binding))
            || (!self.outputs.contains_key(&binding.output)
                && self.outputs.len() == MAX_ACTIVE_OUTPUTS)
        {
            self.retire();
            self.epoch = Some((binding.token, backend));
        }
        self.outputs.insert(
            binding.output,
            CachedOutput {
                bounds: binding.bounds,
                scale: binding.scale,
                profile: binding.profile.as_ref().map(Arc::downgrade),
            },
        );
    }
    pub fn encode_pixel(
        &mut self,
        pixel: RgbaPixel,
        source: RgbProfile,
        profile: &Arc<IccProfile>,
    ) -> io::Result<RgbaPixel> {
        if self
            .profile
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, profile))
        {
            self.cache.clear();
            self.profile = Some(profile.clone());
        }
        let key = u32::from(pixel.red)
            | (u32::from(pixel.green) << 8)
            | (u32::from(pixel.blue) << 16)
            | (u32::from(source == RgbProfile::DisplayP3) << 24);
        let rgb = if let Some(rgb) = self.cache.get(&key) {
            *rgb
        } else {
            let c = profile
                .from_color(ProfiledColor::from_pixel(pixel, source))
                .map_err(io::Error::other)?;
            let rgb = c
                .channels
                .map(|n| (n.clamp(0.0, 1.0) * CHANNEL_MAX).round() as u8);
            if self.cache.len() < MAX_CACHED_COLORS {
                self.cache.insert(key, rgb);
            }
            rgb
        };
        Ok(RgbaPixel::new(rgb[0], rgb[1], rgb[2], pixel.alpha))
    }
    pub fn encode(
        &mut self,
        frame: WorkingFrame,
        binding: &OutputBinding,
    ) -> io::Result<EncodedFrame> {
        self.prepare_binding(binding, FinalBackend::Cpu);
        let mut pixels = frame.pixels;
        if let Some(profile) = &binding.profile {
            let d = pixels.dimensions();
            profile
                .admit_inverse_work(u64::from(d.width()) * u64::from(d.height()))
                .map_err(io::Error::other)?;
            for y in 0..d.height() {
                for x in 0..d.width() {
                    let p =
                        self.encode_pixel(pixels.pixel(x, y).unwrap(), frame.source, profile)?;
                    pixels.set_pixel(x, y, p).map_err(io::Error::other)?;
                }
            }
        }
        if binding.profile.is_none() && frame.source != RgbProfile::Srgb {
            let dimensions = pixels.dimensions();
            for y in 0..dimensions.height() {
                for x in 0..dimensions.width() {
                    let color =
                        ProfiledColor::from_pixel(pixels.pixel(x, y).unwrap(), frame.source)
                            .convert(RgbProfile::Srgb)
                            .color
                            .to_pixel();
                    pixels.set_pixel(x, y, color).map_err(io::Error::other)?;
                }
            }
        }
        Ok(EncodedFrame {
            pixels,
            token: binding.token,
            output: binding.output,
            execution: "cpu",
        })
    }
    /// Vector callers retain installed SDK quantized-layer/linear-sample semantics. CPU fallback is
    /// permitted only by Auto; Gpu refuses unavailable/unsupported execution instead of hiding it.
    pub fn scene(
        &mut self,
        scene: &VectorScene,
        binding: &OutputBinding,
        backend: FinalBackend,
    ) -> io::Result<EncodedFrame> {
        self.prepare_binding(binding, backend);
        let profile = binding
            .profile
            .clone()
            .ok_or_else(|| invalid("ICC scene requires an assigned profile"))?;
        let renderer = if backend == FinalBackend::Cpu {
            Renderer::software()
        } else {
            if self.renderer.is_none() {
                self.renderer = Some(Renderer::new());
            }
            return self
                .renderer
                .as_ref()
                .unwrap()
                .render_vector_with_icc_final_cached(
                    scene,
                    profile,
                    backend.policy(),
                    &mut self.packing,
                )
                .map(|frame| EncodedFrame {
                    pixels: frame.surface().clone(),
                    token: binding.token,
                    output: binding.output,
                    execution: if matches!(
                        frame,
                        crate::managed_renderer::ManagedVectorFinalFrame::Gpu(_)
                    ) {
                        "vulkan"
                    } else {
                        "cpu"
                    },
                })
                .map_err(io::Error::other);
        };
        renderer
            .render_vector_with_icc_final(scene, profile, backend.policy())
            .map(|frame| EncodedFrame {
                pixels: frame.surface().clone(),
                token: binding.token,
                output: binding.output,
                execution: "cpu",
            })
            .map_err(io::Error::other)
    }
}

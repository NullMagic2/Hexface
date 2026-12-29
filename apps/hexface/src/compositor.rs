//! Module: hexface.compositor
//! Purpose: Own desktop scene policy and the lifetime of the optional native compositor.
//! Created: 2026-12-08
//! Architecture: A separate Rust worker reads typed xfwm4 settings. The installed SDK supplies
//! authentication, maps and output scales; an exclusive bounded wire owner handles rendering.
mod color;
mod native;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
pub use native::DesktopCompositor;
use std::collections::BTreeMap;
use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
pub const STATUS: &[u8] = b"_HEXFACE_COMPOSITOR";
pub const CONTEXT: &[u8] = b"_HEXFACE_WM_INTERACTION";
const TICK: Duration = Duration::from_millis(10);
const REFRESH: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_secs(1);
pub const MAX_WINDOWS: usize = 1024;
pub const MAX_RECTS: usize = 4096;
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;
pub const MAX_DIMENSION: u16 = 16384;
const PERCENT: u32 = 100;
pub const ZOOM_STEP: u32 = 25;
pub const MAX_ZOOM: u32 = 800;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Vblank {
    Auto,
    Off,
    Present,
    Glx,
}

pub const FALLBACK_GLX: u32 = 1;
pub const FALLBACK_MISSING_PRESENT: u32 = 2;
pub const FALLBACK_ZOOM_GRAB: u32 = 4;
pub const FALLBACK_PRESENT_TIMEOUT: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentationPlan {
    pub use_present: bool,
    pub fallback: u32,
}

impl PresentationPlan {
    pub fn resolve(mode: Vblank, available: bool) -> Self {
        Self {
            use_present: matches!(mode, Vblank::Auto | Vblank::Present) && available,
            fallback: match mode {
                Vblank::Glx => FALLBACK_GLX,
                Vblank::Present if !available => FALLBACK_MISSING_PRESENT,
                _ => 0,
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositorPreferences {
    pub enabled: bool,
    pub vblank: Vblank,
    pub frame_opacity: u32,
    pub inactive_opacity: u32,
    pub move_opacity: u32,
    pub resize_opacity: u32,
    pub popup_opacity: u32,
    pub shadow_opacity: u32,
    pub frame_shadow: bool,
    pub dock_shadow: bool,
    pub popup_shadow: bool,
    pub shadow_x: i32,
    pub shadow_y: i32,
    pub shadow_width: i32,
    pub shadow_height: i32,
    pub unredirect: bool,
    pub zoom_desktop: bool,
    pub zoom_pointer: bool,
    pub zoom_percent: u32,
    pub easy_click: String,
}

impl Default for CompositorPreferences {
    fn default() -> Self {
        Self::from_values(&BTreeMap::new()).expect("Native compositor defaults")
    }
}

impl CompositorPreferences {
    pub fn from_values(values: &BTreeMap<String, V>) -> io::Result<Self> {
        let boolean = |key: &str, default| match values.get(&format!("/general/{key}")) {
            None => Ok(default),
            Some(V::Bool(v)) => Ok(*v),
            _ => Err(io::Error::other("Compositor preference requires bool")),
        };
        let number = |key: &str, default, low, high| {
            let v = match values.get(&format!("/general/{key}")) {
                None => default,
                Some(V::I32(v)) => *v,
                _ => return Err(io::Error::other("Compositor preference requires int")),
            };
            if (low..=high).contains(&v) {
                Ok(v)
            } else {
                Err(io::Error::other("Compositor preference outside range"))
            }
        };
        let vblank = match values.get("/general/vblank_mode") {
            None => Vblank::Auto,
            Some(V::String(s)) => match s.as_str() {
                "auto" => Vblank::Auto,
                "off" => Vblank::Off,
                "xpresent" => Vblank::Present,
                "glx" => Vblank::Glx,
                _ => return Err(io::Error::other("Unknown compositor vblank mode")),
            },
            _ => return Err(io::Error::other("Vblank mode requires string")),
        };
        let easy_click = match values.get("/general/easy_click") {
            None => "Alt".into(),
            Some(V::String(s))
                if ["Alt", "Super", "Control", "Meta", "Hyper", "none"].contains(&s.as_str()) =>
            {
                s.clone()
            }
            _ => return Err(io::Error::other("Invalid compositor zoom modifier")),
        };
        Ok(Self {
            enabled: boolean("use_compositing", false)?,
            vblank,
            frame_opacity: number("frame_opacity", 100, 0, 100)? as u32,
            inactive_opacity: number("inactive_opacity", 100, 0, 100)? as u32,
            move_opacity: number("move_opacity", 100, 0, 100)? as u32,
            resize_opacity: number("resize_opacity", 100, 0, 100)? as u32,
            popup_opacity: number("popup_opacity", 100, 0, 100)? as u32,
            shadow_opacity: number("shadow_opacity", 50, 0, 100)? as u32,
            frame_shadow: boolean("show_frame_shadow", true)?,
            dock_shadow: boolean("show_dock_shadow", true)?,
            popup_shadow: boolean("show_popup_shadow", false)?,
            shadow_x: number("shadow_delta_x", 0, -128, 128)?,
            shadow_y: number("shadow_delta_y", -3, -128, 128)?,
            shadow_width: number("shadow_delta_width", 0, -128, 128)?,
            shadow_height: number("shadow_delta_height", 0, -128, 128)?,
            unredirect: boolean("unredirect_overlays", true)?,
            zoom_desktop: boolean("zoom_desktop", true)?,
            zoom_pointer: boolean("zoom_pointer", true)?,
            zoom_percent: number("zoom_percent", 100, 100, MAX_ZOOM as i32)? as u32,
            easy_click,
        })
    }

    /// Report server-side shadow coverage to [`hextk::effects::ShadowEffect`] so client and
    /// compositor never double-draw shadows (`FX16`).
    pub const fn shadow_support(&self) -> hextk::effects::CompositorShadowSupport {
        if !self.enabled || self.shadow_opacity == 0 {
            hextk::effects::CompositorShadowSupport::ClientSideOnly
        } else if self.frame_shadow && self.dock_shadow && self.popup_shadow {
            hextk::effects::CompositorShadowSupport::ServerSideAll
        } else if self.frame_shadow {
            hextk::effects::CompositorShadowSupport::ServerSideFramesOnly
        } else {
            hextk::effects::CompositorShadowSupport::ClientSideOnly
        }
    }

    /// Report X11 compositor inactive-window color capability (`FX22`): supports non-destructive
    /// alpha dimming while honestly reporting no per-window saturation shader on XRender/Present.
    pub const fn color_capability(&self) -> hextk::effects::BackendColorCapability {
        hextk::effects::BackendColorCapability {
            supports_dimming: self.enabled,
            supports_saturation: false,
        }
    }

    /// Derive effective compositor scene parameters honoring [`hextk::effects::EffectSettings`]
    /// (`FX12` transparency, `FX16` shadows, `FX22` inactive-window dimming) without mutating
    /// saved Xfconf preferences.
    pub fn with_effect_settings(&self, effects: &hextk::effects::EffectSettings) -> Self {
        let mut out = self.clone();
        if !effects.effective_transparency().should_sample_backdrop() {
            out.popup_opacity = PERCENT;
            out.frame_opacity = PERCENT;
        }
        if !effects.effective_shadows().needs_shadow_pass() {
            out.frame_shadow = false;
            out.dock_shadow = false;
            out.popup_shadow = false;
        }
        let inactive = effects
            .effective_inactive_windows()
            .resolve_window(false, self.color_capability());
        if !effects.effective_inactive_windows().needs_inactive_pass() {
            out.inactive_opacity = PERCENT;
        } else if inactive.dimming_applied && out.inactive_opacity == PERCENT {
            out.inactive_opacity =
                (inactive.opacity * PERCENT as f32).round().clamp(15.0, 100.0) as u32;
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SceneRect {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
}

impl SceneRect {
    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (i64::from(self.x) + i64::from(self.width))
            .min(i64::from(other.x) + i64::from(other.width));
        let bottom = (i64::from(self.y) + i64::from(self.height))
            .min(i64::from(other.y) + i64::from(other.height));
        (right > i64::from(x) && bottom > i64::from(y)).then(|| Self {
            x,
            y,
            width: (right - i64::from(x)) as u16,
            height: (bottom - i64::from(y)) as u16,
        })
    }

    /// The smallest rectangle around both.
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + i32::from(self.width)).max(other.x + i32::from(other.width));
        let bottom = (self.y + i32::from(self.height)).max(other.y + i32::from(other.height));
        Self {
            x,
            y,
            width: (right - x).min(i32::from(u16::MAX)) as u16,
            height: (bottom - y).min(i32::from(u16::MAX)) as u16,
        }
    }
}

pub fn opacity(native: u32, percent: u32) -> u16 {
    ((u64::from(native) * u64::from(percent.min(PERCENT)) * u64::from(u16::MAX))
        / (u64::from(u32::MAX) * u64::from(PERCENT))) as u16
}

pub fn zoom_transform(percent: u32, anchor: (i32, i32)) -> io::Result<[i32; 9]> {
    const FIXED: i64 = 1 << 16;
    if !(PERCENT..=MAX_ZOOM).contains(&percent) {
        return Err(io::Error::other("Zoom outside range"));
    }
    let ratio = FIXED * i64::from(PERCENT) / i64::from(percent);
    let tx = i64::from(anchor.0) * (FIXED - ratio);
    let ty = i64::from(anchor.1) * (FIXED - ratio);
    Ok([
        ratio as i32,
        0,
        i32::try_from(tx).map_err(io::Error::other)?,
        0,
        ratio as i32,
        i32::try_from(ty).map_err(io::Error::other)?,
        0,
        0,
        FIXED as i32,
    ])
}

#[derive(Debug)]
pub(crate) struct PresentationTimeout;

impl std::fmt::Display for PresentationTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Present idle deadline exceeded; buffer was not reused")
    }
}

impl std::error::Error for PresentationTimeout {}

pub(crate) struct CompositorService {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CompositorService {
    pub(crate) fn start(display: &str, wm: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let display = display.to_owned();
        let thread = std::thread::spawn(move || {
            let color = crate::color_policy::ColorFeed::start(&display, "compositor-supervisor");
            let mut channel = None;
            let mut config = CompositorPreferences::default();
            let mut engine = None;
            let mut refresh = Instant::now() - REFRESH;
            let mut retry = Instant::now() - RETRY;
            let mut diagnostic = String::new();
            let mut force_off = false;
            while !ended.load(Ordering::Acquire) {
                if refresh.elapsed() >= REFRESH {
                    refresh = Instant::now();
                    if channel.is_none() && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
                        channel = XfconfChannel::connect_session("xfwm4").ok();
                    }
                    if let Some(c) = &mut channel {
                        if c.refresh().is_err() {
                            channel = None;
                        } else {
                            match CompositorPreferences::from_values(c.cached_properties()) {
                                Ok(v) => {
                                    if config.vblank != v.vblank || config.enabled != v.enabled {
                                        force_off = false;
                                    }
                                    config = v;
                                }
                                Err(e) => {
                                    let s = e.to_string();
                                    if s != diagnostic {
                                        eprintln!("Hexface compositor retained preferences: {s}");
                                        diagnostic = s;
                                    }
                                }
                            }
                        }
                    }
                    if !config.enabled
                        && !color
                            .snapshot()
                            .snapshot
                            .as_ref()
                            .is_some_and(|s| s.needs_final_pass())
                    {
                        engine = None;
                    }
                }
                if (config.enabled
                    || color
                        .snapshot()
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.needs_final_pass()))
                    && engine.is_none()
                    && retry.elapsed() >= RETRY
                {
                    retry = Instant::now();
                    match DesktopCompositor::connect(&display) {
                        Ok(mut c) => {
                            c.set_wm_owner(wm);
                            engine = Some(c);
                            diagnostic.clear();
                        }
                        Err(e) => {
                            let s = e.to_string();
                            if s != diagnostic {
                                eprintln!("Hexface compositor unavailable: {s}");
                                diagnostic = s;
                            }
                        }
                    }
                }
                if let Some(c) = &mut engine {
                    let mut effective = config.clone();
                    if !config.enabled {
                        effective.enabled = true;
                        effective.frame_opacity = PERCENT;
                        effective.inactive_opacity = PERCENT;
                        effective.move_opacity = PERCENT;
                        effective.resize_opacity = PERCENT;
                        effective.popup_opacity = PERCENT;
                        effective.frame_shadow = false;
                        effective.dock_shadow = false;
                        effective.popup_shadow = false;
                        effective.unredirect = false;
                        effective.zoom_desktop = false;
                        effective.zoom_percent = PERCENT;
                    }
                    if force_off {
                        effective.vblank = Vblank::Off;
                    }
                    c.set_presentation_fallback(force_off);
                    if let Err(e) = c.tick(&effective) {
                        if e.get_ref()
                            .is_some_and(|error| error.is::<PresentationTimeout>())
                        {
                            force_off = true;
                        }
                        eprintln!("Hexface compositor retired context: {e}");
                        engine = None;
                        retry = Instant::now();
                    }
                }
                std::thread::sleep(TICK);
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for CompositorService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

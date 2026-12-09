//! Module: hexface.window_geometry
//! Purpose: Resolve explicit ICCCM gravity and legal free-window size requests.
//! Created: 2026-12-07
//! Architecture: Application geometry uses installed SDK constraints and physical pixels.
//! Explicit gravity maps a virtual undecorated client reference to decorated client coordinates;
//! absent legacy hints preserve the native content-origin convention. Impossible sizes are refused.
use crate::PixelRect;
use crate::desktop_snap::{DesktopSnapConstraints, DesktopSnapSize};
use crate::desktop_wm::DesktopFrameExtents;
use std::io;
const STATIC_GRAVITY: u32 = 10;
const MAX_GRAVITY: u32 = 10;
const GROWTH: u32 = 2;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowGravity(u32);
impl Default for WindowGravity {
    fn default() -> Self {
        Self(STATIC_GRAVITY)
    }
}
impl WindowGravity {
    pub fn new(value: u32) -> io::Result<Self> {
        if !(1..=MAX_GRAVITY).contains(&value) {
            return Err(io::Error::other("Unsupported window gravity"));
        }
        Ok(Self(value))
    }
    pub fn code(self) -> u32 {
        self.0
    }
    pub fn offset(self, e: DesktopFrameExtents) -> (i64, i64) {
        let horizontal = match self.0 {
            1 | 4 | 7 => i64::from(e.left),
            2 | 5 | 8 => (i64::from(e.left) - i64::from(e.right)) / 2,
            3 | 6 | 9 => -i64::from(e.right),
            _ => 0,
        };
        let vertical = match self.0 {
            1..=3 => i64::from(e.top),
            4..=6 => (i64::from(e.top) - i64::from(e.bottom)) / 2,
            7..=9 => -i64::from(e.bottom),
            _ => 0,
        };
        (horizontal, vertical)
    }
    pub fn position(
        self,
        current: PixelRect,
        size: DesktopSnapSize,
        x: Option<i64>,
        y: Option<i64>,
        extents: DesktopFrameExtents,
    ) -> Option<PixelRect> {
        let (dx, dy) = self.offset(extents);
        let (hx, hy) = match self.0 {
            2 | 5 | 8 => (1, 0),
            3 | 6 | 9 => (2, 0),
            _ => (0, 0),
        };
        let vy = match self.0 {
            4..=6 => 1,
            7..=9 => 2,
            _ => hy,
        };
        let px = x
            .and_then(|x| x.checked_add(dx))
            .unwrap_or(current.x() + (i64::from(current.width()) - i64::from(size.width)) * hx / 2);
        let py = y.and_then(|y| y.checked_add(dy)).unwrap_or(
            current.y() + (i64::from(current.height()) - i64::from(size.height)) * vy / 2,
        );
        PixelRect::new(px, py, size.width, size.height).ok()
    }
}

pub fn legal_size(
    constraints: DesktopSnapConstraints,
    requested: DesktopSnapSize,
    limit: DesktopSnapSize,
) -> Option<DesktopSnapSize> {
    if constraints.minimum.width > limit.width || constraints.minimum.height > limit.height {
        return None;
    }
    let maximum = constraints.maximum.unwrap_or(limit);
    if maximum.width < constraints.minimum.width || maximum.height < constraints.minimum.height {
        return None;
    }
    let mut capacity = DesktopSnapSize {
        width: requested
            .width
            .max(constraints.minimum.width)
            .max(constraints.base.width)
            .min(maximum.width)
            .min(limit.width),
        height: requested
            .height
            .max(constraints.minimum.height)
            .max(constraints.base.height)
            .min(maximum.height)
            .min(limit.height),
    };
    loop {
        if let Ok(size) = constraints.fit(capacity) {
            return Some(size);
        }
        let next = DesktopSnapSize {
            width: capacity
                .width
                .saturating_mul(GROWTH)
                .min(maximum.width)
                .min(limit.width),
            height: capacity
                .height
                .saturating_mul(GROWTH)
                .min(maximum.height)
                .min(limit.height),
        };
        if next == capacity {
            return None;
        }
        capacity = next;
    }
}

/// Native monitor indices retain Xinerama order. Stale or unrepresentable spans are refused.
pub fn fullscreen_span(monitors: &[PixelRect], indices: [u32; 4]) -> Option<PixelRect> {
    let selected = indices.map(|n| monitors.get(n as usize).copied());
    let [Some(top), Some(bottom), Some(left), Some(right)] = selected else {
        return None;
    };
    let x = [top.x(), bottom.x(), left.x(), right.x()]
        .into_iter()
        .min()?;
    let y = [top.y(), bottom.y(), left.y(), right.y()]
        .into_iter()
        .min()?;
    let end_x = [top.right(), bottom.right(), left.right(), right.right()]
        .into_iter()
        .max()?;
    let end_y = [top.bottom(), bottom.bottom(), left.bottom(), right.bottom()]
        .into_iter()
        .max()?;
    let width = u32::try_from(end_x - x).ok()?;
    let height = u32::try_from(end_y - y).ok()?;
    if x < i64::from(i16::MIN)
        || y < i64::from(i16::MIN)
        || x > i64::from(i16::MAX)
        || y > i64::from(i16::MAX)
        || width > u32::from(u16::MAX)
        || height > u32::from(u16::MAX)
    {
        return None;
    }
    PixelRect::new(x, y, width, height).ok()
}

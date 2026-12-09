//! Module: hexface.window_magnetism
//! Purpose: Resolve configurable magnetic frame edges independently of layout tiling.
//! Created: 2026-12-07
//! Architecture: Typed xfwm4 preferences feed a pure physical-root geometry solver. The WM supplies
//! fresh visible same-layer frame/strut snapshots on each movement. Move resistance follows the
//! downloaded Xfwm clientSnapPosition crossing/direction rule; resize attracts active edges while
//! retaining the opposite edges. Installed SDK rectangles and exact scales remain the geometry boundary.
use crate::geometry::PixelRect;
use crate::scaling::ScaleFactor;
use crate::xfconf::XfconfValue;
use std::collections::BTreeMap;
use std::io;

const DEFAULT_WIDTH: u32 = 10;
const MAX_WIDTH: u32 = 100;
const MAX_OBSTACLES: usize = 1024;
const BORDER_PRIORITY: u8 = 0;
const WINDOW_PRIORITY: u8 = 1;
const RESIZE_EDGE_PADDING: i64 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MagneticPreferences {
    pub snap_width: u32,
    pub snap_to_border: bool,
    pub snap_to_windows: bool,
    pub snap_resist: bool,
}

impl Default for MagneticPreferences {
    fn default() -> Self {
        Self {
            snap_width: DEFAULT_WIDTH,
            snap_to_border: true,
            snap_to_windows: false,
            snap_resist: false,
        }
    }
}

impl MagneticPreferences {
    /// Width is logical pixels, zero disables attraction, and invalid input rejects the complete
    /// candidate. Callers can retain their previous valid policy rather than silently resetting it.
    pub fn from_values(values: &BTreeMap<String, XfconfValue>) -> io::Result<Self> {
        let defaults = Self::default();
        let boolean = |name: &str, fallback| match values.get(&format!("/general/{name}")) {
            None => Ok(fallback),
            Some(XfconfValue::Bool(value)) => Ok(*value),
            _ => Err(io::Error::other(format!("{name} requires a boolean"))),
        };
        let snap_width = match values.get("/general/snap_width") {
            None => defaults.snap_width,
            Some(XfconfValue::I32(width)) if (0..=MAX_WIDTH as i32).contains(width) => {
                *width as u32
            }
            _ => return Err(io::Error::other("snap_width requires int32 in 0..100")),
        };
        Ok(Self {
            snap_width,
            snap_to_border: boolean("snap_to_border", defaults.snap_to_border)?,
            snap_to_windows: boolean("snap_to_windows", defaults.snap_to_windows)?,
            snap_resist: boolean("snap_resist", defaults.snap_resist)?,
        })
    }

    pub fn apply(
        &self,
        previous: PixelRect,
        requested: PixelRect,
        output: PixelRect,
        obstacles: &[MagneticObstacle],
        scale: ScaleFactor,
        interaction: MagneticInteraction,
    ) -> io::Result<PixelRect> {
        if self.snap_width > MAX_WIDTH || obstacles.len() > MAX_OBSTACLES {
            return Err(io::Error::other("Magnetic policy exceeds its bounds"));
        }
        if requested.is_empty() || previous.is_empty() || output.is_empty() {
            return Err(io::Error::other("Magnetic geometry must be nonempty"));
        }
        if let MagneticInteraction::Resize(edges) = interaction {
            if edges.left && edges.right || edges.top && edges.bottom {
                return Err(io::Error::other(
                    "Opposite resize edges cannot move together",
                ));
            }
        }
        if self.snap_width == 0 || !self.snap_to_border && !self.snap_to_windows {
            return Ok(requested);
        }
        let width = scale
            .snap_edge(i64::from(self.snap_width))
            .map_err(io::Error::other)?
            .max(1) as u64;
        let mut horizontal = None;
        let mut vertical = None;
        let mut consider = |target: PixelRect, border: bool| {
            let priority = if border {
                BORDER_PRIORITY
            } else {
                WINDOW_PRIORITY
            };
            match interaction {
                MagneticInteraction::Move => {
                    if border {
                        choose(
                            &mut horizontal,
                            correction(
                                requested.x(),
                                target.x(),
                                width,
                                !self.snap_resist
                                    || requested.x() <= target.x() && requested.x() < previous.x(),
                                priority,
                            ),
                        );
                        choose(
                            &mut horizontal,
                            correction(
                                requested.right(),
                                target.right(),
                                width,
                                !self.snap_resist
                                    || requested.right() >= target.right()
                                        && requested.x() > previous.x(),
                                priority,
                            ),
                        );
                        choose(
                            &mut vertical,
                            correction(
                                requested.y(),
                                target.y(),
                                width,
                                !self.snap_resist
                                    || requested.y() <= target.y() && requested.y() < previous.y(),
                                priority,
                            ),
                        );
                        choose(
                            &mut vertical,
                            correction(
                                requested.bottom(),
                                target.bottom(),
                                width,
                                !self.snap_resist
                                    || requested.bottom() >= target.bottom()
                                        && requested.y() > previous.y(),
                                priority,
                            ),
                        );
                    } else {
                        if overlaps(
                            requested.y(),
                            requested.bottom(),
                            target.y(),
                            target.bottom(),
                        ) {
                            choose(
                                &mut horizontal,
                                correction(
                                    requested.x(),
                                    target.right(),
                                    width,
                                    !self.snap_resist
                                        || requested.x() <= target.right()
                                            && requested.x() < previous.x(),
                                    priority,
                                ),
                            );
                            choose(
                                &mut horizontal,
                                correction(
                                    requested.right(),
                                    target.x(),
                                    width,
                                    !self.snap_resist
                                        || requested.right() >= target.x()
                                            && requested.x() > previous.x(),
                                    priority,
                                ),
                            );
                        }
                        if overlaps(requested.x(), requested.right(), target.x(), target.right()) {
                            choose(
                                &mut vertical,
                                correction(
                                    requested.y(),
                                    target.bottom(),
                                    width,
                                    !self.snap_resist
                                        || requested.y() <= target.bottom()
                                            && requested.y() < previous.y(),
                                    priority,
                                ),
                            );
                            choose(
                                &mut vertical,
                                correction(
                                    requested.bottom(),
                                    target.y(),
                                    width,
                                    !self.snap_resist
                                        || requested.bottom() >= target.y()
                                            && requested.y() > previous.y(),
                                    priority,
                                ),
                            );
                        }
                    }
                }
                MagneticInteraction::Resize(edges) => {
                    if border
                        || resize_overlaps(
                            requested.y(),
                            requested.bottom(),
                            target.y(),
                            target.bottom(),
                        )
                    {
                        if edges.left || edges.right {
                            let edge = if edges.left {
                                requested.x()
                            } else {
                                requested.right()
                            };
                            for target in [target.x(), target.right()] {
                                choose(
                                    &mut horizontal,
                                    correction(edge, target, width, true, priority),
                                );
                            }
                        }
                    }
                    if border
                        || resize_overlaps(
                            requested.x(),
                            requested.right(),
                            target.x(),
                            target.right(),
                        )
                    {
                        if edges.top || edges.bottom {
                            let edge = if edges.top {
                                requested.y()
                            } else {
                                requested.bottom()
                            };
                            for target in [target.y(), target.bottom()] {
                                choose(
                                    &mut vertical,
                                    correction(edge, target, width, true, priority),
                                );
                            }
                        }
                    }
                }
            }
        };
        if self.snap_to_border {
            consider(output, true);
        }
        for obstacle in obstacles {
            if self.snap_to_windows && !obstacle.reserved_border
                || self.snap_to_border && obstacle.reserved_border
            {
                // A panel is an opposing frame edge, not a rectangle enclosing the subject.
                consider(obstacle.frame, false);
            }
        }
        let dx = horizontal.map_or(0, |c: Correction| c.delta);
        let dy = vertical.map_or(0, |c: Correction| c.delta);
        let add = |value: i64, delta: i64| {
            value
                .checked_add(delta)
                .ok_or_else(|| io::Error::other("Magnetic coordinate overflow"))
        };
        let (mut left, mut top, mut right, mut bottom) = (
            requested.x(),
            requested.y(),
            requested.right(),
            requested.bottom(),
        );
        match interaction {
            MagneticInteraction::Move => {
                left = add(left, dx)?;
                right = add(right, dx)?;
                top = add(top, dy)?;
                bottom = add(bottom, dy)?;
            }
            MagneticInteraction::Resize(edges) => {
                if edges.left {
                    left = add(left, dx)?.min(right - 1);
                }
                if edges.right {
                    right = add(right, dx)?.max(left + 1);
                }
                if edges.top {
                    top = add(top, dy)?.min(bottom - 1);
                }
                if edges.bottom {
                    bottom = add(bottom, dy)?.max(top + 1);
                }
            }
        }
        let width = u32::try_from(right - left).map_err(io::Error::other)?;
        let height = u32::try_from(bottom - top).map_err(io::Error::other)?;
        PixelRect::new(left, top, width, height).map_err(io::Error::other)
    }
}

/// Snapshots contain physical outer frames and no cached IDs. The WM filters its current visible
/// same-layer/workspace clients and validates that disappearing peers still exist before each call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MagneticObstacle {
    pub frame: PixelRect,
    pub reserved_border: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MagneticResizeEdges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MagneticInteraction {
    Move,
    Resize(MagneticResizeEdges),
}

#[derive(Clone, Copy)]
struct Correction {
    delta: i64,
    priority: u8,
    target: i64,
}

fn overlaps(start: i64, end: i64, other_start: i64, other_end: i64) -> bool {
    start <= other_end && other_start <= end
}

fn resize_overlaps(start: i64, end: i64, other_start: i64, other_end: i64) -> bool {
    overlaps(
        start.saturating_sub(RESIZE_EDGE_PADDING),
        end.saturating_add(RESIZE_EDGE_PADDING),
        other_start.saturating_sub(RESIZE_EDGE_PADDING),
        other_end.saturating_add(RESIZE_EDGE_PADDING),
    )
}

fn correction(
    origin: i64,
    target: i64,
    width: u64,
    eligible: bool,
    priority: u8,
) -> Option<Correction> {
    if !eligible || origin.abs_diff(target) > width {
        return None;
    }
    Some(Correction {
        delta: target.checked_sub(origin)?,
        priority,
        target,
    })
}

fn choose(best: &mut Option<Correction>, candidate: Option<Correction>) {
    if let Some(candidate) = candidate {
        let key = |c: Correction| (c.delta.unsigned_abs(), c.priority, c.target);
        if best.is_none_or(|current| key(candidate) < key(current)) {
            *best = Some(candidate);
        }
    }
}

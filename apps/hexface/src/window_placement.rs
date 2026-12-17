//! Module: hexface.window_placement
//! Purpose: Resolve configured placement and preserve reachable legal frame sizes.
//! Created: 2026-12-07
//! Architecture: The WM supplies physical workareas, pointer and visible obstacle snapshots.
//! Center/mouse ratio policy follows downloaded Xfwm placement.c; smart placement minimizes
//! overlap on bounded, deterministic edge candidates without iterating every screen pixel.
use crate::PixelRect;
use crate::desktop_snap::{DesktopSnapPoint, DesktopSnapSize};
use std::collections::BTreeSet;
use std::io;
const MAX_AXIS_CANDIDATES: usize = 128;
const PERCENT: u128 = 100;
const CASCADE: i64 = 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlacementMode {
    Center,
    Mouse,
    Smart,
}

impl PlacementMode {
    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "center" => Ok(Self::Center),
            "mouse" => Ok(Self::Mouse),
            "smart" => Ok(Self::Smart),
            _ => Err(io::Error::other("Invalid placement mode")),
        }
    }
}

pub fn keep_visible(frame: PixelRect, area: PixelRect) -> PixelRect {
    PixelRect::new(
        frame.x().clamp(
            area.x(),
            (area.right() - i64::from(frame.width())).max(area.x()),
        ),
        frame.y().clamp(
            area.y(),
            (area.bottom() - i64::from(frame.height())).max(area.y()),
        ),
        frame.width(),
        frame.height(),
    )
    .expect("Existing legal dimensions")
}

pub fn place(
    area: PixelRect,
    size: DesktopSnapSize,
    pointer: DesktopSnapPoint,
    mode: PlacementMode,
    ratio: u32,
    obstacles: &[PixelRect],
) -> PixelRect {
    let make = |x, y| {
        keep_visible(
            PixelRect::new(x, y, size.width, size.height).expect("Legal native size"),
            area,
        )
    };
    // Center, stepping down-right past windows already opened at that exact
    // spot, so a second window of the same app does not hide the first.
    let center = || {
        let mut x = area.x() + (i64::from(area.width()) - i64::from(size.width)) / 2;
        let mut y = area.y() + (i64::from(area.height()) - i64::from(size.height)) / 2;
        for _ in 0..16 {
            if !obstacles.iter().any(|o| (o.x(), o.y()) == (x, y)) {
                break;
            }
            x += CASCADE;
            y += CASCADE;
        }
        make(x, y)
    };
    let small = PERCENT * u128::from(size.width) * u128::from(size.height)
        < u128::from(ratio.min(PERCENT as u32))
            * u128::from(area.width())
            * u128::from(area.height());
    if mode != PlacementMode::Smart && (ratio >= PERCENT as u32 || small) {
        return if mode == PlacementMode::Mouse {
            make(
                pointer.x - i64::from(size.width / 2),
                pointer.y - i64::from(size.height / 2),
            )
        } else {
            center()
        };
    }
    if size.width >= area.width() && size.height >= area.height() {
        return center();
    }
    let xmax = (area.right() - i64::from(size.width)).max(area.x());
    let ymax = (area.bottom() - i64::from(size.height)).max(area.y());
    let mut xs = BTreeSet::from([area.x(), xmax]);
    let mut ys = BTreeSet::from([area.y(), ymax]);
    for obstacle in obstacles.iter().filter(|r| r.intersection(area).is_some()) {
        xs.extend([
            obstacle.right().clamp(area.x(), xmax),
            (obstacle.x() - i64::from(size.width)).clamp(area.x(), xmax),
        ]);
        ys.extend([
            obstacle.bottom().clamp(area.y(), ymax),
            (obstacle.y() - i64::from(size.height)).clamp(area.y(), ymax),
        ]);
    }
    // Sample an excessive edge inventory evenly, retaining both workarea boundaries.
    let sample = |values: BTreeSet<i64>| {
        let values: Vec<_> = values.into_iter().collect();
        let count = values.len().min(MAX_AXIS_CANDIDATES);
        (0..count)
            .map(|n| values[n * (values.len() - 1) / (count - 1).max(1)])
            .collect::<Vec<_>>()
    };
    let xs = sample(xs);
    let mut best = (u128::MAX, area.y(), area.x());
    for y in sample(ys) {
        for &x in &xs {
            let candidate = make(x, y);
            let overlap = obstacles
                .iter()
                .filter_map(|r| candidate.intersection(*r))
                .map(|r| u128::from(r.width()) * u128::from(r.height()))
                .sum();
            let score = (overlap, y, x);
            if score < best {
                best = score;
            }
            if overlap == 0 {
                return candidate;
            }
        }
    }
    make(best.2, best.1)
}

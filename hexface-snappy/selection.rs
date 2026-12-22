//! Module: hexface.snappy.selection
//! Purpose: Turn pointer movement over the frozen screen into an area of its picture.
//! Created: 2026-12-22
//! Architecture: Plain geometry without widgets. Areas are in picture pixels; a View maps them
//! to the window, which has its own size on scaled displays.
use crate::capture::Area;

/// Smallest side worth keeping, in pixels. A plain click selects nothing.
const LEAST: i32 = 2;

pub type Point = [f64; 2];

/// How a picture lies on the window: evenly scaled and centred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f64,
    pub offset: Point,
    pub size: [i32; 2],
}

impl View {
    pub fn new(window: [i32; 2], size: [i32; 2]) -> Self {
        let fit = |side: usize| f64::from(window[side].max(1)) / f64::from(size[side].max(1));
        let scale = fit(0).min(fit(1));
        let gap = |side: usize| (f64::from(window[side]) - f64::from(size[side]) * scale) / 2.;
        Self {
            scale,
            offset: [gap(0), gap(1)],
            size,
        }
    }

    /// The picture position under a window position, kept inside the picture.
    pub fn point(&self, at: Point) -> Point {
        [0, 1].map(|side| {
            let value = (at[side] - self.offset[side]) / self.scale;
            value.clamp(0., f64::from(self.size[side]))
        })
    }

    /// Left, top, right and bottom of an area on the window.
    pub fn bounds(&self, area: Area) -> [f64; 4] {
        let place = |value: i32, side: usize| f64::from(value) * self.scale + self.offset[side];
        [
            place(area.x, 0),
            place(area.y, 1),
            place(area.x + area.width, 0),
            place(area.y + area.height, 1),
        ]
    }
}

/// A pointer movement in progress. The area reaches from the fixed point to the pointer; in a
/// direction that does not move, it reaches to the held value instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    fixed: Point,
    held: [Option<f64>; 2],
}

impl Drag {
    /// Near an edge of the area the drag moves that edge or corner. Anywhere else, inside the
    /// area too, it starts a new one.
    pub fn start(area: Option<Area>, at: Point, near: f64) -> (Self, bool) {
        let new = Self {
            fixed: at,
            held: [None; 2],
        };
        let Some(area) = area else {
            return (new, false);
        };
        let sides = [
            [area.x, area.x + area.width].map(f64::from),
            [area.y, area.y + area.height].map(f64::from),
        ];
        let close =
            |side: usize| at[side] >= sides[side][0] - near && at[side] <= sides[side][1] + near;
        if !close(0) || !close(1) {
            return (new, false);
        }
        // For each direction: the edge that stays when the pointer took the opposite one.
        let stays = [0, 1].map(|side| {
            let [first, last] = sides[side];
            if (at[side] - first).abs() <= near {
                Some(last)
            } else if (at[side] - last).abs() <= near {
                Some(first)
            } else {
                None
            }
        });
        if stays == [None; 2] {
            return (new, false);
        }
        let resize = Self {
            fixed: [0, 1].map(|side| stays[side].unwrap_or(sides[side][0])),
            held: [0, 1].map(|side| match stays[side] {
                Some(_) => None,
                None => Some(sides[side][1]),
            }),
        };
        (resize, true)
    }

    pub fn area(&self, at: Point, size: [i32; 2]) -> Option<Area> {
        let span = |side: usize| {
            let other = self.held[side].unwrap_or(at[side]);
            let limit = f64::from(size[side]);
            let first = self.fixed[side].min(other).clamp(0., limit).floor() as i32;
            let last = self.fixed[side].max(other).clamp(0., limit).ceil() as i32;
            (first, last - first)
        };
        let ((x, width), (y, height)) = (span(0), span(1));
        (width >= LEAST && height >= LEAST).then_some(Area {
            x,
            y,
            width,
            height,
        })
    }
}

/// Where the eight handles are drawn, on the corners and the middles of the edges.
pub fn handles([left, top, right, bottom]: [f64; 4]) -> [Point; 8] {
    let (middle, centre) = ((left + right) / 2., (top + bottom) / 2.);
    [
        [left, top],
        [middle, top],
        [right, top],
        [right, centre],
        [right, bottom],
        [middle, bottom],
        [left, bottom],
        [left, centre],
    ]
}

/// The four rectangles around an area that together cover the rest of the window.
pub fn around([left, top, right, bottom]: [f64; 4], [width, height]: Point) -> [[f64; 4]; 4] {
    [
        [0., 0., width, top],
        [0., bottom, width, height],
        [0., top, left, bottom],
        [right, top, width, bottom],
    ]
}

/// A place for a small window next to a recorded area, where the video does not show it. The
/// areas are in desktop coordinates. None is left when the area fills its only monitor.
pub fn beside(
    area: Area,
    screens: &[Area],
    [width, height]: [i32; 2],
    gap: i32,
) -> Option<[i32; 2]> {
    let (own, others) = screens.split_first()?;
    let x =
        (area.x + (area.width - width) / 2).clamp(own.x, (own.x + own.width - width).max(own.x));
    let below = area.y + area.height + gap;
    if below + height <= own.y + own.height {
        return Some([x, below]);
    }
    let above = area.y - gap - height;
    if above >= own.y {
        return Some([x, above]);
    }
    let other = others.first()?;
    Some([
        other.x + (other.width - width) / 2,
        other.y + other.height - height - gap,
    ])
}

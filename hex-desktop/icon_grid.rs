//! Module: hexface.hex_desktop.icon_grid
//! Purpose: Checked source gravity, distributed grid spacing and collision-free icon placement.
//! Created: 2026-12-09
//! Architecture: Logical workarea coordinates come from the native WM. Overflow uses scrollable
//! pages rather than dropping items; saved out-of-range coordinates remain recoverable hints.
/// Logical pixels shared by both desktop hosts before output scaling.
pub const DESKTOP_ICON_EDGE: u32 = 56;
pub const DESKTOP_EXTRA_LEFT: u32 = 12;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    pub row: u16,
    pub col: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub icon: u32,
    pub label_height: u32,
    pub label_width: u32,
    pub spacing: u32,
    pub padding: u32,
}
impl Metrics {
    pub fn source(icon: u32, font_px: u32) -> io::Result<Self> {
        if !(1..=512).contains(&icon) || !(1..=256).contains(&font_px) {
            return Err(io::Error::other("Invalid icon/font dimensions"));
        }
        Ok(Self {
            icon,
            label_height: font_px * 2,
            label_width: (icon * 19).div_ceil(10),
            spacing: 2,
            padding: 6,
        })
    }
    pub fn slot(self) -> io::Result<u32> {
        let padding = self.padding.checked_mul(2);
        let w = padding.and_then(|p| self.label_width.max(self.icon).checked_add(p));
        let h = padding
            .and_then(|p| self.spacing.checked_add(p))
            .and_then(|p| p.checked_add(4))
            .and_then(|p| self.icon.checked_add(self.label_height)?.checked_add(p));
        w.zip(h)
            .map(|(w, h)| w.max(h))
            .filter(|n| *n > 0 && *n <= 4096)
            .ok_or_else(|| io::Error::other("Icon cell geometry bound"))
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    pub area: Area,
    pub rows: u16,
    pub cols: u16,
    pub slot: [u32; 2],
    pub margin: [u32; 2],
    pub gap: [u32; 2],
    pub gravity: u8,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub cell: Cell,
    pub page: u16,
    pub bounds: Area,
    pub restored: bool,
}
impl Grid {
    pub fn new(area: Area, metrics: Metrics, gravity: u8) -> io::Result<Option<Self>> {
        if gravity > 7 || area.width > 32768 || area.height > 32768 {
            return Err(io::Error::other("Grid gravity/workarea bound"));
        }
        if area.width == 0 || area.height == 0 {
            return Ok(None);
        }
        let slot = metrics.slot()?;
        // The vertical edge keeps the first row a little clear of the top.
        let axis = |length: u32, edge: u32| -> (u16, u32, u32, u32) {
            let cell = slot;
            let fit = if length >= cell + 16 { 8 } else { 0 };
            let count = (length.saturating_sub(fit * 2) / cell).clamp(1, 512) as u16;
            let rest = length.saturating_sub(u32::from(count) * cell);
            // The wider edge comes out of the gaps, never out of a row.
            let margin = if rest >= edge * 2 { edge.max(fit) } else { fit };
            let gap = if count > 1 {
                rest.saturating_sub(margin * 2) / u32::from(count - 1)
            } else {
                1
            };
            let edge = (rest - u32::from(count - 1) * gap) / 2;
            (count, cell, edge, gap)
        };
        let (cols, w, xmargin, xgap) = axis(area.width, 8);
        let (rows, h, ymargin, ygap) = axis(area.height, (slot / 8).max(8));
        Ok(Some(Self {
            area,
            rows,
            cols,
            slot: [w, h],
            margin: [xmargin, ymargin],
            gap: [xgap, ygap],
            gravity,
        }))
    }
    /// The cell nearest a point given relative to this grid's monitor.
    pub fn cell_at(&self, point: [i32; 2]) -> Cell {
        let axis = |p: i32, i: usize, count: u16| {
            let pitch = (self.slot[i] + self.gap[i]).max(1);
            let offset = (p - [self.area.x, self.area.y][i] - self.margin[i] as i32).max(0) as u32;
            ((offset + pitch / 2) / pitch).min(u32::from(count) - 1) as u16
        };
        Cell {
            col: axis(point[0], 0, self.cols),
            row: axis(point[1], 1, self.rows),
        }
    }
    /// A cell's top-left corner relative to this grid's monitor.
    pub fn origin(&self, cell: Cell) -> [i32; 2] {
        let axis = |n: u16, i: usize| {
            [self.area.x, self.area.y][i]
                + (self.margin[i] + u32::from(n) * (self.slot[i] + self.gap[i])) as i32
        };
        [axis(cell.col, 0), axis(cell.row, 1)]
    }
    pub fn capacity(&self) -> usize {
        usize::from(self.rows) * usize::from(self.cols)
    }
    pub fn cells(&self) -> Vec<Cell> {
        let rows: Vec<u16> = if self.gravity & 4 != 0 {
            (0..self.rows).rev().collect()
        } else {
            (0..self.rows).collect()
        };
        let cols: Vec<u16> = if self.gravity & 2 != 0 {
            (0..self.cols).rev().collect()
        } else {
            (0..self.cols).collect()
        };
        if self.gravity & 1 != 0 {
            rows.iter()
                .flat_map(|r| cols.iter().map(move |c| Cell { row: *r, col: *c }))
                .collect()
        } else {
            cols.iter()
                .flat_map(|c| rows.iter().map(move |r| Cell { row: *r, col: *c }))
                .collect()
        }
    }
    pub fn place(
        &self,
        ids: &[String],
        saved: &BTreeMap<String, Cell>,
    ) -> io::Result<BTreeMap<String, Placement>> {
        if ids.len() > 1024 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(io::Error::other("Duplicate/oversized grid inventory"));
        }
        let mut used = BTreeSet::new();
        let mut placements = BTreeMap::new();
        let bounds = |cell: Cell, page: u16| -> io::Result<Area> {
            let x = u64::from(self.margin[0])
                + u64::from(cell.col) * u64::from(self.slot[0] + self.gap[0]);
            let y = u64::from(self.margin[1])
                + u64::from(cell.row) * u64::from(self.slot[1] + self.gap[1])
                + u64::from(page) * u64::from(self.area.height.max(self.slot[1]));
            Ok(Area {
                x: i32::try_from(x).map_err(io::Error::other)?,
                y: i32::try_from(y).map_err(io::Error::other)?,
                width: self.slot[0],
                height: self.slot[1],
            })
        };
        for id in ids {
            if let Some(cell) = saved
                .get(id)
                .filter(|c| c.row < self.rows && c.col < self.cols)
            {
                if used.insert((0, *cell)) {
                    placements.insert(
                        id.clone(),
                        Placement {
                            cell: *cell,
                            page: 0,
                            bounds: bounds(*cell, 0)?,
                            restored: true,
                        },
                    );
                }
            }
        }
        let cells = self.cells();
        let mut next = 0usize;
        for id in ids {
            if placements.contains_key(id) {
                continue;
            }
            loop {
                let cell = cells[next % cells.len()];
                let page = u16::try_from(next / cells.len()).map_err(io::Error::other)?;
                next += 1;
                if used.insert((page, cell)) {
                    placements.insert(
                        id.clone(),
                        Placement {
                            cell,
                            page,
                            bounds: bounds(cell, page)?,
                            restored: false,
                        },
                    );
                    break;
                }
            }
        }
        Ok(placements)
    }
}

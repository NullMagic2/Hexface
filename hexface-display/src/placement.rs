//! Output-local logical coordinates are rounded only at shared edges.
//! Window positions, workareas, popup anchors and hit regions stay in root pixels.
use hextk::{PixelRect as Rect, ScaleFactor};
use std::io;
type Result<T> = io::Result<T>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub bounds: Rect,
    pub scale: ScaleFactor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu {
    pub viewport: Rect,
    pub row_height: u32,
    pub rows: usize,
}
fn error() -> io::Error {
    io::Error::other("Invalid desktop geometry")
}
fn rect(x: i64, y: i64, w: u32, h: u32) -> Result<Rect> {
    if w == 0 || h == 0 {
        return Err(error());
    }
    Rect::new(x, y, w, h).map_err(io::Error::other)
}
pub fn contains(b: Rect, x: i64, y: i64) -> bool {
    x >= b.x() && y >= b.y() && x < b.right() && y < b.bottom()
}
impl Output {
    pub fn pixels(self, logical: u32) -> Result<u32> {
        u32::try_from(
            self.scale
                .snap_edge(logical.into())
                .map_err(io::Error::other)?,
        )
        .map_err(|_| error())
    }
    pub fn physical(self, local: Rect) -> Result<Rect> {
        let r = self.scale.snap_rect(local).map_err(io::Error::other)?;
        rect(
            self.bounds.x().checked_add(r.x()).ok_or_else(error)?,
            self.bounds.y().checked_add(r.y()).ok_or_else(error)?,
            r.width(),
            r.height(),
        )
    }
    pub fn logical(self, x: i64, y: i64) -> Option<[f64; 2]> {
        contains(self.bounds, x, y).then(|| {
            [
                self.scale.physical_to_logical(x - self.bounds.x()),
                self.scale.physical_to_logical(y - self.bounds.y()),
            ]
        })
    }
    pub fn bottom_panel(self, height: u32) -> Result<Rect> {
        let h = self.pixels(height)?.min(self.bounds.height());
        rect(
            self.bounds.x(),
            self.bounds.bottom() - i64::from(h),
            self.bounds.width(),
            h,
        )
    }
    /// The actual panel edge wins over estimates based on a logical screen height.
    pub fn start_menu(
        self,
        panel: Rect,
        anchor_x: i64,
        width: u32,
        row_height: u32,
        rows: usize,
    ) -> Result<Menu> {
        let rh = self.pixels(row_height)?.max(1);
        let h = rh.saturating_mul(rows.try_into().map_err(|_| error())?);
        let viewport = self.fit_bottom_menu(panel, anchor_x, self.pixels(width)?, h)?;
        Ok(Menu {
            viewport,
            row_height: rh,
            rows,
        })
    }
    /// The native menu has already measured these dimensions in physical pixels.
    pub fn fit_bottom_menu(
        self,
        panel: Rect,
        anchor_x: i64,
        width: u32,
        height: u32,
    ) -> Result<Rect> {
        let b = self.bounds;
        let panel = panel.intersection(b).ok_or_else(error)?;
        let w = width.min(b.width());
        let h = height.min((panel.y() - b.y()) as u32);
        let x = anchor_x.clamp(b.x(), b.right() - i64::from(w));
        rect(x, panel.y() - i64::from(h), w, h)
    }
    pub fn shortcuts(self, area: Rect, count: usize) -> Result<Vec<Rect>> {
        let a = self.bounds.intersection(area).ok_or_else(error)?;
        let margin = self.pixels(10)?;
        let step = self.pixels(88)?.max(1);
        let w = self.pixels(96)?;
        let h = self.pixels(82)?;
        let rows = complete_rows(a.height(), margin, h, step.saturating_sub(h));
        let mut cells = Vec::new();
        for i in 0..count {
            let col = (i / rows) as i64;
            let row = (i % rows) as i64;
            let x = a.x() + i64::from(margin) + col * i64::from(self.pixels(102)?);
            let y = a.y() + i64::from(margin) + row * i64::from(step);
            let r = rect(x, y, w, h)?;
            if r.right() > a.right() || r.bottom() > a.bottom() {
                return Err(io::Error::other("Shortcut page is full"));
            }
            cells.push(r);
        }
        Ok(cells)
    }
}
pub fn complete_rows(height: u32, margin: u32, cell: u32, spacing: u32) -> usize {
    (height
        .saturating_sub(margin.saturating_mul(2))
        .saturating_add(spacing)
        / cell.saturating_add(spacing).max(1))
    .max(1) as usize
}
impl Menu {
    pub fn scroll_limit(self) -> u64 {
        (self.rows as u64 * u64::from(self.row_height))
            .saturating_sub(u64::from(self.viewport.height()))
    }
    pub fn hit(self, x: i64, y: i64, offset: u64) -> Option<usize> {
        if !contains(self.viewport, x, y) {
            return None;
        }
        let index = ((y - self.viewport.y()) as u64 + offset.min(self.scroll_limit()))
            / u64::from(self.row_height);
        (index < self.rows as u64).then_some(index as usize)
    }
}

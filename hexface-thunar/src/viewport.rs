//! Logical scroll units are rows in Details and Icons, columns in Compact.
//! Bounds and keyboard movement always refer to the same visible cell grid.
use crate::view::Mode;

#[derive(Clone, Copy, Debug, Default)]
pub struct Viewport {
    pub bounds: [u32; 4],
    pub cols: usize,
    pub rows: usize,
    pub compact: bool,
    pub max: usize,
    pub left_max: u32,
}
impl Viewport {
    pub fn new(
        bounds: [u32; 4],
        mode: Mode,
        cols: usize,
        rows: usize,
        count: usize,
        left_max: u32,
    ) -> Self {
        let compact = mode == Mode::Compact;
        let cols = cols.max(1);
        let rows = rows.max(1);
        let (line, visible) = if compact { (rows, cols) } else { (cols, rows) };
        Self {
            bounds,
            cols,
            rows,
            compact,
            max: count.div_ceil(line).saturating_sub(visible),
            left_max,
        }
    }
    pub fn stride(self) -> usize {
        if self.compact { self.rows } else { self.cols }.max(1)
    }
    pub fn page(self) -> usize {
        if self.compact { self.cols } else { self.rows }.max(1)
    }
    pub fn align(self, top: usize, focus: Option<usize>) -> usize {
        let mut offset = top / self.stride();
        if let Some(i) = focus {
            let pos = i / self.stride();
            offset = offset.clamp((pos + 1).saturating_sub(self.page()), pos);
        }
        offset.min(self.max) * self.stride()
    }
    pub fn step(self, top: usize, delta: isize) -> usize {
        if self.compact {
            // A resize can leave the first visible file between column boundaries.
            let next = top.saturating_add_signed(delta.saturating_mul(self.stride() as isize));
            return if next / self.stride() > self.max {
                self.max * self.stride()
            } else {
                next
            };
        }
        (top / self.stride())
            .saturating_add_signed(delta)
            .min(self.max)
            * self.stride()
    }
    pub fn movement(self, key: &str, focus: usize, last: usize) -> usize {
        let (dx, dy) = if self.compact {
            (self.rows, 1)
        } else {
            (1, self.cols)
        };
        match key {
            "Home" => 0,
            "End" => last,
            "Up" => focus.saturating_sub(dy),
            "Down" => (focus + dy).min(last),
            "Left" => focus.saturating_sub(dx),
            "Right" => (focus + dx).min(last),
            "Page_Up" => focus.saturating_sub(self.rows * self.cols),
            "Page_Down" => (focus + self.rows * self.cols).min(last),
            _ => focus,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rail {
    pub start: u32,
    pub span: u32,
    pub length: u32,
    pub position: u32,
    pub max: usize,
}
impl Rail {
    pub fn new(start: u32, span: u32, page: usize, max: usize, offset: usize) -> Self {
        let length = ((span as u64 * page as u64) / (max + page).max(1) as u64) as u32;
        let length = length.max(22).min(span);
        let position =
            start + ((span - length) as u64 * offset.min(max) as u64 / max.max(1) as u64) as u32;
        Self {
            start,
            span,
            length,
            position,
            max,
        }
    }
    pub fn drag(self, delta: f64) -> usize {
        let distance = self.span.saturating_sub(self.length).max(1) as f64;
        (((self.position - self.start) as f64 + delta).clamp(0., distance) * self.max as f64
            / distance)
            .round() as usize
    }
}

pub fn wrapped(name: &str, width: usize) -> String {
    let n = width.max(2);
    let mut chars = name.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut first: String = chars.by_ref().take(n).collect();
    let mut second: String = chars.by_ref().take(n).collect();
    if !second.is_empty() {
        if chars.next().is_some() {
            second.pop();
            second.push('…');
        }
        first.push('\n');
        first.push_str(&second);
    }
    first
}

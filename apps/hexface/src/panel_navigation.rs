//! Module: hexface.panel_navigation
//! Purpose: Define pager layout, thumbnail projection and owned show-desktop hover policy.
//! Created: 2026-12-07
//! Architecture: Pure logical geometry and monotonic interaction policy feed native panel
//! adapters. The profile-aware composition record owns validated preferences.

use crate::geometry::PixelRect;
use serde_json::{Value, json};
use std::io;
use std::time::Duration;

pub mod artwork;
pub mod verano;
pub const TASK_VIEW_MESSAGE: &[u8] = b"_HEXFACE_TASK_VIEW";
pub const MAX_PAGER_ROWS: u32 = 50;
pub const HOVER_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NavigationSettings {
    pub miniature: bool,
    pub rows: u32,
    pub numbering: bool,
    pub scrolling: bool,
    pub wrap: bool,
    pub show_on_hover: bool,
}

impl Default for NavigationSettings {
    fn default() -> Self {
        Self {
            miniature: true,
            rows: 1,
            numbering: false,
            scrolling: true,
            wrap: false,
            show_on_hover: false,
        }
    }
}

impl NavigationSettings {
    pub fn validate(&self) -> io::Result<()> {
        if !(1..=MAX_PAGER_ROWS).contains(&self.rows) {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!({"miniature":self.miniature,"rows":self.rows,"numbering":self.numbering,"scrolling":self.scrolling,"wrap":self.wrap,"show_on_hover":self.show_on_hover})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        const FIELDS: &[&str] = &[
            "miniature",
            "rows",
            "numbering",
            "scrolling",
            "wrap",
            "show_on_hover",
        ];
        let fields = value.as_object().ok_or_else(invalid)?;
        if fields.len() != FIELDS.len() || fields.keys().any(|k| !FIELDS.contains(&k.as_str())) {
            return Err(invalid());
        }
        let flag = |key: &str| value[key].as_bool().ok_or_else(invalid);
        let result = Self {
            miniature: flag("miniature")?,
            rows: value["rows"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(invalid)?,
            numbering: flag("numbering")?,
            scrolling: flag("scrolling")?,
            wrap: flag("wrap")?,
            show_on_hover: flag("show_on_hover")?,
        };
        result.validate()?;
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PagerCell {
    pub workspace: u32,
    pub column: u32,
    pub row: u32,
}

pub fn pager_cells(count: u32, rows: u32, horizontal: bool) -> Vec<PagerCell> {
    let count = count.min(crate::workspaces::MAX_WORKSPACES);
    let rows = rows.clamp(1, count.max(1));
    let columns = count.div_ceil(rows);
    (0..count)
        .map(|workspace| {
            let (column, row) = (workspace % columns, workspace / columns);
            PagerCell {
                workspace,
                column: if horizontal { column } else { row },
                row: if horizontal { row } else { column },
            }
        })
        .collect()
}

pub fn scroll_target(
    active: u32,
    count: u32,
    forward: bool,
    settings: &NavigationSettings,
) -> Option<u32> {
    if !settings.scrolling || count < 2 || active >= count {
        return None;
    }
    let target = if forward {
        if active + 1 < count {
            active + 1
        } else if settings.wrap {
            0
        } else {
            return None;
        }
    } else if active > 0 {
        active - 1
    } else if settings.wrap {
        count - 1
    } else {
        return None;
    };
    Some(target)
}

/// Physical desktop/window rectangles are clipped before projection into a logical cell.
/// This handles negative output origins and avoids multiplying unbounded signed coordinates.
pub fn thumbnail(
    window: PixelRect,
    desktop: PixelRect,
    width: u32,
    height: u32,
) -> Option<PixelRect> {
    if width == 0 || height == 0 {
        return None;
    }
    let left = window.x().max(desktop.x());
    let top = window.y().max(desktop.y());
    let right = window.right().min(desktop.right());
    let bottom = window.bottom().min(desktop.bottom());
    if right <= left || bottom <= top {
        return None;
    }
    let project = |delta: i64, extent: u32, size: u32| {
        (i128::from(delta) * i128::from(size) / i128::from(extent)) as i64
    };
    let x = project(left - desktop.x(), desktop.width(), width);
    let y = project(top - desktop.y(), desktop.height(), height);
    let right = project(right - desktop.x(), desktop.width(), width)
        .max(x + 1)
        .min(i64::from(width));
    let bottom = project(bottom - desktop.y(), desktop.height(), height)
        .max(y + 1)
        .min(i64::from(height));
    PixelRect::new(x, y, (right - x) as u32, (bottom - y) as u32).ok()
}

#[derive(Clone, Debug, Default)]
pub struct DesktopHover {
    pending: Option<Duration>,
    drag: bool,
    fired: bool,
    owned: bool,
    confirmed: bool,
    adopted: bool,
}

impl DesktopHover {
    pub fn owned(&self) -> bool {
        self.owned
    }

    /// An explicit click owns this pointer visit until leave, so hover cannot undo it.
    pub fn adopt(&mut self) {
        *self = Self {
            fired: true,
            adopted: true,
            ..Default::default()
        };
    }

    pub fn leave(&mut self) -> Option<bool> {
        let restore = self.owned;
        *self = Self::default();
        restore.then_some(false)
    }

    pub fn observe(
        &mut self,
        now: Duration,
        inside: bool,
        enabled: bool,
        drag: bool,
        showing: bool,
        blocked: bool,
    ) -> Option<bool> {
        if self.owned && showing {
            self.confirmed = true;
        }
        if !showing && self.confirmed {
            self.owned = false;
        }
        if !inside {
            return self.leave();
        }
        if self.adopted {
            return None;
        }
        if blocked || (!enabled && !drag) {
            let restore = self.owned;
            *self = Self::default();
            return restore.then_some(false);
        }
        if self.drag != drag {
            self.pending = None;
            self.fired = false;
            self.drag = drag;
        }
        if self.fired {
            return None;
        }
        if showing && !drag {
            self.pending = None;
            return None;
        }
        let start = *self.pending.get_or_insert(now);
        if now.saturating_sub(start) < HOVER_DELAY {
            return None;
        }
        self.fired = true;
        if drag {
            self.owned = false;
            Some(!showing)
        } else {
            self.owned = true;
            Some(true)
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid panel navigation settings",
    )
}

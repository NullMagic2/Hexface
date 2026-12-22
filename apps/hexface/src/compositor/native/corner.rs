//! Module: hexface.compositor.corner
//! Purpose: Smooth the round corners of framed windows.
//! Created: 2026-12-22
//! Architecture: The window manager's shape keeps every pixel that the corner touches. Those at its
//! edge are blended with what lies below through a small quarter disc that the server keeps.
use super::*;
use crate::ScaleFactor;
use hexface_wm::title_bar;
use std::iter::zip;

/// Windows that fade need one disc for each strength.
const MAX_CORNERS: usize = 64;

/// The radius of a disc in device pixels, its strength, and whether it is a right corner.
pub(super) type Key = (u16, u16, bool);

/// The radius of a window with the corners of GTK's theme. Other shapes stay as they are.
pub(super) fn radius(s: &WindowSpec, scale: ScaleFactor) -> Option<u16> {
    s.content?;
    let insets = title_bar::corner_insets(scale, title_bar::RADIUS);
    let (row, inset) = s.shape.first().zip(insets.first())?;
    (row.y == 0 && row.x == *inset as i32).then_some(insets.len() as u16)
}

/// A rectangle without its two top corner squares.
pub(super) fn middle(rect: SceneRect, radius: u16) -> [SceneRect; 2] {
    let top = radius.min(rect.height);
    let above = SceneRect {
        x: rect.x + i32::from(radius),
        width: rect.width.saturating_sub(2 * radius),
        height: top,
        ..rect
    };
    let below = SceneRect {
        y: rect.y + i32::from(top),
        height: rect.height - top,
        ..rect
    };
    [above, below]
}

/// The left and the right corner square.
fn squares(rect: SceneRect, radius: u16) -> [SceneRect; 2] {
    let left = SceneRect {
        width: radius,
        height: radius,
        ..rect
    };
    let right = SceneRect {
        x: rect.x + i32::from(rect.width) - i32::from(radius),
        ..left
    };
    [left, right]
}

/// The pixels that a window with round corners hides completely.
pub(super) fn solid(rect: SceneRect, radius: u16) -> Vec<SceneRect> {
    let [_, below] = middle(rect, radius);
    let rows = title_bar::corner_coverage(radius.into());
    let mut parts: Vec<_> = zip(rect.y.., rows)
        .map(|(y, row)| {
            let inset = row.iter().filter(|cover| **cover < 1.0).count() as u16;
            SceneRect {
                x: rect.x + i32::from(inset),
                y,
                width: rect.width.saturating_sub(2 * inset),
                height: 1,
            }
        })
        .collect();
    parts.push(below);
    parts
}

impl DesktopCompositor {
    /// Draws the corners of a window's picture, or black ones without a picture.
    pub(super) fn draw_corners(
        &mut self,
        picture: Option<u32>,
        rect: SceneRect,
        radius: u16,
        strength: u16,
    ) -> io::Result<()> {
        let target = self.scene.as_ref().unwrap().picture;
        for (right, square) in zip([false, true], squares(rect, radius)) {
            let disc = self.disc((radius, strength, right))?;
            let from = (square.x - rect.x, 0);
            let (source, mask, from) = picture.map_or((disc, 0, (0, 0)), |own| (own, disc, from));
            self.composite_image(source, mask, target, from, square, OP_OVER)?;
        }
        Ok(())
    }

    fn disc(&mut self, key: Key) -> io::Result<u32> {
        if let Some(disc) = self.discs.get(&key) {
            return Ok(disc.picture);
        }
        if self.discs.len() >= MAX_CORNERS {
            for (_, disc) in std::mem::take(&mut self.discs) {
                self.free_buffer(disc)?;
            }
        }
        let (radius, strength, right) = key;
        let disc = self.canvas(radius, radius, false)?;
        for (y, mut row) in zip(0.., title_bar::corner_coverage(radius.into())) {
            if right {
                row.reverse();
            }
            for (x, cover) in zip(0.., row) {
                let pixel = SceneRect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                let level = (f64::from(strength) * cover).round() as u16;
                self.fill_rect(disc.picture, pixel, [0, 0, 0, level], OP_SRC)?;
            }
        }
        let picture = disc.picture;
        self.discs.insert(key, disc);
        Ok(picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_window_is_solid_but_for_its_corner_edges() {
        let rect = SceneRect {
            x: 40,
            y: 40,
            width: 100,
            height: 60,
        };
        let parts = solid(rect, 16);
        assert_eq!(parts.len(), 17);
        assert!(parts[..16].is_sorted_by_key(|row| row.width));
        let scale = ScaleFactor::new(2, 1).unwrap();
        let insets = title_bar::corner_insets(scale, title_bar::RADIUS);
        for (row, inset) in zip(&parts, insets) {
            assert!(row.x - rect.x >= inset as i32);
        }
        let [above, below] = middle(rect, 16);
        assert_eq!((above.x, above.width, above.height), (56, 68, 16));
        assert_eq!((below.y, below.height), (56, 44));
    }
}

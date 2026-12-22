//! Module: hexface.compositor.shadow
//! Purpose: Draw the window shadow and border of GTK 3's default theme.
//! Created: 2026-12-22
//! Architecture: A blurred rectangle is the product of one row and one column, so each window
//! keeps two thin pictures and the server multiplies them. Nothing is drawn below the window.
use super::*;
use crate::ScaleFactor;

/// Logical distance over which a shadow is visible.
const REACH: i64 = 16;
/// The theme's decoration rules: offset, spread, blur, and the strengths of shadow and border.
const ACTIVE: Rule = Rule {
    offset: 3.0,
    spread: 1.0,
    blur: 9.0,
    shade: 0.5,
    border: 0.23,
};
const BACKDROP: Rule = Rule {
    offset: 2.0,
    spread: 2.0,
    blur: 6.0,
    shade: 0.2,
    border: 0.18,
};
/// The preferences that stand for the theme's own strength and position.
const THEME_OPACITY: f64 = 50.0;
const THEME_DELTA_Y: i32 = -3;

struct Rule {
    offset: f64,
    spread: f64,
    blur: f64,
    shade: f64,
    border: f64,
}

/// What a pair of pictures was drawn for: the size of the shadow, its scale, its rule
/// and its strength in percent of the theme's.
type Key = (u16, u16, ScaleFactor, bool, u16);

pub(super) struct Shadow {
    key: Key,
    row: Buffer,
    column: Buffer,
}

impl DesktopCompositor {
    pub(super) fn draw_shadow(
        &mut self,
        index: usize,
        c: &CompositorPreferences,
        alpha: u16,
    ) -> io::Result<()> {
        let s = self.windows[index].spec.clone();
        let wanted = if s.dock {
            c.dock_shadow
        } else if s.override_redirect {
            c.popup_shadow
        } else {
            c.frame_shadow
        };
        if !s.shadow || s.desktop || !wanted || alpha == 0 || c.shadow_opacity == 0 {
            return Ok(());
        }
        let scale = self.shadow_scale(s.frame.rect);
        let scaled = |value: i32| scale.snap_edge(value.into()).unwrap_or(value.into()) as i32;
        let reach = scaled(REACH as i32);
        let edge = |length: u16, delta: i32| {
            (i32::from(length) + scaled(delta) + 2 * reach).clamp(1, u16::MAX.into()) as u16
        };
        let frame = s.frame.rect;
        let area = SceneRect {
            x: frame.x + scaled(c.shadow_x) - reach,
            y: frame.y + scaled(c.shadow_y - THEME_DELTA_Y) - reach,
            width: edge(frame.width, c.shadow_width),
            height: edge(frame.height, c.shadow_height),
        };
        if area.intersection(self.area).is_none() {
            return Ok(());
        }
        // Panels and menus have no inactive look and draw their own border.
        let framed = !s.dock && !s.override_redirect;
        let active = s.active || !framed;
        // The preference's default is the theme's strength.
        let strength = f64::from(c.shadow_opacity) / THEME_OPACITY * f64::from(alpha);
        let percent = (strength / f64::from(u16::MAX) * 100.0).round() as u16;
        let key = (area.width, area.height, scale, active, percent);
        let shadow = match self.windows[index].shadow.take() {
            Some(shadow) if shadow.key == key => shadow,
            old => {
                if let Some(old) = old {
                    self.free_shadow(old)?;
                }
                self.new_shadow(key)?
            }
        };
        let (row, column) = (shadow.row.picture, shadow.column.picture);
        self.windows[index].shadow = Some(shadow);

        let shape = Self::positioned_shape(s.frame, &s.shape, (0, 0));
        let radius = corner::radius(&s, scale);
        let covered = radius.map_or(shape.clone(), |radius| corner::solid(frame, radius));
        let clips: Vec<_> = outside(area, frame, &covered)
            .into_iter()
            .filter_map(|part| part.intersection(self.area))
            .collect();
        if clips.is_empty() || clips.len() > MAX_RECTS {
            return Ok(());
        }
        let target = self.scene.as_ref().unwrap().picture;
        self.clip(target, &clips)?;
        self.composite_image(row, column, target, (0, 0), area, OP_OVER)?;
        // A window with a shape of its own has no border.
        if framed && (radius.is_some() || shape == [frame]) {
            let rule = if active { &ACTIVE } else { &BACKDROP };
            let shade = (rule.border * f64::from(alpha)) as u16;
            let line = scaled(1).max(1);
            let border = grown(frame, line);
            let radius = radius.map_or(0, |radius| radius + line as u16);
            for part in corner::middle(border, radius) {
                self.fill_rect(target, part, [0, 0, 0, shade], OP_OVER)?;
            }
            // A snapped window keeps its square corners.
            if radius > 0 {
                self.draw_corners(None, border, radius, shade)?;
            }
        }
        self.unclip(target)
    }

    fn new_shadow(&mut self, key: Key) -> io::Result<Shadow> {
        let (width, height, scale, active, percent) = key;
        let rule = if active { &ACTIVE } else { &BACKDROP };
        let row = levels(
            width,
            scale,
            rule,
            0.0,
            rule.shade * f64::from(percent) / 100.0,
        );
        let column = levels(height, scale, rule, rule.offset, 1.0);
        Ok(Shadow {
            key,
            row: self.strip(&row, true)?,
            column: self.strip(&column, false)?,
        })
    }

    pub(super) fn free_shadow(&mut self, shadow: Shadow) -> io::Result<()> {
        self.free_buffer(shadow.row)?;
        self.free_buffer(shadow.column)
    }

    /// A repeating picture one pixel thick with these strengths of black.
    fn strip(&mut self, levels: &[u16], horizontal: bool) -> io::Result<Buffer> {
        let place = |start: usize, length: usize| {
            let (start, length) = (start as i32, length as u16);
            let [x, y, width, height] = if horizontal {
                [start, 0, length.into(), 1]
            } else {
                [0, start, 1, length.into()]
            };
            SceneRect {
                x,
                y,
                width: width as u16,
                height: height as u16,
            }
        };
        let size = place(0, levels.len());
        let strip = self.canvas(size.width, size.height, true)?;
        let mut start = 0;
        for run in levels.chunk_by(|a, b| a == b) {
            let color = [0, 0, 0, run[0]];
            self.fill_rect(strip.picture, place(start, run.len()), color, OP_SRC)?;
            start += run.len();
        }
        Ok(strip)
    }

    /// A picture of its own transparency, whose first contents are undefined.
    pub(super) fn canvas(&mut self, width: u16, height: u16, repeat: bool) -> io::Result<Buffer> {
        const DEPTH: u8 = 32;
        let pixmap = self.id()?;
        let mut b = body(&[pixmap, self.wire.root]);
        put16(&mut b, width);
        put16(&mut b, height);
        self.wire.send(CREATE_PIXMAP, DEPTH, b)?;
        let picture = self.picture(pixmap, self.alpha_format, PICT_REPEAT, &[repeat.into()])?;
        Ok(Buffer { pixmap, picture })
    }
}

/// The strength of a blurred bar along its length. The logistic curve is within one percent of
/// the Gaussian that CSS asks for, whose deviation is half the blur.
fn levels(length: u16, scale: ScaleFactor, rule: &Rule, offset: f64, strength: f64) -> Vec<u16> {
    let unit = f64::from(scale.numerator()) / f64::from(scale.denominator());
    let from = REACH as f64 + offset - rule.spread;
    let to = f64::from(length) / unit - REACH as f64 + offset + rule.spread;
    let passed = |distance: f64| 1.0 / (1.0 + (-1.702 * distance / (rule.blur / 2.0)).exp());
    (0..length)
        .map(|step| {
            let at = (f64::from(step) + 0.5) / unit;
            let level = strength * (passed(at - from) - passed(at - to));
            // One byte is all that the picture keeps, and equal neighbours are drawn together.
            (level.clamp(0.0, 1.0) * f64::from(u8::MAX)).round() as u16 * 0x101
        })
        .collect()
}

/// The parts of an area that the shaped window leaves free.
fn outside(area: SceneRect, frame: SceneRect, shape: &[SceneRect]) -> Vec<SceneRect> {
    let mut parts = DesktopCompositor::border_parts(area, frame);
    if let Some(inner) = area.intersection(frame).filter(|inner| *inner == area) {
        parts.retain(|part| part.intersection(inner).is_none());
    }
    let right = frame.x + i32::from(frame.width);
    for row in shape {
        let end = row.x + i32::from(row.width);
        for (from, to) in [(frame.x, row.x), (end, right)] {
            if to > from {
                parts.push(SceneRect {
                    x: from,
                    width: (to - from) as u16,
                    ..*row
                });
            }
        }
    }
    parts
}

fn grown(rect: SceneRect, line: i32) -> SceneRect {
    let edge = |length: u16| (i32::from(length) + 2 * line).clamp(1, u16::MAX.into()) as u16;
    SceneRect {
        x: rect.x - line,
        y: rect.y - line,
        width: edge(rect.width),
        height: edge(rect.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: SceneRect = SceneRect {
        x: 40,
        y: 40,
        width: 100,
        height: 60,
    };

    #[test]
    fn a_shadow_fades_outward_from_its_window() {
        let scale = ScaleFactor::new(2, 1).unwrap();
        let row = levels(264, scale, &ACTIVE, 0.0, ACTIVE.shade);
        assert!(row[..60].is_sorted());
        assert!(row[0] <= 0x101);
        assert!(row[132] > 0x7e00 && row[132] < 0x8200);
        assert_eq!(row[31], row[264 - 32]);
        assert!(levels(264, scale, &BACKDROP, 0.0, BACKDROP.shade)[31] < row[31]);
    }

    #[test]
    fn nothing_is_drawn_below_the_window_but_its_cut_corners_are() {
        let area = SceneRect {
            x: 24,
            y: 27,
            width: 132,
            height: 92,
        };
        let square = outside(area, FRAME, &[FRAME]);
        assert!(square.iter().all(|part| part.intersection(FRAME).is_none()));
        let cut = SceneRect {
            x: 45,
            width: 90,
            height: 1,
            ..FRAME
        };
        let parts = outside(area, FRAME, &[cut]);
        let inside = parts
            .iter()
            .filter(|part| part.intersection(FRAME).is_some());
        assert_eq!(inside.count(), 2);
    }
}

//! Allocation uses root pixels. Each output has its own exact scale and occupied areas.
use super::{App, BUBBLE_GAP, PixelRect};
use hex_toolkit::{
    ScaleFactor,
    desktop_ui::OutputViewport,
    xfconf::{XfconfChannel, XfconfValue as V},
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Target {
    #[default]
    Active,
    Primary,
    All,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Side {
    Left,
    Center,
    #[default]
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub target: Target,
    side: Side,
    bottom: bool,
    pub fade: bool,
    pub slide: bool,
}
impl Default for Layout {
    fn default() -> Self {
        Self {
            target: Target::Active,
            side: Side::Right,
            bottom: false,
            fade: true,
            slide: false,
        }
    }
}
impl Layout {
    pub fn read(c: &XfconfChannel) -> Self {
        let index = |key: &str, names: &[&str]| match c.cached(key) {
            Some(V::String(s)) => names.iter().position(|n| *n == s),
            Some(V::I32(n)) => usize::try_from(*n).ok(),
            Some(V::U32(n)) => Some(*n as usize),
            _ => None,
        };
        let slot = index(
            "/notify-location",
            &[
                "top-left",
                "bottom-left",
                "top-right",
                "bottom-right",
                "top-center",
                "bottom-center",
            ],
        )
        .filter(|n| *n < 6)
        .unwrap_or(2);
        Self {
            side: [Side::Left, Side::Right, Side::Center][slot / 2],
            bottom: slot % 2 == 1,
            target: match index(
                "/show-notifications-on",
                &["active-monitor", "primary-monitor", "all-monitors"],
            ) {
                Some(1) => Target::Primary,
                Some(2) => Target::All,
                _ => Target::Active,
            },
            fade: !matches!(c.cached("/do-fadeout"), Some(V::Bool(false))),
            slide: matches!(c.cached("/do-slideout"), Some(V::Bool(true))),
        }
    }
    pub fn slide_right(self, rtl: bool) -> bool {
        self.side == Side::Right || (self.side == Side::Center && !rtl)
    }
}

pub(super) fn contains(rect: PixelRect, (x, y): (i64, i64)) -> bool {
    x >= rect.x() && x < rect.right() && y >= rect.y() && y < rect.bottom()
}

pub(super) struct Output {
    pub name: String,
    pub bounds: PixelRect,
    pub scale: ScaleFactor,
    primary: bool,
    usable: Option<PixelRect>,
    occupied: Vec<PixelRect>,
}
pub(super) fn outputs(app: &App) -> Vec<Output> {
    let mut outputs = (0..app.display.get_n_monitors())
        .filter_map(|i| {
            let m = app.display.get_monitor(i)?.snapshot();
            let usable = OutputViewport::from_monitor(&m).ok().map(|v| v.usable);
            Some(Output {
                name: m.plug_name,
                bounds: m.native_bounds,
                scale: m.scale,
                primary: m.primary,
                usable,
                occupied: vec![],
            })
        })
        .collect();
    normalize(&mut outputs);
    outputs
}
fn normalize(outputs: &mut Vec<Output>) {
    outputs.sort_by(|a, b| b.primary.cmp(&a.primary).then(a.name.cmp(&b.name)));
    let mut seen = Vec::new();
    outputs.retain(|o| {
        if seen.contains(&o.bounds) {
            false
        } else {
            seen.push(o.bounds);
            true
        }
    });
}
// Keep the arrival output while the pointer moves. Prefer the old connector on
// reconnect, even if the only temporary fallback was a different monitor.
pub(super) fn select(
    outputs: &[Output],
    target: Target,
    pin: &mut Option<String>,
    point: Option<(i64, i64)>,
) -> Vec<usize> {
    if outputs.is_empty() {
        return vec![];
    }
    match target {
        Target::All => (0..outputs.len()).collect(),
        Target::Primary => vec![0],
        Target::Active => {
            let index = if let Some(name) = pin {
                outputs.iter().position(|o| o.name == *name).unwrap_or(0)
            } else {
                let i = point
                    .and_then(|p| outputs.iter().position(|o| contains(o.bounds, p)))
                    .unwrap_or(0);
                *pin = Some(outputs[i].name.clone());
                i
            };
            vec![index]
        }
    }
}
impl Output {
    #[cfg(hextk_wayland_overlay)]
    pub fn layer(name: String, size: [u32; 2]) -> Option<Self> {
        let bounds = PixelRect::new(0, 0, size[0], size[1]).ok()?;
        Some(Self {
            name,
            bounds,
            scale: ScaleFactor::default(),
            usable: Some(bounds),
            primary: false,
            occupied: vec![],
        })
    }

    pub fn allocate(&mut self, size: (u32, u32), layout: Layout) -> Option<PixelRect> {
        let a = self.usable?;
        let gap = self.scale.snap_edge(BUBBLE_GAP).ok()?;
        let w = self
            .scale
            .snap_edge(size.0.into())
            .ok()?
            .min(i64::from(a.width()) - 2 * gap);
        let h = self
            .scale
            .snap_edge(size.1.into())
            .ok()?
            .min(i64::from(a.height()) - 2 * gap);
        if w <= 0 || h <= 0 {
            return None;
        }
        let (left, right) = (a.x() + gap, a.right() - gap - w);
        let (top, bottom) = (a.y() + gap, a.bottom() - gap - h);
        let start = match layout.side {
            Side::Left => left,
            Side::Right => right,
            Side::Center => left + (right - left) / 2,
        };
        // A new column can start at either edge of an occupied rectangle.
        let mut columns = vec![start];
        for r in &self.occupied {
            columns.extend(
                [r.right() + gap, r.x() - gap - w]
                    .into_iter()
                    .filter(|x| (left..=right).contains(x)),
            );
        }
        columns.sort_unstable_by_key(|x| ((start - x).abs(), *x));
        columns.dedup();
        let order = |r: &PixelRect| if layout.bottom { -r.bottom() } else { r.y() };
        for x in columns {
            let mut y = if layout.bottom { bottom } else { top };
            for r in &self.occupied {
                if x >= r.right() + gap
                    || x + w + gap <= r.x()
                    || y >= r.bottom() + gap
                    || y + h + gap <= r.y()
                {
                    continue;
                }
                y = if layout.bottom {
                    r.y() - gap - h
                } else {
                    r.bottom() + gap
                };
            }
            if (top..=bottom).contains(&y) {
                let rect = PixelRect::new(x, y, w as u32, h as u32).ok()?;
                let i = self.occupied.partition_point(|r| order(r) <= order(&rect));
                self.occupied.insert(i, rect);
                return Some(rect);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn output(name: &str, x: i64) -> Output {
        let bounds = PixelRect::new(x, 0, 1440, 480).unwrap();
        Output {
            name: name.into(),
            bounds,
            primary: false,
            usable: Some(PixelRect::new(x, 40, 1440, 440).unwrap()),
            scale: ScaleFactor::new(5, 4).unwrap(),
            occupied: vec![],
        }
    }
    #[test]
    fn targeting_mirrors_disconnect_and_reconnect() {
        let mut screens = vec![output("B", 0), output("C", 0), output("A", -1440)];
        normalize(&mut screens);
        let mut pin = None;
        assert_eq!(select(&screens, Target::Active, &mut pin, None), [0]);
        pin = None;
        assert_eq!(
            select(&screens, Target::Active, &mut pin, Some((0, 10))),
            [1]
        );
        assert_eq!(select(&screens, Target::All, &mut pin, None), [0, 1]);
        assert_eq!(select(&screens, Target::Primary, &mut pin, None), [0]);
        assert_eq!(select(&screens[..1], Target::Active, &mut pin, None), [0]);
        assert_eq!(select(&screens, Target::Active, &mut pin, None), [1]);
        assert!(select(&[], Target::Active, &mut pin, None).is_empty());
    }
    #[test]
    fn six_stacks_overflow_and_reflow() {
        for side in [Side::Left, Side::Right, Side::Center] {
            for bottom in [true, false] {
                let layout = Layout {
                    side,
                    bottom,
                    ..Default::default()
                };
                let mut o = output("B", -1440);
                let first = o.allocate((300, 130), layout).unwrap();
                assert_eq!(
                    if bottom { first.bottom() } else { first.y() },
                    if bottom { 470 } else { 50 }
                );
                assert_eq!(
                    first.x(),
                    match side {
                        Side::Left => -1430,
                        Side::Center => -908,
                        Side::Right => -385,
                    }
                );
                for i in 0..32 {
                    let Some(r) = o.allocate((300 - 20 * (i % 2), 100 + 30 * (i % 3)), layout)
                    else {
                        break;
                    };
                    assert_eq!(o.usable.unwrap().intersection(r), Some(r));
                    assert!(
                        o.occupied
                            .iter()
                            .filter(|a| **a != r)
                            .all(|a| a.intersection(r).is_none())
                    );
                }
                assert!(o.occupied.iter().any(|a| a.x() != first.x()));
                assert!(o.allocate((340, 160), layout).is_none());
                o.occupied.clear();
                o.usable = None;
                assert!(o.allocate((300, 130), layout).is_none());
                o.usable = Some(o.bounds);
                assert_eq!(o.allocate((300, 130), layout).unwrap().x(), first.x());
            }
        }
    }
}

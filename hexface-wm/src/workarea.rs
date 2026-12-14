//! Physical output reservations shared with the session.
use hextk::PixelRect;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopReservationEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopReservation {
    pub bounds: PixelRect,
    pub edge: DesktopReservationEdge,
}

/// Reservations are physical root rectangles with inclusive strut ranges converted to half-open
/// bounds at the wire boundary. Internal-edge panels affect only their own output.
pub fn desktop_workarea(output: PixelRect, reservations: &[DesktopReservation]) -> PixelRect {
    if output.is_empty() {
        return output;
    }
    let (mut left, mut top, mut right, mut bottom) =
        (output.x(), output.y(), output.right(), output.bottom());
    for reservation in reservations {
        let Some(area) = output.intersection(reservation.bounds) else {
            continue;
        };
        match reservation.edge {
            DesktopReservationEdge::Left if area.x() == output.x() => left = left.max(area.right()),
            DesktopReservationEdge::Right if area.right() == output.right() => {
                right = right.min(area.x())
            }
            DesktopReservationEdge::Top if area.y() == output.y() => top = top.max(area.bottom()),
            DesktopReservationEdge::Bottom if area.bottom() == output.bottom() => {
                bottom = bottom.min(area.y())
            }
            _ => (),
        }
    }
    left = left.min(output.right() - 1);
    top = top.min(output.bottom() - 1);
    right = right.max(left + 1).min(output.right());
    bottom = bottom.max(top + 1).min(output.bottom());
    rect(left, top, (right - left) as u32, (bottom - top) as u32)
}

pub fn rect(x: i64, y: i64, width: u32, height: u32) -> PixelRect {
    PixelRect::new(x, y, width, height).expect("bounded X11 rectangle")
}

pub fn wire_rect(words: &[u32]) -> Option<PixelRect> {
    if words.len() != 4 {
        return None;
    }
    PixelRect::new(
        i64::from(words[0] as i32),
        i64::from(words[1] as i32),
        words[2],
        words[3],
    )
    .ok()
}

pub fn rectangle_words(area: PixelRect) -> [u32; 4] {
    [
        area.x() as i32 as u32,
        area.y() as i32 as u32,
        area.width(),
        area.height(),
    ]
}

/// EWMH strut distances use root edges and inclusive partial ranges. Invalid partial records
/// never become unbounded reservations. A four-word legacy strut spans the corresponding edge.
pub fn strut_reservations(root: PixelRect, words: &[u32]) -> Vec<DesktopReservation> {
    if ![4, 12].contains(&words.len()) {
        return Vec::new();
    }
    let mut result = Vec::new();
    for (index, edge) in [
        DesktopReservationEdge::Left,
        DesktopReservationEdge::Right,
        DesktopReservationEdge::Top,
        DesktopReservationEdge::Bottom,
    ]
    .into_iter()
    .enumerate()
    {
        let vertical = index < 2;
        let limit = if vertical {
            root.height()
        } else {
            root.width()
        };
        let distance = words[index].min(if vertical {
            root.width()
        } else {
            root.height()
        });
        if distance == 0 || limit == 0 {
            continue;
        }
        let (start, end) = if words.len() == 12 {
            (words[4 + index * 2], words[5 + index * 2])
        } else {
            (0, limit - 1)
        };
        if start > end || start >= limit {
            continue;
        }
        let length = end.min(limit - 1) - start + 1;
        let bounds = match edge {
            DesktopReservationEdge::Left => {
                rect(root.x(), root.y() + i64::from(start), distance, length)
            }
            DesktopReservationEdge::Right => rect(
                root.right() - i64::from(distance),
                root.y() + i64::from(start),
                distance,
                length,
            ),
            DesktopReservationEdge::Top => {
                rect(root.x() + i64::from(start), root.y(), length, distance)
            }
            DesktopReservationEdge::Bottom => rect(
                root.x() + i64::from(start),
                root.bottom() - i64::from(distance),
                length,
                distance,
            ),
        };
        result.push(DesktopReservation { bounds, edge });
    }
    result
}

//! Emit controls for the viewport only. All coordinates are logical pixels.
use super::*;
use hexface_thunar::viewport::{Rail, Viewport, wrapped};
use scene::{button, row};

fn rail(out: &mut Vec<Control>, side: usize, horizontal: bool, cross: u32, r: Rail) {
    let axis = if horizontal { "h" } else { "v" };
    let end = r.position + r.length;
    for (name, start, length, action) in [
        ("before", r.start, r.position - r.start, -1),
        ("thumb", r.position, r.length, 0),
        ("after", end, r.start + r.span - end, 1),
    ] {
        if length == 0 {
            continue;
        }
        let mut b = button(
            &format!("scroll-{side}-{axis}-{name}"),
            "",
            Cmd::Scroll(side, horizontal, action, r),
            false,
        );
        b.bounds = if horizontal {
            [start, cross, length, 12]
        } else {
            [cross, start, 12, length]
        };
        b.toolbar = true;
        out.push(b);
    }
}
fn space(out: &mut Vec<Control>, side: usize, bounds: [u32; 4]) {
    if bounds[2] == 0 || bounds[3] == 0 {
        return;
    }
    let mut b = button(
        &format!("blank-{side}-{}-{}", bounds[0], bounds[1]),
        "",
        Cmd::Blank(side),
        false,
    );
    b.bounds = bounds;
    out.push(b);
}

pub(super) fn grid(
    out: &mut Vec<Control>,
    p: &mut Pane,
    side: usize,
    active: bool,
    [x, y, w, h]: [u32; 4],
) -> (usize, Viewport) {
    if p.trash().is_some() {
        return (
            trash::grid(out, p, side, active, [x, y, w, h]),
            Viewport::default(),
        );
    }
    let original = [x, y, w, h];
    let gap = 16.min(w / 6);
    let (x, w) = (x + gap, w - gap);
    let l = &p.layout;
    let count = p.order.len();
    let mode = l.mode;
    let details = mode == Mode::Details;
    let compact = mode == Mode::Compact;
    let header = if details { 29.min(h) } else { 0 };
    let mut fields = l.columns.clone();
    let search = p.query.is_some();
    let total = fields.iter().map(|f| f.1).sum::<u32>() + if search { 230 } else { 0 };
    let cw = w.saturating_sub(if compact { 0 } else { 12 }).max(1);
    let bottom = if compact || details && total > cw {
        12.min(h.saturating_sub(header))
    } else {
        0
    };
    let height = h.saturating_sub(header + bottom).max(1);
    let top = y + header;
    let bounds = [x, top, cw, height];
    let (mut cols, rows) = l.grid(cw, height);
    let cell_h = (height / rows as u32).max(1);
    let mut widths = vec![];
    if compact {
        // Measure only columns intersecting the current viewport. Keep one
        // column as the minimum increment even for exceptionally long names.
        let focus = if p.reveal_focus { p.focus() } else { None };
        let mut first = p.top / rows;
        if let Some(i) = focus {
            if i / rows < first || i / rows >= first + cols {
                first = i / rows
            }
        }
        first = first.min(count.saturating_sub(1) / rows);
        let mut used = 0;
        for group in p.order[first * rows..]
            .chunks(rows)
            .take(16.min(320 / rows))
        {
            let chars = group
                .iter()
                .map(|&i| p.rows()[i].name.to_string_lossy().chars().count())
                .max()
                .unwrap_or(0);
            let width = (chars.min(48) as u32 * 8 + 54).clamp(106, 440).min(cw);
            if used + width > cw {
                break;
            }
            widths.push(width);
            used += width;
        }
        cols = widths.len().max(1);
        if let Some(i) = focus {
            if i / rows >= first + cols {
                p.top = i / rows * rows;
                return grid(out, p, side, active, original);
            }
        }
        p.top = first * rows;
    }
    let mut v = Viewport::new(
        bounds,
        mode,
        cols,
        rows,
        count,
        if details { total.saturating_sub(cw) } else { 0 },
    );
    if compact && count > rows * cols {
        v.max = count.saturating_sub(1) / rows;
    }
    p.left = p.left.min(v.left_max);
    let reveal = if p.reveal_focus { p.focus() } else { None };
    p.top = v.align(p.top, reveal);
    p.reveal_focus = false;
    if compact && v.max > 0 {
        rail(
            out,
            side,
            true,
            top + height,
            Rail::new(x, cw, cols, v.max, p.top / rows),
        );
    } else if !compact && v.max > 0 && w >= 12 {
        rail(
            out,
            side,
            false,
            x + cw,
            Rail::new(top, height, rows, v.max, p.top / v.stride()),
        );
    }
    if v.left_max > 0 {
        rail(
            out,
            side,
            true,
            top + height,
            Rail::new(x, cw, cw as usize, v.left_max as usize, p.left as usize),
        );
    }
    space(out, side, [original[0], top, gap, height]);
    let mut columns = vec![];
    if details {
        if let Some(last) = fields.last_mut() {
            last.1 += cw.saturating_sub(total);
        }
        let mut order = vec![];
        for (f, width) in fields {
            order.push((Some(f), width));
            if search && f == Field::Name {
                order.push((None, 230));
            }
        }
        let mut offset = 0u32;
        for (field, width) in order {
            let left = x + offset.saturating_sub(p.left);
            offset += width;
            let end = x + offset.saturating_sub(p.left).min(cw);
            if end <= left {
                continue;
            }
            let (id, label, cmd) = if let Some(f) = field {
                let suffix = if f != l.sort {
                    ""
                } else if l.descending {
                    " ↓"
                } else {
                    " ↑"
                };
                (
                    format!("sort-{side}-{f:?}"),
                    format!("{}{suffix}", f.label()),
                    if active {
                        Cmd::Sort(f)
                    } else {
                        Cmd::Focus(side)
                    },
                )
            } else {
                (
                    format!("location-{side}"),
                    "Location".into(),
                    Cmd::Focus(side),
                )
            };
            let handle = if field.is_some() && offset <= cw + p.left && end - left > 16 {
                7
            } else {
                0
            };
            row(
                out,
                [left, y, end - left - handle, header],
                vec![button(&id, &label, cmd, false)],
            );
            if let Some(f) = field.filter(|_| handle > 0) {
                row(
                    out,
                    [end - handle, y, handle, header],
                    vec![button(
                        &format!("resize-{side}-{f:?}"),
                        "",
                        Cmd::Resize(side, f),
                        false,
                    )],
                );
            }
            columns.push((field, left, end - left));
        }
    }
    let cap = rows * cols;
    let shown = count.saturating_sub(p.top).min(cap);
    let prefix = if active { "thunar" } else { "other" };
    for (i, &entry) in p.order.iter().skip(p.top).take(cap).enumerate() {
        let e = &p.rows()[entry];
        let selected = p.selection.names.contains(&e.name);
        let id = format!("{prefix}-{}", i + if active { 7 } else { 0 });
        let cmd = Cmd::Pick(side, p.top + i);
        let (c, r) = if compact {
            (i / rows, i % rows)
        } else {
            (i % cols, i / cols)
        };
        let cy = top + cell_h * r as u32;
        let icon = if e.directory {
            "folder"
        } else {
            "text-x-generic"
        };
        if details {
            for &(f, left, width) in &columns {
                let (key, label) = match f {
                    Some(Field::Name) => (id.clone(), display(&e.name)),
                    Some(field) => (format!("{id}-{field:?}"), field.value(e)),
                    None => (
                        format!("{id}-Location"),
                        display(p.path.join(&e.name).parent().unwrap_or(&p.path).as_os_str()),
                    ),
                };
                let mut b = button(&key, &label, cmd.clone(), selected);
                if f == Some(Field::Name) && width >= 80 {
                    b.inline_icon = Some(icon);
                }
                b.cursor = active && p.selection.focus.as_ref() == Some(&e.name);
                row(out, [left, cy, width, cell_h], vec![b]);
            }
        } else {
            let (left, width) = if compact {
                (x + widths[..c].iter().sum::<u32>(), widths[c])
            } else {
                let dx = cw * c as u32 / cols as u32;
                (x + dx, cw * (c as u32 + 1) / cols as u32 - dx)
            };
            let name = display(&e.name);
            let mut b = button(&id, &name, cmd, selected);
            b.cursor = active && p.selection.focus.as_ref() == Some(&e.name);
            if compact {
                b.inline_icon = Some(icon)
            } else {
                b.label = wrapped(&name, (width.saturating_sub(16) / 8) as usize);
                b.tip = Some(name);
                if cell_h >= 58 {
                    b.icon = Some(e.directory)
                }
            }
            // Both native hosts paint one caption per control. Keep the
            // second line clickable with the same row identity.
            if let Some((first, second)) = b.label.split_once('\n')
                && cell_h >= 76
            {
                let mut more = button(&format!("{id}-caption"), second, b.cmd.clone(), selected);
                more.tip = b.tip.clone();
                more.cursor = b.cursor;
                b.label = first.to_owned();
                row(out, [left, cy, width, cell_h - 22], vec![b]);
                row(out, [left, cy + cell_h - 22, width, 22], vec![more]);
            } else {
                b.label = b.label.replace('\n', "");
                row(out, [left, cy, width, cell_h], vec![b])
            }
        }
    }
    if compact {
        let used = widths.iter().sum::<u32>();
        space(out, side, [x + used, top, cw - used, height]);
        if let Some(&last) = widths.last() {
            let dy = shown.saturating_sub((cols - 1) * rows) as u32 * cell_h;
            space(
                out,
                side,
                [x + used - last, top + dy, last, height.saturating_sub(dy)],
            );
        }
    } else {
        let dy = cell_h * (shown / cols) as u32;
        if shown % cols != 0 {
            let left = cw * (shown % cols) as u32 / cols as u32;
            space(out, side, [x + left, top + dy, cw - left, cell_h]);
        }
        let used = cell_h * shown.div_ceil(cols) as u32;
        space(out, side, [x, top + used, cw, height.saturating_sub(used)]);
        if v.max == 0 && w > cw {
            space(out, side, [x + cw, top, w - cw, height]);
        }
    }
    (cap, v)
}

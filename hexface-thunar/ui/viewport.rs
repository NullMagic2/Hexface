//! Emit controls for the viewport only. All coordinates are logical pixels.
use super::*;
use hexface_thunar::viewport::{Rail, Viewport};
use scene::{button, row};

// Measure with HexTk's own label font. Keep a bounded cache for repeated
// pointer and selection updates rather than measuring the directory.
thread_local! {
        static WIDTHS: RefCell<BTreeMap<String,u32>> = RefCell::new(BTreeMap::new());
}
pub(super) fn clear_widths() {
    WIDTHS.with(|cache| cache.borrow_mut().clear());
}
pub(super) fn text_width(text: &str) -> u32 {
    WIDTHS.with(|cache| {
        if let Some(width) = cache.borrow().get(text) {
            return *width;
        }
        let label = crate::Label::new(text);
        label.widget().show().ok();
        let width = label
            .widget()
            .get_preferred_width()
            .ok()
            .map(|v| v.natural.max(0) as u32)
            .filter(|&w| w != 0)
            .unwrap_or_else(|| text.chars().count() as u32 * 8);
        label.widget().destroy();
        let mut cache = cache.borrow_mut();
        if cache.len() >= 2048 {
            cache.clear();
        }
        cache.insert(text.to_owned(), width);
        width
    })
}

fn caption(name: &str, width: u32) -> String {
    let clean: String = name
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if text_width(&clean) <= width {
        return clean;
    }
    let Ok(map) = crate::text_boundaries::TextCursorMap::new(&clean, 8192) else {
        return "…".into();
    };
    let mut start = 0;
    let mut lines = Vec::new();
    for line in 0..4 {
        if text_width(&clean[start..]) <= width {
            lines.push(clean[start..].to_owned());
            break;
        }
        let suffix = if line == 3 {
            let extension = Path::new(&clean)
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty() && s.len() <= 10);
            extension
                .map(|ext| format!("….{ext}"))
                .filter(|v| text_width(v) < width / 2)
                .unwrap_or_else(|| "…".into())
        } else {
            String::new()
        };
        let limit = width.saturating_sub(text_width(&suffix));
        let ends = map.boundaries();
        let ends = &ends[ends.partition_point(|b| b.byte_offset <= start)..];
        if ends.is_empty() {
            break;
        }
        let n = ends.partition_point(|b| text_width(&clean[start..b.byte_offset]) <= limit);
        let end = ends[n.saturating_sub(1)].byte_offset;
        let mut text = clean[start..end].to_owned();
        if line == 3 && end < clean.len() {
            text.push_str(&suffix);
        }
        lines.push(text);
        start = end;
        if start == clean.len() {
            break;
        }
    }
    lines.join("\n")
}

fn artwork(e: &hexface_thunar::Entry) -> &'static str {
    if e.directory {
        return "folder";
    }
    let ext = Path::new(&e.name)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" | "xpm" | "tif" | "tiff" => {
            "image-x-generic"
        }
        "zip" | "rar" | "tar" | "gz" | "7z" | "bz2" | "xz" | "zst" => "package-x-generic",
        "deb" | "rpm" => "application-x-deb",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" => "audio-x-generic",
        "mp4" | "mkv" | "avi" | "mov" | "webm" => "video-x-generic",
        "pdf" => "application-pdf",
        "odt" | "doc" | "docx" => "x-office-document",
        "xls" | "xlsx" | "ods" | "csv" => "x-office-spreadsheet",
        "diff" | "patch" => "text-x-patch",
        "rs" | "py" | "js" | "c" | "cpp" | "h" | "sh" | "html" => "text-x-script",
        _ => "text-x-generic",
    }
}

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
    lang: &locale::Locale,
    binary: bool,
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
    // Reserve a blank target for starting a selection beside a full row.
    let gap = 10.min(w / 6);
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
    let cell_h = l.cell_size().1.min(height);
    let mut widths = vec![];
    if compact {
        // Measure only columns intersecting the current viewport. Keep one
        // column as the minimum increment even for exceptionally long names.
        let focus = if p.reveal_focus { p.focus() } else { None };
        let mut start = p.top.min(count.saturating_sub(1));
        if let Some(i) = focus.filter(|&i| i < start) {
            start = start.saturating_sub((start - i).div_ceil(rows) * rows);
        }
        loop {
            let mut used = 0;
            widths.clear();
            for group in p.order[start..].chunks(rows).take(32) {
                let widest = group
                    .iter()
                    .map(|&i| text_width(&display(&p.rows()[i].name)))
                    .max()
                    .unwrap_or(0);
                let width = (widest + l.icon_edge() + 26).clamp(88, 440).min(cw);
                if used + width > cw {
                    break;
                }
                widths.push(width);
                used += width;
            }
            cols = widths.len().max(1);
            if let Some(i) = focus.filter(|&i| i < count && i >= start + cols * rows) {
                start += (i - start) / rows * rows;
            } else {
                break;
            }
        }
        p.top = start;
    }
    let mut v = Viewport::new(
        bounds,
        mode,
        cols,
        rows,
        count,
        if details { total.saturating_sub(cw) } else { 0 },
    );
    if compact && (p.top > 0 || count > rows * cols) {
        v.max = count.saturating_sub(1) / rows;
    }
    p.left = p.left.min(v.left_max);
    let reveal = if p.reveal_focus { p.focus() } else { None };
    if !compact {
        p.top = v.align(p.top, reveal);
    }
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
        if let Some(name) = fields
            .iter_mut()
            .find(|f| f.0 == Field::Name && !l.fixed_name)
        {
            name.1 += cw.saturating_sub(total);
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
                    format!("{}{suffix}", lang.tr(f.label())),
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
                5
            } else {
                0
            };
            let mut heading = button(&id, &label, cmd, false);
            heading.numeric = field == Some(Field::Size);
            row(out, [left, y, end - left - handle, header], vec![heading]);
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
        if l.fixed_name && total < cw {
            space(out, side, [x + total, top, cw - total, height]);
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
        let icon = artwork(e);
        let edge = l.icon_edge().min(cell_h);
        if details {
            for &(f, left, width) in &columns {
                let (key, label) = match f {
                    Some(Field::Name) => (id.clone(), display(&e.name)),
                    Some(field) => (format!("{id}-{field:?}"), lang.field(field, e, binary)),
                    None => (
                        format!("{id}-Location"),
                        display(p.path.join(&e.name).parent().unwrap_or(&p.path).as_os_str()),
                    ),
                };
                let mut b = button(&key, &label, cmd.clone(), selected);
                b.kind = native::Kind::Details(side);
                b.numeric = f == Some(Field::Size);
                if f == Some(Field::Name) && width >= edge + 14 {
                    b.inline_icon = Some(icon);
                    b.artwork = Some((icon, edge, e.link));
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
            b.kind = if compact {
                native::Kind::Compact(side)
            } else {
                native::Kind::Icons(side)
            };
            b.cursor = active && p.selection.focus.as_ref() == Some(&e.name);
            b.artwork = Some((icon, edge.min(width.saturating_sub(6)), e.link));
            if compact {
                b.inline_icon = Some(icon)
            } else {
                b.label = caption(&name, width.saturating_sub(14));
                b.tip = Some(name);
                if cell_h >= 58 {
                    b.icon = Some(e.directory)
                }
            }
            // Image and caption share one selectable cell.
            row(out, [left, cy, width, cell_h], vec![b]);
        }
    }
    if compact {
        space(
            out,
            side,
            [
                x,
                top + rows as u32 * cell_h,
                cw,
                height.saturating_sub(rows as u32 * cell_h),
            ],
        );
        let used = widths.iter().sum::<u32>();
        space(out, side, [x + used, top, cw - used, height]);
        if let Some(&last) = widths.last() {
            let dy = shown.saturating_sub((cols - 1) * rows) as u32 * cell_h;
            space(
                out,
                side,
                [
                    x + used - last,
                    top + dy,
                    last,
                    (cell_h * rows as u32).saturating_sub(dy),
                ],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_use_font_metrics_and_keep_clusters() {
        assert!(text_width("WWWW") > text_width("iiii"));
        let name = format!("{}.deb", "Wée\u{301}".repeat(36));
        let wrapped = caption(&name, 124);
        assert_eq!(wrapped.lines().count(), 4);
        assert!(wrapped.ends_with("….deb"), "{wrapped}");
        for line in wrapped.lines() {
            assert!(!line.starts_with('\u{301}'));
            assert!(text_width(line) <= 124, "{line}");
        }
    }

    #[test]
    fn compact_resize_and_view_commands() -> Result<()> {
        let root = std::env::temp_dir().join(format!("hexface-grid-{}", std::process::id()));
        fs::create_dir(&root)?;
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _folder = Folder(root.clone());
        let prefs = root.join(".prefs");
        for i in 0..30 {
            let suffix = if i == 17 {
                "W".repeat(100)
            } else {
                "i".repeat(4)
            };
            fs::write(root.join(format!("{i:02}{suffix}")), [])?;
        }
        let mut p = Pane::new(root.clone(), false, prefs.clone())?;
        let start = Instant::now();
        while p.order.len() != 30 {
            p.poll()?;
            assert!(start.elapsed().as_secs() < 6);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut v = View::new(Tab::single(p), root, prefs);
        v.layout(1060, 610);
        assert_eq!(v.work.pane().layout.mode, Mode::Icons);
        v.key("3", 4);
        v.layout(640, 350);
        let p = v.work.pane_mut();
        p.top = 11;
        p.reveal_focus = false;
        for (w, h) in [(800, 360), (760, 410), (540, 330)] {
            v.layout(w, h);
            let p = v.work.pane();
            assert_eq!(p.top, 11);
            let rows = v.ports[0].rows;
            let cells: Vec<_> = v
                .controls
                .iter()
                .filter(|c| matches!(c.cmd, Cmd::Pick(0, _)))
                .collect();
            assert_eq!(cells[0].bounds[0], cells[rows - 1].bounds[0]);
            assert!(cells[0].bounds[1] < cells[rows - 1].bounds[1]);
            assert!(cells[0].bounds[2] <= 440);
            if cells.len() > rows {
                assert_eq!(cells[0].bounds[1], cells[rows].bounds[1]);
                assert_eq!(
                    cells[0].bounds[0] + cells[0].bounds[2],
                    cells[rows].bounds[0]
                );
            }
        }
        v.key("Home", 0);
        v.layout(760, 410);
        assert_eq!(v.work.pane().top, 0);
        v.key("Right", 0);
        assert_eq!(v.work.pane().focus(), Some(v.ports[0].rows));
        for _ in 0..5 {
            v.key("plus", 4);
        }
        assert!(!v.enabled(&Cmd::Zoom(true)));
        v.key("0", 4);
        assert_eq!(v.work.pane().layout.zoom, 100);
        v.key("minus", 4);
        assert!(!v.enabled(&Cmd::Zoom(false)));
        v.key("0", 4);
        v.key("2", 4);
        v.layout(1060, 610);
        let size = v
            .controls
            .iter()
            .find(|c| c.name == "thunar-7-Size")
            .unwrap();
        assert!(size.numeric);
        assert!(
            v.controls
                .iter()
                .any(|c| c.name == "sort-0-Name" && c.bounds[2] > 260)
        );
        v.handle(Cmd::Menu(Menu::Views), 0);
        v.layout(1060, 610);
        assert!(v.controls.iter().any(|c| c.name == "choose-Details"
            && c.checked == Some(true)
            && c.label.contains("Ctrl+2")));
        v.handle(Cmd::Start(Edit::Location), 0);
        v.key("1", 4);
        assert_eq!(v.work.pane().layout.mode, Mode::Details);
        Ok(())
    }
}

//! A UTF-8 text buffer with a character-boundary anchor and visual viewport.
use super::*;
// X11 keeps the widget. Wayland discards the offscreen widget after paint,
// so retain its shaped line and scroll offset for the following pointer event.
pub(super) enum Field {
    Live(crate::Entry),
    Painted(crate::text_layout::ShapedPieceLayout, i32),
}
impl Field {
    pub fn capture(entry: &crate::Entry) -> Option<Self> {
        let (x, _) = entry.get_layout_offsets().ok()?;
        Some(Self::Painted(
            entry.get_layout().ok()?,
            x - entry.widget().allocation().x,
        ))
    }
    fn hit(&self, text: &str, x: f64) -> Option<usize> {
        match self {
            Self::Live(entry) => Self::capture(entry)?.hit(text, x),
            Self::Painted(layout, left) if layout.text() == text => {
                let x = x - f64::from(*left);
                if x <= 0.0 {
                    return Some(0);
                }
                if x >= layout.width() {
                    return Some(text.len());
                }
                // Find the closest insertion point without splitting a UTF-8 scalar.
                let mut lo = 0;
                let mut hi = text.len();
                while lo < hi {
                    let mut mid = lo + (hi - lo) / 2;
                    while !text.is_char_boundary(mid) {
                        mid -= 1;
                    }
                    let next = mid + text[mid..].chars().next()?.len_utf8();
                    let a = layout.line_cursor_positions(mid).ok()?.strong_x;
                    let b = layout.line_cursor_positions(next).ok()?.strong_x;
                    if x < (a + b) * 0.5 {
                        hi = mid
                    } else {
                        lo = next
                    }
                }
                Some(lo)
            }
            _ => None,
        }
    }
}
impl Editor {
    pub(super) fn range(&self) -> std::ops::Range<usize> {
        let a = self.anchor.unwrap_or(self.caret);
        a.min(self.caret)..a.max(self.caret)
    }
    pub(super) fn selected(&self) -> Option<String> {
        let range = self.range();
        (!range.is_empty()).then(|| self.text[range].to_owned())
    }
    pub(super) fn change(&mut self, s: &str) {
        let r = self.range();
        self.text.replace_range(r.clone(), "");
        let text = s
            .chars()
            .filter(|c| !c.is_control())
            .take(4096usize.saturating_sub(self.text.chars().count()))
            .collect::<String>();
        self.text.insert_str(r.start, &text);
        self.caret = r.start + text.len();
        self.anchor = None;
        self.pending = None;
        self.choices.clear();
    }
    pub(super) fn movement(&mut self, key: &str, shift: bool, ctrl: bool) {
        let range = self.range();
        let mut left = self.text[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |p| p.0);
        let mut right = self.caret
            + self.text[self.caret..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        if ctrl {
            left = self.text[..left].rfind('/').map_or(0, |i| i + 1);
            right = self.text[right..]
                .find('/')
                .map_or(self.text.len(), |i| right + i + 1);
        }
        if matches!(key, "BackSpace" | "Delete") {
            if range.is_empty() {
                self.anchor = Some(if key == "BackSpace" { left } else { right })
            }
            self.change("");
            return;
        }
        if shift {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None
        }
        self.caret = match key {
            "Home" => 0,
            "End" => self.text.len(),
            "Left" if !shift && !range.is_empty() => range.start,
            "Right" if !shift && !range.is_empty() => range.end,
            "Left" => left,
            _ => right,
        };
        self.choices.clear();
        self.pending = None;
    }
    pub(super) fn choose(&mut self, i: usize) {
        if let Some(s) = self.choices.get(i) {
            self.cursor = i;
            self.text = s.clone();
            self.caret = s.len();
            self.anchor = None;
        }
    }
    pub(super) fn visible(&self, width: u32) -> (usize, usize) {
        let padding = if matches!(self.kind, Edit::Location | Edit::Search) {
            48
        } else {
            28
        };
        let count = (width.saturating_sub(padding) / 8).max(1) as usize;
        let pos = self.text[..self.caret].chars().count();
        let first = pos.saturating_sub(count.saturating_sub(1));
        (first, count)
    }
    pub(super) fn offset(&self, x: f64, bounds: [u32; 4], field: &RefCell<Option<Field>>) -> usize {
        if let Some(index) = field
            .borrow()
            .as_ref()
            .and_then(|f| f.hit(&self.text, x - f64::from(bounds[0])))
        {
            return index;
        }
        let (first, _) = self.visible(bounds[2]);
        let inset = if matches!(self.kind, Edit::Location | Edit::Search) {
            28.0
        } else {
            8.0
        };
        let n = first + ((x - f64::from(bounds[0]) - inset) / 8.0).round().max(0.0) as usize;
        self.text
            .char_indices()
            .nth(n)
            .map_or(self.text.len(), |x| x.0)
    }
    pub(super) fn display(&self, width: u32) -> String {
        let (first, count) = self.visible(width);
        let mut text = String::new();
        let range = self.range();
        for (i, ch) in self.text.char_indices().skip(first).take(count) {
            if !range.is_empty() && i == range.start {
                text.push('⟦')
            }
            if i == self.caret {
                text.push('│')
            }
            if !range.is_empty() && i == range.end {
                text.push('⟧')
            }
            text.push(ch)
        }
        if self.caret == self.text.len() {
            text.push('│')
        }
        text
    }
}
impl View {
    pub(super) fn copy_text(&mut self, cut: bool) {
        if let Some(ed) = &mut self.editor {
            if let Some(text) = ed.selected() {
                self.files.clipboard = Some(Clipboard::Text(text));
                if cut {
                    ed.change("");
                    self.dirty = true
                }
            }
        }
    }
}

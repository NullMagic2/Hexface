//! Only explicitly echo-enabled answers and masked lengths reach HexTk. Draw and hit-test the same logical
//! controls, independent of output orientation and buffer scale.
use super::*;
use hextk::{
    color::RgbProfile,
    gdk_cairo::{GdkRasterContent, GdkRasterContext, GdkRasterSurface},
    geometry::{GdkRectangle, PixelDimensions},
    scaling::ScaleFactor,
    widget::Label,
};
use std::sync::Arc;
type Rect = [u32; 4];
const KEYBOARD_HEADER: u32 = 62;
const KEYBOARD_PAD: u32 = 14;
const HIDE_CONTROL: u32 = 8 + 44;
const KEYBOARD_ICON:&[u8]=br##"<svg viewBox="0 0 24 24" fill="none" stroke="#282039" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;
const KEYBOARD_ICON_WHITE:&[u8]=br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;
const WIFI_ICON:&[u8]=br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M2 8q10-9 20 0M5.5 12q6.5-6 13 0M9 16q3-3 6 0"/><circle cx="12" cy="19" r=".7" fill="#ffffff"/></svg>"##;
const VOLUME_ICON:&[u8]=br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M3 9h4l5-4v14l-5-4H3ZM16 9a4 4 0 0 1 0 6m3-9a8 8 0 0 1 0 12"/></svg>"##;
const POWER_ICON:&[u8]=br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2v9M6.6 5.5a9 9 0 1 0 10.8 0"/></svg>"##;
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Type(char),
    Shift,
    AltGr,
    Alt,
    Ctrl,
    Caps,
    Tab,
    Key(usize, usize),
    Symbol(u32),
    Clear,
    Back,
    Submit,
    Switch,
    Logout,
    Keyboard,
    Layouts,
    Select(usize),
}
// Keep the keyboard in logical coordinates, independent of buffer scale.
#[derive(Default)]
pub(super) struct Placement {
    offset: [i32; 2],
    limits: [i32; 2],
    scale: u32,
    handle: Rect,
    drag: Option<([i32; 2], [i32; 2])>,
}
impl Placement {
    pub fn start(&mut self, x: u32, y: u32) -> bool {
        let [l, t, w, h] = self.handle;
        if x < l || y < t || x >= l + w || y >= t + h {
            return false;
        }
        self.drag = Some(([x as i32, y as i32], self.offset));
        true
    }
    pub fn end(&mut self) {
        self.drag = None;
    }
    pub fn motion(&mut self, x: i32, y: i32) -> bool {
        let Some(([a, b], [u, v])) = self.drag else {
            return false;
        };
        let scale = self.scale as i32;
        self.set(u + (x - a) * 120 / scale, v + (y - b) * 120 / scale)
    }
    pub fn nudge(&mut self, x: i32, y: i32) -> bool {
        if x == 0 && y == 0 {
            self.set(0, 0)
        } else {
            self.set(self.offset[0] + x * 24, self.offset[1] + y * 24)
        }
    }
    fn set(&mut self, x: i32, y: i32) -> bool {
        let [dx, dy] = self.limits;
        let next = [x.clamp(-dx, dx), y.clamp(-dy, 0)];
        let changed = self.offset != next;
        self.offset = next;
        changed
    }
    fn locate(&mut self, c: &Canvas, cx: u32, board: u32, span: u32) -> (u32, u32) {
        let bounds = [
            (cx - span / 2 - KEYBOARD_PAD - 8) as i32,
            (board - KEYBOARD_HEADER - 54) as i32,
        ];
        if self.scale != c.scale || self.limits != bounds {
            self.end();
        }
        self.scale = c.scale;
        self.limits = bounds;
        self.set(self.offset[0], self.offset[1]);
        let x = (cx as i32 + self.offset[0]) as u32;
        let y = (board as i32 + self.offset[1]) as u32;
        self.handle = [
            x - span / 2 + 220,
            y - KEYBOARD_HEADER,
            span - 210,
            KEYBOARD_HEADER - 8,
        ]
        .map(|v| c.px(v));
        (x, y)
    }
}

#[derive(Default)]
pub(super) struct Prompt {
    pub visible: bool,
    pub artwork: backdrop::Artwork,
    pub(super) background: Option<(u32, u32, Vec<u32>)>,
    pub layouts: Vec<String>,
    pub menu: Option<usize>,
    pub selection: Option<usize>,
    pub clock: String,
    pub clock_short: String,
    pub allow_status: bool,
    pub status: String,
    pub caps: bool,
    pub layout: String,
    pub count: usize,
    pub question: String,
    pub echo: bool,
    pub plain: String,
    pub notice: String,
    pub message: &'static str,
    pub busy: bool,
    pub keyboard: bool,
    pub placement: Placement,
    pub modifiers: usize,
    pub ctrl: bool,
    pub keys: layout::Keys,
    pub keyboard_displayed: bool,
    pub keyboard_allowed: bool,
    pub switch: bool,
    pub logout: bool,
    pub confirm: bool,
    pub name: String,
    pub index: usize,
    pub buttons: Vec<(Rect, Action)>,
}
impl Prompt {
    pub fn layer(&self) -> usize {
        let caps = (self.keys.held ^ self.modifiers) & layout::CAPS;
        (self.keys.held | self.modifiers) & !layout::CAPS | caps
    }
    pub fn release_modifiers(&mut self) {
        self.modifiers &= layout::CAPS;
        self.ctrl = false;
    }

    pub fn hit(&self, x: u32, y: u32) -> Option<Action> {
        self.buttons
            .iter()
            .find(|([a, b, w, h], _)| x >= *a && x < a + w && y >= *b && y < b + h)
            .map(|(_, action)| *action)
    }
    pub fn move_focus(&mut self, dx: i32, dy: i32) {
        let Some(&(r, _)) = self.buttons.get(self.index) else {
            return;
        };
        if self.index == 0 && self.keyboard {
            if let Some(i) = self
                .buttons
                .iter()
                .position(|(_, a)| matches!(a, Action::Key(..)))
            {
                self.index = i;
                return;
            }
        }
        let center = |[x, y, w, h]: Rect| ((x + w / 2) as i32, (y + h / 2) as i32);
        let (x, y) = center(r);
        if let Some((idx, _)) = self
            .buttons
            .iter()
            .enumerate()
            .filter_map(|(idx, (r, _))| {
                let (a, b) = center(*r);
                let (along, across) = (
                    (a - x) * dx + (b - y) * dy,
                    ((a - x) * dy - (b - y) * dx).abs(),
                );
                (along > 0 && (dy != 0 || across < 4)).then_some((idx, (along, across)))
            })
            .min_by_key(|(_, score)| *score)
        {
            self.index = idx;
        }
    }
    fn track(&mut self, c: &Canvas, r: Rect, action: Action) -> bool {
        let selected = self.menu.is_none() && self.buttons.len() == self.index;
        self.buttons.push((r.map(|v| c.px(v)), action));
        selected
    }
    fn button(
        &mut self,
        c: &mut Canvas,
        r: Rect,
        title: &str,
        action: Action,
        size: u32,
    ) -> io::Result<()> {
        // Compact rows keep their visual gutters, but remain easy to tap.
        let [x, y, w, h] = r;
        let hit_h = h.max(44);
        let hit_w = w.max(44);
        let selected = self.track(
            c,
            [x - (hit_w - w) / 2, y - (hit_h - h) / 2, hit_w, hit_h],
            action,
        );
        let accent = match action {
            Action::Submit => true,
            Action::Shift => self.layer() & layout::SHIFT != 0,
            Action::AltGr => self.layer() & layout::LEVEL3 != 0,
            Action::Alt => self.layer() & layout::ALT != 0,
            Action::Caps => self.layer() & layout::CAPS != 0,
            Action::Ctrl => self.ctrl,
            Action::Keyboard => self.keyboard,
            _ => false,
        };
        if selected {
            c.round(
                [x - 3, y - 3, w + 6, h + 6],
                14,
                if accent { 0xffffff } else { 0x982e62 },
                256,
            );
        }
        c.round(
            r,
            11,
            if accent { 0x992f63 } else { 0xfffbff },
            if selected || accent { 256 } else { 230 },
        );
        if let Some(svg) = keycaps::icon(title, accent) {
            return c.symbol(x + w.saturating_sub(22)/2, y + h.saturating_sub(22)/2, svg);
        }
        c.label(r, title, size, if accent { 0xffffff } else { 0x211e38 })
    }
    pub fn render(&mut self, width: u32, height: u32, scale: u32) -> io::Result<Canvas> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 || width * height > 33554432
        {
            return Err(other("lock surface bounds"));
        }
        let (min_w, min_h) = if self.keyboard {
            (760, 568)
        } else {
            (420, 428)
        };
        let scale = scale
            .min(width * 120 / min_w)
            .min(height * 120 / min_h)
            .clamp(24, 480);
        let (w, h) = (
            (width * 120 / scale).max(min_w),
            (height * 120 / scale).max(min_h),
        );
        if self
            .background
            .as_ref()
            .is_none_or(|(a, b, _)| (*a, *b) != (width, height))
        {
            self.background = Some((
                width,
                height,
                backdrop::frost(self.artwork.wallpaper.as_deref(), width, height),
            ));
        }
        let mut c = Canvas {
            w: width,
            h: height,
            scale,
            data: self.background.as_ref().unwrap().2.clone(),
        };
        self.buttons.clear();
        let cx = w / 2;
        // Preserve the approved outer bounds. Each of 15 key units has
        // at least 45 logical pixels, including its share of the gutter.
        let span = w.saturating_sub(85).clamp(675, 897);
        // Leave room for the avatar and password even with the keyboard open.
        let key_h = (h.saturating_sub(380) / 5).clamp(46, 56);
        let board = h - 10 - HIDE_CONTROL - KEYBOARD_PAD - 5 * key_h;
        let (kx, board) = if self.keyboard {
            self.placement.locate(&c, cx, board, span)
        } else {
            (cx, board)
        };
        // Prefer the larger free region so the response field stays reachable
        // even when the keyboard is moved to the top of a small output.
        let (base, available) = if self.keyboard {
            let above = board - KEYBOARD_HEADER;
            let below = board + 5 * key_h + KEYBOARD_PAD + HIDE_CONTROL;
            // Keep clear of the top controls when dragging across a compact screen.
            let inset = if above < 200 { 54 } else { 0 };
            if h - below > above - inset {
                (below, h - below)
            } else {
                (inset, above - inset)
            }
        } else {
            (0, h)
        };
        let (diameter, name_h) = if available >= 320 {
            (116, 72)
        } else if available >= 200 {
            (62, 40)
        } else {
            (0, 0)
        };
        let top = base + available.saturating_sub(diameter + name_h + 50 + 28) / 2;
        let field = top + diameter + name_h;
        let left = cx - 164;
        self.buttons.insert(
            0,
            ([left + 279, field, 49, 50].map(|v| c.px(v)), Action::Submit),
        );

        let mut right = w - 20;
        if !self.keyboard && !self.logout && !self.switch {
            // Subtle top-right status indicators matching the lock screen design.
            for (i, icon) in [POWER_ICON, VOLUME_ICON, WIFI_ICON].into_iter().enumerate() {
                let ix = w.saturating_sub(42 + i as u32 * 36);
                c.symbol(ix, 16, icon)?;
                right = ix.saturating_sub(12);
            }
        }
        if self.logout {
            right = right.saturating_sub(148);
            self.button(
                &mut c,
                [right, 7, 148, 42],
                if self.confirm {
                    "Confirm logout  F8"
                } else {
                    "Log out  F8"
                },
                Action::Logout,
                14,
            )?;
            right = right.saturating_sub(8);
        }
        if self.switch {
            right = right.saturating_sub(138);
            self.button(
                &mut c,
                [right, 7, 138, 42],
                "Switch user  F6",
                Action::Switch,
                14,
            )?;
        }
        let clock_text = if (self.keyboard || w < 900) && !self.clock_short.is_empty() {
            &self.clock_short
        } else {
            &self.clock
        };
        c.text(
            [24, 6, 360.min(right.saturating_sub(28)), 42],
            clock_text,
            15,
            0xffffff,
            0.,
        )?;
        if diameter > 0 {
            c.avatar(
                cx - diameter / 2,
                top,
                diameter,
                self.artwork.avatar.as_deref(),
                &self.name,
            )?;
            c.label(
                [cx - 195, top + diameter, 390, name_h],
                &self.name,
                if diameter < 100 { 21 } else { 26 },
                0xffffff,
            )?;
        }
        c.round([left, field, 328, 50], 15, 0xfffbff, 246);
        c.symbol(left+16,field+14,br##"<svg viewBox="0 0 24 24" fill="none" stroke="#514e66" stroke-width="1.8" stroke-linecap="round"><rect x="5" y="10" width="14" height="11" rx="2.6"/><path d="M8 10V7a4 4 0 0 1 8 0v3m-4 5v2"/></svg>"##)?;
        let masked = "•".repeat(self.count.min(18));
        let value = if self.busy {
            "Checking…"
        } else if self.echo && !self.plain.is_empty() {
            &self.plain
        } else if !masked.is_empty() {
            &masked
        } else if !self.question.is_empty() {
            &self.question
        } else {
            "Password"
        };
        c.text(
            [left + 45, field, 235, 50],
            value,
            16,
            if self.count == 0 { 0x605b70 } else { 0x251931 },
            0.,
        )?;
        let arrow = [left + 285, field + 7, 36, 36];
        c.round(arrow, 18, 0x992f63, 256);
        c.symbol(left+292,field+14,br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 12h15m-6-6 6 6-6 6"/></svg>"##)?;
        let mut info = Vec::new();
        if self.caps ^ (self.keyboard && self.modifiers & layout::CAPS != 0) {
            info.push("Caps Lock on");
        }
        if !self.message.is_empty() {
            info.push(self.message);
        } else if !self.notice.is_empty() {
            info.push(&self.notice);
        } else if self.count != 0 && !self.question.is_empty() {
            info.push(&self.question);
        }
        if self.keyboard && self.keys.rows[0].is_empty() {
            info.push("Keyboard layout unavailable");
        }
        c.label(
            [10, field + 50, w - 20, 28],
            &info.join("   ·   "),
            14,
            0xffffff,
        )?;
        if self.allow_status {
            let status_y = if available >= diameter + name_h + 128 {
                field + 78
            } else {
                10
            };
            c.label([cx - 155, status_y, 310, 24], &self.status, 14, 0xffffff)?;
        }
        if self.keyboard {
            let x = kx - span / 2;
            c.round(
                [
                    x - KEYBOARD_PAD,
                    board - KEYBOARD_HEADER,
                    span + 2 * KEYBOARD_PAD,
                    key_h * 5 + KEYBOARD_HEADER + KEYBOARD_PAD,
                ],
                23,
                0xeee9ff,
                155,
            );
            c.round([x + 4, board - 8, span - 8, 1], 1, 0x45365e, 76);
            let layer = self.layer();
            let rows = self.keys.rows.clone();
            for (row, keys) in rows.iter().enumerate() {
                let mut col = 0;
                for (i, key) in keys.iter().enumerate() {
                    let left = x + span * col / layout::ROW_WIDTH;
                    col += key.width;
                    let width = x + span * col / layout::ROW_WIDTH - left;
                    let rect = [
                        left + 4,
                        board + row as u32 * key_h + 4,
                        width - 8,
                        key_h - 8,
                    ];
                    if let layout::Face::Control(action, title) = key.face {
                        self.button(
                            &mut c,
                            rect,
                            title,
                            action,
                            if width < 70 { 14 } else { 16 },
                        )?;
                    } else {
                        let sym = key.face.symbol(layer).unwrap();
                        let label = keyboard::legend(sym);
                        let size = if label.chars().count() > 2 {
                            if width < 75 { 12 } else { 16 }
                        } else {
                            21
                        };
                        self.button(&mut c, rect, &label, Action::Key(row, i), size)?;
                    }
                }
            }
        }
        let footer = if self.keyboard {
            board + 5 * key_h + KEYBOARD_PAD + 8
        } else {
            h - 51
        };
        if self.keyboard {
            let target = [kx - 35, footer, 70, 44];
            let focused = self.track(&c, target, Action::Keyboard);
            c.round(
                target,
                22,
                if focused { 0x992f63 } else { 0x2a2444 },
                if focused { 256 } else { 176 },
            );
            c.symbol(kx-11,footer+11,br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8l8 8 8-8"/></svg>"##)?;
        } else if self.keyboard_allowed {
            let x = if self.layout.is_empty() {
                cx - 25
            } else {
                cx - 102
            };
            let target = [x, footer, 50, 44];
            let focused = self.track(&c, target, Action::Keyboard);
            if focused {
                c.round([x - 3, footer - 3, 56, 50], 15, 0x992f63, 256);
                c.round(target, 12, 0xfffbff, 236);
                c.symbol(x + 14, footer + 11, KEYBOARD_ICON)?;
            } else {
                c.symbol(x + 14, footer + 11, KEYBOARD_ICON_WHITE)?;
            }
        }
        let lx = if self.keyboard {
            kx - span / 2 + 4
        } else if self.keyboard_allowed {
            cx - 54
        } else {
            cx - 105
        };
        let ly = if self.keyboard {
            board - KEYBOARD_HEADER + 6
        } else {
            footer
        };
        let layout = [lx, ly, 210, 44];
        if self.keyboard {
            let multiple = self.layouts.len() > 1;
            let selected = multiple && self.track(&c, layout, Action::Layouts);
            if selected || self.menu.is_some() {
                c.round([lx - 3, ly + 1, 216, 42], 14, 0x992f63, 256);
            }
            c.round([lx, ly + 4, 210, 36], 11, 0xfffbff, 245);
            c.symbol(lx + 8, ly + 11, KEYBOARD_ICON)?;
            c.text([lx + 38, ly, 145, 44], &self.layout, 15, 0x211e38, 0.)?;
            if multiple {
                c.label([lx + 182, ly, 24, 44], "▾", 16, 0x211e38)?;
            }
        } else if self.layouts.len() > 1 {
            let selected = self.track(&c, layout, Action::Layouts);
            if selected {
                c.round([lx - 3, ly - 3, 216, 50], 15, 0x992f63, 256);
                c.round(layout, 12, 0xfffbff, 236);
                c.text([lx + 10, ly, 190, 44], &format!("{}  ▾", self.layout), 15, 0x211e38, 0.)?;
            } else {
                c.text([lx + 8, ly, 194, 44], &self.layout, 15, 0xffffff, 0.)?;
            }
        } else {
            c.text([lx + 8, ly, 194, 44], &self.layout, 15, 0xffffff, 0.)?;
        }
        if let Some(cursor) = self.menu {
            let lx = if self.keyboard {
                lx + 70
            } else {
                lx.max(78).min(w - 218)
            };
            let list_y = if self.keyboard {
                board + 6
            } else {
                footer - 12 - self.layouts.len() as u32 * 52
            };
            c.round(
                [
                    lx - 70,
                    list_y - 6,
                    280,
                    12 + self.layouts.len() as u32 * 52,
                ],
                17,
                0xf9f6ff,
                256,
            );
            self.buttons.clear();
            for (i, name) in self.layouts.iter().enumerate() {
                let y = list_y + 52 * i as u32;
                let rect = [lx - 64, y, 268, 52];
                self.buttons
                    .push((rect.map(|v| c.px(v)), Action::Select(i)));
                if i == cursor {
                    c.round(rect, 12, 0x992f63, 256);
                }
                let color = if i == cursor { 0xffffff } else { 0x241e38 };
                c.text([lx - 51, y, 179, 52], name, 15, color, 0.)?;
                if let Some(code) = self.artwork.labels.get(name) {
                    c.label([lx + 128, y, 76, 52], code, 13, color)?;
                }
            }
        }
        if self.index >= self.buttons.len() {
            self.index = 0;
        }
        Ok(c)
    }
}
pub(super) struct Canvas {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u32>,
    scale: u32,
}
impl Canvas {
    fn symbol(&mut self, x: u32, y: u32, svg: &[u8]) -> io::Result<()> {
        let (x, y, n) = (self.px(x), self.px(y), self.px(22));
        if x + n <= self.w && y + n <= self.h {
            let image = hextk::svg::SvgDocument::parse(svg)
                .map_err(other)?
                .render(n, n, None)
                .map_err(other)?;
            visual::blit(&mut self.data, self.w, &image, [x, y, n, n], true);
        }
        Ok(())
    }
    fn round(&mut self, [x, y, w, h]: Rect, r: u32, rgb: u32, opacity: u32) {
        let (l, t, w, h, r) = (
            self.px(x),
            self.px(y),
            self.px(w),
            self.px(h),
            self.px(r) as f32,
        );
        for j in 0..h.min(self.h.saturating_sub(t)) {
            for i in 0..w.min(self.w.saturating_sub(l)) {
                let a = (r - i.min(w - 1 - i) as f32 - 0.5).max(0.);
                let b = (r - j.min(h - 1 - j) as f32 - 0.5).max(0.);
                let alpha = (r + 0.5 - (a * a + b * b).sqrt()).clamp(0., 1.);
                let p = &mut self.data[((t + j) * self.w + l + i) as usize];
                *p = backdrop::mix(*p, rgb, (opacity as f32 * alpha) as u32);
            }
        }
    }
    fn avatar(
        &mut self,
        x: u32,
        y: u32,
        d: u32,
        image: Option<&hextk::image::ImagePixels>,
        name: &str,
    ) -> io::Result<()> {
        self.round([x, y, d, d], d / 2, 0xffffff, 240);
        self.round([x + 2, y + 2, d - 4, d - 4], d / 2 - 2, 0x992f63, 256);
        if let Some(image) = image {
            let n = self.px(d - 4);
            let mut tile = vec![0xff992f63; (n * n) as usize];
            visual::blit(&mut tile, n, image, [0, 0, n, n], true);
            let (l, t) = (self.px(x + 2), self.px(y + 2));
            let r = n as f32 / 2.;
            for j in 0..n.min(self.h.saturating_sub(t)) {
                for i in 0..n.min(self.w.saturating_sub(l)) {
                    let distance = (i as f32 + 0.5 - r).hypot(j as f32 + 0.5 - r);
                    let alpha = (256. * (r + 0.5 - distance).clamp(0., 1.)) as u32;
                    let p = &mut self.data[((t + j) * self.w + l + i) as usize];
                    *p = backdrop::mix(*p, tile[(j * n + i) as usize], alpha);
                }
            }
        } else {
            self.label(
                [x, y, d, d],
                &name.chars().take(1).collect::<String>().to_uppercase(),
                d * 2 / 5,
                0xffffff,
            )?;
        }
        Ok(())
    }
    fn px(&self, n: u32) -> u32 {
        (n * self.scale + 60) / 120
    }
    fn label(&mut self, [x, y, w, h]: Rect, s: &str, size: u32, color: u32) -> io::Result<()> {
        self.text([x, y, w, h], s, size, color, 0.5)
    }
    fn text(
        &mut self,
        [x, y, w, h]: Rect,
        s: &str,
        size: u32,
        color: u32,
        align: f32,
    ) -> io::Result<()> {
        if s.is_empty() {
            return Ok(());
        }
        let width = self.px(w);
        let height = self.px(h);
        let image = GdkRasterSurface::allocate(
            PixelDimensions::new(width, height).map_err(other)?,
            ScaleFactor::new(self.scale, 120).map_err(other)?,
            RgbProfile::Srgb,
            GdkRasterContent::ColorAlpha,
        )
        .map_err(other)?;
        let label = Label::new(s);
        label.set_xalign(align).map_err(other)?;
        label.set_single_line_mode(true).map_err(other)?;
        label
            .set_ellipsize(hextk::text_layout::TextEllipsizeMode::End)
            .map_err(other)?;
        let style=hextk::css::CssStylesheet::parse(&format!("label {{ color: #{color:06x}; font-size: {size}px; background-color: transparent; }}"),600).map_err(other)?;
        label
            .widget()
            .get_style_context()
            .map_err(other)?
            .add_provider(Arc::new(style));
        label.widget().show().map_err(other)?;
        label
            .widget()
            .size_allocate(GdkRectangle {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            })
            .map_err(other)?;
        GdkRasterContext::new(&image)
            .map_err(other)?
            .draw_widget(label.widget())
            .map_err(other)?;
        if let Some(e) = label.take_render_error() {
            return Err(other(e));
        }
        let img = image.snapshot().map_err(other)?;
        for row in 0..height.min(self.h.saturating_sub(self.px(y))) {
            for col in 0..width.min(self.w.saturating_sub(self.px(x))) {
                let Some(p) = img.surface().pixel(col, row) else {
                    continue;
                };
                if p.alpha == 0 {
                    continue;
                }
                let idx = ((self.px(y) + row) * self.w + self.px(x) + col) as usize;
                let old = self.data[idx];
                let a = p.alpha as u32;
                let blend = |v: u8, n: u32| {
                    ((v as u32 * a + ((old >> n) & 255) * (255 - a) + 127) / 255) << n
                };
                self.data[idx] =
                    0xff000000 | blend(p.red, 16) | blend(p.green, 8) | blend(p.blue, 0);
            }
        }
        Ok(())
    }
}

#[test]
fn on_screen_modifiers_and_accents() -> io::Result<()> {
    let mut map = keyboard::fixture()?;
    let mut c = Controller::new("Fixture".into());
    c.prompt.keyboard = true;
    c.event(map.select(1).unwrap());
    c.prompt.render(800, 600, 120)?;
    // Keep the same hit map between taps, as with multiple events in a frame.
    let tap = |c: &mut Controller, target: Action| {
        let ([x, y, w, h], _) = *c
            .prompt
            .buttons
            .iter()
            .rev()
            .find(|(_, a)| *a == target)
            .unwrap();
        c.event(Event::Click(x + w / 2, y + h / 2));
    };
    let type_key = |c: &mut Controller, ch: char| {
        let key = c
            .prompt
            .keys
            .rows
            .iter()
            .enumerate()
            .find_map(|(r, row)| {
                row.iter()
                    .position(|k| {
                        k.face.symbol(c.prompt.layer()).and_then(keyboard::caption) == Some(ch)
                    })
                    .map(|i| Action::Key(r, i))
            })
            .unwrap_or_else(|| panic!("missing {ch}"));
        tap(c, key);
    };
    tap(&mut c, Action::Shift);
    type_key(&mut c, 'Ç');
    type_key(&mut c, '´');
    type_key(&mut c, 'e');
    type_key(&mut c, '~');
    type_key(&mut c, 'a');
    tap(&mut c, Action::AltGr);
    type_key(&mut c, '²');
    tap(&mut c, Action::Shift);
    tap(&mut c, Action::AltGr);
    type_key(&mut c, '½');
    type_key(&mut c, '^');
    tap(&mut c, Action::Back);
    assert_eq!(c.secret.visible_text(), "Çéã²½");
    tap(&mut c, Action::Back);
    tap(&mut c, Action::Caps);
    type_key(&mut c, 'A');
    tap(&mut c, Action::Shift);
    type_key(&mut c, 'a');
    type_key(&mut c, 'B');
    assert_eq!(c.secret.visible_text(), "Çéã²AaB");
    tap(&mut c, Action::Ctrl);
    tap(&mut c, Action::Back);
    tap(&mut c, Action::Submit);
    assert!(c.secret.count() == 0 && !c.prompt.message.is_empty());
    Ok(())
}

#[test]
fn keyboard_focus_and_picker() -> io::Result<()> {
    let mut c = Controller::new("Alex".to_owned());
    let mut map = keyboard::fixture()?;
    c.prompt.keyboard_allowed = true;
    c.prompt.layouts = map.layouts.clone();
    c.event(map.modifiers(0, 0, 0, 0));
    c.prompt.render(800, 600, 120)?;
    let ([x, y, w, h], _) = *c
        .prompt
        .buttons
        .iter()
        .find(|(_, a)| *a == Action::Keyboard)
        .unwrap();
    assert_eq!((w, h), (50, 44));
    c.event(Event::Click(x + w / 2, y + h / 2));
    assert!(c.prompt.keyboard);
    c.prompt.render(800, 600, 120)?;
    for ([x, y, w, h], _) in &c.prompt.buttons {
        assert!(*w >= 44 && *h >= 44 && x + w <= 800 && y + h <= 600);
    }
    let (layout, _) = c
        .prompt
        .buttons
        .iter()
        .find(|(_, a)| *a == Action::Layouts)
        .unwrap();
    let (first, _) = c
        .prompt
        .buttons
        .iter()
        .find(|(_, a)| matches!(a, Action::Key(..)))
        .unwrap();
    assert!(layout[0].abs_diff(first[0]) <= 4);
    assert!(layout[1] + layout[3] < first[1]);
    // The divider must not type a character, select a layout or start a drag.
    let divider = first[1] - 9;
    assert_eq!(c.prompt.hit(layout[0] + 10, divider), None);
    assert!(!c.prompt.placement.start(400, divider));
    let [x, y, _, _] = c.prompt.placement.handle;
    c.event(Event::Click(x + 25, y + 16));
    assert!(c.event(Event::Motion(150, -400)));
    c.event(Event::Release);
    assert!(!c.event(Event::Motion(0, 0)));
    c.prompt.render(800, 600, 120)?;
    assert_eq!(c.prompt.placement.handle[1], 54);
    assert!(c.event(Event::Nudge(0, 1)));
    assert!(c.event(Event::Nudge(0, 0)));
    c.prompt.render(800, 600, 120)?;
    assert_eq!(c.prompt.placement.handle[1], y);
    c.event(Event::Move(1, 0));
    c.event(Event::Move(1, 0));
    c.event(Event::Move(0, 1));
    let focused = c.prompt.index;
    c.event(Event::Submit);
    c.event(Event::Submit);
    assert_eq!(c.prompt.index, focused);
    assert_eq!(c.secret.count(), 2);
    c.event(Event::Layouts);
    c.event(Event::Next);
    c.event(Event::Submit);
    assert_eq!(c.prompt.selection.take(), Some(1));
    c.event(map.select(1).unwrap());
    assert_eq!(c.prompt.layout, map.layouts[1]);
    assert_eq!(c.secret.count(), 2);
    c.event(Event::Layouts);
    c.event(Event::Cancel);
    assert!(c.prompt.menu.is_none() && c.secret.count() == 2);
    c.event(Event::Cancel);
    assert_eq!(c.secret.count(), 0);
    Ok(())
}

#[test]
#[ignore = "render only a fixed sample account, without a display or authentication"]
fn lock_preview() -> io::Result<()> {
    use hextk::surface::RgbaPixel;
    let mut c = Controller::new("Alex".into());
    let mut map = keyboard::fixture()?;
    c.prompt.layouts = map.layouts.clone();
    c.event(map.modifiers(0, 0, 0, 0));
    c.prompt.keyboard_allowed = true;
    c.prompt.clock = "17 Dec   18:42".into();
    c.prompt.artwork.wallpaper = backdrop::verano();
    c.prompt.artwork.labels = keyboard::keyway_labels().unwrap_or_default();
    let html = include_str!("../../../../../docs/concepts/session/lock.html");
    let start = html.find("<svg class=\"avatar\"").unwrap();
    let end = html[start..].find("</svg>").unwrap() + start + 6;
    c.prompt.artwork.avatar = Some(Arc::new(
        hextk::svg::SvgDocument::parse(&html.as_bytes()[start..end])
            .map_err(other)?
            .render(224, 224, None)
            .map_err(other)?,
    ));
    let dir = std::path::PathBuf::from(std::env::var_os("HEXFACE_LOCK_PREVIEW").unwrap());
    for (file, w, h, keyboard, menu, group, modifiers) in [
        ("lock-native", 1280, 800, false, false, 0, 0),
        ("lock-keyboard", 1280, 800, true, false, 0, 0),
        ("lock-small", 800, 600, true, false, 0, 0),
        ("lock-layouts", 1280, 800, true, true, 0, 0),
        ("lock-br", 800, 600, true, false, 1, 0),
        ("lock-shift", 800, 600, true, false, 1, layout::SHIFT),
        ("lock-altgr", 800, 600, true, false, 1, layout::LEVEL3),
        (
            "lock-both",
            800,
            600,
            true,
            false,
            1,
            layout::SHIFT | layout::LEVEL3,
        ),
    ] {
        c.event(map.select(group).unwrap());
        c.prompt.modifiers = modifiers;
        c.prompt.keyboard = keyboard;
        c.prompt.menu = menu.then_some(0);
        c.prompt.index = if keyboard { 20 } else { 0 };
        let frame = c.prompt.render(w, h, 120)?;
        let pixels: Vec<_> = frame
            .data
            .iter()
            .map(|&p| RgbaPixel::new((p >> 16) as u8, (p >> 8) as u8, p as u8, 255))
            .collect();
        let png = hextk::png::encode_png_rgba(
            PixelDimensions::new(w, h).unwrap(),
            &pixels,
            RgbProfile::Srgb,
            Default::default(),
        )
        .map_err(other)?;
        std::fs::write(dir.join(format!("{file}.png")), png.bytes())?;
    }
    Ok(())
}

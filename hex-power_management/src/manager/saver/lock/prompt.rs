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
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Type(char),
    Shift,
    AltGr,
    Symbol(u32),
    Space,
    Back,
    Submit,
    Switch,
    Logout,
    Keyboard,
}
#[derive(Default)]
pub(super) struct Prompt {
    pub visible: bool,
    pub clock: String,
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
    pub shift: bool,
    pub altgr: bool,
    pub keys: keyboard::Keys,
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
    pub fn hit(&self, x: u32, y: u32) -> Option<Action> {
        self.buttons
            .iter()
            .find(|([a, b, w, h], _)| x >= *a && x < a + w && y >= *b && y < b + h)
            .map(|(_, action)| *action)
    }
    pub fn render(&mut self, width: u32, height: u32, scale: u32) -> io::Result<Canvas> {
        let logical_height = if self.keyboard { 512 } else { 310 };
        let scale = scale
            .min(width.saturating_mul(120) / 420)
            .min(height.saturating_mul(120) / logical_height)
            .clamp(24, 480);
        let mut c = Canvas::new(416, logical_height - 4, scale);
        self.buttons.clear();
        c.fill([0, 0, 416, logical_height - 4], 0x201839);
        c.fill([0, 0, 416, 4], 0xff8468);
        c.label([14, 12, 190, 32], &self.name, 20, 0xffe2d5)?;
        c.label([205, 12, 198, 32], &self.clock, 14, 0xffe2d5)?;
        if self.allow_status && !self.status.is_empty() {
            c.label(
                [12, logical_height - 41, 392, 30],
                &format!("Status · {}", self.status),
                14,
                0xffd3dd,
            )?;
        }
        let status = if self.keyboard && self.keys.is_empty() {
            "Keyboard layout unavailable".to_owned()
        } else if self.caps {
            format!("Caps Lock on   ·   {}", self.layout)
        } else {
            self.layout.clone()
        };
        let status = if self.question.is_empty() {
            status
        } else {
            format!("{}   ·   {status}", self.question)
        };
        c.label([16, 49, 384, 24], &status, 14, 0xffbe91)?;
        c.fill([18, 80, 380, 46], 0xf9effa);
        let masked = "•".repeat(self.count.min(27));
        c.label(
            [22, 81, 372, 44],
            if self.busy {
                "Checking…"
            } else if self.echo {
                &self.plain
            } else if masked.is_empty() && !self.question.is_empty() {
                &self.question
            } else if masked.is_empty() {
                "Password"
            } else {
                &masked
            },
            17,
            0x281542,
        )?;
        c.label(
            [12, 130, 392, 28],
            if self.message.is_empty() {
                &self.notice
            } else {
                self.message
            },
            14,
            0xffd3dd,
        )?;
        let mut button = |r: Rect, s: &str, action: Action| -> io::Result<()> {
            let selected = self.buttons.len() == self.index;
            self.buttons
                .push(([c.px(r[0]), c.px(r[1]), c.px(r[2]), c.px(r[3])], action));
            c.fill(r, if selected { 0xffb281 } else { 0x443065 });
            c.label(r, s, 14, if selected { 0x291739 } else { 0xffffff })
        };
        button([18, 166, 182, 38], "Unlock", Action::Submit)?;
        if self.keyboard_allowed {
            button([208, 166, 190, 38], "Keyboard  F2", Action::Keyboard)?;
        }
        if self.switch {
            button([18, 212, 182, 36], "Switch user  F6", Action::Switch)?;
        }
        if self.logout {
            button(
                [208, 212, 190, 36],
                if self.confirm {
                    "Confirm logout  F8"
                } else {
                    "Log out  F8"
                },
                Action::Logout,
            )?;
        }
        if self.keyboard {
            let layer = usize::from(self.shift) + 2 * usize::from(self.altgr);
            for &(row, col, syms) in &self.keys {
                let sym = syms[layer];
                if let Some(ch) = keyboard::caption(sym) {
                    button(
                        [14 + 30 * col, 256 + 40 * row, 28, 36],
                        &ch.to_string(),
                        Action::Symbol(sym),
                    )?;
                }
            }
            button([14, 417, 82, 32], "Shift", Action::Shift)?;
            button([100, 417, 77, 32], "AltGr", Action::AltGr)?;
            button([181, 417, 105, 32], "Space", Action::Space)?;
            button([290, 417, 112, 32], "Backspace", Action::Back)?;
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
    fn new(width: u32, height: u32, scale: u32) -> Self {
        let (w, h) = (
            (width * scale).div_ceil(120),
            (height * scale).div_ceil(120),
        );
        Self {
            w,
            h,
            data: vec![0xff201839; (w * h) as usize],
            scale,
        }
    }
    fn px(&self, n: u32) -> u32 {
        (n * self.scale + 60) / 120
    }
    fn fill(&mut self, [x, y, w, h]: Rect, color: u32) {
        let left = self.px(x);
        let right = self.px(x + w);
        for j in self.px(y)..self.px(y + h) {
            self.data[(j * self.w + left) as usize..(j * self.w + right) as usize]
                .fill(0xff000000 | color);
        }
    }
    fn label(&mut self, [x, y, w, h]: Rect, s: &str, size: u32, color: u32) -> io::Result<()> {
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
        label.set_xalign(0.5).map_err(other)?;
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
        for row in 0..height {
            for col in 0..width {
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

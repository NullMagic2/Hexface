//! Non-activating X11 keyboard. Only explicit clicks generate a complete
//! press/release pair. The lock screen handles its own input locally.
use super::*;
use hex_power_management::manager::saver::lock::keycaps::{self as caps, Key};
use hextk::{Image, fixed::Fixed, geometry::PixelRect};
use std::cell::{Cell, RefCell};
use x11rb::protocol::{
    xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
    xtest,
};

const STYLE: &str = r#"
window, fixed {background-color:#e8def0;}
button {background-color:#faf6fc;border:1px solid #e1d5e8;border-radius:10px;color:#282039;font-size:17px;padding:1px;}
button:hover {background-color:#f9dfed;border-color:#be799c;}
button.down {background-color:#992f63;color:#ffffff;}
"#;

struct Board {
    layouts: Rc<Layouts>,
    group: u8,
    modifiers: Cell<usize>,
    keys: Vec<(Button, Key)>,
}

impl Board {
    fn paint(&self) -> Result<()> {
        let layer = self.modifiers.get();
        for (button, key) in &self.keys {
            let lit = key.modifier & layer != 0 || key.name == "Enter";
            let ctx = button.widget().get_style_context()?;
            if lit {
                ctx.add_class("down")?;
            } else {
                ctx.remove_class("down");
            }
            if let Some(svg) = caps::icon(key.name, lit) {
                let image = hextk::svg::SvgDocument::parse(svg)?.render(22, 22, None)?;
                button.set_image(Some(&Image::new_from_pixels(Arc::new(image))))?;
                button.set_always_show_image(true)?;
            } else {
                let label = key.label(layer);
                if button.label() != label {
                    button.set_label(label)?;
                }
            }
        }
        Ok(())
    }
    fn tap(&self, index: usize) -> Result<()> {
        let key = &self.keys[index].1;
        if key.modifier != 0 && key.modifier != caps::CAPS {
            self.modifiers.set(self.modifiers.get() ^ key.modifier);
            return self.paint();
        }
        let conn = &self.layouts.conn;
        if self.layouts.group()? != self.group || conn.get_input_focus()?.reply()?.focus == 0 {
            return Ok(());
        }
        let code = key.code.ok_or("No XKB keycode")?;
        let layer = self.modifiers.get() ^ if key.shifted { caps::SHIFT } else { 0 };
        let pressed = conn.query_keymap()?.reply()?.keys;
        let held = |code: u8| pressed[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        if held(code) {
            return Ok(());
        }
        let mut codes = vec![];
        for bit in [16, caps::ALT, caps::LEVEL3, caps::SHIFT] {
            if layer & bit != 0
                && let Some(c) = self
                    .keys
                    .iter()
                    .find(|(_, k)| k.modifier == bit)
                    .and_then(|(_, k)| k.code)
                && !held(c)
            {
                codes.push(c);
            }
        }
        codes.push(code);
        for &code in &codes {
            xtest::fake_input(conn, KEY_PRESS_EVENT, code, 0, 0, 0, 0, 0)?;
        }
        for &code in codes.iter().rev() {
            xtest::fake_input(conn, KEY_RELEASE_EVENT, code, 0, 0, 0, 0, 0)?;
        }
        conn.flush()?;
        let state = xkb::get_state(conn, CORE)?.reply()?;
        self.modifiers
            .set(if u16::from(state.locked_mods) & 2 != 0 {
                caps::CAPS
            } else {
                0
            });
        self.paint()
    }
}
pub(super) fn run(runtime: &ApplicationRuntime, layouts: Rc<Layouts>) -> Result<()> {
    xtest::get_version(&layouts.conn, 2, 2)?.reply()?;
    let screen = &layouts
        .conn
        .setup()
        .roots
        .iter()
        .find(|r| r.root == layouts.root)
        .ok_or("Missing screen")?;
    let w = i32::from(screen.width_in_pixels).min(980) - 20;
    if w < 480 {
        return Err("Screen too narrow for the keyboard".into());
    }
    let h = 316;
    let window = Window::with_environment(&runtime.window_environment())?;
    window.set_title(Some("On-screen keyboard — Hexface"))?;
    window.request_decorated(false)?;
    window.set_accept_focus(false);
    window.set_default_size(w, h)?;
    let theme = Arc::new(CssStylesheet::parse(STYLE, 600)?);
    window
        .widget()
        .get_style_context()?
        .add_provider(theme.clone());
    let main_loop = runtime.main_loop();
    let weak = window.downgrade();
    let closer = runtime.main_loop();
    let build = move |layouts: Rc<Layouts>| -> Result<Rc<Board>> {
        let window = weak.upgrade().ok_or("Keyboard closed")?;
        let group = layouts.group()?;
        let rows = caps::rows(&layouts.display, group)?;
        let fixed = Fixed::new();
        fixed
            .widget()
            .get_style_context()?
            .add_provider(theme.clone());
        let put = |button: &Button, x, y, width, height| -> Result<()> {
            button.set_focus_on_click(false)?;
            button
                .widget()
                .get_style_context()?
                .add_provider(theme.clone());
            button.widget().set_size_request(width, height)?;
            fixed.put(&OwnedWidget::new(button.clone()), x, y)?;
            Ok(())
        };
        let ids = layouts.ids()?;
        if ids.len() > 1 {
            let switch = Button::new(format!(
                "{}   ▾",
                ids.get(group as usize)
                    .ok_or("Invalid group")?
                    .to_uppercase()
            ));
            let next = ids[(group as usize + 1) % ids.len()].clone();
            let state = layouts.clone();
            switch.connect_clicked(move |_| {
                let _ = state.select(&next, false);
            })?;
            put(&switch, 14, 8, 144, 38)?;
        }
        let hide = Button::new("⌄");
        hide.widget()
            .get_accessible()?
            .set_name(Some("Hide keyboard"));
        let quit = closer.clone();
        hide.connect_clicked(move |_| quit.main_quit())?;
        put(&hide, w - 66, 8, 52, 38)?;
        let mut keys = vec![];
        for (i, row) in rows.into_iter().enumerate() {
            let mut col = 0;
            let edge = |n: u32| 12 + (w - 24) * n as i32 / caps::ROW_WIDTH as i32;
            for key in row {
                let left = edge(col);
                col += key.width;
                let b = Button::new("");
                if !key.name.is_empty() {
                    b.widget().get_accessible()?.set_name(Some(key.name));
                }
                b.widget().set_sensitive(key.code.is_some())?;
                put(&b, left + 3, 56 + 50 * i as i32, edge(col) - left - 6, 44)?;
                keys.push((b, key));
            }
        }
        let state = xkb::get_state(&layouts.conn, CORE)?.reply()?;
        let modifiers = Cell::new(if u16::from(state.locked_mods) & 2 != 0 {
            caps::CAPS
        } else {
            0
        });
        let board = Rc::new(Board {
            layouts,
            group,
            keys,
            modifiers,
        });
        for (i, (b, _)) in board.keys.iter().enumerate() {
            let weak = Rc::downgrade(&board);
            b.connect_clicked(move |_| {
                if let Some(board) = weak.upgrade()
                    && let Err(e) = board.tap(i)
                {
                    eprintln!("On-screen keyboard: {e}");
                }
            })?;
        }
        board.paint()?;
        window.set_child(Some(&OwnedWidget::new(fixed.clone())))?;
        fixed.widget().show_all()?;
        Ok(board)
    };
    let board = RefCell::new(build(layouts.clone())?);
    window.widget().realize()?;
    let native = window.widget().get_window().ok_or("Keyboard unavailable")?;
    let ctx = runtime.context();
    ctx.wait_future(native.set_override_redirect(true), Duration::from_secs(2))??;
    ctx.wait_future(native.set_accept_focus(false), Duration::from_secs(2))??;
    let bounds = PixelRect::new(
        i64::from((i32::from(screen.width_in_pixels) - w) / 2),
        i64::from((i32::from(screen.height_in_pixels) - h - 84).max(0)),
        w as u32,
        h as u32,
    )?;
    ctx.wait_future(
        window
            .native_adapter()
            .ok_or("Missing keyboard adapter")?
            .set_physical_bounds(Some(bounds)),
        Duration::from_secs(2),
    )??;
    window.widget().show()?;
    main_loop.timeout_add(150, move || {
        if layouts.changed().unwrap_or(false)
            && let Ok(next) = build(layouts.clone())
        {
            board.replace(next);
        }
        true
    })?;
    main_loop.main()?;
    window.widget().destroy();
    Ok(())
}

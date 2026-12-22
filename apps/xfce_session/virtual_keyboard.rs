//! Non-activating X11 virtual keyboard matching the Hexface glass keyboard design.
//! Supports Keyway Light/Dark themes, full layout picker menu, and live XKB updates.
use super::*;
use crate::keyway_config::{KeyboardTheme, KeywayConfig};
use hex_power_management::manager::saver::lock::keycaps::{self as caps, Key};
use hextk::{Image, Menu, fixed::Fixed, geometry::PixelRect};
use std::cell::{Cell, RefCell};
use x11rb::protocol::{
    xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
    xtest,
};

const LIGHT_STYLE: &str = r#"
window, fixed {background-color:rgba(232,226,246,0.92);}
button {background-color:#fffbff;border:1px solid #dcd3ec;border-radius:11px;color:#211e38;font-size:18px;padding:1px;}
button:hover {background-color:#fffbff;border:2px solid #982e62;}
button.down {background-color:#992f63;color:#ffffff;border-color:#872552;}
button.layout-pill {background-color:#fffbff;border:1px solid #d8cfe8;border-radius:11px;color:#211e38;font-size:15px;padding:4px 10px;}
button.layout-pill:hover {border:2px solid #982e62;}
button.collapse {background-color:#3a3456;border:1px solid #524a72;border-radius:22px;color:#ffffff;font-size:18px;}
button.collapse:hover {background-color:#992f63;border-color:#992f63;}
"#;

const DARK_STYLE: &str = r#"
window, fixed {background-color:rgba(36,30,56,0.95);}
button {background-color:#2e2845;border:1px solid #484066;border-radius:11px;color:#f4f0ff;font-size:18px;padding:1px;}
button:hover {background-color:#3a3258;border:2px solid #c24b85;}
button.down {background-color:#992f63;color:#ffffff;border-color:#b53f79;}
button.layout-pill {background-color:#2e2845;border:1px solid #484066;border-radius:11px;color:#f4f0ff;font-size:15px;padding:4px 10px;}
button.layout-pill:hover {border:2px solid #c24b85;}
button.collapse {background-color:#1e1930;border:1px solid #484066;border-radius:22px;color:#ffffff;font-size:18px;}
button.collapse:hover {background-color:#992f63;border-color:#992f63;}
"#;

const KEYBOARD_ICON_DARK: &[u8] = br##"<svg viewBox="0 0 24 24" fill="none" stroke="#282039" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;
const KEYBOARD_ICON_LIGHT: &[u8] = br##"<svg viewBox="0 0 24 24" fill="none" stroke="#f4f0ff" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;

struct Board {
    layouts: Rc<Layouts>,
    group: u8,
    dark: bool,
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
            if let Some(svg) = caps::icon(key.name, lit || self.dark) {
                let image = hextk::svg::SvgDocument::parse(svg)?.render(20, 20, None)?;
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
        let conn = self.layouts.conn()?;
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
    xtest::get_version(layouts.conn()?, 2, 2)?.reply()?;
    let screen = &layouts
        .conn()?
        .setup()
        .roots
        .iter()
        .find(|r| r.root == layouts.root)
        .ok_or("Missing screen")?;
    let w = i32::from(screen.width_in_pixels).min(920) - 20;
    if w < 480 {
        return Err("Screen too narrow for the keyboard".into());
    }
    let h = 384;
    let cfg = KeywayConfig::load();
    let dark = cfg.keyboard_theme == KeyboardTheme::Dark;
    let window = Window::with_environment(&runtime.window_environment())?;
    window.set_title(Some("On-screen keyboard — Hexface"))?;
    window.request_decorated(false)?;
    window.set_accept_focus(false);
    window.set_default_size(w, h)?;
    let theme = Arc::new(CssStylesheet::parse(
        if dark { DARK_STYLE } else { LIGHT_STYLE },
        600,
    )?);
    window
        .widget()
        .get_style_context()?
        .add_provider(theme.clone());
    let main_loop = runtime.main_loop();
    let weak = window.downgrade();
    let closer = runtime.main_loop();
    let names = Rc::new(labels::Labels::load(language(&KeywayConfig::load())));
    let menus = Rc::new(hextk::MenuEnvironment::default());
    let active_menu: Rc<RefCell<Option<Menu>>> = Rc::new(RefCell::new(None));
    let icon_theme = runtime.window_environment().icon_theme();

    let build = move |layouts: Rc<Layouts>| -> Result<Rc<Board>> {
        let window = weak.upgrade().ok_or("Keyboard closed")?;
        let group = layouts.group()?;
        let rows = caps::rows(&layouts.display, group)?;
        let fixed = Fixed::new();
        fixed
            .widget()
            .get_style_context()?
            .add_provider(theme.clone());
        let put = |button: &Button, x, y, width, height, class: &str| -> Result<()> {
            button.set_focus_on_click(false)?;
            let ctx = button.widget().get_style_context()?;
            ctx.add_provider(theme.clone());
            if !class.is_empty() {
                ctx.add_class(class)?;
            }
            button.widget().set_size_request(width, height)?;
            fixed.put(&OwnedWidget::new(button.clone()), x, y)?;
            Ok(())
        };

        let ids = layouts.ids()?;
        let current_name = ids
            .get(group as usize)
            .map(|id| names.name(id))
            .unwrap_or_else(|| "Keyboard".into());
        let pill_label = if ids.len() > 1 {
            format!("{current_name}   ▾")
        } else {
            current_name
        };
        let switch = Button::new(&pill_label);
        if let Ok(svg) = hextk::svg::SvgDocument::parse(if dark {
            KEYBOARD_ICON_LIGHT
        } else {
            KEYBOARD_ICON_DARK
        }) && let Ok(img) = svg.render(20, 20, None)
        {
            let _ = switch.set_image(Some(&Image::new_from_pixels(Arc::new(img))));
            let _ = switch.set_always_show_image(true);
        }
        if ids.len() > 1 {
            let state = layouts.clone();
            let names_ref = names.clone();
            let menus_ref = menus.clone();
            let active_menu_ref = active_menu.clone();
            let icon_theme_ref = icon_theme.clone();
            let anchor = switch.downgrade();
            switch.connect_clicked(move |_| {
                if let Some(prev) = active_menu_ref.take()
                    && !prev.widget().is_destroyed()
                {
                    let _ = prev.popdown();
                    prev.widget().destroy();
                }
                let Ok(ids) = state.ids() else { return };
                let active = state.group().unwrap_or(0) as usize;
                let show_flags = KeywayConfig::load().indicator_flags;
                let Ok(menu) = Menu::new(&menus_ref) else {
                    return;
                };
                for (i, id) in ids.into_iter().enumerate() {
                    let flag = show_flags
                        .then(|| names_ref.flag(&icon_theme_ref, &id).unwrap_or_default());
                    let Ok(item) =
                        menu_choice(&icon_theme_ref, flag, &names_ref.name(&id), i == active)
                    else {
                        continue;
                    };
                    let state = state.clone();
                    item.connect_activate(move |_| {
                        let _ = state.select(&id, false);
                    });
                    let _ = menu.shell().append(&item);
                }
                let _ = menu.widget().show_all();
                if let Some(btn) = anchor.upgrade() {
                    let _ = menu.popup_at_widget(
                        btn.widget(),
                        hextk::gdk_window::GdkGravity::SouthWest,
                        hextk::gdk_window::GdkGravity::NorthWest,
                    );
                    active_menu_ref.replace(Some(menu));
                }
            })?;
        }
        put(&switch, 16, 12, 232, 38, "layout-pill")?;

        let mut keys = vec![];
        for (i, row) in rows.into_iter().enumerate() {
            let mut col = 0;
            let edge = |n: u32| 14 + (w - 28) * n as i32 / caps::ROW_WIDTH as i32;
            for key in row {
                let left = edge(col);
                col += key.width;
                let b = Button::new("");
                if !key.name.is_empty() {
                    b.widget().get_accessible()?.set_name(Some(key.name));
                }
                b.widget().set_sensitive(key.code.is_some())?;
                put(
                    &b,
                    left + 3,
                    64 + 52 * i as i32,
                    edge(col) - left - 6,
                    46,
                    "",
                )?;
                keys.push((b, key));
            }
        }
        let hide = Button::new("⌄");
        hide.widget()
            .get_accessible()?
            .set_name(Some("Hide keyboard"));
        let quit = closer.clone();
        hide.connect_clicked(move |_| quit.main_quit())?;
        put(&hide, (w - 68) / 2, 332, 68, 42, "collapse")?;

        let state = xkb::get_state(layouts.conn()?, CORE)?.reply()?;
        let modifiers = Cell::new(if u16::from(state.locked_mods) & 2 != 0 {
            caps::CAPS
        } else {
            0
        });
        let board = Rc::new(Board {
            layouts,
            group,
            dark,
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
        i64::from((i32::from(screen.height_in_pixels) - h - 68).max(0)),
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

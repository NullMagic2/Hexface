//! Sway owns the keyboard groups in a dedicated Wayland session. Use its existing IPC
//! protocol for layout switching and `zwp_virtual_keyboard_v1` + a non-activating
//! layer-shell overlay for the native on-screen virtual keyboard.
use super::{Button, CssStylesheet, OwnedWidget, Result, labels::Labels};
use crate::{
    color::RgbProfile,
    gdk_cairo::{GdkRasterContent, GdkRasterContext, GdkRasterSurface},
    geometry::{GdkRectangle, PixelDimensions},
    hex_desktop::{
        backdrop::ImageStyle, wayland_color, wayland_scene, wayland_session::switcher::request,
    },
    keyway_config::{KeywayConfig, KeyboardTheme},
    scaling::ScaleFactor,
    surface::RgbaPixel,
    wayland::{Client, Configure, Event, input::InputEvent as Input},
    widget::Label,
};
use hex_power_management::manager::saver::lock::{
    keycaps::{self as caps, Key},
    virtual_keyboard::WaylandVirtualKeyboard,
};
use serde_json::Value;
use std::{os::unix::net::UnixStream, sync::Arc, time::Duration};

fn ipc(kind: u32, command: &str) -> Result<Value> {
    let mut socket = UnixStream::connect(
        std::env::var_os("SWAYSOCK").ok_or("Keyway requires the Hexface compositor")?,
    )?;
    let timeout = Some(Duration::from_secs(1));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    request(&mut socket, kind, command)
}

pub(super) fn groups() -> Result<(Vec<String>, usize)> {
    let inputs = ipc(100, "")?;
    let keyboards = inputs
        .as_array()
        .ok_or("Invalid input list")?
        .iter()
        .filter(|item| item["type"] == "keyboard");
    let mut names = Vec::new();
    let mut active = 0;
    for device in keyboards {
        let Some(layouts) = device["xkb_layout_names"].as_array() else {
            continue;
        };
        if layouts.len() > names.len() {
            names = layouts
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            active = device["xkb_active_layout_index"].as_u64().unwrap_or(0) as usize;
        }
    }
    Ok((names, active))
}

pub(super) fn select(index: usize, expected: &str) -> Result<()> {
    if groups()?.0.get(index).map(String::as_str) != Some(expected) {
        return Err("Keyboard layouts changed".into());
    }
    let response = ipc(0, &format!("input type:keyboard xkb_switch_layout {index}"))?;
    if response[0]["success"] != true {
        return Err("Could not switch layout".into());
    }
    Ok(())
}

/// A layout's flag beside its code (`short`, as on the panel) or its full name.
fn layout_label(
    labels: &Labels,
    theme: &crate::icon_theme::IconTheme,
    name: &str,
    short: bool,
    width: Option<u32>,
    show_flags: bool,
) -> Result<OwnedWidget> {
    use crate::{box_layout::BoxOrientation, widget::Label, widget_box::WidgetBox};
    let id = labels.id_of(name);
    let content = WidgetBox::new(BoxOrientation::Horizontal, 8);
    if show_flags
        && let Some(flag) = id.as_deref().and_then(|id| labels.flag(theme, id))
    {
        content.pack_start(OwnedWidget::new(flag), false, false, 0)?;
    }
    let text = match (&id, short) {
        (Some(id), true) => labels.code(id),
        (None, true) => name
            .chars()
            .filter(|c| c.is_alphabetic())
            .take(2)
            .collect::<String>()
            .to_uppercase(),
        _ => name.to_owned(),
    };
    content.pack_start(OwnedWidget::new(Label::new(&text)), false, false, 0)?;
    if let Some(width) = width {
        content.widget().set_size_request(width as i32, -1);
        content.pack_start(OwnedWidget::new(Label::new("")), true, true, 0)?;
    }
    content.widget().show_all()?;
    Ok(OwnedWidget::new(content))
}

pub(super) fn run(options: &[String]) -> Result<()> {
    if options.iter().any(|s| s == "--keyboard") {
        return run_virtual_keyboard();
    }
    let (names, active) = groups()?;
    if names.is_empty() {
        return Err("No keyboard layouts available".into());
    }
    let show_flags = KeywayConfig::load().indicator_flags;
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let id = client.create_toplevel(
        "Keyboard layouts",
        "org.hexface.Keyway",
        [380, 16 + names.len() as u32 * 52],
    )?;
    let style = Arc::new(
        crate::theme::current_theme().to_stylesheet(crate::theme::THEME_PROVIDER_PRIORITY)?,
    );
    let language = super::text::Language::current(KeywayConfig::load().interface_language.as_deref());
    let labels = Labels::load(language);
    let theme = crate::icon_theme::IconTheme::new();
    let mut focus = active.min(names.len() - 1);
    let mut pointer = None;
    let mut press = None;
    let mut dirty = true;
    loop {
        for event in client.poll()? {
            match event {
                Event::Closed(window) if window == id => return Ok(()),
                Event::Configure(_) | Event::Color(_) => {
                    dirty = true;
                    press = None;
                }
                Event::Input(Input::Key {
                    pressed: true,
                    symbol: Some(key),
                    ..
                }) => {
                    match key.as_str() {
                        "Escape" => return Ok(()),
                        "Up" => focus = (focus + names.len() - 1) % names.len(),
                        "Down" | "Tab" => focus = (focus + 1) % names.len(),
                        "Return" | "KP_Enter" | "space" => return select(focus, &names[focus]),
                        _ => continue,
                    }
                    dirty = true;
                }
                Event::Input(Input::Enter { position, .. } | Input::Motion { position, .. }) => {
                    let [x, y] = hexface_display::pointer::logical_position(position);
                    let row = ((y - 8.) / 52.) as usize;
                    pointer = client
                        .configured(id)
                        .filter(|t| {
                            x >= 8.
                                && x + 8. < f64::from(t.geometry.logical[0])
                                && y >= 8.
                                && (y - 8.) % 52. < 46.
                                && row < names.len()
                        })
                        .map(|_| row);
                    if let Some(row) = pointer
                        && row != focus
                    {
                        focus = row;
                        dirty = true;
                    }
                }
                Event::Input(Input::Leave { .. }) => {
                    pointer = None;
                    press = None;
                }
                Event::Input(Input::Button {
                    button: 272,
                    pressed,
                    ..
                }) => {
                    if pressed {
                        press = pointer;
                    } else if let Some(row) = press.take()
                        && Some(row) == pointer
                    {
                        return select(row, &names[row]);
                    }
                }
                _ => (),
            }
        }
        if dirty && let Some(t) = client.configured(id) {
            let [w, h] = t.geometry.logical;
            let mut frame = wayland_color::render(
                &t,
                RgbaPixel::new(242, 239, 248, 255),
                None,
                ImageStyle::None,
            )?;
            for (i, name) in names.iter().enumerate() {
                let y = 8 + i as u32 * 52;
                if w <= 16 || y + 46 > h {
                    break;
                }
                let button = Button::new("");
                button.set_child(Some(&layout_label(
                    &labels,
                    &theme,
                    name,
                    false,
                    Some(w.saturating_sub(48)),
                    show_flags,
                )?))?;
                let context = button.widget().get_style_context()?;
                context.add_provider(style.clone());
                if i == active {
                    context.add_class("active")?;
                }
                wayland_scene::render_widget(
                    &t,
                    &mut frame,
                    &OwnedWidget::new(button),
                    [8, y, w - 16, 46],
                    i == focus,
                )?;
            }
            client.present(&t, frame.pixels())?;
            dirty = false;
        }
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL);
    }
}

const KEYBOARD_ICON_DARK: &[u8] = br##"<svg viewBox="0 0 24 24" fill="none" stroke="#282039" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;
const KEYBOARD_ICON_LIGHT: &[u8] = br##"<svg viewBox="0 0 24 24" fill="none" stroke="#f4f0ff" stroke-width="1.7" stroke-linecap="round"><rect x="1" y="5" width="22" height="14" rx="3"/><path d="M5 9h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M5 12h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3m3.2 0h.3M8 15h8"/></svg>"##;
const CHEVRON_DOWN: &[u8] = br##"<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8l8 8 8-8"/></svg>"##;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Key(usize, usize),
    Layouts,
    LayoutItem(usize),
    Hide,
}

fn fill_round(
    pixels: &mut [u32],
    bw: u32,
    bh: u32,
    scale_120: u32,
    [x, y, w, h]: [u32; 4],
    r: u32,
    color: RgbaPixel,
) {
    let px = |v: u32| (v * scale_120 + 60) / 120;
    let (l, t, pw, ph, pr) = (px(x), px(y), px(w), px(h), px(r) as f32);
    if pw == 0 || ph == 0 {
        return;
    }
    for j in 0..ph.min(bh.saturating_sub(t)) {
        let dy = (pr - j.min(ph - 1 - j) as f32 - 0.5).max(0.);
        for i in 0..pw.min(bw.saturating_sub(l)) {
            let dx = (pr - i.min(pw - 1 - i) as f32 - 0.5).max(0.);
            let cov = if dx <= 0. && dy <= 0. {
                1.0
            } else {
                (pr + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0., 1.)
            };
            let sa = (f32::from(color.alpha) * cov).round() as u32;
            if sa == 0 {
                continue;
            }
            let sr = (u32::from(color.red) * sa + 127) / 255;
            let sg = (u32::from(color.green) * sa + 127) / 255;
            let sb = (u32::from(color.blue) * sa + 127) / 255;
            let idx = ((t + j) * bw + (l + i)) as usize;
            let dst = pixels[idx];
            let inv = 255 - sa;
            let da = dst >> 24;
            let dr = (dst >> 16) & 255;
            let dg = (dst >> 8) & 255;
            let db = dst & 255;
            let a = (sa + ((da * inv + 127) / 255)).min(255);
            let r = (sr + ((dr * inv + 127) / 255)).min(255);
            let g = (sg + ((dg * inv + 127) / 255)).min(255);
            let b = (sb + ((db * inv + 127) / 255)).min(255);
            pixels[idx] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

fn draw_text(
    ticket: &Configure,
    frame: &mut wayland_color::WorkingFrame,
    [x, y, w, h]: [u32; 4],
    text: &str,
    size: u32,
    color: u32,
    align: f32,
) -> Result<()> {
    if text.is_empty() || w == 0 || h == 0 {
        return Ok(());
    }
    let scale = ticket.geometry.scale_120;
    let pw = ((w * scale + 60) / 120).max(1);
    let ph = ((h * scale + 60) / 120).max(1);
    let surface = GdkRasterSurface::allocate(
        PixelDimensions::new(pw, ph)?,
        ScaleFactor::new(scale, 120)?,
        RgbProfile::Srgb,
        GdkRasterContent::ColorAlpha,
    )?;
    let label = Label::new(text);
    label.set_xalign(align);
    label.set_single_line_mode(true)?;
    label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
    let style = CssStylesheet::parse(
        &format!(
            "label {{ color: #{color:06x}; font-size: {size}px; background-color: transparent; }}"
        ),
        600,
    )?;
    label.widget().get_style_context()?.add_provider(Arc::new(style));
    label.widget().show()?;
    label.widget().size_allocate(GdkRectangle {
        x: 0,
        y: 0,
        width: w as i32,
        height: h as i32,
    })?;
    GdkRasterContext::new(&surface)?.draw_widget(label.widget())?;
    let pixels = surface.snapshot()?;
    wayland_scene::blit_slot(ticket, frame, &pixels, [x, y, w, h])
}

fn draw_svg(
    ticket: &Configure,
    frame: &mut wayland_color::WorkingFrame,
    [x, y, size]: [u32; 3],
    svg: &[u8],
) -> Result<()> {
    let px = ((size * ticket.geometry.scale_120 + 60) / 120).max(1);
    let img = crate::svg::SvgDocument::parse(svg)?.render(px, px, None)?;
    wayland_scene::blit_slot(ticket, frame, &img, [x, y, size, size])
}

fn run_virtual_keyboard() -> Result<()> {
    let mut vk = WaylandVirtualKeyboard::open()?;
    let (mut names, mut active) = groups().unwrap_or_else(|_| (vec!["Keyboard".into()], 0));
    let mut rows: Vec<Vec<Key>> = caps::rows_from_xkb(vk.keymap(), active as u8)?;
    let dark = KeywayConfig::load().keyboard_theme == KeyboardTheme::Dark;

    let mut client = Client::connect_environment(Duration::from_secs(3))?;
    let output = client
        .outputs()
        .iter()
        .find(|o| o.complete)
        .ok_or("No configured Wayland output")?
        .global;
    let surface = client.create_overlay(output, "hexface-keyboard")?;

    let mut modifiers: usize = if vk.caps_locked() { caps::CAPS } else { 0 };
    let mut menu_open = false;
    let mut hover: Option<Target> = None;
    let mut pressed_target: Option<Target> = None;
    let mut hits: Vec<([u32; 4], Target)> = Vec::new();
    let mut dirty = true;
    let mut sway_watch = crate::desktop_shell::SwayEventWatch::connect(&["input"]);

    loop {
        if vk.poll()? {
            if let Ok((new_names, new_active)) = groups() {
                names = new_names;
                active = new_active;
            } else {
                active = vk.group() as usize;
            }
            rows = caps::rows_from_xkb(vk.keymap(), active as u8)?;
            modifiers = if vk.caps_locked() { caps::CAPS } else { 0 };
            dirty = true;
        }
        if let Some(watch) = sway_watch.as_mut()
            && watch.changed() == Some(true)
            && let Ok((new_names, new_active)) = groups()
            && (new_names != names || new_active != active)
        {
            names = new_names;
            active = new_active;
            rows = caps::rows_from_xkb(vk.keymap(), active as u8)?;
            dirty = true;
        }

        for event in client.poll()? {
            match event {
                Event::Closed(id) if id == surface => return Ok(()),
                Event::Configure(_) | Event::Color(_) => {
                    dirty = true;
                }
                Event::Input(Input::Enter { position, .. } | Input::Motion { position, .. }) => {
                    let [x, y] = hexface_display::pointer::logical_position(position);
                    let (ux, uy) = (x.max(0.) as u32, y.max(0.) as u32);
                    let next = hits
                        .iter()
                        .rev()
                        .find(|([rx, ry, rw, rh], _)| {
                            ux >= *rx && ux < rx + rw && uy >= *ry && uy < ry + rh
                        })
                        .map(|(_, t)| *t);
                    if next != hover {
                        hover = next;
                        dirty = true;
                    }
                }
                Event::Input(Input::Leave { .. }) => {
                    if hover.is_some() {
                        hover = None;
                        dirty = true;
                    }
                    pressed_target = None;
                }
                Event::Input(Input::Button {
                    button: 272,
                    pressed,
                    ..
                }) => {
                    if pressed {
                        pressed_target = hover;
                    } else if let Some(target) = pressed_target.take()
                        && Some(target) == hover
                    {
                        match target {
                            Target::Hide => return Ok(()),
                            Target::Layouts => {
                                if names.len() > 1 {
                                    menu_open = !menu_open;
                                    dirty = true;
                                }
                            }
                            Target::LayoutItem(idx) => {
                                menu_open = false;
                                if let Some(name) = names.get(idx) {
                                    let _ = select(idx, name);
                                    active = idx;
                                    rows = caps::rows_from_xkb(vk.keymap(), active as u8)?;
                                }
                                dirty = true;
                            }
                            Target::Key(r, c) => {
                                menu_open = false;
                                if let Some(key) = rows.get(r).and_then(|row| row.get(c)) {
                                    if key.modifier != 0 && key.modifier != caps::CAPS {
                                        modifiers ^= key.modifier;
                                    } else if key.modifier == caps::CAPS {
                                        modifiers ^= caps::CAPS;
                                        if let Some(code) = key.code {
                                            let locked = if modifiers & caps::CAPS != 0 { 2 } else { 0 };
                                            let _ = vk.tap(code, 0, locked, active as u32);
                                        }
                                    } else if let Some(code) = key.code {
                                        let layer =
                                            modifiers ^ if key.shifted { caps::SHIFT } else { 0 };
                                        let mut depressed = 0u32;
                                        if layer & caps::SHIFT != 0 {
                                            depressed |= 1;
                                        }
                                        if layer & 16 != 0 {
                                            depressed |= 4;
                                        }
                                        if layer & caps::ALT != 0 {
                                            depressed |= 8;
                                        }
                                        if layer & caps::LEVEL3 != 0 {
                                            depressed |= 128;
                                        }
                                        let locked = if modifiers & caps::CAPS != 0 { 2 } else { 0 };
                                        let _ = vk.tap(code, depressed, locked, active as u32);
                                        modifiers &= caps::CAPS;
                                    }
                                }
                                dirty = true;
                            }
                        }
                    }
                }
                _ => (),
            }
        }

        if dirty && let Some(t) = client.configured(surface) {
            let [w, h] = t.geometry.logical;
            if w < 480 || h < 340 {
                dirty = false;
                continue;
            }
            let span = w.saturating_sub(80).clamp(640, 897);
            let pad = 14u32;
            let header = 60u32;
            let key_h = 52u32;
            let panel_w = span + 2 * pad;
            let panel_h = header + 5 * key_h + pad;
            let panel_x = (w - panel_w) / 2;
            let hide_h = 44u32;
            let hide_w = 70u32;
            let bottom_margin = 16u32;
            let hide_y = h.saturating_sub(bottom_margin + hide_h);
            let panel_y = hide_y.saturating_sub(10 + panel_h);
            let board_x = panel_x + pad;
            let board_y = panel_y + header;

            let mut frame = wayland_color::render(
                &t,
                RgbaPixel::TRANSPARENT,
                None,
                ImageStyle::None,
            )?;
            let bw = t.geometry.pixels[0];
            let bh = t.geometry.pixels[1];
            let scale = t.geometry.scale_120;
            hits.clear();

            // Frosted rounded glass keyboard shell.
            let shell_color = if dark {
                RgbaPixel::new(34, 28, 54, 224)
            } else {
                RgbaPixel::new(238, 233, 255, 198)
            };
            fill_round(
                frame.pixels_mut(),
                bw,
                bh,
                scale,
                [panel_x, panel_y, panel_w, panel_h],
                23,
                shell_color,
            );
            // Subtle divider below header.
            fill_round(
                frame.pixels_mut(),
                bw,
                bh,
                scale,
                [board_x + 4, board_y - 8, span - 8, 1],
                1,
                if dark {
                    RgbaPixel::new(180, 170, 210, 64)
                } else {
                    RgbaPixel::new(69, 54, 94, 72)
                },
            );

            // Top-left layout dropdown pill.
            let pill = [board_x + 4, panel_y + 10, 220, 38];
            let pill_hot = hover == Some(Target::Layouts) || menu_open;
            if pill_hot {
                fill_round(
                    frame.pixels_mut(),
                    bw,
                    bh,
                    scale,
                    [pill[0] - 2, pill[1] - 2, pill[2] + 4, pill[3] + 4],
                    13,
                    RgbaPixel::new(153, 47, 99, 255),
                );
            }
            fill_round(
                frame.pixels_mut(),
                bw,
                bh,
                scale,
                pill,
                11,
                if dark {
                    RgbaPixel::new(48, 42, 74, 248)
                } else {
                    RgbaPixel::new(255, 251, 255, 245)
                },
            );
            draw_svg(
                &t,
                &mut frame,
                [pill[0] + 10, pill[1] + 9, 20],
                if dark {
                    KEYBOARD_ICON_LIGHT
                } else {
                    KEYBOARD_ICON_DARK
                },
            )?;
            let active_name = names.get(active).map(String::as_str).unwrap_or("Keyboard");
            let fg = if dark { 0xf4f0ff } else { 0x211e38 };
            draw_text(&t, &mut frame, [pill[0] + 38, pill[1], 152, 38], active_name, 15, fg, 0.0)?;
            if names.len() > 1 {
                draw_text(&t, &mut frame, [pill[0] + 190, pill[1], 24, 38], "▾", 15, fg, 0.5)?;
                hits.push((pill, Target::Layouts));
            }

            // 5 key rows.
            for (r, row) in rows.iter().enumerate() {
                let mut col = 0u32;
                for (c, key) in row.iter().enumerate() {
                    let left = board_x + span * col / caps::ROW_WIDTH;
                    col += key.width;
                    let right = board_x + span * col / caps::ROW_WIDTH;
                    let rect = [
                        left + 4,
                        board_y + r as u32 * key_h + 4,
                        right.saturating_sub(left + 8),
                        key_h - 8,
                    ];
                    let target = Target::Key(r, c);
                    let lit = key.modifier & modifiers != 0 || key.name == "Enter";
                    let hovered = hover == Some(target);
                    if hovered {
                        fill_round(
                            frame.pixels_mut(),
                            bw,
                            bh,
                            scale,
                            [rect[0] - 2, rect[1] - 2, rect[2] + 4, rect[3] + 4],
                            13,
                            if lit {
                                RgbaPixel::new(255, 255, 255, 255)
                            } else {
                                RgbaPixel::new(152, 46, 98, 255)
                            },
                        );
                    }
                    let bg = if lit {
                        RgbaPixel::new(153, 47, 99, 255)
                    } else if dark {
                        RgbaPixel::new(48, 42, 74, 245)
                    } else {
                        RgbaPixel::new(255, 251, 255, 244)
                    };
                    fill_round(frame.pixels_mut(), bw, bh, scale, rect, 11, bg);
                    if let Some(svg) = caps::icon(key.name, lit || dark) {
                        draw_svg(
                            &t,
                            &mut frame,
                            [
                                rect[0] + rect[2].saturating_sub(20) / 2,
                                rect[1] + rect[3].saturating_sub(20) / 2,
                                20,
                            ],
                            svg,
                        )?;
                    } else {
                        let label = key.label(modifiers);
                        let size = if label.chars().count() > 2 {
                            if rect[2] < 72 { 13 } else { 15 }
                        } else {
                            19
                        };
                        draw_text(
                            &t,
                            &mut frame,
                            rect,
                            &label,
                            size,
                            if lit { 0xffffff } else { fg },
                            0.5,
                        )?;
                    }
                    if key.code.is_some() || key.modifier != 0 {
                        hits.push((rect, target));
                    }
                }
            }

            // Centered circular dark-translucent collapse button below keyboard.
            let hide_rect = [(w - hide_w) / 2, hide_y, hide_w, hide_h];
            fill_round(
                frame.pixels_mut(),
                bw,
                bh,
                scale,
                hide_rect,
                22,
                if hover == Some(Target::Hide) {
                    RgbaPixel::new(153, 47, 99, 255)
                } else {
                    RgbaPixel::new(42, 36, 68, 196)
                },
            );
            draw_svg(
                &t,
                &mut frame,
                [hide_rect[0] + (hide_w - 22) / 2, hide_rect[1] + 11, 22],
                CHEVRON_DOWN,
            )?;
            hits.push((hide_rect, Target::Hide));

            // Optional layout dropdown overlay.
            let mut input_regions = vec![[panel_x, panel_y, panel_w, panel_h], hide_rect];
            if menu_open && names.len() > 1 {
                let mw = 260u32;
                let mh = 12 + names.len() as u32 * 44;
                let mx = pill[0];
                let my = (pill[1] + pill[3] + 6).min(h.saturating_sub(mh + 8));
                let mrect = [mx, my, mw, mh];
                fill_round(
                    frame.pixels_mut(),
                    bw,
                    bh,
                    scale,
                    mrect,
                    14,
                    if dark {
                        RgbaPixel::new(42, 36, 66, 252)
                    } else {
                        RgbaPixel::new(249, 246, 255, 252)
                    },
                );
                for (i, name) in names.iter().enumerate() {
                    let row_rect = [mx + 6, my + 6 + i as u32 * 44, mw - 12, 40];
                    let selected = hover == Some(Target::LayoutItem(i)) || i == active;
                    if selected {
                        fill_round(
                            frame.pixels_mut(),
                            bw,
                            bh,
                            scale,
                            row_rect,
                            10,
                            RgbaPixel::new(153, 47, 99, 255),
                        );
                    }
                    let color = if selected { 0xffffff } else { fg };
                    draw_text(
                        &t,
                        &mut frame,
                        [row_rect[0] + 12, row_rect[1], row_rect[2] - 24, row_rect[3]],
                        name,
                        15,
                        color,
                        0.0,
                    )?;
                    hits.push((row_rect, Target::LayoutItem(i)));
                }
                input_regions.push(mrect);
            }

            client.set_overlay_input(&t, &input_regions)?;
            client.present(&t, frame.pixels())?;
            dirty = false;
        }
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL);
    }
}

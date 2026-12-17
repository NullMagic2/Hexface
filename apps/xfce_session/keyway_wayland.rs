//! Sway owns the keyboard groups in a dedicated Wayland session. Use its
//! existing IPC connection protocol and the same native controls as on X11.
use super::{Button, CssStylesheet, OwnedWidget, Result, STYLE};
use crate::{
    hex_desktop::{
        backdrop::ImageStyle, wayland_color, wayland_scene, wayland_session::switcher::request,
    },
    surface::RgbaPixel,
    wayland::{Client, Event, input::InputEvent as Input},
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    os::unix::net::UnixStream,
    sync::Arc,
    time::Duration,
};

fn ipc(kind: u32, command: &str) -> Result<Value> {
    let mut socket = UnixStream::connect(
        std::env::var_os("SWAYSOCK").ok_or("Keyway requires the Hexface compositor")?,
    )?;
    let timeout = Some(Duration::from_secs(1));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    request(&mut socket, kind, command)
}
fn groups() -> Result<(Vec<String>, usize)> {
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
/// Open windows (Wayland and Xwayland) in creation order: id, title, focused.
fn windows() -> Result<Vec<(u64, String, bool)>> {
    fn walk(node: &Value, out: &mut Vec<(u64, String, bool)>) {
        if node["pid"].is_u64()
            && node["app_id"] != "org.hexface.Keyway"
            && let Some(id) = node["id"].as_u64()
        {
            let title = [&node["name"], &node["app_id"], &node["window_properties"]["class"]]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|s| !s.trim().is_empty())
                .unwrap_or("Window");
            let mut title: String = title.chars().filter(|c| !c.is_control()).take(32).collect();
            if title.chars().count() == 32 {
                title.push('…');
            }
            out.push((id, title, node["focused"] == true));
        }
        for key in ["nodes", "floating_nodes"] {
            for child in node[key].as_array().into_iter().flatten() {
                walk(child, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&ipc(4, "")?, &mut out);
    out.sort_by_key(|w| w.0);
    Ok(out)
}
fn select(index: usize, expected: &str) -> Result<()> {
    if groups()?.0.get(index).map(String::as_str) != Some(expected) {
        return Err("Keyboard layouts changed".into());
    }
    let response = ipc(0, &format!("input type:keyboard xkb_switch_layout {index}"))?;
    if response[0]["success"] != true {
        return Err("Could not switch layout".into());
    }
    Ok(())
}

fn bar() -> Result<()> {
    // The i3bar protocol is a stream of JSON arrays: one block per open window,
    // like the X11 taskbar, then the keyboard layout when there is a choice.
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(io::Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(line.trim_start_matches(','))
                && value["button"] == 1
            {
                let _ = send.try_send(value["instance"].as_str().and_then(|id| id.parse::<u64>().ok()));
            }
        }
    });
    println!("{}\n[\n[]", json!({"version":1,"click_events":true}));
    let mut previous = Value::Null;
    let mut picker: Option<std::process::Child> = None;
    loop {
        let (names, index) = groups()?;
        let mut blocks: Vec<Value> = windows()?
            .into_iter()
            .map(|(id, title, focused)| {
                let mut block = json!({"name":"task","instance":id.to_string(),
                    "full_text":format!("  {title}  "),"separator":false,"separator_block_width":4});
                if focused {
                    block["background"] = json!("#ffffff40");
                }
                block
            })
            .collect();
        if let Some(name) = names.get(index).filter(|_| names.len() > 1) {
            blocks.push(json!({"name":"keyway","full_text":format!("  {name}  ▾  ")}));
        }
        let blocks = Value::from(blocks);
        if blocks != previous {
            println!(",{blocks}");
            io::stdout().flush()?;
            previous = blocks;
        }
        if let Some(child) = &mut picker
            && child.try_wait()?.is_some()
        {
            picker = None;
        }
        match recv.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(window)) => {
                let _ = ipc(0, &format!("[con_id={window}] focus"));
            }
            Ok(None) if names.len() > 1 && picker.is_none() => {
                picker = Some(
                    std::process::Command::new(std::env::current_exe()?)
                        .args(["--keyway", "--switcher"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .spawn()?,
                );
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            _ => (),
        }
    }
}

pub(super) fn run(options: &[String]) -> Result<()> {
    if options.iter().any(|s| s == "--bar") {
        return bar();
    }
    if options.iter().any(|s| s == "--keyboard") {
        return Err("On-screen typing requires compositor support".into());
    }
    let (names, active) = groups()?;
    if names.is_empty() {
        return Err("No keyboard layouts available".into());
    }
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let id = client.create_toplevel(
        "Keyboard layouts",
        "org.hexface.Keyway",
        [380, 16 + names.len() as u32 * 52],
    )?;
    let style = Arc::new(CssStylesheet::parse(STYLE, 600)?);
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
                let button = Button::new(name);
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

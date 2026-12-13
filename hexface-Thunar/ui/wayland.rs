//! Native xdg-shell window. Hit targets and pixels share logical coordinates.
use super::*;
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        selection::Rect,
        wayland_color,
        wayland_scene::{PaintItem, Painter, fill},
    },
    surface::RgbaPixel,
    wayland::{Client, Event, input::InputEvent as Input},
};
use std::time::Instant;
fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
    Rect {
        x: x.into(),
        y: y.into(),
        width: w.into(),
        height: h.into(),
    }
}
fn rgb(r: u8, g: u8, b: u8) -> RgbaPixel {
    RgbaPixel::new(r, g, b, 255)
}
pub(super) fn run(mut view: View, duration: Option<u64>, status: Option<PathBuf>) -> Result<()> {
    let mut client = Client::connect_application(Duration::from_secs(3))?;
    let id = client.create_toplevel("Hexface Thunar", "org.hexface.Thunar", [780, 552])?;
    let mut painter = Painter::default();
    let mut dirty = true;
    let mut bounds = Vec::<(usize, Rect)>::new();
    let mut pointer = BTreeMap::new();
    let mut presses = BTreeMap::new();
    let start = Instant::now();
    'window: loop {
        if duration.is_some_and(|s| start.elapsed().as_secs() >= s) {
            break;
        }
        if view.update() {
            dirty = true;
            presses.clear()
        }
        for event in client.poll()? {
            match event {
                Event::Closed(s) if s == id => break 'window,
                Event::Configure(_) | Event::Color(_) | Event::Removed(_) => {
                    dirty = true;
                    presses.clear()
                }
                Event::Input(
                    Input::Enter {
                        surface,
                        seat,
                        position,
                    }
                    | Input::Motion {
                        surface,
                        seat,
                        position,
                    },
                ) if surface == id => {
                    pointer.insert(seat, Input::logical(position));
                }
                Event::Input(Input::Leave { seat, .. } | Input::Removed(seat)) => {
                    pointer.remove(&seat);
                    presses.remove(&seat);
                }
                Event::Input(Input::Button {
                    surface,
                    seat,
                    button: 272,
                    pressed,
                    ..
                }) if surface == id => {
                    let target = pointer.get(&seat).and_then(|&[x, y]| {
                        bounds
                            .iter()
                            .find(|(_, b)| {
                                x >= b.x && x < b.x + b.width && y >= b.y && y < b.y + b.height
                            })
                            .map(|(i, _)| *i)
                    });
                    if pressed {
                        presses.insert(seat, target);
                    } else if let Some(i) = target {
                        if presses.remove(&seat) == Some(Some(i)) {
                            view.click(i)
                        }
                    }
                }
                Event::Input(Input::Axis {
                    surface,
                    axis: 0,
                    value,
                    ..
                }) if surface == id && value != 0 => view.request(Request::Page(value > 0)),
                Event::Input(Input::Key {
                    surface,
                    pressed: true,
                    symbol: Some(key),
                    ..
                }) if surface == id => match key.as_str() {
                    "Down" | "Up" => view.request(Request::Move(key == "Down")),
                    "Return" | "KP_Enter" => view.request(Request::Activate),
                    "Left" => view.click(0),
                    "Right" => view.click(1),
                    "BackSpace" => view.click(2),
                    "F5" => view.click(3),
                    "Page_Up" => view.click(5),
                    "Page_Down" => view.click(6),
                    "Escape" => break 'window,
                    _ => (),
                },
                _ => (),
            }
        }
        if dirty {
            if let Some(t) = client.configured(id) {
                let [w, h] = t.geometry.logical;
                let mut frame =
                    wayland_color::render(&t, rgb(249, 250, 253), None, ImageStyle::None)?;
                let mut items = vec![];
                bounds.clear();
                let row = (h.saturating_sub(110) / ROWS as u32).clamp(1, 46);
                for i in 0..TOOLBAR.len() + view.page.rows.len() {
                    let b = if i < TOOLBAR.len() {
                        let x = i as u32 * w / 7;
                        rect(x + 1, 0, (w / 7).saturating_sub(2).max(1), 36)
                    } else {
                        rect(0, 76 + (i - TOOLBAR.len()) as u32 * row, w, row)
                    };
                    let bg = if i == 4 && view.page.hidden {
                        rgb(250, 207, 228)
                    } else if i < TOOLBAR.len() {
                        rgb(244, 224, 237)
                    } else if i % 2 == 1 {
                        rgb(235, 241, 248)
                    } else {
                        rgb(255, 255, 255)
                    };
                    fill(&t, &mut frame, b, bg)?;
                    bounds.push((i, b));
                    items.push(PaintItem {
                        bounds: b,
                        label: view.page.label(i),
                        enabled: view.page.enabled(i),
                        selected: view.page.selected(i),
                        marker: None,
                    })
                }
                for (y, label) in [
                    (38, &view.page.path),
                    (h.saturating_sub(32), &view.page.status),
                ] {
                    items.push(PaintItem {
                        bounds: rect(0, y, w, 32),
                        label: label.clone(),
                        selected: false,
                        enabled: true,
                        marker: None,
                    })
                }
                painter.paint(&t, &mut frame, &items, true)?;
                client.present(&t, frame.pixels())?;
                if let Some(path) = &status {
                    let page = &view.page;
                    std::fs::write(
                        path,
                        serde_json::to_vec(
                            &serde_json::json!({"backend":"wayland","path":page.path,"rows":page.rows,"status":page.status,"hidden":page.hidden,"selected":page.selected,"scale":t.geometry.scale_120}),
                        )?,
                    )?;
                }
                dirty = false;
            }
        }
        std::thread::sleep(Duration::from_millis(16))
    }
    client.shutdown();
    Ok(())
}

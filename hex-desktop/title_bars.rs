//! Module: desktop.wayland.title_bars
//! Purpose: Draw the title bars of windows that have none, for the library in Sway.
//! Created: 2026-12-22
//! Architecture: A part of wayland_windows.rs. The library (frames.rs) asks for the bar of a
//! window with a certain width and state and gets a file with its pixels, which it removes. The
//! widgets are those of the X11 window manager. A bar is drawn again when Sway tells of another
//! title, scale or place.
use super::*;
use hexface_wm::title_bar::{self, Look};

/// The parts of one in which scales are counted, as in Wayland's protocol.
const SCALE_PARTS: u32 = 120;
/// Leads the message to the library.
const PICTURE: &str = "picture";

/// What a bar shows, besides what Sway knows.
pub(super) struct Bar {
    /// How the library names the window.
    name: Vec<String>,
    width: u32,
    look: Look,
    drawn: Option<Drawn>,
}

#[derive(PartialEq)]
struct Drawn {
    title: String,
    size: [u32; 2],
    scale: ScaleFactor,
    look: Look,
    /// The window fills a part of the screen and has no round corners there.
    square: bool,
}

impl Bar {
    /// The library names the button under the pointer from the right, or none.
    pub(super) fn asked(name: &[&str], width: u32, active: &str, hovered: &str) -> Self {
        let look = Look {
            active: !active.is_empty(),
            maximized: false,
            hovered: hovered.parse().ok(),
        };
        Self {
            name: name.iter().map(|part| (*part).to_owned()).collect(),
            width,
            look,
            drawn: None,
        }
    }
}

impl Bar {
    /// The window with this bar. Of several with the same name one has the width of the bar.
    fn window<'a>(&self, windows: &'a [Window<'a>]) -> Option<&'a Window<'a>> {
        let name: Vec<_> = self.name.iter().map(String::as_str).collect();
        let wide = |window: &&Window| {
            let width = window.node["window_rect"]["width"].as_u64();
            window.is(&name) && window.node["visible"] == true && width == Some(self.width.into())
        };
        windows.iter().find(wide).or_else(|| target(windows, &name))
    }
}

/// The scale of the monitor that shows the middle of a window.
fn scale(tree: &Value, [left, top, width, height]: Place) -> Result<ScaleFactor> {
    let middle = [left + width / 2, top + height / 2];
    let mut outputs = switcher::children(tree).filter(|output| output["scale"].is_number());
    let shows = |output: &Value| {
        let place = place(output);
        (0..2).all(|axis| (0..place[axis + 2]).contains(&(middle[axis] - place[axis])))
    };
    let scale = outputs.find(|output| shows(output));
    let scale = scale
        .and_then(|output| output["scale"].as_f64())
        .unwrap_or(1.0);
    let parts = (scale * f64::from(SCALE_PARTS)).round().max(1.0);
    Ok(ScaleFactor::new(parts as u32, SCALE_PARTS)?)
}

/// The bar with round corners, in the order of bytes and with the alpha that Sway takes.
fn pixels(drawn: &Drawn) -> Result<(Vec<u8>, [u32; 2])> {
    let image = title_bar::render_size(&drawn.title, drawn.size, drawn.scale, drawn.look)?;
    let size = image.surface().dimensions();
    let [width, height] = [size.width(), size.height()];
    let radius = if drawn.square { 0 } else { title_bar::RADIUS };
    let radius = drawn.scale.snap_edge(radius)?.max(0) as u32;
    let corners = title_bar::corner_coverage(radius);
    let mut bytes = Vec::with_capacity(image.surface().pixels().len() * 4);
    for (index, pixel) in image.surface().pixels().iter().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let aside = x.min(width - 1 - x);
        let row = corners.get(y as usize);
        let cover = row.and_then(|row| row.get(aside as usize)).unwrap_or(&1.0);
        let shown = |part: u8| (f64::from(part) * cover).round() as u8;
        bytes.extend([pixel.blue, pixel.green, pixel.red, u8::MAX].map(shown));
    }
    Ok((bytes, [width, height]))
}

impl Manager {
    /// Draws the bars that show something else now. The library waits for the one it asked for.
    pub(super) fn draw_bars(&mut self, tree: &Value, windows: &[Window], asked: Option<&str>) {
        let mut bars = std::mem::take(&mut self.bars);
        bars.retain(|id, bar| Some(id.as_str()) == asked || known(tree, &bar.name));
        for (id, bar) in &mut bars {
            let wanted = asked == Some(id.as_str());
            let window = bar.window(windows);
            if let Err(error) = self.draw_bar(tree, window, id, bar, wanted) {
                eprintln!("Title bar not drawn: {error}");
                self.tell_sway(&[PICTURE, id]);
            }
        }
        self.bars = bars;
    }

    fn draw_bar(
        &self,
        tree: &Value,
        window: Option<&Window>,
        id: &str,
        bar: &mut Bar,
        wanted: bool,
    ) -> Result<()> {
        let height = window.and_then(|window| window.node["deco_rect"]["height"].as_u64());
        let (Some(window), Some(height @ 1..)) = (window, height) else {
            if wanted {
                self.tell_sway(&[PICTURE, id]);
            }
            return Ok(());
        };
        let placed = self.placed.get(&window.id()).map(|placed| placed.layout);
        let mut look = bar.look;
        look.maximized = placed == Some(Layout::Maximize);
        let drawn = Drawn {
            title: window.node["name"].as_str().unwrap_or_default().to_owned(),
            size: [bar.width, u32::try_from(height)?],
            scale: scale(tree, window.place())?,
            look,
            square: placed.is_some(),
        };
        if !wanted && bar.drawn.as_ref() == Some(&drawn) {
            return Ok(());
        }
        let (bytes, [width, height]) = pixels(&drawn)?;
        let path = self.states.with_file_name(format!("title-{id}"));
        fs::write(&path, bytes)?;
        let path = path.to_str().ok_or("Invalid runtime directory")?;
        // The widgets have a least size, so the picture may be larger than what was asked for.
        let scale = f64::from(drawn.scale.numerator()) / f64::from(drawn.scale.denominator());
        let [across, down] = [width, height].map(|edge| (f64::from(edge) / scale).round() as u32);
        let numbers = [width, height, across, down].map(|number| number.to_string());
        let [width, height, across, down] = numbers.each_ref().map(String::as_str);
        let square = if drawn.square { "square" } else { "" };
        self.tell_sway(&[PICTURE, id, path, width, height, across, down, square]);
        bar.drawn = Some(drawn);
        Ok(())
    }
}

/// Whether Sway still has the window with this name, on whatever workspace.
fn known(node: &Value, name: &[String]) -> bool {
    let name: Vec<_> = name.iter().map(String::as_str).collect();
    let mut windows = Vec::new();
    collect(node, Default::default(), &mut windows);
    windows.iter().any(|window| window.is(&name))
}

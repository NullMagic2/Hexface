//! Module: hexface.notifications.wayland
//! Purpose: Run the notification service on Wayland and show its gauges.
//! Created: 2026-11-26
//! Architecture: A gauge is an overlay on the first output. It gets no input, and the compositor
//! owns the usable area, the scale and the colour conversion. The overlay exists only while there
//! is a gauge.
use super::*;
use crate::{
    hex_desktop::{
        backdrop::ImageStyle,
        wayland_color::{self, WorkingFrame},
        wayland_scene::render_widget,
    },
    icon_theme::IconTheme,
    image::ImagePixels,
    surface::RgbaPixel,
    wayland::{Client, Configure, Event},
};
use serde_json::json;
use std::path::Path;

/// As the bar of the style in gauge.rs.
const BAR_HEIGHT: u32 = 12;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The scale of Wayland counts in parts of this.
const SCALE_UNITS: u32 = 120;

#[derive(Default)]
struct Scene {
    gauge: Option<Gauge>,
    surface: Option<u32>,
    dirty: bool,
    commits: u64,
}

fn icon_theme() -> IconTheme {
    let theme = IconTheme::new();
    let name = crate::xfconf::Channel::shared("xsettings").map(|c| c.get("/Net/IconThemeName"));
    if let Ok(Ok(Some(crate::xfconf::XfconfValue::String(name)))) = name {
        let _ = theme.set_custom_theme(Some(&name));
    }
    theme
}

/// Change each pixel of a rectangle in logical coordinates. The operation gets the old pixel and
/// the position inside the rectangle, in parts of 65536.
fn pixels(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    [x, y, width, height]: [u32; 4],
    mut operation: impl FnMut(u32, [u32; 2]) -> u32,
) -> Result<()> {
    const PARTS: u32 = 65536;
    let geometry = &ticket.geometry;
    let mut size = geometry.pixels;
    if geometry.transform % 2 == 1 {
        size.swap(0, 1);
    }
    let edge = |v: u32| (v * geometry.scale_120 + SCALE_UNITS / 2) / SCALE_UNITS;
    let (left, top) = (edge(x), edge(y));
    let (right, bottom) = (edge(x + width).min(size[0]), edge(y + height).min(size[1]));
    for y in top..bottom {
        for x in left..right {
            let [column, row] = geometry.buffer_point(x, y)?;
            let pixel = &mut frame.pixels_mut()[(row * geometry.pixels[0] + column) as usize];
            let part = |v, from, to| (v - from) * PARTS / (to - from);
            *pixel = operation(*pixel, [part(x, left, right), part(y, top, bottom)]);
        }
    }
    Ok(())
}

fn paint_icon(
    ticket: &Configure,
    frame: &mut WorkingFrame,
    area: [u32; 4],
    image: &ImagePixels,
) -> Result<()> {
    use crate::color::{ProfiledColor, RgbProfile};
    let size = image.dimensions();
    pixels(ticket, frame, area, |old, [x, y]| {
        let at = |part: u32, length: u32| (u64::from(part) * u64::from(length) >> 16) as u32;
        let color = image
            .surface()
            .pixel(at(x, size.width()), at(y, size.height()));
        let Some(color) = color else {
            return old;
        };
        let [_, red, green, blue] = old.to_be_bytes();
        let below = RgbaPixel::new(red, green, blue, u8::MAX);
        let color = ProfiledColor::from_pixel(color, image.profile())
            .source_over(
                ProfiledColor::from_pixel(below, RgbProfile::Srgb),
                RgbProfile::Srgb,
            )
            .color
            .to_pixel();
        u32::from_be_bytes([u8::MAX, color.red, color.green, color.blue])
    })
}

fn paint(ticket: &Configure, gauge: &Gauge) -> Result<WorkingFrame> {
    let mut frame =
        wayland_color::render(ticket, RgbaPixel::TRANSPARENT, None, ImageStyle::Zoomed)?;
    let [width, _] = ticket.geometry.logical;
    let left = width.saturating_sub(gauge::WIDTH + gauge::GAP);
    let area = [left, gauge::GAP, gauge::WIDTH, gauge::HEIGHT];
    pixels(ticket, &mut frame, area, |_, _| {
        0xff000000 | gauge::BACKGROUND
    })?;
    let mut start = gauge::PAD;
    let scale = crate::ScaleFactor::new(ticket.geometry.scale_120, SCALE_UNITS)?;
    if let Some(image) = gauge::icon(&icon_theme(), &gauge.icon, scale) {
        let top = gauge::GAP + (gauge::HEIGHT - gauge::ICON) / 2;
        let area = [left + start, top, gauge::ICON, gauge::ICON];
        paint_icon(ticket, &mut frame, area, &image)?;
        start += gauge::ICON + gauge::PAD;
    }
    let bar = OwnedWidget::new(gauge::bar(gauge)?);
    let top = gauge::GAP + (gauge::HEIGHT - BAR_HEIGHT) / 2;
    let width = gauge::WIDTH - start - gauge::PAD;
    let area = [left + start, top, width, BAR_HEIGHT];
    render_widget(ticket, &mut frame, &bar, area, false)?;
    Ok(frame)
}

impl Scene {
    fn tick(&mut self, client: &mut Client, host: &NotificationHost) -> Result<()> {
        for event in client.poll()? {
            match event {
                Event::Closed(surface) if self.surface == Some(surface) => self.surface = None,
                Event::Configure(_) | Event::Removed(_) | Event::Output(_) | Event::Color(_) => {
                    self.dirty = true
                }
                _ => (),
            }
        }
        let gauge = host.display.gauge();
        if gauge != self.gauge {
            self.gauge = gauge;
            self.dirty = true;
        }
        let Some(gauge) = &self.gauge else {
            if let Some(surface) = self.surface.take() {
                client.retire_surface(surface)?;
            }
            return Ok(());
        };
        let Some(surface) = self.surface else {
            let output = client.outputs().into_iter().find(|output| output.complete);
            if let Some(output) = output {
                let name = "hexface-notifications";
                self.surface = Some(client.create_overlay(output.global, name)?);
                self.dirty = true;
            }
            return Ok(());
        };
        let Some(ticket) = client.configured(surface).filter(|_| self.dirty) else {
            return Ok(());
        };
        let color = client.color_receipt(&ticket)?;
        let frame = paint(&ticket, gauge)?;
        match client.present_color(&ticket, &color, frame.pixels()) {
            Ok(()) => {
                self.commits += 1;
                self.dirty = false;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    fn status(&self) -> serde_json::Value {
        let gauge = self.gauge.as_ref();
        json!({
            "backend": "wayland",
            "commits": self.commits,
            "gauge": gauge.map(|gauge| json!({"id": gauge.id, "value": gauge.value})),
            "surface": self.surface,
        })
    }
}

pub(in crate::session_host) fn run(args: &[String]) -> Result<()> {
    let option = |key: &str| {
        args.chunks_exact(2)
            .find(|pair| pair[0] == key)
            .map(|pair| pair[1].as_str())
    };
    let duration = option("--duration")
        .map(str::parse::<u64>)
        .transpose()?
        .map(Duration::from_secs);
    let status = option("--status-file").map(Path::new);
    // Admit the compositor and all mandatory protocols before claiming the
    // public service. A refused socket must leave another provider untouched.
    let mut client = Client::connect_environment(CONNECT_TIMEOUT)?;
    let mut scene = Scene::default();
    let _shutdown = notification_service::signals::Guard::install()?;
    let host = NotificationHost::new("wayland-notifications", args == ["--activate"])?;
    let start = Instant::now();
    let mut previous = Vec::new();
    while !host.finished()
        && !notification_service::signals::pending()
        && duration.is_none_or(|d| start.elapsed() < d)
    {
        scene.tick(&mut client, &host)?;
        if let Some(path) = status {
            let bytes = serde_json::to_vec(&scene.status())?;
            if bytes != previous {
                crate::display_scaling::replace_private_file(path, &bytes)?;
                previous = bytes;
            }
        }
        std::thread::sleep(hexface_display::pointer::POLL_INTERVAL);
    }
    client.shutdown();
    Ok(())
}

//! Module: desktop.wayland.preview
//! Purpose: Show where a dragged window will go, in the Wayland session.
//! Created: 2026-12-22
//! Architecture: One click-through surface over the free part of a monitor, in the colours the
//! X11 window manager uses. It has a connection of its own that lasts for one drag at most.
use super::Result;
use crate::{
    desktop_snap::{DesktopSnapLayout, DesktopSnapPreviewGeometry},
    geometry::PixelRect,
    panel_navigation::verano,
    scaling::ScaleFactor,
    wayland::{Client, Configure, Event},
};
use std::{
    os::unix::net::UnixStream,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const NAMESPACE: &str = "hexface-snap-preview";
const TIMEOUT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(2);
/// The unit of the scale in Wayland geometry.
const SCALE_UNIT: u32 = 120;
/// The fill covers a quarter of what is below it.
const FILL: u32 = 0x40;
const OPAQUE: u32 = 0xff;

/// A colour with its alpha multiplied in, as the compositor reads it.
fn shade(color: [u8; 3], alpha: u32) -> u32 {
    let channels = color.map(|channel| u32::from(channel) * alpha / OPAQUE);
    channels.into_iter().fold(alpha, |all, one| all << 8 | one)
}

pub(super) struct Preview {
    client: Client,
    /// The surface in use and the monitor it is on.
    shown: Option<(u32, String)>,
}

impl Preview {
    /// Connects to the compositor at `socket`, with buffers in the private `runtime`.
    pub(super) fn open(socket: &Path, runtime: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket)?;
        let client = Client::from_stream(stream, runtime.to_owned(), TIMEOUT)?;
        Ok(Self {
            client,
            shown: None,
        })
    }

    pub(super) fn show(&mut self, output: &str, layout: DesktopSnapLayout) -> Result<()> {
        let surface = match &self.shown {
            Some((surface, on)) if on == output => *surface,
            _ => {
                self.hide()?;
                self.create(output)?
            }
        };
        let ticket = self.ready(surface)?;
        let pixels = paint(&ticket, layout)?;
        self.client.present(&ticket, &pixels)?;
        Ok(())
    }

    pub(super) fn hide(&mut self) -> Result<()> {
        if let Some((surface, _)) = self.shown.take() {
            self.client.retire_surface(surface)?;
        }
        Ok(())
    }

    fn create(&mut self, output: &str) -> Result<u32> {
        let outputs = self.client.outputs();
        let found = outputs.iter().find(|known| known.name == output);
        let global = found.ok_or("Unknown monitor")?.global;
        let surface = self.client.create_overlay(global, NAMESPACE)?;
        self.shown = Some((surface, output.to_owned()));
        Ok(surface)
    }

    /// Waits until the compositor gave the surface its size.
    fn ready(&mut self, surface: u32) -> Result<Configure> {
        let until = Instant::now() + TIMEOUT;
        loop {
            let events = self.client.poll()?;
            if events.contains(&Event::Closed(surface)) {
                self.shown = None;
                return Err("The monitor is gone".into());
            }
            if let Some(ticket) = self.client.configured(surface) {
                return Ok(ticket);
            }
            if Instant::now() >= until {
                return Err("The compositor did not size the preview".into());
            }
            thread::sleep(POLL);
        }
    }
}

fn paint(ticket: &Configure, layout: DesktopSnapLayout) -> Result<Vec<u32>> {
    let geometry = &ticket.geometry;
    let [mut width, mut height] = geometry.pixels;
    if geometry.transform % 2 == 1 {
        (width, height) = (height, width);
    }
    let preview = DesktopSnapPreviewGeometry {
        frame: layout.region(PixelRect::new(0, 0, width, height)?)?,
        scale: ScaleFactor::new(geometry.scale_120, SCALE_UNIT)?,
    };
    let accent = verano::current().highlight();
    let accent = [accent.red, accent.green, accent.blue];
    let mut pixels = vec![0; width as usize * height as usize];
    let mut fill = |area: PixelRect, color: u32| -> Result<()> {
        // The far corner in the buffer may be the near one on a turned monitor.
        let [right, bottom] = [area.right() as u32 - 1, area.bottom() as u32 - 1];
        let one = geometry.buffer_point(area.x() as u32, area.y() as u32)?;
        let other = geometry.buffer_point(right, bottom)?;
        let [columns, rows] = [0, 1].map(|axis| {
            one[axis].min(other[axis]) as usize..one[axis].max(other[axis]) as usize + 1
        });
        for row in pixels
            .chunks_exact_mut(geometry.pixels[0] as usize)
            .take(rows.end)
            .skip(rows.start)
        {
            row[columns.clone()].fill(color);
        }
        Ok(())
    };
    fill(preview.frame, shade(accent, FILL))?;
    for strip in preview.strips()? {
        fill(strip, shade(accent, OPAQUE))?;
    }
    Ok(pixels)
}

#[cfg(test)]
#[test]
fn the_preview_covers_its_part_of_a_turned_monitor() {
    let ticket = |transform| Configure {
        surface: 1,
        output: 1,
        generation: 1,
        serial: 1,
        geometry: crate::wayland::Geometry::new([40, 20], 2 * SCALE_UNIT, transform, false)
            .unwrap(),
    };
    let painted = |transform, layout| {
        let ticket = ticket(transform);
        let pixels = paint(&ticket, layout).unwrap();
        move |x, y| {
            let [x, y] = ticket.geometry.buffer_point(x, y).unwrap();
            pixels[(y * ticket.geometry.pixels[0] + x) as usize] >> 24
        }
    };
    for transform in 0..8 {
        let alpha = painted(transform, DesktopSnapLayout::LeftHalf);
        assert_eq!([alpha(0, 0), alpha(39, 39), alpha(5, 20)], [OPAQUE; 3]);
        assert_eq!([alpha(6, 6), alpha(33, 33)], [FILL; 2]);
        assert_eq!([alpha(40, 0), alpha(79, 39)], [0; 2]);
    }
    assert_eq!(shade([0xff, 0x80, 0], FILL), 0x4040_2000);
}

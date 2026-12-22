//! Module: hexface.capture.x11
//! Purpose: Read monitors, screen pixels and the pointer image from an X11 server.
//! Created: 2026-12-22
//! Architecture: Pixels come from the root window, so they include whatever the compositor shows.
//! Monitors are RandR's active ones; their coordinates are native pixels on this backend.
use super::{Area, BYTES_PER_PIXEL, Layout, Order, Outcome, Output, Picture, Result, size_ok};
use std::{fs::File, os::unix::fs::FileExt};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::{self, ConnectionExt as _},
        xfixes::{self, ConnectionExt as _},
        xproto::{ConnectionExt as _, ImageFormat, ImageOrder},
    },
    rust_connection::RustConnection,
};

const COLOR_DEPTHS: [u8; 2] = [24, 32];

pub struct Display {
    conn: RustConnection,
    root: u32,
    pointer: bool,
}

fn problem(error: impl std::fmt::Display) -> String {
    format!("The X11 display could not be read: {error}")
}

impl Display {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).map_err(problem)?;
        let setup = conn.setup();
        let screen = &setup.roots[screen];
        if !COLOR_DEPTHS.contains(&screen.root_depth)
            || setup.image_byte_order != ImageOrder::LSB_FIRST
        {
            return Err("Screen capture needs a 24-bit X11 display".into());
        }
        let root = screen.root;
        let pointer = xfixes::query_version(&conn, 5, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some();
        Ok(Self {
            conn,
            root,
            pointer,
        })
    }

    pub fn outputs(&mut self) -> Result<Vec<Output>> {
        // The current resources are a cached answer; probing the hardware would stall the server.
        let resources = randr::get_screen_resources_current(&self.conn, self.root)
            .map_err(problem)?
            .reply()
            .map_err(problem)?;
        let monitors = randr::get_monitors(&self.conn, self.root, true)
            .map_err(problem)?
            .reply()
            .map_err(problem)?;
        let mut outputs = Vec::new();
        for monitor in monitors.monitors {
            let (width, height) = (u32::from(monitor.width), u32::from(monitor.height));
            if !size_ok(width, height) {
                continue;
            }
            let name = self
                .conn
                .get_atom_name(monitor.name)
                .map_err(problem)?
                .reply()
                .map_err(problem)?;
            let name = String::from_utf8_lossy(&name.name).into_owned();
            outputs.push(Output {
                description: name.clone(),
                name,
                logical: Area {
                    x: monitor.x.into(),
                    y: monitor.y.into(),
                    width: width as i32,
                    height: height as i32,
                },
                pixels: [width, height],
                refresh: monitor
                    .outputs
                    .first()
                    .and_then(|output| self.refresh(*output, &resources))
                    .unwrap_or(0),
            });
        }
        Ok(outputs)
    }

    fn refresh(
        &self,
        output: u32,
        resources: &randr::GetScreenResourcesCurrentReply,
    ) -> Option<u32> {
        let time = resources.config_timestamp;
        let output = self
            .conn
            .randr_get_output_info(output, time)
            .ok()?
            .reply()
            .ok()?;
        let crtc = self
            .conn
            .randr_get_crtc_info(output.crtc, time)
            .ok()?
            .reply()
            .ok()?;
        let mode = resources.modes.iter().find(|mode| mode.id == crtc.mode)?;
        let total = f64::from(mode.htotal) * f64::from(mode.vtotal);
        (total > 0.0).then(|| (f64::from(mode.dot_clock) / total).round() as u32)
    }

    fn area(&mut self, output: &str) -> Result<Area> {
        self.outputs()?
            .into_iter()
            .find(|o| o.name == output)
            .map(|o| o.logical)
            .ok_or_else(|| format!("Monitor {output} is not connected"))
    }

    /// Rows of blue, green, red and an undefined byte.
    fn pixels(&self, area: Area, pointer: bool) -> Result<Vec<u8>> {
        let mut data = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                area.x as i16,
                area.y as i16,
                area.width as u16,
                area.height as u16,
                u32::MAX,
            )
            .map_err(problem)?
            .reply()
            .map_err(problem)?
            .data;
        if data.len() != area.width as usize * area.height as usize * BYTES_PER_PIXEL {
            return Err("The X11 display returned an unexpected picture".into());
        }
        if pointer && self.pointer {
            self.draw_pointer(area, &mut data)?;
        }
        Ok(data)
    }

    /// Blends the pointer image, whose pixels are premultiplied, over the picture.
    fn draw_pointer(&self, area: Area, data: &mut [u8]) -> Result<()> {
        let image = self
            .conn
            .xfixes_get_cursor_image()
            .map_err(problem)?
            .reply()
            .map_err(problem)?;
        let left = i32::from(image.x) - i32::from(image.xhot);
        let top = i32::from(image.y) - i32::from(image.yhot);
        let columns = usize::from(image.width).max(1);
        for (index, pixel) in image.cursor_image.iter().enumerate() {
            let x = left + (index % columns) as i32;
            let y = top + (index / columns) as i32;
            if !area.contains(x, y) {
                continue;
            }
            let at = ((y - area.y) as usize * area.width as usize + (x - area.x) as usize)
                * BYTES_PER_PIXEL;
            let source = pixel.to_le_bytes();
            let behind = u32::from(u8::MAX - source[3]);
            for (under, over) in data[at..at + 3].iter_mut().zip(source) {
                let kept = u32::from(*under) * behind / u32::from(u8::MAX);
                *under = over.saturating_add(kept as u8);
            }
        }
        Ok(())
    }

    pub fn pointer(&mut self) -> Result<[i32; 2]> {
        let reply = self
            .conn
            .query_pointer(self.root)
            .map_err(problem)?
            .reply()
            .map_err(problem)?;
        Ok([reply.root_x.into(), reply.root_y.into()])
    }

    pub fn picture(&mut self, output: &str, pointer: bool) -> Result<Picture> {
        let area = self.area(output)?;
        let mut rgba = self.pixels(area, pointer)?;
        for pixel in rgba.chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.swap(0, 2);
            pixel[3] = u8::MAX;
        }
        Ok(Picture {
            width: area.width as u32,
            height: area.height as u32,
            rgba,
        })
    }

    fn arrangement(area: Area) -> Layout {
        Layout {
            width: area.width as u32,
            height: area.height as u32,
            stride: area.width as u32 * BYTES_PER_PIXEL as u32,
            order: Order::Bgrx,
        }
    }

    pub fn layout(&mut self, output: &str) -> Result<Layout> {
        self.area(output).map(Self::arrangement)
    }

    pub fn frame(
        &mut self,
        output: &str,
        pointer: bool,
        layout: Layout,
        buffer: &File,
    ) -> Result<Outcome> {
        let area = self.area(output)?;
        if Self::arrangement(area) != layout {
            return Ok(Outcome::Resized);
        }
        buffer
            .write_all_at(&self.pixels(area, pointer)?, 0)
            .map_err(|e| e.to_string())?;
        Ok(Outcome::Ready)
    }
}

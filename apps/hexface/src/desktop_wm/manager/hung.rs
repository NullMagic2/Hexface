//! Module: hexface.desktop_wm.hung
//! Purpose: Present current ping timeouts with explicit Wait and Force Close choices.
//! Created: 2026-12-08
//! Architecture: A native scaled popup owns an SDK input lease. Default/Escape is Wait;
//! disconnecting an application requires explicit selection and a current epoch/token check.
use super::*;
const WIDTH: i64 = 480;
const HEIGHT: i64 = 160;
const BACKGROUND: RgbaPixel = RgbaPixel::new(38, 42, 49, 255);
const SELECTED: RgbaPixel = RgbaPixel::new(45, 76, 115, 255);
const KEYSYM_TAB: u32 = 0xff09;

pub(super) struct HungDialog {
    pub(super) client: u32,
    pub(super) epoch: u64,
    window: X11Window,
    gc: X11GraphicsContext,
    lease: X11DragGrabLease,
    bounds: PixelRect,
    scale: ScaleFactor,
    force: bool,
}

impl DesktopWindowManager {
    pub(super) fn close_hung_dialog(&mut self) -> DesktopWmResult<()> {
        if let Some(d) = self.protocols.dialog.take() {
            let _ = self.connection.retire_drag_grab(d.lease);
            let _ = self.connection.free_graphics_context(d.gc);
            let _ = self.connection.destroy_window(d.window);
            self.delete_root_property(crate::wm_protocols::HUNG_DIALOG)?;
        }
        Ok(())
    }
    pub(super) fn reflow_hung_dialog(&mut self) -> DesktopWmResult<()> {
        let client = self.protocols.dialog.as_ref().map(|d| d.client);
        self.close_hung_dialog()?;
        if let Some(p) = client.and_then(|id| self.protocols.pings.entries.get_mut(&id)) {
            p.shown = false;
        }
        Ok(())
    }

    pub(super) fn open_hung_dialog(&mut self, id: u32) -> DesktopWmResult<()> {
        let Some(c) = self.clients.get(&id) else {
            return Ok(());
        };
        let Some(epoch) = self.protocols.epochs.get(&id).copied() else {
            return Ok(());
        };
        let output = self.output_for(c.bounds);
        let area = self.area_for(&output);
        let width = (output.scale.snap_edge(WIDTH)?.max(1) as u32).min(area.width());
        let height = (output.scale.snap_edge(HEIGHT)?.max(1) as u32).min(area.height());
        let bounds = rect(
            area.x() + i64::from((area.width() - width) / 2),
            area.y() + i64::from((area.height() - height) / 2),
            width,
            height,
        );
        let (window, _, _) = self.connection.create_output_window(
            self.root,
            geometry(bounds),
            X11EventMask::DEFAULT,
            true,
        )?;
        let (gc, _) = match self.connection.create_graphics_context(window) {
            Ok(v) => v,
            Err(e) => {
                let _ = self.connection.destroy_window(window);
                return Err(e.into());
            }
        };
        let setup = (|| -> DesktopWmResult<()> {
            self.connection.set_title(
                window,
                &X11WindowTitle::new("Application not responding — Hexface".into())?,
            )?;
            self.connection.map_window(window)?;
            self.connection.synchronize()?;
            Ok(())
        })();
        if let Err(error) = setup {
            let _ = self.connection.free_graphics_context(gc);
            let _ = self.connection.destroy_window(window);
            return Err(error);
        }
        let lease = match self
            .connection
            .acquire_drag_grab(window, self.root, Vec::new(), None)
        {
            Ok(report) => match report.lease {
                Some(v) => v,
                None => {
                    self.connection.free_graphics_context(gc)?;
                    self.connection.destroy_window(window)?;
                    return Ok(());
                }
            },
            Err(error) => {
                let _ = self.connection.free_graphics_context(gc);
                let _ = self.connection.destroy_window(window);
                return Err(error.into());
            }
        };
        self.protocols.dialog = Some(HungDialog {
            client: id,
            epoch,
            window,
            gc,
            lease,
            bounds,
            scale: output.scale,
            force: false,
        });
        if let Some(p) = self.protocols.pings.entries.get_mut(&id) {
            p.shown = true;
        }
        self.paint_hung_dialog()
    }
    fn paint_hung_dialog(&mut self) -> DesktopWmResult<()> {
        let Some(d) = self.protocols.dialog.take() else {
            return Ok(());
        };
        let result = (|| -> DesktopWmResult<()> {
            let mut s = CpuSurface::new(
                PixelDimensions::new(d.bounds.width(), d.bounds.height())?,
                BACKGROUND,
            )?;
            let title = self
                .clients
                .get(&d.client)
                .map_or("Application", |c| c.title.as_str())
                .chars()
                .take(48)
                .collect::<String>();
            self.popup_text(
                &mut s,
                &format!("{title} is not responding"),
                d.scale,
                14,
                28,
                RgbaPixel::WHITE,
            )?;
            self.popup_text(
                &mut s,
                "No ping reply was received.",
                d.scale,
                14,
                55,
                RgbaPixel::WHITE,
            )?;
            self.popup_text(
                &mut s,
                "Force Close disconnects this application's windows.",
                d.scale,
                14,
                79,
                RgbaPixel::WHITE,
            )?;
            let y = (d.scale.snap_edge(100)?.max(0) as u32).min(d.bounds.height());
            let half = d.bounds.width() / 2;
            s.fill_rect(
                PixelRect::new(
                    if d.force { i64::from(half) } else { 0 },
                    i64::from(y),
                    if d.force {
                        d.bounds.width() - half
                    } else {
                        half
                    },
                    d.bounds.height() - y,
                )?,
                SELECTED,
            );
            self.popup_text(&mut s, "Wait", d.scale, 24, 132, RgbaPixel::WHITE)?;
            self.popup_text_pixels(
                &mut s,
                "Force Close",
                d.scale,
                i64::from(half) + d.scale.snap_edge(16)?,
                d.scale.snap_edge(132)?,
                RgbaPixel::WHITE,
            )?;
            self.connection
                .upload_surface(d.window, d.gc, &s, X11ImagePosition { x: 0, y: 0 })?;
            self.root_words(
                crate::wm_protocols::HUNG_DIALOG,
                b"CARDINAL",
                vec![
                    1,
                    d.window.id(),
                    d.client,
                    d.epoch as u32,
                    u32::from(d.force),
                ],
            )?;
            Ok(())
        })();
        self.protocols.dialog = Some(d);
        if result.is_err() {
            let _ = self.close_hung_dialog();
        }
        result
    }
    fn finish_hung_dialog(&mut self, force: bool) -> DesktopWmResult<()> {
        let Some(d) = &self.protocols.dialog else {
            return Ok(());
        };
        let id = d.client;
        let epoch = d.epoch;
        let current = self.protocols.epochs.get(&id) == Some(&epoch)
            && self
                .protocols
                .pings
                .entries
                .get(&id)
                .is_some_and(|p| p.epoch == epoch && p.expired);
        self.close_hung_dialog()?;
        if !current {
            return Ok(());
        }
        self.protocols.pings.remove(id);
        if force {
            if self.clients.contains_key(&id) {
                let property = self.atom(crate::wm_protocols::CLIENT_EPOCH)?.id();
                let cardinal = self.atom(b"CARDINAL")?.id();
                let display = self
                    .display_name
                    .as_deref()
                    .ok_or("Native client termination requires a named display connection")?;
                super::protocol_wire::guarded_kill(
                    display,
                    id,
                    property,
                    cardinal,
                    [self.check.id(), epoch as u32, (epoch >> 32) as u32],
                )?;
            }
        } else if self.clients.contains_key(&id) {
            self.begin_client_ping(id)?;
        }
        Ok(())
    }
    pub(super) fn hung_expose(&mut self, window: u32) -> DesktopWmResult<bool> {
        if self
            .protocols
            .dialog
            .as_ref()
            .is_some_and(|d| d.window.id() == window)
        {
            self.paint_hung_dialog()?;
            return Ok(true);
        }
        Ok(false)
    }
    pub(super) fn hung_input(&mut self, input: X11InputEvent) -> DesktopWmResult<bool> {
        let Some(d) = &self.protocols.dialog else {
            return Ok(false);
        };
        if input.window != d.window.id() {
            return Ok(true);
        }
        if input.kind == X11InputKind::KeyPress {
            let symbols = self
                .connection
                .keyboard_mapping()?
                .row(input.detail)?
                .to_vec();
            if symbols.contains(&KEYSYM_ESCAPE) {
                self.finish_hung_dialog(false)?;
            } else if symbols.contains(&KEYSYM_LEFT)
                || symbols.contains(&KEYSYM_RIGHT)
                || symbols.contains(&KEYSYM_TAB)
            {
                self.protocols.dialog.as_mut().unwrap().force = !d.force;
                self.paint_hung_dialog()?;
            } else if symbols.contains(&KEYSYM_RETURN) || symbols.contains(&KEYSYM_SPACE) {
                let force = d.force;
                self.finish_hung_dialog(force)?;
            }
        } else if input.kind == X11InputKind::ButtonPress && input.detail == PRIMARY_BUTTON {
            let x = i64::from(input.root_x) - d.bounds.x();
            let y = i64::from(input.root_y) - d.bounds.y();
            let y0 = d.scale.snap_edge(100)?;
            if x >= 0
                && x < i64::from(d.bounds.width())
                && y >= y0
                && y < i64::from(d.bounds.height())
            {
                self.finish_hung_dialog(x >= i64::from(d.bounds.width() / 2))?;
            }
        }
        Ok(true)
    }
}

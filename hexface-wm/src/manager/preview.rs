//! The pointer remains grabbed by the frame until release. Only map a
//! preview when the destination changes, never on every pointer sample.
use super::*;
use x11rb::protocol::render::{self, ConnectionExt as _};

pub(super) struct Overlay {
    windows: Vec<Window>,
    selection: Atom,
    opacity: Atom,
    accent: u32,
    format: Option<render::Pictformat>,
    depth: u8,
}

impl Overlay {
    pub(super) fn new(x: &RustConnection, screen: usize) -> Result<Self> {
        let root = &x.setup().roots[screen];
        let format = x
            .render_query_pict_formats()
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|f| {
                f.screens
                    .get(screen)?
                    .depths
                    .iter()
                    .flat_map(|d| &d.visuals)
                    .find(|v| v.visual == root.root_visual)
                    .map(|v| v.format)
            });
        let atom = |name: &str| -> Result<Atom> {
            Ok(x.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let accent = match std::env::var("HEXFACE_VERANO")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "brisa" => 0x007ad4,
            "mango" => 0xcb1156,
            _ => 0xc1186c,
        };
        Ok(Self {
            windows: Vec::new(),
            selection: atom(&format!("_NET_WM_CM_S{screen}"))?,
            opacity: atom("_NET_WM_WINDOW_OPACITY")?,
            accent,
            format,
            depth: root.root_depth,
        })
    }

    pub(super) fn update(
        &mut self,
        x: &RustConnection,
        root: Window,
        target: Option<Preview>,
    ) -> Result<()> {
        for id in self.windows.drain(..) {
            x.destroy_window(id)?;
        }
        let motion = hextk::motion::current_motion_settings();
        if !motion.snap_preview_enabled {
            return Ok(());
        }
        let Some(target) = target else { return Ok(()) };
        let opacity = motion.snap_preview_opacity;
        let strips = target.strips()?;
        let composited = x.get_selection_owner(self.selection)?.reply()?.owner != NONE;
        if composited {
            self.show(x, root, target.frame, None, Some(opacity))?;
        } else if let Some(format) = self.format {
            // Keep the desktop copy and blend on the X server. No 4K
            // readback or client-side raster upload on uncomposited X11.
            let b = target.frame;
            let (w, h) = (b.width() as u16, b.height() as u16);
            let pixmap = x.generate_id()?;
            let gc = x.generate_id()?;
            let picture = x.generate_id()?;
            x.create_pixmap(self.depth, pixmap, root, w, h)?;
            x.create_gc(
                gc,
                pixmap,
                &CreateGCAux::new()
                    .subwindow_mode(SubwindowMode::INCLUDE_INFERIORS)
                    .graphics_exposures(0u32),
            )?;
            x.copy_area(root, pixmap, gc, b.x() as i16, b.y() as i16, 0, 0, w, h)?;
            x.render_create_picture(
                picture,
                pixmap,
                format,
                &render::CreatePictureAux::default(),
            )?;
            let alpha_u16 = if (opacity - 0.25).abs() < 1e-4 {
                0x4000
            } else {
                (opacity * 65535.0).round().clamp(0.0, 65535.0) as u16
            };
            let channel = |shift: u32| {
                let c = ((self.accent >> shift) & 255) * 257;
                ((u64::from(c) * u64::from(alpha_u16)) / 65535) as u16
            };
            x.render_fill_rectangles(
                render::PictOp::OVER,
                picture,
                render::Color {
                    red: channel(16),
                    green: channel(8),
                    blue: channel(0),
                    alpha: alpha_u16,
                },
                &[Rectangle {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                }],
            )?;
            x.render_free_picture(picture)?;
            let border = strips
                .iter()
                .map(|s| Rectangle {
                    x: (s.x() - b.x()) as i16,
                    y: (s.y() - b.y()) as i16,
                    width: s.width() as u16,
                    height: s.height() as u16,
                })
                .collect::<Vec<_>>();
            x.change_gc(gc, &ChangeGCAux::new().foreground(self.accent))?;
            x.poly_fill_rectangle(pixmap, gc, &border)?;
            x.free_gc(gc)?;
            self.show(x, root, b, Some(pixmap), None)?;
            x.free_pixmap(pixmap)?;
            return Ok(());
        }
        // Solid rim over a live translucent fill, or just the rim on
        // servers with neither a compositor nor RENDER.
        for b in strips {
            self.show(x, root, b, None, None)?;
        }
        Ok(())
    }

    fn show(
        &mut self,
        x: &RustConnection,
        root: Window,
        b: Rect,
        pixmap: Option<Pixmap>,
        translucent_opacity: Option<f32>,
    ) -> Result<()> {
        let id = x.generate_id()?;
        let attrs = CreateWindowAux::new().override_redirect(1);
        let attrs = match pixmap {
            Some(p) => attrs.background_pixmap(p),
            None => attrs.background_pixel(self.accent),
        };
        x.create_window(
            0,
            id,
            root,
            b.x() as i16,
            b.y() as i16,
            b.width() as u16,
            b.height() as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &attrs,
        )?;
        if let Some(opacity) = translucent_opacity {
            let cardinal = if (opacity - 0.25).abs() < 1e-4 {
                0x4000_0000
            } else {
                (f64::from(opacity) * f64::from(u32::MAX))
                    .round()
                    .clamp(0.0, f64::from(u32::MAX)) as u32
            };
            x.change_property32(
                PropMode::REPLACE,
                id,
                self.opacity,
                AtomEnum::CARDINAL,
                &[cardinal],
            )?;
        }
        x.map_window(id)?;
        self.windows.push(id);
        Ok(())
    }
}

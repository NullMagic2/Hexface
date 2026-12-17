//! On uncomposited X11 the server clears exposed desktop strips before
//! sending Expose. Keep the same wallpaper available for that immediate fill.
use super::Result;
use hextk::surface::CpuSurface;
use x11rb::{connection::Connection, protocol::xproto::*};

pub(super) fn install(display: &str, window: u32, surface: Option<&CpuSurface>) -> Result<()> {
    let (x, screen) = x11rb::connect(Some(display))?;
    let setup = x.setup();
    let visual = setup.roots[screen].root_visual;
    let Some(surface) = surface else {
        x.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().background_pixmap(x11rb::NONE),
        )?
        .check()?;
        return Ok(());
    };
    let depth = x.get_geometry(window)?.reply()?.depth;
    if !matches!(depth, 24 | 32)
        || !setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == depth && f.bits_per_pixel == 32)
    {
        return Ok(());
    }
    let swap = setup.roots[screen]
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == visual)
        .is_some_and(|v| v.red_mask == 255);
    let (w, h) = (
        surface.dimensions().width() as usize,
        surface.dimensions().height(),
    );
    let map = x.generate_id()?;
    let gc = x.generate_id()?;
    x.create_pixmap(depth, map, window, u16::try_from(w)?, u16::try_from(h)?)?
        .check()?;
    x.create_gc(gc, map, &CreateGCAux::new())?;
    let stride = 4 * w;
    let rows = (usize::from(setup.maximum_request_length) * 4 - 32) / stride;
    if rows == 0 {
        return Ok(());
    }
    let mut data = Vec::with_capacity(rows * stride);
    for (i, chunk) in surface.pixels().chunks(rows * w).enumerate() {
        data.clear();
        for color in chunk {
            let mut bytes = [color.blue, color.green, color.red, 255];
            if swap {
                bytes.swap(0, 2);
            }
            if setup.image_byte_order == ImageOrder::MSB_FIRST {
                bytes.reverse();
            }
            data.extend_from_slice(&bytes);
        }
        x.put_image(
            ImageFormat::Z_PIXMAP,
            map,
            gc,
            w as u16,
            (chunk.len() / w) as u16,
            0,
            i16::try_from(i * rows)?,
            0,
            depth,
            &data,
        )?;
    }
    x.change_window_attributes(
        window,
        &ChangeWindowAttributesAux::new().background_pixmap(map),
    )?
    .check()?;
    // The window retains the pixmap after this temporary connection closes.
    Ok(())
}

//! Module: hexface.hex_desktop.wayland_menu
//! Purpose: Lay out and draw the desktop's menus on Wayland as the HexTk menus of X11.
//! Created: 2026-12-23
//! Architecture: The compositor owns the popup and its input grab, so a real menu with the
//! X11 stylesheet is measured and drawn here without its own window. The measured rows give
//! the popup its size and find the row under the pointer. A menu taller than the monitor
//! shows the rows that fit, from an offset.
use super::{
    Result, actions,
    wayland_scene::{blit, layer_pixels},
};
use crate::{
    IconSize, Image, Menu, MenuEnvironment, MenuItem, OffscreenWindow, OwnedWidget, ScaleFactor,
    css::CssProvider,
    gdk_desktop::{GdkDisplay, GdkScreen},
    menu::{CheckMenuItem, ImageMenuItem, SeparatorMenuItem},
    session_host::window_kit::{self, PRIORITY as STYLE_PRIORITY},
    wayland::Configure,
    widget::{WidgetState, WidgetStateFlags},
    window_group::WindowEnvironment,
};
use std::{ops::Range, path::Path, rc::Rc};

/// A name for the screen that styles are kept for. Nothing connects to it.
const DISPLAY: &str = "wayland-menu";

/// Where the menus get their theme and icons, without a display connection of HexTk.
pub struct Style {
    pub windows: WindowEnvironment,
    screen: GdkScreen,
}

impl Style {
    pub fn new() -> Result<Self> {
        let display = GdkDisplay::new(DISPLAY)?;
        let windows = WindowEnvironment::new();
        let screen = GdkScreen::new(&display, 0, DISPLAY)?;
        window_kit::bind_screen_theme(&windows.style_environment(), &screen, None);
        Ok(Self { windows, screen })
    }
}

/// How a row looks. What it does belongs to the desktop.
#[derive(Clone, Default)]
pub struct Look {
    pub label: String,
    /// A name in the icon theme or the path of a picture.
    pub icon: Option<String>,
    /// Shows a check mark, or room for one.
    pub checked: Option<bool>,
    pub separator: bool,
}

/// A row as it is now.
pub struct Row<'a> {
    pub look: &'a Look,
    pub enabled: bool,
    pub submenu: bool,
    pub selected: bool,
}

/// The measured rows of a menu, in logical pixels.
pub struct Sheet {
    width: u32,
    /// From the edge of the menu to its rows.
    edge: u32,
    heights: Vec<u32>,
}

impl Sheet {
    pub fn measure<'a>(style: &Style, rows: impl Iterator<Item = Row<'a>>) -> Result<Self> {
        let (menu, items) = build(style, rows)?;
        let layer = OffscreenWindow::with_environment(&style.windows)?;
        layer.set_child(Some(&OwnedWidget::new(menu.clone())))?;
        layer.widget().show_all()?;
        layer.render_at_scale(ScaleFactor::new(1, 1)?)?;
        let heights: Vec<_> = items
            .iter()
            .map(|item| item.allocation().height.max(1) as u32)
            .collect();
        let whole = menu.widget().allocation();
        layer.set_child(None)?;
        layer.widget().destroy();
        Ok(Self {
            width: whole.width.max(1) as u32,
            edge: (whole.height.max(0) as u32).saturating_sub(heights.iter().sum()) / 2,
            heights,
        })
    }

    /// The size of the popup on a monitor of this size.
    pub fn size(&self, monitor: [u32; 2]) -> [u32; 2] {
        let whole = 2 * self.edge + self.heights.iter().sum::<u32>();
        [
            self.width.min(monitor[0]).max(1),
            whole.min(monitor[1]).max(1),
        ]
    }

    /// The rows that fit in a popup of this height. There is always one.
    pub fn shown(&self, offset: usize, height: u32) -> Range<usize> {
        let mut room = height.saturating_sub(2 * self.edge);
        let count = self.heights[offset..]
            .iter()
            .take_while(|row| {
                let fits = **row <= room;
                room = room.saturating_sub(**row);
                fits
            })
            .count();
        offset..offset + count.max(1).min(self.heights.len() - offset)
    }

    /// The offset nearest to this one that shows the row.
    pub fn reveal(&self, offset: usize, row: usize, height: u32) -> usize {
        let mut offset = offset.min(row);
        while !self.shown(offset, height).contains(&row) {
            offset += 1;
        }
        offset
    }

    /// The offset that shows the last rows.
    pub fn last_offset(&self, height: u32) -> usize {
        self.reveal(0, self.heights.len().saturating_sub(1), height)
    }

    /// The row at a height in the popup.
    pub fn row_at(&self, offset: usize, height: u32, y: f64) -> Option<usize> {
        let mut top = f64::from(self.edge);
        self.shown(offset, height).find(|row| {
            let inside = y >= top && y < top + f64::from(self.heights[*row]);
            top += f64::from(self.heights[*row]);
            inside
        })
    }

    /// Where a submenu starts so that its first row is level with this one.
    pub fn submenu_top(&self, offset: usize, row: usize) -> u32 {
        self.heights[offset.min(row)..row].iter().sum()
    }
}

/// Draws the rows over the whole popup.
pub fn draw<'a>(
    ticket: &Configure,
    frame: &mut super::wayland_color::WorkingFrame,
    style: &Style,
    rows: impl Iterator<Item = Row<'a>>,
) -> Result<()> {
    let (menu, _) = build(style, rows)?;
    let [width, height] = ticket.geometry.logical;
    let layer = OffscreenWindow::with_environment(&style.windows)?;
    let menu = OwnedWidget::new(menu);
    let units = ticket.geometry.scale_120;
    let pixels = layer_pixels(&layer, &menu, [width, height], units, false)?;
    blit(ticket, frame, &pixels, [0.0, 0.0])
}

fn build<'a>(
    style: &Style,
    rows: impl Iterator<Item = Row<'a>>,
) -> Result<(Menu, Vec<WidgetState>)> {
    let environment = MenuEnvironment::with_image_provider(Rc::new(style.windows.icon_theme()));
    environment.set_window_environment(&style.windows);
    let menu = Menu::new(&environment)?;
    // The popup of the compositor takes the place of the menu's own window.
    menu.toplevel()
        .ok_or("Missing native menu window")?
        .set_child(None)?;
    let provider = CssProvider::new();
    provider.load_from_data(actions::STYLE, STYLE_PRIORITY)?;
    let dress = |widget: &WidgetState| -> Result<()> {
        let context = widget.get_style_context()?;
        let theme = style.windows.style_environment();
        context.set_screen(Some(&style.screen), Some(&theme));
        context.add_css_provider(&provider, STYLE_PRIORITY);
        Ok(())
    };
    dress(&menu.widget())?;
    let mut items = vec![];
    for row in rows {
        let item = item(style, row.look)?;
        let widget = item.widget().clone();
        dress(&widget)?;
        if !row.look.separator {
            widget.get_accessible()?.set_name(Some(&row.look.label));
            widget.set_sensitive(row.enabled)?;
        }
        if row.submenu {
            item.set_submenu(Some(&Menu::new(&environment)?))?;
        }
        if row.selected {
            widget.set_state_flags(WidgetStateFlags::PRELIGHT, false)?;
        }
        menu.shell().append(&item)?;
        items.push(widget);
    }
    Ok((menu, items))
}

fn item(style: &Style, look: &Look) -> Result<MenuItem> {
    if look.separator {
        return Ok(SeparatorMenuItem::new()?.menu_item());
    }
    if let Some(checked) = look.checked {
        let check = CheckMenuItem::new_with_label(&look.label)?;
        check.set_active(checked)?;
        return Ok(check.item().clone());
    }
    let Some(icon) = look.icon.as_deref().filter(|icon| !icon.is_empty()) else {
        return Ok(MenuItem::new_with_label(&look.label)?);
    };
    let item = ImageMenuItem::new_with_label(&look.label)?;
    let picture = if Path::new(icon).is_absolute() {
        Image::new_from_file(icon, Default::default())
    } else {
        Image::new_from_icon_name(
            Some(icon),
            IconSize::MENU,
            Rc::new(style.windows.icon_theme()),
        )
    };
    if let Ok(picture) = picture {
        item.set_image(Some(&picture))?;
        item.set_always_show_image(true)?;
    }
    Ok(item.item())
}

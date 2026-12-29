//! Module: hexface.apps.task_icons
//! Purpose: Give every application in the taskbar its icon.
//! Created: 2026-12-22
//! Architecture: The rules that the window switcher also uses find the icon of an installed
//! application. An X11 window without one shows the icon it carries, which may come after the
//! window; until then a symbol stands for it.

use super::*;
use hex_toolkit::{
    application_icons::ApplicationIcons,
    hex_desktop::window_icons::carried,
    image::{ImageError, ImageIconProvider, ImageIconRequest, ImagePixels},
    panel_tasks::TaskGroup,
};
use std::time::{Duration, Instant};

/// How long a new window may take to show its icon, and how often it is read meanwhile.
const PATIENCE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(1);

/// Draws the icon of an application with the pixels that the output has.
struct ApplicationIcon {
    icons: Rc<RefCell<ApplicationIcons>>,
    class: String,
    own: Option<Arc<ImagePixels>>,
}

impl ImageIconProvider for ApplicationIcon {
    fn load(
        &self,
        request: &ImageIconRequest,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        let edge = request.width.min(request.height);
        let mut icons = self.icons.borrow_mut();
        let look = icons.look(&self.class, edge, || self.own.clone());
        let look = look.map_err(|_| hex_toolkit::ToolkitError::new(hex_toolkit::ErrorDomain::Render, hex_toolkit::ErrorKind::InvalidArgument, "image: invalid source"))?;
        Ok(Some(look.icon))
    }
}

/// The windows whose icon did not come yet.
#[derive(Default)]
pub(super) struct LateIcons {
    windows: Vec<u32>,
    since: Option<Instant>,
    read: Option<Instant>,
}

impl LateIcons {
    /// The picture for a group, which is remembered when its icon is still missing.
    pub(super) fn show(&mut self, app: &App, group: &TaskGroup, size: u32) -> Result<Image> {
        let class = group.application.clone().unwrap_or_default();
        let icons = app.application_icons.clone();
        let mut own = None;
        if icons.borrow_mut().installed(&class, size).is_none()
            && let Some(window) = app.x11_window(group.windows[0])
        {
            own = carried(None, window);
            if own.is_none() {
                self.windows.push(window);
                self.since.get_or_insert_with(Instant::now);
            }
        }
        let image = Image::new_from_icon_name(
            Some("hexface-application"),
            hex_toolkit::icon_set::IconSize::MENU,
            Rc::new(ApplicationIcon { icons, class, own }),
        )?;
        image.set_pixel_size(size as i32)?;
        Ok(image)
    }

    /// Whether it is time to look for the missing icons again.
    pub(super) fn due(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() < PATIENCE)
            && self
                .read
                .or(self.since)
                .is_some_and(|read| read.elapsed() >= RETRY)
    }

    /// Whether a window got its icon since the taskbar was built.
    pub(super) fn arrived(&mut self) -> bool {
        if !self.due() {
            return false;
        }
        self.read = Some(Instant::now());
        self.windows
            .iter()
            .any(|window| carried(None, *window).is_some())
    }
}

impl App {
    /// The X11 window behind a task, if it has one.
    fn x11_window(&self, task: u32) -> Option<u32> {
        if self.display.is_wayland() {
            return self.backend.window_meta(task)?.x11;
        }
        Some(task)
    }
}

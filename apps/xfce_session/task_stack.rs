//! Module: hexface.apps.task_stack
//! Purpose: List the windows of one application above their common button in the taskbar.
//! Created: 2026-12-23
//! Architecture: A sheet of glass beside the panel, like those of the bell and the speaker. A
//! row shows the title of a window and, unless the task settings turn that off, the picture
//! that the window switcher has of it. A stripe marks the row under the pointer; without
//! pictures each row has a faint one. The taskbar closes the sheet when the windows change.
use super::{
    start_menu::{Sheet, back_with_card, beside_panel},
    task_icons::LateIcons,
    *,
};
use crate::session_host::window_kit::{POPUP_MAX_HEIGHT, align, class, margins};
use hex_toolkit::{
    ScrolledWindow,
    color::RgbProfile,
    desktop_shell::DesktopTask,
    geometry::{PixelDimensions, PixelRect},
    image::ImagePixels,
    panel_tasks::{TaskGroup, TaskIntent},
    scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy},
    surface::CpuSurface,
    text_layout::TextEllipsizeMode,
    widget::LabelWrapMode,
    widget_layout::WidgetAlignment,
    window_pictures,
};
use hexface_wm::title_bar::corner_coverage;
use std::rc::Weak;

const PAD: i16 = 10;
const GAP: i16 = 4;
/// The space between the parts of a row.
const ROW_GAP: i16 = 12;
/// The space around the contents of a row, with a picture and without one.
const ROW_PAD: [i16; 2] = [8, 10];
const WIDTHS: [i32; 2] = [330, 260];
const STRIPE: i32 = 4;
/// The height of the stripe of a row without a picture.
const SHORT_STRIPE: i32 = 22;
const PICTURE: [i32; 2] = [136, 82];
const PICTURE_RADIUS: i64 = 7;
/// The icon for a window without a picture.
const ICON: u32 = 40;
const TITLE_LINES: i32 = 2;
/// The style of the button while its list is open.
const OPEN: &str = "task-open";

/// The button of the taskbar and its place.
pub(super) struct Origin {
    pub(super) button: Button,
    pub(super) placement: PanelPlacement,
    pub(super) edge: PanelEdge,
    pub(super) bounds: Option<PixelRect>,
}

pub(super) struct Stack {
    app: Weak<App>,
    sheet: Sheet,
    origin: Origin,
    windows: Vec<u32>,
}

impl Drop for Stack {
    fn drop(&mut self) {
        if let Ok(style) = self.origin.button.widget().get_style_context() {
            let _ = style.remove_class(OPEN);
        }
    }
}

/// Rounds the corners of a picture.
fn rounded(mut picture: CpuSurface, radius: u32) -> Result<CpuSurface> {
    let (width, height) = (picture.dimensions().width(), picture.dimensions().height());
    for (y, row) in (0..).zip(corner_coverage(radius.min(width / 2).min(height / 2))) {
        for (x, cover) in (0..).zip(row) {
            for (x, y) in [x, width - 1 - x]
                .into_iter()
                .flat_map(|x| [(x, y), (x, height - 1 - y)])
            {
                let mut pixel = picture.pixel(x, y).ok_or("Picture without corners")?;
                pixel.alpha = (f64::from(pixel.alpha) * cover).round() as u8;
                picture.set_pixel(x, y, pixel)?;
            }
        }
    }
    Ok(picture)
}

fn thumbnail(picture: CpuSurface, scale: hex_toolkit::ScaleFactor) -> Result<Image> {
    let size = picture.dimensions();
    let [raw_w, raw_h] = [size.width(), size.height()].map(|edge| scale.unscale_edge(edge.into()));
    let [width, height] = [raw_w?.max(1) as u32, raw_h?.max(1) as u32];
    let picture = rounded(picture, scale.snap_edge(PICTURE_RADIUS)? as u32)?;
    let pixels = Arc::new(ImagePixels::new(picture, RgbProfile::Srgb));
    Ok(Image::new_from_scaled_pixels(
        pixels,
        PixelDimensions::new(width, height)?,
    )?)
}

/// A picture in the middle of its place, or the icon of the application on a card.
fn picture(
    app: &App,
    group: &TaskGroup,
    picture: Option<CpuSurface>,
    scale: hex_toolkit::ScaleFactor,
) -> Result<WidgetBox> {
    let place = WidgetBox::new(BoxOrientation::Vertical, 0);
    let widget = place.widget();
    widget.set_size_request(PICTURE[0], PICTURE[1]);
    let image = match picture {
        Some(picture) => thumbnail(picture, scale)?,
        None => {
            back_with_card(&widget)?;
            LateIcons::default().show(app, group, ICON)?
        }
    };
    align(&image.widget(), WidgetAlignment::Center)?;
    place.pack_start(OwnedWidget::new(image), true, true, 0)?;
    Ok(place)
}

impl Stack {
    /// Shows the windows of a group. Those that are gone meanwhile are left out.
    pub(super) fn open(
        app: &Rc<App>,
        home: &str,
        group: &TaskGroup,
        snapshot: &DesktopSnapshot,
        thumbnails: bool,
        origin: Origin,
    ) -> Result<Rc<Self>> {
        let find = |id: &u32| snapshot.tasks.iter().find(|task| task.window == *id);
        let tasks: Vec<_> = group.windows.iter().filter_map(find).collect();
        let kind = usize::from(!thumbnails);
        let scale = origin.placement.scale;
        let mut pictures = BTreeMap::new();
        if thumbnails {
            let edge = |edge: i32| scale.snap_edge(edge.into()).map(|edge| edge as u32);
            let most = [edge(PICTURE[0])?, edge(PICTURE[1])?];
            let wayland = app.display.is_wayland();
            match window_pictures::take(&group.windows, most, wayland) {
                Ok(taken) => pictures = taken,
                Err(error) => eprintln!("Window pictures unavailable: {error}"),
            }
        }
        let title = group.application.as_deref().unwrap_or_default();
        let sheet = Sheet::new(app, title, &origin.placement)?;
        sheet.window.widget().set_name(Some("task-stack"))?;
        let list = WidgetBox::new(BoxOrientation::Vertical, GAP);
        for surface in ["start-surface", "notification-center", "task-stack"] {
            class(&list.widget(), surface)?;
        }
        if !thumbnails {
            class(&list.widget(), "stack-plain")?;
        }
        let scroll = ScrolledWindow::new()?;
        scroll.set_policies(ScrolledWindowPolicies {
            horizontal: ScrolledWindowPolicy::Never,
            vertical: ScrolledWindowPolicy::Automatic,
        })?;
        scroll.set_child(Some(OwnedWidget::new(list.clone())))?;
        class(&scroll.widget(), "notification-center")?;
        if let Some(viewport) = scroll.viewport() {
            sheet.show_through(&viewport.widget())?;
        }
        // Its own window must not reach the round corners of the glass.
        scroll.widget().set_margins(margins([PAD; 4]));
        sheet
            .window
            .set_child(Some(&OwnedWidget::new(scroll.clone())))?;
        let this = Rc::new(Self {
            app: Rc::downgrade(app),
            sheet,
            origin,
            windows: group.windows.clone(),
        });
        for task in tasks {
            let shown = match thumbnails {
                true => Some(picture(app, group, pictures.remove(&task.window), scale)?),
                false => None,
            };
            let row = this.row(home, task, snapshot, shown, kind)?;
            list.pack_start(OwnedWidget::new(row), false, true, 0)?;
        }
        this.watch_window()?;
        // Showing all of the scrolled window would show its unused scroll bars.
        list.widget().show_all()?;
        scroll.widget().show()?;
        let edges = i32::from(2 * PAD);
        let inner = WIDTHS[kind] - edges;
        let height = list.widget().get_preferred_height_for_width(inner)?.natural;
        let size = (WIDTHS[kind], (height + edges).min(POPUP_MAX_HEIGHT));
        let Origin {
            button,
            placement,
            edge,
            bounds,
        } = &this.origin;
        let place = beside_panel(placement, *edge, *bounds, size)?;
        this.sheet
            .place(app, place.ok_or("No room for the windows")?)?;
        class(&button.widget(), OPEN)?;
        this.sheet.show(app)?;
        // The first row would look chosen before any key is pressed.
        this.sheet.window.set_focus(None)?;
        Ok(this)
    }

    fn row(
        self: &Rc<Self>,
        home: &str,
        task: &DesktopTask,
        snapshot: &DesktopSnapshot,
        picture: Option<WidgetBox>,
        kind: usize,
    ) -> Result<Button> {
        let content = WidgetBox::new(BoxOrientation::Horizontal, ROW_GAP);
        let pad = ROW_PAD[kind];
        let widget = content.widget();
        widget.set_margins(margins([pad / 2, pad, pad, pad]));
        // A button puts a narrower child in its middle.
        widget.set_size_request(WIDTHS[kind] - i32::from(2 * PAD + pad / 2 + pad), -1);
        let stripe = Label::new("");
        class(&stripe.widget(), "stack-stripe")?;
        let height = if picture.is_some() { -1 } else { SHORT_STRIPE };
        stripe.widget().set_size_request(STRIPE, height);
        content.pack_start(OwnedWidget::new(stripe), false, false, 0)?;
        if let Some(picture) = picture {
            content.pack_start(OwnedWidget::new(picture), false, false, 0)?;
        }
        let title = Label::new(&task.title);
        title.set_xalign(0.);
        title.set_ellipsize(TextEllipsizeMode::End)?;
        title.set_line_wrap(true)?;
        title.set_line_wrap_mode(LabelWrapMode::WordCharacter)?;
        title.set_lines(TITLE_LINES);
        title.set_max_width_chars(1);
        content.pack_start(OwnedWidget::new(title), true, true, 0)?;

        let row = Button::new("");
        row.set_child(Some(&OwnedWidget::new(content)))?;
        let widget = row.widget();
        let id = task.window;
        widget.set_name(Some(&format!("stack-window-{id}")))?;
        class(&widget, "stack-row")?;
        if task_active(task, snapshot) {
            class(&widget, "stack-active")?;
        }
        if task.minimized {
            class(&widget, "stack-minimized")?;
        }
        settings_access::name(&widget, &task.title)?;
        widget.set_focus_on_click(false)?;
        let (weak, home) = (Rc::downgrade(self), home.to_owned());
        row.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && let Some(app) = this.app.upgrade()
            {
                this.close();
                let intent = TaskIntent::Explicit(DesktopTaskAction::Activate);
                app.report(app.perform_task_for(&home, id, intent));
            }
        })?;
        Ok(row)
    }

    fn watch_window(self: &Rc<Self>) -> Result<()> {
        let weak = Rc::downgrade(self);
        self.sheet.watch_dismiss(false, move || {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        })
    }

    pub(super) fn close(&self) {
        if let Some(app) = self.app.upgrade() {
            self.sheet.close(&app);
        }
    }

    pub(super) fn closed(&self) -> bool {
        closed_window(&self.sheet.window)
    }

    /// Whether these still are the windows of a group in the taskbar.
    pub(super) fn current(&self, groups: &[TaskGroup]) -> bool {
        groups.iter().any(|group| group.windows == self.windows)
    }
}

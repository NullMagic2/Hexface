//! Module: hexface.notifications.gauge
//! Purpose: Show a level, such as the brightness, on the screen for a moment.
//! Created: 2026-12-22
//! Architecture: The service puts one gauge at a time in the display slot and takes it away. The
//! window here serves X11, the overlay in the wayland module serves Wayland. Both use the same
//! sizes, colours, icon and progress bar. Neither takes the focus or the pointer.
use super::*;
use hex_toolkit::{
    Image, ProgressBar, ScaleFactor,
    css::CssProvider,
    density_resources::{file_asset_with_options, physical_edge},
    desktop_ui::OutputViewport,
    gdk_window::GdkWindowTypeHint,
    geometry::{PixelDimensions, PixelRect},
    icon_theme::IconTheme,
    image::ImagePixels,
    png::PngDecodeOptions,
    widget_layout::{WidgetAlignment, WidgetLayoutAxis, WidgetMargins},
};
use std::sync::Arc;

pub(super) const WIDTH: u32 = 340;
pub(super) const HEIGHT: u32 = 64;
/// The distance to the edges of the work area.
pub(super) const GAP: u32 = 8;
pub(super) const PAD: u32 = 12;
pub(super) const ICON: u32 = 40;
#[cfg(hextk_wayland_overlay)]
pub(super) const BACKGROUND: u32 = 0xf8fafc;
const STYLE: &str = "#notification-gauge { background-color: @surface_popup; }
#notification-progress trough { background-color: @surface_inset; min-height: 12px; border-radius: 6px; }
#notification-progress trough progress { background-color: @accent; min-height: 12px; border-radius: 6px; }";
const DEFAULT_TIME: Duration = Duration::from_millis(2000);
/// No program keeps a gauge on the screen for longer.
const LONGEST_TIME: Duration = Duration::from_secs(10);
const MAX_ICON_BYTES: usize = 16 * 1024 * 1024;

/// When a gauge with this timeout of Notify goes away.
pub(super) fn end(timeout: i32) -> Instant {
    let time = match u64::try_from(timeout) {
        Ok(milliseconds @ 1..) => Duration::from_millis(milliseconds).min(LONGEST_TIME),
        _ => DEFAULT_TIME,
    };
    Instant::now() + time
}

/// The picture for the name or the file that the program gave.
pub(super) fn icon(theme: &IconTheme, name: &str, scale: ScaleFactor) -> Option<Arc<ImagePixels>> {
    let path = if std::path::Path::new(name).is_absolute() {
        PathBuf::from(name)
    } else if let Some(path) = hex_toolkit::uri_launcher::file_uri_path(name) {
        path
    } else {
        let edge = physical_edge(ICON, scale).ok()?;
        let icon = theme.lookup_icon(name, edge, Default::default()).ok()??;
        icon.get_filename()?
    };
    let options = PngDecodeOptions {
        max_decoded_bytes: MAX_ICON_BYTES,
        ..PngDecodeOptions::pixbuf()
    };
    let asset = file_asset_with_options(&path, ICON, scale, options).ok()?;
    Some(asset.0)
}

pub(super) fn bar(gauge: &Gauge) -> Result<ProgressBar> {
    let bar = ProgressBar::new();
    bar.widget().set_name(Some("notification-progress"))?;
    style(&bar.widget())?;
    set(&bar, gauge)?;
    Ok(bar)
}

fn style(widget: &hex_toolkit::widget::WidgetState) -> Result<()> {
    let provider = CssProvider::new();
    provider.load_from_data(STYLE, STYLE_PRIORITY + 1)?;
    widget
        .get_style_context()?
        .add_css_provider(&provider, STYLE_PRIORITY + 1);
    Ok(())
}

fn set(bar: &ProgressBar, gauge: &Gauge) -> Result<()> {
    let percent = gauge.value.clamp(0, 100);
    bar.set_fraction(f64::from(percent) / 100.);
    let name = format!("{} {percent}%", gauge.name);
    bar.widget().get_accessible()?.set_name(Some(&name));
    Ok(())
}

/// The gauge on an X11 display.
pub(super) struct Shown {
    pub gauge: Gauge,
    window: Window,
    bar: ProgressBar,
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

impl Shown {
    pub fn new(app: &App, gauge: Gauge) -> Result<Self> {
        let (home, scale) = place(app)?;
        let window = Window::with_environment(&app.runtime.window_environment())?;
        let title = format!("Notification {} — {DESKTOP_SESSION_NAME}", gauge.id);
        window.set_title(Some(&title))?;
        window.widget().set_name(Some("notification-gauge"))?;
        style(&window.widget())?;
        window.request_decorated(false)?;
        window.set_accept_focus(false);
        window.set_default_size(WIDTH as i32, HEIGHT as i32);
        let bar = bar(&gauge)?;
        let shown = Self { gauge, window, bar };
        shown.fill(app, scale)?;
        shown.map(app, home, scale)?;
        Ok(shown)
    }

    fn fill(&self, app: &App, scale: ScaleFactor) -> Result<()> {
        let content = WidgetBox::new(BoxOrientation::Horizontal, PAD as i16);
        let pad = PAD as i16;
        content.widget().set_margins(WidgetMargins {
            left: pad,
            right: pad,
            top: pad,
            bottom: pad,
        });
        let theme = app.runtime.window_environment().icon_theme();
        if let Some(pixels) = icon(&theme, &self.gauge.icon, scale) {
            let size = PixelDimensions::new(ICON, ICON)?;
            let image = Image::new_from_scaled_pixels(pixels, size)?;
            add(&content, OwnedWidget::new(image), false)?;
        }
        let widget = self.bar.widget();
        widget.set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Center);
        add(&content, OwnedWidget::new(self.bar.clone()), true)?;
        self.window.set_child(Some(&OwnedWidget::new(content)))?;
        Ok(())
    }

    fn map(&self, app: &App, home: PixelRect, scale: ScaleFactor) -> Result<()> {
        let widget = self.window.widget();
        widget.realize()?;
        let native = widget.get_window().ok_or("gauge realization failed")?;
        native.set_scale_factor(scale)?;
        let context = app.runtime.context();
        context.wait_future(
            async {
                native
                    .set_type_hint(GdkWindowTypeHint::Notification)
                    .await?;
                native.set_focus_on_map(false).await?;
                native.set_skip_taskbar_hint(true).await?;
                native.set_skip_pager_hint(true).await
            },
            NATIVE_TIMEOUT,
        )??;
        widget.show_all()?;
        // Clicks go to the window below. Without the shape extension they are only lost.
        let _ = context.wait_future(
            native.input_shape_combine_region(Some(&[]), 0., 0.),
            NATIVE_TIMEOUT,
        )?;
        let adapter = self.window.native_adapter().ok_or("gauge has no adapter")?;
        context.wait_future(adapter.set_physical_bounds(Some(home)), NATIVE_TIMEOUT)??;
        Ok(())
    }

    /// Show another level in the same window. False if it needs a new one.
    pub fn change(&mut self, gauge: &Gauge) -> Result<bool> {
        let same = self.gauge.id == gauge.id && self.gauge.icon == gauge.icon;
        if same && self.gauge != *gauge {
            set(&self.bar, gauge)?;
            self.gauge = gauge.clone();
        }
        Ok(same)
    }
}

/// The corner of the monitor with the pointer.
fn place(app: &App) -> Result<(PixelRect, ScaleFactor)> {
    let pointer = app
        .runtime
        .context()
        .wait_future(app.display.get_native_pointer(), NATIVE_TIMEOUT)??;
    let (x, y) = (i64::from(pointer.root_x), i64::from(pointer.root_y));
    let monitors: Vec<_> = (0..app.display.get_n_monitors())
        .filter_map(|index| Some(app.display.get_monitor(index)?.snapshot()))
        .collect();
    let monitor = monitors
        .iter()
        .find(|monitor| {
            let area = monitor.native_bounds;
            (area.x()..area.right()).contains(&x) && (area.y()..area.bottom()).contains(&y)
        })
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or(monitors.first())
        .ok_or("no monitor for a gauge")?;
    let area = OutputViewport::from_monitor(monitor)?.usable;
    let edge = |length: u32| monitor.scale.snap_edge(length.into());
    let (width, height, gap) = (edge(WIDTH)?, edge(HEIGHT)?, edge(GAP)?);
    let left = area.right() - gap - width;
    let home = PixelRect::new(left, area.y() + gap, width as u32, height as u32)?;
    Ok((home, monitor.scale))
}

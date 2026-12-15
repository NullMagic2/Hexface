//! Module: hexface_core.ui.placement
//! Purpose: Fit desktop dialogs and notification stacks to current exact-scale output workareas.
//! Created: 2026-12-08
//! Architecture: The installed SDK owns window scale, input transforms and popup/IM anchors.
//! This adapter owns physical workarea limits and logical dialog size intent, never scale policy.
use super::accessibility::WidgetAccessibility;
use hextk::gdk_desktop::GdkMonitorSnapshot;
use hextk::window::WeakWindow;
use hextk::{GdkNativeDisplay, PixelRect, ScaleFactor, Window};
use std::io;
const DIALOG_EDGE: i32 = 480;
const FIT_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);
const NATIVE_EDGE_LIMIT: u32 = u16::MAX as u32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputViewport {
    pub name: String,
    pub output: PixelRect,
    pub usable: PixelRect,
    pub scale: ScaleFactor,
}

fn edge(value: f64, scale: ScaleFactor) -> io::Result<i64> {
    let value = value * f64::from(scale.numerator()) / f64::from(scale.denominator());
    if !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
        return Err(io::Error::other("Invalid workarea coordinate"));
    }
    Ok(value.round() as i64)
}

/// Convert logical edges with one exact ratio; endpoint rounding preserves shared seams.
pub fn physical_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: ScaleFactor,
) -> io::Result<PixelRect> {
    if width <= 0.0 || height <= 0.0 {
        return Err(io::Error::other("Empty workarea"));
    }
    let left = edge(x, scale)?;
    let top = edge(y, scale)?;
    PixelRect::new(
        left,
        top,
        u32::try_from(edge(x + width, scale)? - left).map_err(io::Error::other)?,
        u32::try_from(edge(y + height, scale)? - top).map_err(io::Error::other)?,
    )
    .map_err(io::Error::other)
}

impl OutputViewport {
    pub fn from_monitor(monitor: &GdkMonitorSnapshot) -> io::Result<Self> {
        let a = monitor.workarea;
        let usable = physical_rect(a.x, a.y, a.width, a.height, monitor.scale)?
            .intersection(monitor.native_bounds)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| io::Error::other("Output has no usable workarea"))?;
        Ok(Self {
            name: monitor.plug_name.clone(),
            output: monitor.native_bounds,
            usable,
            scale: monitor.scale,
        })
    }

    /// Client and frame are physical root rectangles. Insets remain physical decoration pixels;
    /// a one-pixel client is retained if a pathological frame exceeds the whole workarea.
    pub fn fit_client(
        &self,
        client: PixelRect,
        frame: PixelRect,
        logical: (f64, f64),
        client_scale: ScaleFactor,
    ) -> io::Result<PixelRect> {
        let left = (client.x() - frame.x()).max(0);
        let top = (client.y() - frame.y()).max(0);
        let right = (frame.right() - client.right()).max(0);
        let bottom = (frame.bottom() - client.bottom()).max(0);
        let request = physical_rect(0.0, 0.0, logical.0, logical.1, client_scale)?;
        let width = i64::from(request.width())
            .min((i64::from(self.usable.width()) - left - right).max(1))
            .min(i64::from(NATIVE_EDGE_LIMIT));
        let height = i64::from(request.height())
            .min((i64::from(self.usable.height()) - top - bottom).max(1))
            .min(i64::from(NATIVE_EDGE_LIMIT));
        let x = client.x().clamp(
            self.usable.x() + left,
            (self.usable.right() - right - width).max(self.usable.x() + left),
        );
        let y = client.y().clamp(
            self.usable.y() + top,
            (self.usable.bottom() - bottom - height).max(self.usable.y() + top),
        );
        PixelRect::new(x, y, width as u32, height as u32).map_err(io::Error::other)
    }

    /// All margins and row offsets start in logical units and are converted once. None means
    /// there is no complete row left; the caller hides that bubble rather than covering a panel.
    pub fn notification(
        &self,
        logical_size: (u32, u32),
        row: u32,
        gap: u32,
    ) -> io::Result<Option<PixelRect>> {
        let gap = self
            .scale
            .snap_edge(i64::from(gap))
            .map_err(io::Error::other)?
            .max(0);
        let row = self
            .scale
            .snap_edge(i64::from(row))
            .map_err(io::Error::other)?
            .max(0);
        let requested = self
            .scale
            .snap_rect(
                PixelRect::new(0, 0, logical_size.0, logical_size.1).map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
        let width =
            i64::from(requested.width()).min((i64::from(self.usable.width()) - gap * 2).max(1));
        let height =
            i64::from(requested.height()).min((i64::from(self.usable.height()) - gap * 2).max(1));
        let top = self.usable.y() + gap + row;
        if top + height > self.usable.bottom() - gap {
            return Ok(None);
        }
        Ok(Some(
            PixelRect::new(
                (self.usable.right() - gap - width).max(self.usable.x()),
                top,
                width as u32,
                height as u32,
            )
            .map_err(io::Error::other)?,
        ))
    }
}

pub fn select_output<'a>(
    outputs: &'a [OutputViewport],
    client: PixelRect,
) -> Option<&'a OutputViewport> {
    outputs.iter().max_by_key(|o| {
        let overlap = client
            .intersection(o.output)
            .map_or(0, |r| u64::from(r.width()) * u64::from(r.height()));
        let x = client.x().clamp(o.output.x(), o.output.right());
        let y = client.y().clamp(o.output.y(), o.output.bottom());
        (
            overlap,
            std::cmp::Reverse(
                client
                    .x()
                    .abs_diff(x)
                    .saturating_add(client.y().abs_diff(y)),
            ),
        )
    })
}

pub fn fit_initial(
    window: &Window,
    display: &GdkNativeDisplay,
) -> Result<(), Box<dyn std::error::Error>> {
    let monitor = display
        .get_primary_monitor()
        .ok_or("No display output")?
        .snapshot();
    let viewport = OutputViewport::from_monitor(&monitor)?;
    let width = viewport
        .scale
        .unscale_edge(i64::from(viewport.usable.width()))?
        .clamp(1, i64::from(DIALOG_EDGE));
    let height = viewport
        .scale
        .unscale_edge(i64::from(viewport.usable.height()))?
        .clamp(1, i64::from(DIALOG_EDGE));
    window.set_default_size(width as i32, height as i32)?;
    Ok(())
}

pub struct DialogFollower {
    window: WeakWindow,
    display: GdkNativeDisplay,
    desired: (f64, f64),
    last: Option<(PixelRect, ScaleFactor)>,
    settling: Option<std::time::Instant>,
    observed_window: Option<(hextk::GdkWindow, hextk::HandlerId, hextk::HandlerId)>,
    scale_epoch: std::rc::Rc<std::cell::Cell<u64>>,
    last_scale_epoch: u64,
    geometry_epoch: std::rc::Rc<std::cell::Cell<u64>>,
}

impl DialogFollower {
    pub fn new(window: &Window, display: &GdkNativeDisplay) -> Self {
        let size = window.default_size();
        let mut follower = Self {
            window: window.downgrade(),
            display: display.clone(),
            desired: (f64::from(size.width), f64::from(size.height)),
            last: None,
            settling: None,
            observed_window: None,
            scale_epoch: std::rc::Rc::new(std::cell::Cell::new(0)),
            last_scale_epoch: 0,
            geometry_epoch: std::rc::Rc::new(std::cell::Cell::new(0)),
        };
        if let Some(native) = window.widget().get_window() {
            follower.observe_window(native);
        }
        follower
    }

    fn observe_window(&mut self, native: hextk::GdkWindow) {
        if self
            .observed_window
            .as_ref()
            .is_none_or(|(old, _, _)| old.native_window() != native.native_window())
        {
            if let Some((old, handler, scale_handler)) = self.observed_window.take() {
                old.disconnect_event(handler);
                old.disconnect_scale_changed(scale_handler);
            }
            let epoch = self.geometry_epoch.clone();
            let observations = std::cell::RefCell::new([None, None]);
            let handler = native.connect_event(move |event| {
                let changed = match &event.kind {
                    hextk::x11::X11EventKind::Configure {
                        geometry,
                        border_width,
                        ..
                    } => {
                        let current = Some((*geometry, *border_width));
                        let mut observed = observations.borrow_mut();
                        let previous = &mut observed[usize::from(event.synthetic)];
                        let changed = *previous != current;
                        *previous = current;
                        changed
                    }
                    hextk::x11::X11EventKind::Reparent { .. } => true,
                    _ => false,
                };
                if changed {
                    epoch.set(epoch.get().wrapping_add(1));
                }
            });
            let scale_epoch = self.scale_epoch.clone();
            let geometry_epoch = self.geometry_epoch.clone();
            let scale_handler = native.connect_scale_changed(move |_| {
                scale_epoch.set(scale_epoch.get().wrapping_add(1));
                geometry_epoch.set(geometry_epoch.get().wrapping_add(1));
            });
            self.observed_window = Some((native, handler, scale_handler));
        }
    }

    pub async fn refresh(&mut self) -> Result<bool, Box<dyn std::error::Error>> {
        let Some(window) = self
            .window
            .upgrade()
            .filter(|w| !w.widget().is_destroyed() && w.widget().get_mapped())
        else {
            return Ok(false);
        };
        if window.is_maximized() || window.is_fullscreen() {
            return Ok(false);
        }
        let Some(native) = window.widget().get_window().filter(|w| !w.is_destroyed()) else {
            return Ok(false);
        };
        self.observe_window(native.clone());
        let observed_epoch = self.geometry_epoch.get();
        let scale_epoch = self.scale_epoch.get();
        let root_scale = native.get_root_scale_factor();
        let origin = native.get_origin().await?;
        let geometry = native.get_geometry().await?.native.geometry;
        let client = PixelRect::new(
            i64::from(origin.native_x),
            i64::from(origin.native_y),
            u32::from(geometry.width),
            u32::from(geometry.height),
        )?;
        let scale = native.get_scale_factor();
        let mut desired = self.desired;
        // A prompt with no explicit default uses its first mapped natural size.
        if desired.0 <= 0.0 {
            desired.0 = scale.physical_to_logical(i64::from(client.width()));
        }
        if desired.1 <= 0.0 {
            desired.1 = scale.physical_to_logical(i64::from(client.height()));
        }
        let mut settling = self.settling;
        if scale_epoch != self.last_scale_epoch {
            settling = Some(std::time::Instant::now() + FIT_SETTLE);
        }
        if let Some((last, old_scale)) = self.last {
            let same_size = (client.width(), client.height()) == (last.width(), last.height());
            // A delayed scale/fit acknowledgement must not become a new user size intent.
            if scale != old_scale {
                settling = Some(std::time::Instant::now() + FIT_SETTLE);
            } else if same_size && settling.is_some_and(|until| std::time::Instant::now() >= until)
            {
                settling = None;
            } else if !same_size && settling.is_none() {
                desired = (
                    scale.physical_to_logical(i64::from(client.width())),
                    scale.physical_to_logical(i64::from(client.height())),
                );
            }
        }
        let outputs = (0..self.display.get_n_monitors())
            .filter_map(|i| self.display.get_monitor(i))
            .filter_map(|m| OutputViewport::from_monitor(&m.snapshot()).ok())
            .collect::<Vec<_>>();
        let Some(output) = select_output(&outputs, client) else {
            return Ok(false);
        };
        let outer = native.get_frame_extents().await?;
        let frame = physical_rect(outer.x, outer.y, outer.width, outer.height, root_scale)?;
        let current_origin = native.get_origin().await?;
        let current_geometry = native.get_geometry().await?.native.geometry;
        // Native queries pump events; reject a superseded binding/output before applying a fit.
        let current_output = (0..self.display.get_n_monitors())
            .filter_map(|i| self.display.get_monitor(i))
            .map(|m| m.snapshot())
            .find(|m| m.plug_name == output.name)
            .and_then(|m| OutputViewport::from_monitor(&m).ok());
        if current_output.as_ref() != Some(output)
            || (current_origin.native_x, current_origin.native_y)
                != (origin.native_x, origin.native_y)
            || current_geometry != geometry
            || native.get_root_scale_factor() != root_scale
            || self.geometry_epoch.get() != observed_epoch
            || native.is_destroyed()
            || native.get_scale_factor() != scale
            || !window
                .widget()
                .get_window()
                .is_some_and(|w| !w.is_destroyed() && w.native_window() == native.native_window())
        {
            return Ok(false);
        }
        let target = output.fit_client(client, frame, desired, scale)?;
        if target != client {
            let adapter = window
                .native_adapter()
                .ok_or("Dialog lost native adapter")?;
            if (target.width(), target.height()) != (client.width(), client.height()) {
                adapter
                    .resize(
                        scale.physical_to_logical(i64::from(target.width())),
                        scale.physical_to_logical(i64::from(target.height())),
                    )
                    .await?;
            }
            if (target.x(), target.y()) != (client.x(), client.y()) {
                // Native moves use root coordinates, independently of the client's backing scale.
                let root = native.get_root_scale_factor();
                adapter
                    .move_window(
                        root.physical_to_logical(target.x()),
                        root.physical_to_logical(target.y()),
                    )
                    .await?;
            }
            window.widget().queue_draw()?;
            settling = Some(std::time::Instant::now() + FIT_SETTLE);
        }
        self.last_scale_epoch = scale_epoch;
        self.desired = desired;
        self.settling = settling;
        self.last = Some((target, scale));
        Ok(target != client)
    }
}

impl Drop for DialogFollower {
    fn drop(&mut self) {
        if let Some((window, handler, scale_handler)) = self.observed_window.take() {
            window.disconnect_event(handler);
            window.disconnect_scale_changed(scale_handler);
        }
    }
}

/// Publish both directions explicitly so a screen reader can navigate
/// from the visible label to the entry even without mnemonic support.
pub fn label_control(
    label: &hextk::Label,
    control: &hextk::widget::WidgetState,
) -> super::Result<()> {
    use super::accessibility::AccessibleRelationType::{LabelFor, LabelledBy};
    label.set_mnemonic_widget(Some(control))?;
    let a = label.widget().desktop_accessible()?;
    a.set_name(Some(&label.text()));
    let b = control.desktop_accessible()?;
    a.add_relationship(LabelFor, &b);
    b.add_relationship(LabelledBy, &a);
    if b.explicit_name().is_none() {
        b.set_name(Some(&label.text()));
    }
    Ok(())
}

const FIT_INTERVAL_MS: u64 = 250;
const FIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

// Fitting never waits inside the keyboard/navigation timer. The job owns its follower until
// completion or deadline and rechecks the native binding before applying any geometry.
async fn bounded_fit(
    context: &hextk::MainContext,
    follower: &mut DialogFollower,
) -> super::Result<()> {
    use std::future::Future;
    use std::task::Poll;
    let mut work = std::pin::pin!(follower.refresh());
    let mut deadline = std::pin::pin!(context.deadline(std::time::Instant::now() + FIT_TIMEOUT));
    std::future::poll_fn(|cx| {
        if let Poll::Ready(result) = work.as_mut().poll(cx) {
            return Poll::Ready(result.map(|_| ()));
        }
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err("Dialog fitting timed out".into()));
        }
        Poll::Pending
    })
    .await
}

/// Track a mapped window until it is destroyed. Leave color conversion to
/// the compositor so changing output profiles never re-encodes client pixels.
pub fn follow(
    main_loop: &hextk::MainLoop,
    window: &Window,
    display: &GdkNativeDisplay,
    context: &hextk::MainContext,
) -> super::Result<()> {
    super::accessibility::install(main_loop, window)?;
    let fitting = std::rc::Rc::new(std::cell::RefCell::new(Some(DialogFollower::new(
        window, display,
    ))));
    let fit_context = context.clone();
    let fit_window = window.downgrade();
    let fit_task = std::rc::Rc::new(std::cell::Cell::new(None));
    let task_state = fit_task.clone();
    let fit_source = main_loop.timeout_add(FIT_INTERVAL_MS, move || {
        if fit_window.upgrade().is_none_or(|w| {
            w.widget().is_destroyed() || w.widget().get_window().is_some_and(|n| n.is_destroyed())
        }) {
            return false;
        }
        if let Some(mut follower) = fitting.borrow_mut().take() {
            let state = fitting.clone();
            let context = fit_context.clone();
            let task = task_state.clone();
            task_state.set(Some(fit_context.spawn_local(async move {
                let result = bounded_fit(&context, &mut follower).await;
                *state.borrow_mut() = Some(follower);
                task.set(None);
                if let Err(error) = result {
                    eprintln!("Hexface dialog fitting: {error}");
                }
            })));
        }
        true
    })?;
    let cleanup_loop = main_loop.clone();
    let cleanup_context = context.clone();
    window.widget().connect_changed(move |change| {
        if matches!(change, hextk::widget::WidgetChange::Destroyed) {
            cleanup_loop.source_remove(fit_source);
            if let Some(task) = fit_task.take() {
                cleanup_context.cancel(task);
            }
        }
    })?;
    Ok(())
}

/// Show a shared prompt or About window on the application's display.
pub fn present(
    runtime: &hextk::application::ApplicationRuntime,
    window: &Window,
) -> super::Result<()> {
    window.widget().show_all()?;
    if let Some(display) = runtime.display_manager().get_default_display() {
        follow(&runtime.main_loop(), window, &display, &runtime.context())?;
    }
    Ok(())
}

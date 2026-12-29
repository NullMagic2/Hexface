//! Module: hexface.apps.navigation
//! Purpose: Render native workspace pagers and source-backed Show Desktop interactions.
//! Created: 2026-12-07
//! Architecture: Pure navigation policy owns layout/dwell; installed SDK widgets, geometry,
//! EWMH snapshots and X11 workers own effects. Composition profiles persist preferences.

use super::*;
use hex_toolkit::color::RgbProfile;
use hex_toolkit::geometry::{PixelDimensions, PixelRect};
use hex_toolkit::panel_customization::{BuiltinItem, PanelCustomizationStore, PanelItemId};
use hex_toolkit::panel_navigation::*;
use hex_toolkit::widget::{WidgetEventKind, WidgetState};
use hex_toolkit::x11::{X11DesktopOperation as O, X11DesktopResult as R};
use std::collections::VecDeque;
use std::time::Instant;

const MAX_THUMBNAILS: usize = 64;
const CELL_MIN_HEIGHT: i32 = 8;
const MINIATURE_HEIGHT: i32 = 36;
const MINIATURE_ASPECT_NUMERATOR: i32 = 16;
const MINIATURE_ASPECT_DENOMINATOR: i32 = 9;
const CELL_MIN_WIDTH: i32 = 18;
const CELL_MAX_WIDTH: i32 = 96;
const CELL_SPACING: i32 = 5;
use crate::session_host::window_kit::{CONTROL_MASK, MIDDLE_BUTTON, PRIMARY_BUTTON};
const LEFT_MASK: u16 = 1 << 8;
const CYCLE_INTERVAL_MS: u64 = 30;
const MAX_SCROLL_QUEUE: usize = 16;
const STATE_TOGGLE: u32 = 2;
const PAGER_SOURCE: u32 = 2;
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PagerWindow {
    id: u32,
    workspace: Option<u32>,
    bounds: PixelRect,
}

#[derive(Default)]
struct PagerInput {
    queue: VecDeque<bool>,
    cycling: bool,
}

struct PagerMiniature {
    button: Button,
    workspace: u32,
    dimensions: PixelDimensions,
}

#[derive(Default)]
pub(super) struct NavigationView {
    strip: Option<WidgetBox>,
    compact: Rc<Cell<bool>>,
    names: Vec<String>,
    settings: NavigationSettings,
    horizontal: bool,
    row_size: i32,
    miniature_width: i32,
    miniature_scale: hex_toolkit::ScaleFactor,
    buttons: Vec<Button>,
    cells: Vec<PagerCell>,
    drawings: Vec<PagerMiniature>,
    scene: Vec<PagerWindow>,
    color: String,
    active: u32,
    input: Rc<RefCell<PagerInput>>,
    hover: Rc<RefCell<DesktopHover>>,
    started: Option<Instant>,
    show_button: Option<Button>,
    show_active: bool,
    show_size: u32,
    xdnd: Rc<RefCell<Option<hex_toolkit::gdk_drag::WeakGdkDropContext>>>,
    xdnd_seen: Rc<Cell<bool>>,
}

impl NavigationView {
    pub(super) fn status(&self, panel: Option<&Window>) -> serde_json::Value {
        let bounds = |w: &WidgetState| {
            let b = w.allocation();
            let (x, y) = panel
                .and_then(|p| w.translate_coordinates(&p.widget(), 0, 0).ok().flatten())
                .unwrap_or((b.x, b.y));
            vec![x, y, b.width, b.height]
        };
        serde_json::json!({"compact":self.compact.get(),"settings":self.settings.value(),"active":self.active,"cells":self.cells.iter().zip(&self.buttons).map(|(cell,button)|serde_json::json!({"workspace":cell.workspace,"column":cell.column,"row":cell.row,"name":self.names[cell.workspace as usize],"bounds":bounds(button.widget())})).collect::<Vec<_>>(),"thumbnails":self.scene.iter().map(|w|serde_json::json!({"id":w.id,"workspace":w.workspace,"bounds":[w.bounds.x(),w.bounds.y(),w.bounds.width() as i64,w.bounds.height() as i64]})).collect::<Vec<_>>(),"show_desktop":{"active":self.show_active,"hover_owned":self.hover.borrow().owned(),"bounds":self.show_button.as_ref().map(|b|bounds(b.widget()))}})
    }
}

impl App {
    fn navigation_settings(&self, home: &str) -> Result<NavigationSettings> {
        Ok(self
            .customization
            .borrow()
            .store
            .panels
            .get(home)
            .map(|p| p.navigation.clone())
            .unwrap_or_default())
    }

    pub(super) fn observe_pager_windows(&self, snapshot: &DesktopSnapshot) -> Vec<PagerWindow> {
        snapshot
            .tasks
            .iter()
            .filter(|t| !t.minimized)
            .take(MAX_THUMBNAILS)
            .filter_map(|t| {
                self.task_bounds(t.window).ok().map(|bounds| PagerWindow {
                    id: t.window,
                    workspace: t.workspace,
                    bounds,
                })
            })
            .collect()
    }

    fn open_task_view(&self) -> Result<()> {
        if self.display.is_wayland() {
            return Ok(());
        }
        use hex_toolkit::x11::*;
        let root = self.display.get_default_screen().get_root_window();
        self.panel_x11(O::SelectedClientMessage {
            destination: root,
            window: root,
            message_type: self.task_atom(TASK_VIEW_MESSAGE)?,
            payload: [1, 0, 0, 0, 0],
            event_mask: X11EventMask::from_bits(
                X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
            )?,
        })?;
        Ok(())
    }

    fn select_workspace(&self, target: u32) -> Result<()> {
        let snapshot = self
            .runtime
            .context()
            .wait_future(self.backend.snapshot(), NATIVE_TIMEOUT)??;
        if target < (snapshot.workspace_names.len() as u32) && target != snapshot.workspace {
            self.runtime
                .context()
                .wait_future(self.backend.switch_workspace(target), NATIVE_TIMEOUT)??;
        }
        Ok(())
    }

    fn queue_workspace_scroll(
        self: &Rc<Self>,
        home: &str,
        input: &Rc<RefCell<PagerInput>>,
        widget: &WidgetState,
        forward: bool,
    ) -> Result<()> {
        {
            let mut input = input.borrow_mut();
            if input.queue.len() < MAX_SCROLL_QUEUE {
                input.queue.push_back(forward);
            }
            if input.cycling {
                return Ok(());
            }
            input.cycling = true;
        }
        let input = input.clone();
        let weak = Rc::downgrade(self);
        let widget = widget.downgrade();
        let home = home.to_owned();
        self.session_application
            .main_loop()
            .timeout_add(CYCLE_INTERVAL_MS, move || {
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                if widget.upgrade().is_none_or(|w| !w.get_mapped()) {
                    let mut s = input.borrow_mut();
                    s.queue.clear();
                    s.cycling = false;
                    return false;
                }
                let step = input.borrow_mut().queue.pop_front();
                if let Some(step) = step {
                    app.report((|| -> Result<()> {
                        let settings = app.navigation_settings(&home)?;
                        let snapshot = app
                            .runtime
                            .context()
                            .wait_future(app.backend.snapshot(), NATIVE_TIMEOUT)??;
                        if let Some(target) = scroll_target(
                            snapshot.workspace,
                            snapshot.workspace_names.len() as u32,
                            step,
                            &settings,
                        ) {
                            app.select_workspace(target)?;
                        }
                        Ok(())
                    })());
                }
                let more = !input.borrow().queue.is_empty();
                if !more {
                    input.borrow_mut().cycling = false;
                }
                more
            })?;
        Ok(())
    }

    fn show_desktop(&self, showing: bool) -> Result<()> {
        self.runtime
            .context()
            .wait_future(self.backend.show_desktop(showing), NATIVE_TIMEOUT)??;
        Ok(())
    }

    fn toggle_workspace_shading(&self) -> Result<()> {
        use hex_toolkit::x11::*;
        let snapshot = self
            .runtime
            .context()
            .wait_future(self.backend.snapshot(), NATIVE_TIMEOUT)??;
        let state = self.task_atom(b"_NET_WM_STATE")?;
        let shade = self.task_atom_id(b"_NET_WM_STATE_SHADED")?;
        let root = self.display.get_default_screen().get_root_window();
        for task in snapshot
            .tasks
            .iter()
            .filter(|t| t.workspace == Some(snapshot.workspace))
        {
            let result = (|| -> Result<()> {
                let window = match self.panel_x11(O::PeerWindow { id: task.window })? {
                    R::PeerWindow(p) => p,
                    _ => return Ok(()),
                };
                self.panel_x11(O::SelectedClientMessage {
                    destination: root,
                    window,
                    message_type: state,
                    payload: [STATE_TOGGLE, shade, 0, PAGER_SOURCE, 0],
                    event_mask: X11EventMask::from_bits(
                        X11EventMask::SUBSTRUCTURE.bits()
                            | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
                    )?,
                })?;
                Ok(())
            })();
            if let Err(error) = result {
                if self
                    .runtime
                    .context()
                    .wait_future(self.backend.snapshot(), NATIVE_TIMEOUT)??
                    .tasks
                    .iter()
                    .any(|t| t.window == task.window)
                {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

fn connect_pager_scroll(
    app: &Rc<App>,
    widget: &WidgetState,
    home: &str,
    input: Rc<RefCell<PagerInput>>,
) -> Result<()> {
    use hex_toolkit::gdk_event::{GdkEventMask, GdkScrollDirection};
    widget.set_events(
        widget
            .get_events()
            .union(GdkEventMask::SCROLL)
            .union(GdkEventMask::SMOOTH_SCROLL),
    )?;
    let weak = Rc::downgrade(app);
    let home = home.to_owned();
    widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
        let direction = match event.event.get_scroll_direction() {
            Some(GdkScrollDirection::Up | GdkScrollDirection::Left) => Some(false),
            Some(GdkScrollDirection::Down | GdkScrollDirection::Right) => Some(true),
            _ => event.event.get_scroll_deltas().and_then(|d| {
                if d.y != 0.0 {
                    Some(d.y > 0.0)
                } else if d.x != 0.0 {
                    Some(d.x > 0.0)
                } else {
                    None
                }
            }),
        };
        if let (Some(app), Some(forward)) = (weak.upgrade(), direction) {
            app.report(app.queue_workspace_scroll(&home, &input, &event.widget, forward));
        }
        true
    })?;
    Ok(())
}

impl OutputSurfaces {
    pub(super) fn connect_navigation(&mut self, app: &Rc<App>, button: Button) -> Result<()> {
        let pressed_hover = self.navigation.hover.clone();
        let compact = self.navigation.compact.clone();
        button
            .widget()
            .connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
                if event.event.get_button() == Some(SECONDARY_BUTTON) {
                    compact.set(!compact.get());
                    return true;
                }
                if event.event.get_button() == Some(PRIMARY_BUTTON) {
                    pressed_hover.borrow_mut().adopt();
                }
                false
            })?;
        let hover = self.navigation.hover.clone();
        let weak = Rc::downgrade(app);
        button.widget().set_name(Some("panel-show-desktop"))?;
        button.connect_clicked(move |_| {
            hover.borrow_mut().adopt();
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    let s = app
                        .runtime
                        .context()
                        .wait_future(app.backend.snapshot(), NATIVE_TIMEOUT)??;
                    app.show_desktop(!s.showing_desktop)
                })());
            }
        })?;
        // Native grab crossings can emit Leave while the pointer remains inside. The refresh
        // path uses physical root coordinates to retire only an actual hover departure.
        let weak = Rc::downgrade(app);
        button
            .widget()
            .connect_specific_event(WidgetEventKind::ButtonRelease, move |event| {
                if event.event.get_button() != Some(MIDDLE_BUTTON)
                    || event
                        .event
                        .get_state()
                        .is_some_and(|s| s & CONTROL_MASK != 0)
                {
                    return false;
                }
                if let Some(app) = weak.upgrade() {
                    app.report(app.toggle_workspace_shading());
                }
                true
            })?;
        use hex_toolkit::widget::WidgetDragDefaults;
        button.widget().drag_dest_set(
            WidgetDragDefaults::new(0)?,
            None,
            hex_toolkit::gdk_drag::GdkDragActions::new([]),
        )?;
        button.widget().drag_dest_set_track_motion(true)?;
        let drag = self.navigation.xdnd.clone();
        let seen = self.navigation.xdnd_seen.clone();
        button.widget().connect_drag_motion(false, move |event| {
            let c = &event.context;
            if c.source_widget().is_none() {
                if let hex_toolkit::widget::WidgetDragDataContext::Destination(context) = c {
                    *drag.borrow_mut() = Some(context.downgrade());
                }
                seen.set(true);
            }
            true
        })?;
        let drag = self.navigation.xdnd.clone();
        let hover = self.navigation.hover.clone();
        let weak = Rc::downgrade(app);
        button.widget().connect_drag_leave(false, move |_| {
            drag.borrow_mut().take();
            let effect = hover.borrow_mut().leave();
            if let (Some(app), Some(showing)) = (weak.upgrade(), effect) {
                app.report(app.show_desktop(showing));
            }
        })?;
        self.navigation.show_button = Some(button);
        Ok(())
    }

    pub(super) fn refresh_navigation(
        &mut self,
        app: &Rc<App>,
        snapshot: &DesktopSnapshot,
        windows: &[PagerWindow],
        _monitors: &[GdkMonitorSnapshot],
        pointer: Option<(i64, i64, u16)>,
    ) -> Result<()> {
        let Some(panel) = self.panel.as_ref() else {
            return Ok(());
        };
        let settings = app.navigation_settings(&self.panel_key)?;
        let horizontal = self.layout.as_ref().is_none_or(|l| l.mode.horizontal());
        let size = app.panel_layout_for(&self.panel_key);
        let span = app
            .customization
            .borrow()
            .store
            .panels
            .get(&self.panel_key)
            .and_then(|p| {
                p.items.iter().find(|i| {
                    i.id == hex_toolkit::panel_customization::PanelItemId::Builtin(
                        hex_toolkit::panel_customization::BuiltinItem::Workspaces,
                    )
                })
            })
            .map_or(1, |i| i.packing.row_span);
        let span = if span == 0 {
            size.rows
        } else {
            span.clamp(1, size.rows)
        };
        let row_size = self.panel_height.saturating_mul(span as i32);
        let count = (snapshot.workspace_names.len() as u32).max(1);
        let rows = settings.rows.clamp(1, count);
        let cell_height = row_size / rows as i32;
        let height = ((cell_height * MINIATURE_HEIGHT + PANEL_ART_HEIGHT / 2) / PANEL_ART_HEIGHT)
            .max(CELL_MIN_HEIGHT);
        let mut width = (height * MINIATURE_ASPECT_NUMERATOR / MINIATURE_ASPECT_DENOMINATOR)
            .clamp(CELL_MIN_WIDTH, CELL_MAX_WIDTH);
        let show_size = self.action_icon_size(25);
        let view = &mut self.navigation;
        // Measure the rest of the panel independently of the previous preview
        // size so the strip can grow again when the output or scale changes.
        if settings.miniature
            && !view.compact.get()
            && let (Some(p), Some(strip)) = (&self.placement, &view.strip)
        {
            let (axis, pixels) = if horizontal {
                (hex_toolkit::WidgetLayoutAxis::Horizontal, p.bounds.width())
            } else {
                (hex_toolkit::WidgetLayoutAxis::Vertical, p.bounds.height())
            };
            let length = p.scale.unscale_edge(i64::from(pixels))?;
            let other = self.panel_grid.widget().preferred_axis(axis, -1)?.minimum
                - strip.widget().preferred_axis(axis, -1)?.minimum;
            let cells = i64::from(count.div_ceil(rows));
            let reserve = if size.rows == 1 && self.task_viewport.widget().is_visible() {
                self.task_view.first_task_space()
            } else {
                0
            };
            let inset = if horizontal { i64::from(PANEL_START_INSET) } else { 0 };
            let budget =
                (length - i64::from(other) - reserve - inset) / cells - i64::from(CELL_SPACING);
            width = budget.clamp(i64::from(CELL_MIN_WIDTH), i64::from(width)) as i32;
        }
        let height = height.min(
            (width * MINIATURE_ASPECT_DENOMINATOR + MINIATURE_ASPECT_NUMERATOR / 2)
                / MINIATURE_ASPECT_NUMERATOR,
        );
        let rebuild = view.names != snapshot.workspace_names
            || view.settings != settings
            || view.horizontal != horizontal
            || view.row_size != row_size
            || view.miniature_width != width;
        if rebuild {
            clear(&self.workspace_box)?;
            view.buttons.clear();
            add(
                &self.workspace_box,
                OwnedWidget::new(divider(horizontal)?),
                false,
            )?;
            view.drawings.clear();
            view.cells = pager_cells(
                snapshot.workspace_names.len() as u32,
                settings.rows,
                horizontal,
            );
            // Share one drawing surface across the strip. Separate native
            // windows for adjacent cells can lose their images on resize.
            let (across, along) = if horizontal {
                (BoxOrientation::Vertical, BoxOrientation::Horizontal)
            } else {
                (BoxOrientation::Horizontal, BoxOrientation::Vertical)
            };
            let strip = WidgetBox::new(across, CELL_SPACING as i16);
            let mut lines = Vec::new();
            for cell in &view.cells {
                let name = &snapshot.workspace_names[cell.workspace as usize];
                let text = if settings.numbering {
                    (cell.workspace + 1).to_string()
                } else {
                    name.clone()
                };
                let button = Button::new(if settings.miniature {
                    String::new()
                } else {
                    text
                });
                button
                    .widget()
                    .set_name(Some(&format!("pager-workspace-{}", cell.workspace)))?;
                button.widget().set_tooltip_text(Some(&format!(
                    "{} · {name} · Right-click for Task View",
                    cell.workspace + 1
                )))?;
                button
                    .widget()
                    .get_style_context()?
                    .add_class("hextk-pager-cell")?;
                let weak = Rc::downgrade(app);
                button.widget().connect_specific_event(
                    WidgetEventKind::ButtonPress,
                    move |event| {
                        if event.event.get_button() != Some(SECONDARY_BUTTON) {
                            return false;
                        }
                        if let Some(app) = weak.upgrade() {
                            app.report(app.open_task_view());
                        }
                        true
                    },
                )?;
                let target = cell.workspace;
                let weak = Rc::downgrade(app);
                button.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.select_workspace(target));
                    }
                })?;
                connect_pager_scroll(app, button.widget(), &self.panel_key, view.input.clone())?;
                if settings.miniature {
                    let dimensions = PixelDimensions::new(
                        if horizontal { width } else { height } as u32,
                        if horizontal { height } else { width } as u32,
                    )?;
                    view.drawings.push(PagerMiniature {
                        button: button.clone(),
                        workspace: target,
                        dimensions,
                    });
                }
                let line = if horizontal { cell.row } else { cell.column } as usize;
                if line == lines.len() {
                    let row = WidgetBox::new(along, CELL_SPACING as i16);
                    // Share excess thickness equally and center each row.
                    strip.pack_start(OwnedWidget::new(row.clone()), true, false, 0)?;
                    lines.push(row);
                }
                add(&lines[line], OwnedWidget::new(button.clone()), false)?;
                view.buttons.push(button);
            }
            strip.widget().show_all()?;
            add(&self.workspace_box, OwnedWidget::new(strip.clone()), false)?;
            view.strip = Some(strip);
            add(
                &self.workspace_box,
                OwnedWidget::new(divider(horizontal)?),
                false,
            )?;
            view.names = snapshot.workspace_names.clone();
            view.horizontal = horizontal;
            view.row_size = row_size;
            view.miniature_width = width;
        }
        if let Some(strip) = &view.strip {
            window_kit::set_shown(&strip.widget(), !view.compact.get())?;
        }
        let old_active = view.active;
        let active_changed = old_active != snapshot.workspace;
        view.active = snapshot.workspace;
        let color = app
            .preferences
            .borrow()
            .as_ref()
            .map(|p| p.desktop_color.clone())
            .unwrap_or_else(|| "#253b53".into());
        let scale = self.placement.as_ref().map(|p| p.scale).unwrap_or_default();
        let changed = view.color != color || view.miniature_scale != scale;
        view.miniature_scale = scale;
        view.color = color;
        if view.scene != windows {
            view.scene = windows.to_vec();
        }
        for (cell, button) in view.cells.iter().zip(&view.buttons) {
            let active = !settings.miniature && cell.workspace == snapshot.workspace;
            window_kit::set_class(button.widget(), "hextk-task-active", active)?;
            if !settings.miniature && (rebuild || active_changed || changed) {
                button.widget().queue_draw()?;
            }
        }
        if !view.drawings.is_empty() && (rebuild || active_changed || changed) {
            let mut cached_wallpaper = None;
            let scale_f32 = scale.numerator() as f32 / scale.denominator() as f32;
            for miniature in &view.drawings {
                if !rebuild
                    && !changed
                    && miniature.workspace != old_active
                    && miniature.workspace != snapshot.workspace
                {
                    continue;
                }
                let logical = miniature.dimensions;
                let size = PixelDimensions::new(
                    scale.snap_edge(logical.width().into())?.max(1) as u32,
                    scale.snap_edge(logical.height().into())?.max(1) as u32,
                )?;
                let wallpaper = match &cached_wallpaper {
                    Some((cached_size, surface)) if *cached_size == size => surface,
                    _ => {
                        cached_wallpaper = Some((size, artwork::wallpaper(size, &view.color)?));
                        &cached_wallpaper.as_ref().unwrap().1
                    }
                };
                let surface = artwork::miniature_at_scale(
                    size,
                    miniature.workspace == snapshot.workspace,
                    wallpaper,
                    scale_f32,
                )?;
                let image = Image::new_from_scaled_pixels(
                    Arc::new(ImagePixels::new(surface, RgbProfile::Srgb)),
                    logical,
                )?;
                image.widget().show()?;
                miniature.button.set_child(Some(&OwnedWidget::new(image)))?;
            }
        }
        let Some(button) = view.show_button.as_ref() else {
            return Ok(());
        };
        window_kit::set_class(button.widget(), "hextk-task-active", snapshot.showing_desktop)?;
        if view.show_active != snapshot.showing_desktop || view.show_size != show_size {
            let icon = if snapshot.showing_desktop {
                Symbol::Restore
            } else {
                Symbol::Desktop
            };
            button.set_child(Some(&OwnedWidget::new(mark(icon, show_size)?)))?;
            button.widget().show_all()?;
            view.show_active = snapshot.showing_desktop;
            view.show_size = show_size;
        }
        let tooltip = if snapshot.showing_desktop {
            "Restore hidden windows · right-click toggles miniatures · middle-click shades this workspace"
        } else {
            "Show Desktop · right-click toggles miniatures · middle-click shades this workspace"
        };
        window_kit::set_tooltip(button.widget(), Some(tooltip))?;
        let b = button.widget().allocation();
        let (x, y) = button
            .widget()
            .translate_coordinates(&panel.widget(), 0, 0)?
            .unwrap_or((b.x, b.y));
        let Some(placement) = self.placement.as_ref() else {
            return Ok(());
        };
        let left = placement.bounds.x() + placement.scale.snap_edge(i64::from(x))?;
        let top = placement.bounds.y() + placement.scale.snap_edge(i64::from(y))?;
        let right = placement.bounds.x()
            + placement
                .scale
                .snap_edge(i64::from(x) + i64::from(b.width))?;
        let bottom = placement.bounds.y()
            + placement
                .scale
                .snap_edge(i64::from(y) + i64::from(b.height))?;
        let inside = pointer
            .is_some_and(|(px, py, _)| px >= left && px < right && py >= top && py < bottom)
            && button.widget().get_mapped()
            && panel.widget().is_visible();
        let held = pointer.is_some_and(|(_, _, mask)| mask & LEFT_MASK != 0);
        if !held {
            view.xdnd_seen.set(false);
        }
        let foreign = view
            .xdnd
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
            .is_some_and(|c| {
                matches!(
                    c.observation().phase,
                    hex_toolkit::gdk_drag::GdkDropPhase::Entered
                        | hex_toolkit::gdk_drag::GdkDropPhase::Positioned
                ) && app
                    .panel_x11(O::PeerAttributes {
                        window: c.get_source_window(),
                    })
                    .is_ok()
            });
        let own = app.customization.borrow().drag_active()
            || panel.get_group().get_current_grab().is_some();
        let menus = self.application_menu.widget().get_mapped()
            || self.menus.iter().any(|m| m.widget().get_mapped());
        let enabled = app
            .customization
            .borrow()
            .store
            .panels
            .get(&self.panel_key)
            .is_some_and(|p| {
                p.items.iter().any(|i| {
                    i.enabled && i.id == PanelItemId::Builtin(BuiltinItem::ShowDesktop)
                })
            });
        let blocked = own || menus || !enabled || (view.xdnd_seen.get() && !foreign);
        let now = view.started.get_or_insert_with(Instant::now).elapsed();
        let effect = view.hover.borrow_mut().observe(
            now,
            inside,
            settings.show_on_hover,
            held && !own,
            snapshot.showing_desktop,
            blocked,
        );
        if let Some(showing) = effect {
            app.show_desktop(showing)?;
        }
        view.settings = settings;
        Ok(())
    }

    pub(in super::super) fn retire_navigation(&self, app: &App) -> Result<()> {
        if self.navigation.hover.borrow().owned() {
            app.show_desktop(false)?;
            self.navigation.hover.borrow_mut().adopt();
        }
        Ok(())
    }
}

impl App {
    pub(in super::super) fn navigation_controls(
        self: &Rc<Self>,
        root: &WidgetBox,
        home: &str,
    ) -> Result<()> {
        let button = Button::new("Workspace pager and Show Desktop");
        button
            .widget()
            .set_name(Some("panel-navigation-preferences-open"))?;
        let weak = Rc::downgrade(self);
        let home = home.to_owned();
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.navigation_preferences(&home));
            }
        })?;
        add(root, OwnedWidget::new(button), false)
    }

    fn navigation_preferences(self: &Rc<Self>, home: &str) -> Result<()> {
        let initial = self.navigation_settings(home)?;
        let expected = Rc::new(RefCell::new(initial.clone()));
        let root = column();
        for (label, key, value) in [
            (
                "Graphical workspace miniatures",
                "miniature",
                initial.miniature,
            ),
            ("Number workspace buttons", "numbering", initial.numbering),
            ("Wheel switches workspace", "scrolling", initial.scrolling),
            ("Wrap workspace scrolling", "wrap", initial.wrap),
            (
                "Show desktop temporarily on hover",
                "show_on_hover",
                initial.show_on_hover,
            ),
        ] {
            let button = hex_toolkit::CheckButton::new(label);
            button.set_active(value)?;
            button
                .widget()
                .set_name(Some(&format!("navigation-setting-{key}")))?;
            let weak = Rc::downgrade(self);
            let home = home.to_owned();
            let expected = expected.clone();
            button.connect_toggled(move |v| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.edit_navigation(&home, &expected, |s| match key {
                        "miniature" => s.miniature = v.current,
                        "numbering" => s.numbering = v.current,
                        "scrolling" => s.scrolling = v.current,
                        "wrap" => s.wrap = v.current,
                        "show_on_hover" => s.show_on_hover = v.current,
                        _ => (),
                    }));
                }
            })?;
            add(&root, OwnedWidget::new(button), false)?;
        }
        add(
            &root,
            OwnedWidget::new(Label::new("Pager rows (columns on a vertical panel)")),
            false,
        )?;
        let rows = hex_toolkit::SpinButton::with_range(1.0, f64::from(MAX_PAGER_ROWS), 1.0)?;
        rows.set_value(f64::from(initial.rows))?;
        let save = Button::new("Save rows");
        let weak = Rc::downgrade(self);
        let home = home.to_owned();
        let field = rows.clone();
        save.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    let rows = field.value_as_int()? as u32;
                    app.edit_navigation(&home, &expected, |s| s.rows = rows)
                })());
            }
        })?;
        add(&root, OwnedWidget::new(rows), false)?;
        add(&root, OwnedWidget::new(save), false)?;
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Click a workspace or use wheel/keyboard. Middle-click Show Desktop to shade windows; Ctrl+middle-drag moves that panel item.",
            )),
            false,
        )?;
        self.dialog("Workspace pager and Show Desktop — Hexface", &root)?;
        Ok(())
    }

    fn edit_navigation(
        &self,
        home: &str,
        expected: &Rc<RefCell<NavigationSettings>>,
        edit: impl FnOnce(&mut NavigationSettings),
    ) -> Result<()> {
        let path = PanelCustomizationStore::path_for(&self.config);
        let mut store = PanelCustomizationStore::load(&path)?;
        let panel = store.panels.get_mut(home).ok_or("panel removed")?;
        if panel.navigation != *expected.borrow() {
            return Err("Navigation preferences changed elsewhere; reopen this dialog.".into());
        }
        edit(&mut panel.navigation);
        panel.navigation.validate()?;
        let next = panel.navigation.clone();
        store.save(&path)?;
        expected.replace(next);
        Ok(())
    }
}

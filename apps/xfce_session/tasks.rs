//! Module: hexface.apps.tasks
//! Purpose: Render filtered/grouped tasks with overflow, cycling and fenced drag activation.
//! Created: 2026-12-06
//! Architecture: Per-surface native adapters consume pure panel_tasks policy and installed-SDK
//! X11/widget/menu APIs. Preferences live in the profile-aware composition record.

use super::*;
use super::task_icons::LateIcons;
use super::task_stack::{Origin, Stack};
use hex_toolkit::panel_customization::PanelCustomizationStore;
use hex_toolkit::panel_tasks::*;
use hex_toolkit::widget::{WidgetEventKind, WidgetState};
use hex_toolkit::x11::{X11AtomName, X11DesktopOperation as O, X11DesktopResult as R};
use std::time::{Duration, Instant};

use crate::session_host::window_kit::{CONTROL_MASK, KEY_DOWN, PRIMARY_BUTTON as LEFT_BUTTON};
const MAX_METADATA_BYTES: usize = 1024;
const MAX_FRAME_DEPTH: usize = 8;
const URGENCY_HINT: u32 = 1 << 8;
const LEFT_BUTTON_MASK: u16 = 1 << 8;
const META_CARDINAL: u32 = 6;
const META_ATOM: u32 = 4;
const MIN_CAPTION_CHARS: usize = 4;
const APPROX_CHARACTER_WIDTH: u32 = 8;
struct TaskProperty {
    format: u8,
    kind: u32,
    bytes: Vec<u8>,
}

const OVERFLOW_CAPTION: &str = "▾";

#[derive(Clone, Default)]
pub(super) struct InputState {
    model: TaskModel,
    ids: Vec<u32>,
    menus: Vec<Menu>,
    overflow_menu: Option<Menu>,
    generation: u64,
    pressed: Option<u32>,
    manual_drag: Option<(u32, u64, Vec<u32>)>,
    manual_grip: Option<hex_toolkit::widget::WeakWidgetState>,
    xdnd: Option<(u32, hex_toolkit::gdk_drag::WeakGdkDropContext)>,
    xdnd_seen: bool,
    hits: Vec<(u32, hex_toolkit::geometry::PixelRect)>,
    wheels: std::collections::VecDeque<bool>,
    cycling: bool,
}

pub(super) struct TaskView {
    pub(super) input: Rc<RefCell<InputState>>,
    groups: Vec<TaskGroup>,
    settings: TaskSettings,
    metadata: BTreeMap<u32, TaskMetadata>,
    rows: Vec<WidgetBox>,
    group_buttons: BTreeMap<String, Button>,
    /// The open list of the windows behind one of these buttons.
    stack: Option<Rc<Stack>>,
    menu_items: Vec<(u32, MenuItem)>,
    last_bounds: Option<hex_toolkit::geometry::PixelRect>,
    overflow: Option<MenuButton>,
    overflow_menu: Option<Menu>,
    visible_count: usize,
    control_length: u32,
    row_lengths: Vec<u32>,
    horizontal: bool,
    viewport_minimum: Option<(bool, i32)>,
    dwell: DragDwell,
    started: Instant,
    pub(super) late_icons: LateIcons,
}

impl Default for TaskView {
    fn default() -> Self {
        Self {
            input: Rc::new(RefCell::new(InputState::default())),
            groups: Vec::new(),
            settings: TaskSettings::default(),
            metadata: BTreeMap::new(),
            rows: Vec::new(),
            group_buttons: BTreeMap::new(),
            stack: None,
            menu_items: Vec::new(),
            last_bounds: None,
            overflow: None,
            overflow_menu: None,
            visible_count: 0,
            control_length: 1,
            row_lengths: Vec::new(),
            horizontal: true,
            viewport_minimum: None,
            dwell: DragDwell::default(),
            started: Instant::now(),
            late_icons: LateIcons::default(),
        }
    }
}

impl TaskView {
    // Hidden rows have zero preferred width. Centering on that measurement
    // can leave only the overflow button visible, even with space to spare.
    pub(super) fn full_width(&self) -> i32 {
        let gaps = self.row_lengths.len().saturating_sub(1) as i64;
        let width = self.row_lengths.iter().copied().map(i64::from).sum::<i64>()
            + gaps * i64::from(SPACING);
        width.min(i64::from(i32::MAX)) as i32
    }

    // The viewport minimum already reserves the overflow menu. Give the
    // first task a chance to fit before sizing the workspace previews.
    pub(super) fn first_task_space(&self) -> i64 {
        match self.row_lengths.as_slice() {
            [] => 0,
            [only] => i64::from(only.saturating_sub(self.control_length)),
            [first, ..] => i64::from(*first) + i64::from(SPACING),
        }
    }

    pub(super) fn stack_open(&self) -> bool {
        self.stack.as_ref().is_some_and(|stack| !stack.closed())
    }

    pub(super) fn status(&self, panel: Option<&Window>) -> serde_json::Value {
        let bounds = |w: WidgetState| {
            let b = w.allocation();
            let (x, y) = panel
                .and_then(|p| w.translate_coordinates(&p.widget(), 0, 0).ok().flatten())
                .unwrap_or((b.x, b.y));
            vec![x, y, b.width, b.height]
        };
        let groups=self.groups.iter().map(|g|serde_json::json!({"key":g.key,"application":g.application,"windows":g.windows,"urgent":g.urgent,"bounds":self.group_buttons.get(&g.key).map(|b|bounds(b.widget().clone()))})).collect::<Vec<_>>();
        let overflow = self.overflow.as_ref().map(
            |b| serde_json::json!({"visible":b.widget().is_visible(),"bounds":bounds(b.widget()),"open":self.overflow_menu.as_ref().is_some_and(|m|m.widget().get_mapped()),"selected":self.overflow_menu.as_ref().and_then(|m|m.shell().get_selected_item()).and_then(|i|i.get_label().ok().flatten())}),
        );
        serde_json::json!({"settings":self.settings.value(),"generation":self.input.borrow().generation,"visible_groups":self.visible_count,"groups":groups,"overflow":overflow})
    }
}

impl App {
    pub(super) fn observe_task_metadata(
        &self,
        snapshot: &DesktopSnapshot,
        monitors: &[GdkMonitorSnapshot],
    ) -> BTreeMap<u32, TaskMetadata> {
        if snapshot.tasks.is_empty() {
            return BTreeMap::new();
        }
        if self.display.is_wayland() {
            let outputs: Vec<_> = monitors
                .iter()
                .map(|m| (m.plug_name.clone(), m.native_bounds))
                .collect();
            return snapshot
                .tasks
                .iter()
                .map(|task| {
                    let meta = self.backend.window_meta(task.window);
                    let application = meta.as_ref().and_then(|m| m.application.clone());
                    let output = meta
                        .as_ref()
                        .and_then(|m| m.output.clone())
                        .or_else(|| {
                            meta.as_ref()
                                .and_then(|m| m.bounds)
                                .and_then(|bounds| output_for_bounds(bounds, &outputs))
                        });
                    (
                        task.window,
                        TaskMetadata {
                            icon: self.icon_name(application.as_deref()),
                            application,
                            output,
                            urgent: meta.is_some_and(|m| m.urgent),
                        },
                    )
                })
                .collect();
        }
        let read = |id: u32, name: &[u8]| -> Result<Option<TaskProperty>> {
            match self.panel_x11(O::ReadProperty {
                window: Some(match self.panel_x11(O::PeerWindow { id })? {
                    R::PeerWindow(p) => p,
                    _ => return Err("task peer".into()),
                }),
                name: X11AtomName::new(name.to_vec())?,
            })? {
                R::Property(p) => Ok(p.and_then(|p| {
                    let data = p.data?;
                    let bytes = data.encoded();
                    if p.bytes_after != 0 || bytes.len() > MAX_METADATA_BYTES {
                        return None;
                    }
                    Some(TaskProperty {
                        format: p.format,
                        kind: p.property_type.map(|a| a.id()).unwrap_or(0),
                        bytes: bytes.to_vec(),
                    })
                })),
                _ => Err("task property".into()),
            }
        };
        let attention = self.task_atom_id(b"_NET_WM_STATE_DEMANDS_ATTENTION").ok();
        let hint_type = self.task_atom_id(b"WM_HINTS").unwrap_or(META_CARDINAL);
        let outputs: Vec<_> = monitors
            .iter()
            .map(|m| (m.plug_name.clone(), m.native_bounds))
            .collect();
        snapshot
            .tasks
            .iter()
            .map(|task| {
                let class = read(task.window, b"WM_CLASS")
                    .ok()
                    .flatten()
                    .filter(|p| p.format == 8)
                    .map(|p| p.bytes[..p.bytes.len().min(MAX_METADATA_BYTES)].to_vec())
                    .and_then(|b| {
                        let mut fields = b.split(|c| *c == 0);
                        let instance = fields.next().unwrap_or_default();
                        let class = fields.next().filter(|s| !s.is_empty()).unwrap_or(instance);
                        std::str::from_utf8(class)
                            .ok()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                            .map(str::to_owned)
                    })
                    .or_else(|| self.backend.application(task.window));
                let words = |name: &[u8], kind: u32| -> Vec<u32> {
                    read(task.window, name)
                        .ok()
                        .flatten()
                        .filter(|p| p.format == 32 && p.kind == kind)
                        .map(|p| {
                            p.bytes
                                .chunks_exact(4)
                                .take(MAX_METADATA_BYTES / 4)
                                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let hints = words(b"WM_HINTS", hint_type);
                let urgent = hints.first().is_some_and(|h| h & URGENCY_HINT != 0)
                    || attention.is_some_and(|a| words(b"_NET_WM_STATE", META_ATOM).contains(&a));
                let output = self
                    .task_bounds(task.window)
                    .ok()
                    .and_then(|bounds| output_for_bounds(bounds, &outputs));
                (
                    task.window,
                    TaskMetadata {
                        icon: self.icon_name(class.as_deref()),
                        application: class,
                        output,
                        urgent,
                    },
                )
            })
            .collect()
    }

    /// The icon of an application, by which its windows find each other.
    fn icon_name(&self, class: Option<&str>) -> Option<String> {
        self.application_icons.borrow_mut().icon_name(class?)
    }

    pub(super) fn task_bounds(&self, id: u32) -> Result<hex_toolkit::geometry::PixelRect> {
        if self.display.is_wayland() {
            return self
                .backend
                .window_meta(id)
                .and_then(|m| m.bounds)
                .ok_or_else(|| "task bounds unavailable".into());
        }
        let root = self.display.get_default_screen().get_root_window();
        let mut peer = match self.panel_x11(O::PeerWindow { id })? {
            R::PeerWindow(p) => p,
            _ => return Err("task peer".into()),
        };
        for _ in 0..MAX_FRAME_DEPTH {
            let tree = match self.panel_x11(O::PeerTree { window: peer })? {
                R::Tree(t) => t,
                _ => return Err("task tree".into()),
            };
            match tree.parent {
                Some(parent) if parent != root => peer = parent,
                _ => break,
            }
        }
        match self.panel_x11(O::PeerGeometry { window: peer })? {
            R::Geometry(g) => Ok(hex_toolkit::geometry::PixelRect::new(
                i64::from(g.geometry.x),
                i64::from(g.geometry.y),
                u32::from(g.geometry.width),
                u32::from(g.geometry.height),
            )?),
            _ => Err("task geometry".into()),
        }
    }

    pub(super) fn task_atom_id(&self, name: &[u8]) -> Result<u32> {
        self.task_atom(name).map(|atom| atom.id())
    }

    pub(in super::super) fn task_atom(&self, name: &[u8]) -> Result<hex_toolkit::x11::X11Atom> {
        self.runtime
            .context()
            .wait_future(self.backend.atom(name), NATIVE_TIMEOUT)?
    }

    fn task_settings(&self, home: &str) -> Result<TaskSettings> {
        Ok(
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?
                .panels
                .get(home)
                .map(|p| p.tasks.clone())
                .unwrap_or_default(),
        )
    }

    fn task_output(&self, home: &str) -> String {
        self.panel_items
            .borrow()
            .panels
            .get(home)
            .and_then(|p| p.layout.output.clone())
            .unwrap_or_else(|| home.into())
    }

    pub(in super::super) fn task_scene(
        &self,
    ) -> Result<(DesktopSnapshot, BTreeMap<u32, TaskMetadata>)> {
        let snapshot = self
            .runtime
            .context()
            .wait_future(self.backend.snapshot(), NATIVE_TIMEOUT)??;
        let monitors = (0..self.display.get_n_monitors())
            .filter_map(|i| self.display.get_monitor(i).map(|m| m.snapshot()))
            .collect::<Vec<_>>();
        let metadata = self.observe_task_metadata(&snapshot, &monitors);
        Ok((snapshot, metadata))
    }

    pub(super) fn perform_task_for(&self, home: &str, id: u32, intent: TaskIntent) -> Result<()> {
        let settings = self.task_settings(home)?;
        let (snapshot, metadata) = self.task_scene()?;
        let Some(task) = snapshot.tasks.iter().find(|t| t.window == id) else {
            return Ok(());
        };
        if !eligible(
            task,
            metadata.get(&id).unwrap_or(&TaskMetadata::default()),
            &settings,
            snapshot.workspace,
            &self.task_output(home),
        ) {
            return Ok(());
        }
        let action = match intent {
            TaskIntent::Primary
                if snapshot.active == Some(id) && !task.minimized && !snapshot.showing_desktop =>
            {
                DesktopTaskAction::Minimize
            }
            TaskIntent::Primary => DesktopTaskAction::Activate,
            TaskIntent::Explicit(a) => a,
        };
        if let Err(error) = self
            .runtime
            .context()
            .wait_future(self.backend.task_action(id, action), NATIVE_TIMEOUT)?
        {
            if self
                .runtime
                .context()
                .wait_future(self.backend.snapshot(), NATIVE_TIMEOUT)??
                .tasks
                .iter()
                .any(|t| t.window == id)
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

fn caption(
    task: &hex_toolkit::desktop_shell::DesktopTask,
    snapshot: &DesktopSnapshot,
    urgent: bool,
    length: u32,
) -> String {
    let chars = (length / APPROX_CHARACTER_WIDTH)
        .max(MIN_CAPTION_CHARS as u32)
        .min(TASK_TITLE_CHARACTERS as u32) as usize;
    let title = task.title.chars().take(chars).collect::<String>();
    let title = if task.minimized {
        format!("[{title}]")
    } else {
        title
    };
    if snapshot.active == Some(task.window) && !task.minimized && !snapshot.showing_desktop {
        format!("● {title}")
    } else if urgent {
        format!("! {title}")
    } else {
        title
    }
}

fn task_menu_item(
    app: &Rc<App>,
    home: &str,
    id: u32,
    title: &str,
    view: &mut TaskView,
) -> Result<MenuItem> {
    let item = MenuItem::new_with_label(title)?;
    let weak = Rc::downgrade(app);
    let home = home.to_owned();
    item.connect_activate(move |_| {
        if let Some(app) = weak.upgrade() {
            app.report(app.perform_task_for(
                &home,
                id,
                TaskIntent::Explicit(DesktopTaskAction::Activate),
            ));
        }
    });
    view.menu_items.push((id, item.clone()));
    Ok(item)
}

fn connect_task_target(
    app: &Rc<App>,
    widget: &WidgetState,
    home: &str,
    id: u32,
    input: &Rc<RefCell<InputState>>,
) -> Result<()> {
    connect_task_events(app, widget, home, input.clone())?;
    let state = input.clone();
    let weak = Rc::downgrade(app);
    let home_press = home.to_owned();
    let home_release = home.to_owned();
    let grip = widget.clone();
    widget.connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
        if event.event.get_button() != Some(LEFT_BUTTON) {
            return false;
        }
        state.borrow_mut().pressed = Some(id);
        let Some(app) = weak.upgrade() else {
            return false;
        };
        if event
            .event
            .get_state()
            .is_some_and(|s| s & CONTROL_MASK != 0)
            && app
                .task_settings(&home_press)
                .is_ok_and(|s| s.sort == TaskSort::Manual)
        {
            let mut state = state.borrow_mut();
            let generation = state.generation;
            let ids = state.ids.clone();
            if grip.grab_add().unwrap_or(false) {
                state.manual_drag = Some((id, generation, ids));
                state.manual_grip = Some(grip.downgrade());
                return true;
            }
        }
        false
    })?;
    let state = input.clone();
    let weak = Rc::downgrade(app);
    let home_owned = home_release;
    let grip = widget.clone();
    widget.connect_specific_event(WidgetEventKind::ButtonRelease, move |event| {
        if event.event.get_button() != Some(LEFT_BUTTON) {
            return false;
        }
        let drag = {
            let mut s = state.borrow_mut();
            s.pressed = None;
            s.manual_grip = None;
            s.manual_drag.take()
        };
        let Some((id, generation, ids)) = drag else {
            return false;
        };
        let _ = grip.grab_remove();
        if let Some(app) = weak.upgrade() {
            if state.borrow().generation == generation {
                app.report(app.finish_task_reorder(&home_owned, id, &ids, &state));
            }
        }
        true
    })?;
    use hex_toolkit::widget::WidgetDragDefaults;
    widget.drag_dest_set(
        WidgetDragDefaults::new(0)?,
        None,
        hex_toolkit::gdk_drag::GdkDragActions::new([]),
    )?;
    widget.drag_dest_set_track_motion(true)?;
    let state = input.clone();
    widget.connect_drag_motion(false, move |event| {
        if event.context.source_widget().is_none() {
            if let hex_toolkit::widget::WidgetDragDataContext::Destination(context) = &event.context
            {
                let mut state = state.borrow_mut();
                state.xdnd = Some((id, context.downgrade()));
                state.xdnd_seen = true;
                return true;
            }
            false
        } else {
            false
        }
    })?;
    let state = input.clone();
    widget.connect_drag_leave(false, move |_| {
        state.borrow_mut().xdnd = None;
    })?;
    Ok(())
}

pub(super) fn connect_task_events(
    app: &Rc<App>,
    widget: &WidgetState,
    home: &str,
    input: Rc<RefCell<InputState>>,
) -> Result<()> {
    use hex_toolkit::gdk_event::{GdkEventMask, GdkScrollDirection};
    widget.set_events(
        widget
            .get_events()
            .union(GdkEventMask::SCROLL)
            .union(GdkEventMask::SMOOTH_SCROLL),
    )?;
    let weak = Rc::downgrade(app);
    let home_owned = home.to_owned();
    let state = input.clone();
    widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
        let Some(app) = weak.upgrade() else {
            return false;
        };
        if state.borrow().menus.iter().any(|m| m.widget().get_mapped()) {
            return true;
        }
        let forward = match event.event.get_scroll_direction() {
            Some(GdkScrollDirection::Up) => Some(false),
            Some(GdkScrollDirection::Down) => Some(true),
            Some(_) => None,
            None => event
                .event
                .get_scroll_deltas()
                .and_then(|d| (d.y != 0.0).then_some(d.y > 0.0)),
        };
        if let Some(forward) = forward {
            app.report(app.queue_task_cycle(&home_owned, &state, &event.widget, forward));
        }
        true
    })?;
    let weak = Rc::downgrade(app);
    let state = input;
    widget.connect_specific_event(WidgetEventKind::KeyPress, move |event| {
        if event.event.get_keyval() != Some(KEY_DOWN)
            || !event
                .event
                .get_state()
                .is_some_and(|s| s & CONTROL_MASK != 0)
        {
            return false;
        }
        if let Some(app) = weak.upgrade() {
            let menu = state.borrow().overflow_menu.clone();
            if let Some(menu) = menu {
                app.report(
                    menu.popup(None, None, None, 0, event.event.get_time())
                        .map_err(Into::into),
                );
            }
        }
        true
    })?;
    Ok(())
}

impl OutputSurfaces {
    pub(super) fn refresh_tasks(
        &mut self,
        app: &Rc<App>,
        snapshot: &DesktopSnapshot,
        metadata: &BTreeMap<u32, TaskMetadata>,
        pointer: Option<(i64, i64, u16)>,
    ) -> Result<()> {
        if self.panel.is_none() {
            return Ok(());
        }
        app.report(self.refresh_plugins(app));
        // Use this tick's validated profile, retained on transient read
        // errors. Do not reopen the settings file between snapshot and paint.
        let settings = app
            .customization
            .borrow()
            .store
            .panels
            .get(&self.panel_key)
            .map(|panel| panel.tasks.clone())
            .unwrap_or_default();
        let output = self
            .placement
            .as_ref()
            .map(|p| p.output.as_str())
            .unwrap_or(&self.panel_key);
        let groups = self
            .task_view
            .input
            .borrow_mut()
            .model
            .build(snapshot, metadata, &settings, output);
        let ids = groups
            .iter()
            .flat_map(|g| g.windows.iter().copied())
            .collect::<Vec<_>>();
        let shape = |groups: &[TaskGroup]| {
            groups
                .iter()
                .map(|g| (g.key.clone(), g.application.clone(), g.windows.clone()))
                .collect::<Vec<_>>()
        };
        let geometry = self.placement.as_ref().map(|p| p.bounds);
        let horizontal = self.layout.as_ref().is_none_or(|l| l.mode.horizontal());
        let rebuild = self.tasks.is_none()
            || horizontal != self.task_view.horizontal
            || shape(&groups) != shape(&self.task_view.groups)
            || settings != self.task_view.settings
            || self.task_view.late_icons.arrived()
            || self.tasks.as_ref().is_some_and(|old| {
                old.workspace != snapshot.workspace
                    || old.workspace_names != snapshot.workspace_names
            });
        if rebuild || self.task_view.metadata != *metadata || geometry != self.task_view.last_bounds
        {
            let mut input = self.task_view.input.borrow_mut();
            input.generation = input.generation.wrapping_add(1);
            input.xdnd = None;
        }
        self.task_view.input.borrow_mut().ids = ids;
        if let Some(stack) = self.task_view.stack.take() {
            if rebuild || !stack.current(&groups) {
                stack.close();
            } else if !stack.closed() {
                self.task_view.stack = Some(stack);
            }
        }
        // Only task menus own rows that a rebuild would invalidate.
        // A launcher, tray or plugin popup may stay mapped across app launches.
        if self.menus.iter().any(|m| m.widget().get_mapped()) {
            self.task_view.dwell.observe(
                self.task_view.started.elapsed(),
                None,
                0,
                Duration::ZERO,
                false,
            );
            if !rebuild {
                return Ok(());
            }
            // A changed window list invalidates the menu's actions. Release
            // the grab before replacing its rows, even on an external close.
            for menu in &self.menus {
                if menu.widget().get_mapped() {
                    menu.popdown()?;
                }
            }
        }
        if rebuild {
            self.rebuild_task_rows(app, snapshot, &groups, &settings, horizontal)?;
        }
        // Layout and drag dwell still run every tick. Reapplying labels and
        // styling to unchanged buttons needlessly invalidates the panel.
        if rebuild || self.tasks.as_ref() != Some(snapshot) || self.task_view.metadata != *metadata
        {
            self.update_task_states(app, snapshot, &groups, metadata)?;
        }
        self.sync_task_overflow(&groups, &settings, horizontal, rebuild)?;
        self.task_view.groups = groups;
        self.task_view.horizontal = horizontal;
        self.task_view.settings = settings;
        self.task_view.metadata = metadata.clone();
        self.task_view.last_bounds = geometry;
        self.tasks = Some(snapshot.clone());
        self.refresh_task_dwell(app, snapshot, pointer)
    }

    fn rebuild_task_rows(
        &mut self,
        app: &Rc<App>,
        snapshot: &DesktopSnapshot,
        groups: &[TaskGroup],
        settings: &TaskSettings,
        horizontal: bool,
    ) -> Result<()> {
        let icon_size = self.panel_icon_size(32);
        self.menus.clear();
        clear(&self.task_box)?;
        self.task_buttons.clear();
        self.task_view.rows.clear();
        self.task_view.row_lengths.clear();
        self.task_view.group_buttons.clear();
        self.task_view.menu_items.clear();
        self.task_view.overflow = None;
        self.task_view.overflow_menu = None;
        self.task_view.late_icons = LateIcons::default();

        let overflow_menu = Menu::new(&app.menus)?;
        let overflow = MenuButton::new();
        overflow.set_caption(OVERFLOW_CAPTION)?;
        overflow.widget().set_name(Some("task-overflow"))?;
        overflow
            .widget()
            .set_tooltip_text(Some("All tasks (Ctrl+Down)"))?;
        overflow.set_popup(Some(&overflow_menu))?;
        connect_task_events(
            app,
            &overflow.widget(),
            &self.panel_key,
            self.task_view.input.clone(),
        )?;
        add(&self.task_box, OwnedWidget::new(overflow.clone()), false)?;
        overflow.widget().show_all()?;

        for group in groups {
            let row = WidgetBox::new(BoxOrientation::Horizontal, 0);
            if group.windows.len() > 1 {
                self.build_group_row(app, snapshot, group, icon_size, &row)?;
            } else {
                self.build_single_row(app, group, settings, icon_size, &row)?;
            }
            row.widget().set_size_request(
                if horizontal {
                    settings.button_length.min(64) as i32
                } else {
                    -1
                },
                if horizontal {
                    -1
                } else {
                    self.panel_height.max(1)
                },
            );
            add(&self.task_box, OwnedWidget::new(row.clone()), false)?;
            row.widget().show_all()?;
            self.task_view.rows.push(row);
        }

        for group in groups {
            for &id in &group.windows {
                if let Some(task) = snapshot.tasks.iter().find(|t| t.window == id) {
                    overflow_menu.shell().append(&task_menu_item(
                        app,
                        &self.panel_key,
                        id,
                        &task.title,
                        &mut self.task_view,
                    )?)?;
                }
            }
        }
        overflow_menu.widget().show_all()?;
        overflow_menu.widget().hide()?;
        self.menus.push(overflow_menu.clone());
        self.task_view.overflow = Some(overflow);
        self.task_view.overflow_menu = Some(overflow_menu.clone());

        let mut menus = vec![self.application_menu.clone()];
        menus.extend(self.menus.iter().cloned());
        menus.extend(self.applications_view.menus());
        menus.extend(self.tray_view.menus());
        menus.extend(app.plugin_menus.borrow().iter().cloned());
        let mut input = self.task_view.input.borrow_mut();
        input.menus = menus;
        input.overflow_menu = Some(overflow_menu);
        Ok(())
    }

    fn build_group_row(
        &mut self,
        app: &Rc<App>,
        snapshot: &DesktopSnapshot,
        group: &TaskGroup,
        icon_size: u32,
        row: &WidgetBox,
    ) -> Result<()> {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_name(Some(&format!("task-group-{}", group.windows[0])))?;
        window_kit::class(&widget, "task-group")?;
        widget.set_focus_on_click(false)?;
        let icon = self.task_view.late_icons.show(app, group, icon_size)?;
        button.set_child(Some(&OwnedWidget::new(icon)))?;
        connect_task_target(
            app,
            &widget,
            &self.panel_key,
            group.windows[0],
            &self.task_view.input,
        )?;
        let weak = Rc::downgrade(app);
        let (home, key) = (self.panel_key.clone(), group.key.clone());
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.toggle_stack(&home, &key));
            }
        })?;
        // One submenu for each window, with what a single one has in its menu.
        let menu = Menu::new(&app.menus)?;
        for &id in &group.windows {
            let Some(task) = snapshot.tasks.iter().find(|t| t.window == id) else {
                continue;
            };
            let item = MenuItem::new_with_label(&task.title)?;
            let actions = Menu::new(&app.menus)?;
            self.append_actions(app, id, &actions)?;
            item.set_submenu(Some(&actions))?;
            menu.shell().append(&item)?;
            self.task_view.menu_items.push((id, item));
        }
        self.task_view
            .group_buttons
            .insert(group.key.clone(), button.clone());
        add(row, OwnedWidget::new(button), false)?;
        let name = format!("task-group-actions-{}", group.windows[0]);
        self.open_with_right_click(row, menu, &name)
    }

    fn build_single_row(
        &mut self,
        app: &Rc<App>,
        group: &TaskGroup,
        settings: &TaskSettings,
        icon_size: u32,
        row: &WidgetBox,
    ) -> Result<()> {
        let id = group.windows[0];
        let button = Button::new("");
        button.widget().set_name(Some(&format!("task-{id}")))?;
        let icon = self.task_view.late_icons.show(app, group, icon_size)?;
        button.set_child(Some(&OwnedWidget::new(icon)))?;
        connect_task_target(
            app,
            &button.widget(),
            &self.panel_key,
            id,
            &self.task_view.input,
        )?;
        let weak = Rc::downgrade(app);
        let home = self.panel_key.clone();
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.perform_task_for(&home, id, TaskIntent::Primary));
            }
        })?;
        self.task_buttons.insert(id, button.clone());
        add(row, OwnedWidget::new(button), false)?;

        let menu = Menu::new(&app.menus)?;
        self.append_actions(app, id, &menu)?;
        if settings.sort == TaskSort::Manual {
            for (label, delta) in [("Move earlier", -1), ("Move later", 1)] {
                let item = MenuItem::new_with_label(label)?;
                let weak = Rc::downgrade(app);
                let home = self.panel_key.clone();
                let input = self.task_view.input.clone();
                item.connect_activate(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.move_task_by(&home, &input, id, delta));
                    }
                });
                menu.shell().append(&item)?;
            }
        }
        self.open_with_right_click(row, menu, &format!("task-actions-{id}"))
    }

    fn append_actions(&self, app: &Rc<App>, id: u32, menu: &Menu) -> Result<()> {
        for (label, action) in [
            ("Activate", DesktopTaskAction::Activate),
            ("Minimize", DesktopTaskAction::Minimize),
            ("Maximize / restore", DesktopTaskAction::ToggleMaximized),
            ("Close", DesktopTaskAction::Close),
        ] {
            let item = MenuItem::new_with_label(label)?;
            let weak = Rc::downgrade(app);
            let home = self.panel_key.clone();
            item.connect_activate(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.perform_task_for(&home, id, TaskIntent::Explicit(action)));
                }
            });
            menu.shell().append(&item)?;
        }
        Ok(())
    }

    fn open_with_right_click(&mut self, row: &WidgetBox, menu: Menu, name: &str) -> Result<()> {
        menu.widget().set_name(Some(name))?;
        menu.widget().show_all()?;
        menu.attach_to_widget(&row.widget(), None)?;
        let popup = menu.clone();
        row.widget()
            .connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
                use crate::gdk_window::GdkGravity;
                let secondary = event.event.get_button() == Some(SECONDARY_BUTTON);
                if secondary {
                    let (button, menu) = (GdkGravity::NorthWest, GdkGravity::SouthWest);
                    let _ = popup.popup_at_widget(&event.widget, button, menu);
                }
                secondary
            })?;
        self.menus.push(menu);
        Ok(())
    }

    fn update_task_states(
        &self,
        app: &App,
        snapshot: &DesktopSnapshot,
        groups: &[TaskGroup],
        metadata: &BTreeMap<u32, TaskMetadata>,
    ) -> Result<()> {
        let sync_classes = |widget: &WidgetState, active: bool, urgent: bool| -> Result<()> {
            window_kit::set_class(widget, "hextk-task-active", active)?;
            window_kit::set_class(widget, "hextk-task-urgent", urgent)
        };
        let sync_text = |widget: &WidgetState, text: &str| -> Result<()> {
            settings_access::name(widget, text)?;
            window_kit::set_tooltip(widget, Some(text))
        };
        for task in &snapshot.tasks {
            if let Some(button) = self.task_buttons.get(&task.window) {
                let urgent = metadata.get(&task.window).is_some_and(|m| m.urgent);
                sync_text(button.widget(), &task.title)?;
                sync_classes(button.widget(), task_active(task, snapshot), urgent)?;
            }
        }
        for group in groups {
            if let Some(button) = self.task_view.group_buttons.get(&group.key) {
                let active = snapshot
                    .active
                    .is_some_and(|id| group.windows.contains(&id));
                let class = group.application.as_deref().unwrap_or("Application");
                let name = app.application_icons.borrow().name(class);
                let name = name.unwrap_or_else(|| class.to_owned());
                let label = format!("{name} ({})", group.windows.len());
                sync_text(&button.widget(), &label)?;
                sync_classes(&button.widget(), active, group.urgent)?;
            }
        }
        for (id, item) in &self.task_view.menu_items {
            if let Some(task) = snapshot.tasks.iter().find(|t| t.window == *id) {
                let label = caption(
                    task,
                    snapshot,
                    metadata.get(id).is_some_and(|m| m.urgent),
                    MAX_TASK_BUTTON_LENGTH,
                );
                if item.get_label().ok().flatten().as_deref() != Some(label.as_str()) {
                    item.set_label(&label)?;
                }
            }
        }
        Ok(())
    }

    fn sync_task_overflow(
        &mut self,
        groups: &[TaskGroup],
        settings: &TaskSettings,
        horizontal: bool,
        rebuilt: bool,
    ) -> Result<()> {
        let axis = if horizontal {
            hex_toolkit::WidgetLayoutAxis::Horizontal
        } else {
            hex_toolkit::WidgetLayoutAxis::Vertical
        };
        // Hidden widget measurement is zero in the SDK. Retain each row's measured extent so
        // hiding overflow cannot make it appear to fit on the next refresh.
        let mut lengths = Vec::with_capacity(self.task_view.rows.len());
        for (index, row) in self.task_view.rows.iter().enumerate() {
            let length = if row.widget().is_visible() {
                row.widget().preferred_axis(axis, -1)?.natural.max(1) as u32
            } else {
                self.task_view
                    .row_lengths
                    .get(index)
                    .copied()
                    .unwrap_or(settings.button_length)
            };
            lengths.push(length);
        }
        self.task_view.row_lengths = lengths.clone();

        let allocation = self.task_viewport.widget().allocation();
        let available = if horizontal {
            allocation.width
        } else {
            allocation.height
        }
        .max(1) as u32;
        let Some(overflow) = self.task_view.overflow.as_ref() else {
            return Ok(());
        };
        let control = overflow.widget().preferred_axis(axis, -1)?.natural.max(1) as u32;
        if control > 1 {
            self.task_view.control_length = control;
        }
        let minimum = if groups.is_empty() {
            1
        } else {
            self.task_view.control_length as i32
        };
        if self.task_view.viewport_minimum != Some((horizontal, minimum)) {
            self.task_viewport
                .set_min_content_width(if horizontal { minimum } else { 1 });
            self.task_viewport
                .set_min_content_height(if horizontal { 1 } else { minimum });
            self.task_view.viewport_minimum = Some((horizontal, minimum));
        }

        let count = overflow_visible(
            &lengths,
            available,
            self.task_view.control_length,
            SPACING as u32,
        );
        if count != self.task_view.visible_count {
            let mut input = self.task_view.input.borrow_mut();
            input.generation = input.generation.wrapping_add(1);
        }
        for (index, row) in self.task_view.rows.iter().enumerate() {
            if index < count {
                if rebuilt || !row.widget().is_visible() {
                    row.widget().show_all()?;
                }
            } else if row.widget().is_visible() {
                row.widget().hide()?;
            }
        }
        let show_overflow = count < groups.len();
        if show_overflow {
            if rebuilt || !overflow.widget().is_visible() {
                overflow.widget().show_all()?;
            }
        } else if overflow.widget().is_visible() {
            overflow.widget().hide()?;
        }
        self.task_view.visible_count = count;
        Ok(())
    }
}

impl App {
    fn queue_task_cycle(
        self: &Rc<Self>,
        home: &str,
        input: &Rc<RefCell<InputState>>,
        widget: &WidgetState,
        forward: bool,
    ) -> Result<()> {
        const MAX_QUEUED_WHEELS: usize = 16;
        const CYCLE_INTERVAL_MS: u64 = 30;
        {
            let mut state = input.borrow_mut();
            if state.wheels.len() < MAX_QUEUED_WHEELS {
                state.wheels.push_back(forward);
            }
            if state.cycling {
                return Ok(());
            }
            state.cycling = true;
        }
        let state = input.clone();
        let widget = widget.downgrade();
        let weak = Rc::downgrade(self);
        let home = home.to_owned();
        self.session_application
            .main_loop()
            .timeout_add(CYCLE_INTERVAL_MS, move || {
                let app = weak.upgrade();
                let widget = widget.upgrade();
                if app.is_none()
                    || widget.is_none_or(|w| w.is_destroyed() || !w.get_mapped())
                    || state.borrow().menus.iter().any(|m| m.widget().get_mapped())
                {
                    let mut state = state.borrow_mut();
                    state.wheels.clear();
                    state.cycling = false;
                    return false;
                }
                let step = state.borrow_mut().wheels.pop_front();
                if let Some(step) = step {
                    let app = app.as_ref().unwrap();
                    app.report(app.cycle_tasks(&home, &state, step));
                }
                let more = !state.borrow().wheels.is_empty();
                if !more {
                    state.borrow_mut().cycling = false;
                }
                more
            })?;
        Ok(())
    }

    fn cycle_tasks(
        &self,
        home: &str,
        input: &Rc<RefCell<InputState>>,
        forward: bool,
    ) -> Result<()> {
        let settings = self.task_settings(home)?;
        if !settings.wheel_cycle {
            return Ok(());
        }
        let (snapshot, metadata) = self.task_scene()?;
        let groups = input.borrow_mut().model.build(
            &snapshot,
            &metadata,
            &settings,
            &self.task_output(home),
        );
        let ids = groups
            .iter()
            .flat_map(|g| g.windows.iter().copied())
            .collect::<Vec<_>>();
        if let Some(id) = cycle_target(&ids, snapshot.active, forward, settings.wrap_cycle) {
            self.perform_task_for(home, id, TaskIntent::Explicit(DesktopTaskAction::Activate))?;
        }
        Ok(())
    }

    /// Opens the list of the windows of a group, or closes it.
    fn toggle_stack(self: &Rc<Self>, home: &str, key: &str) -> Result<()> {
        let Some((group, snapshot, origin, thumbnails)) = self.stack_parts(home, key)? else {
            return Ok(());
        };
        // The list becomes a popup of the panel, which needs the surfaces.
        let stack = Stack::open(self, home, &group, &snapshot, thumbnails, origin)?;
        let orphan = {
            let mut surfaces = self.surfaces.try_borrow_mut()?;
            match surfaces.values_mut().find(|s| s.panel_key == home) {
                Some(surface) => {
                    surface.task_view.stack = Some(stack);
                    None
                }
                None => Some(stack),
            }
        };
        if let Some(stack) = orphan {
            stack.close();
        }
        Ok(())
    }

    /// What the list of a group shows and where, or none if it was open and now is closed.
    fn stack_parts(
        &self,
        home: &str,
        key: &str,
    ) -> Result<Option<(TaskGroup, DesktopSnapshot, Origin, bool)>> {
        let (closing, parts) = {
            let mut surfaces = self.surfaces.try_borrow_mut()?;
            let surface = surfaces.values_mut().find(|s| s.panel_key == home);
            let Some(surface) = surface else {
                return Ok(None);
            };
            if let Some(stack) = surface.task_view.stack.take()
                && !stack.closed()
            {
                (Some(stack), None)
            } else {
                let view = &surface.task_view;
                let group = view.groups.iter().find(|group| group.key == key);
                let (Some(group), Some(button)) = (group, view.group_buttons.get(key)) else {
                    return Ok(None);
                };
                let (Some(placement), Some(layout), Some(snapshot)) =
                    (&surface.placement, &surface.layout, &surface.tasks)
                else {
                    return Ok(None);
                };
                let origin = Origin {
                    button: button.clone(),
                    placement: placement.clone(),
                    edge: layout.edge,
                    bounds: surface.button_bounds(&button.widget()),
                };
                let thumbnails = view.settings.thumbnails;
                (
                    None,
                    Some((group.clone(), snapshot.clone(), origin, thumbnails)),
                )
            }
        };
        if let Some(stack) = closing {
            stack.close();
            return Ok(None);
        }
        Ok(parts)
    }

    fn save_task_order(&self, home: &str, ids: Vec<u32>) -> Result<()> {
        let path = PanelCustomizationStore::path_for(&self.config);
        let mut store = PanelCustomizationStore::load(&path)?;
        let panel = store.panels.get_mut(home).ok_or("panel disappeared")?;
        if panel.tasks.sort != TaskSort::Manual || panel.locked {
            return Ok(());
        }
        panel.tasks.manual_order = ids;
        store.save(&path)?;
        Ok(())
    }

    fn move_task_by(
        &self,
        home: &str,
        input: &Rc<RefCell<InputState>>,
        id: u32,
        delta: i32,
    ) -> Result<()> {
        let settings = self.task_settings(home)?;
        let (snapshot, metadata) = self.task_scene()?;
        let groups = input.borrow_mut().model.build(
            &snapshot,
            &metadata,
            &settings,
            &self.task_output(home),
        );
        let mut ids = groups
            .iter()
            .flat_map(|g| g.windows.iter().copied())
            .collect::<Vec<_>>();
        if let Some(index) = ids.iter().position(|item| *item == id) {
            let target = index as i64 + i64::from(delta);
            if target >= 0 && target < (ids.len() as i64) {
                ids.swap(index, target as usize);
                self.save_task_order(home, ids)?;
            }
        }
        Ok(())
    }

    fn finish_task_reorder(
        &self,
        home: &str,
        id: u32,
        expected: &[u32],
        input: &Rc<RefCell<InputState>>,
    ) -> Result<()> {
        let settings = self.task_settings(home)?;
        if settings.sort != TaskSort::Manual {
            return Ok(());
        }
        let (snapshot, metadata) = self.task_scene()?;
        let mut model = input.borrow().model.clone();
        let groups = model.build(&snapshot, &metadata, &settings, &self.task_output(home));
        let mut current = groups
            .iter()
            .flat_map(|g| g.windows.iter().copied())
            .collect::<Vec<_>>();
        if current != expected {
            return Ok(());
        }
        let pointer = match self.panel_observation(&snapshot).pointer {
            Some((x, y, _)) => (x, y),
            None => return Ok(()),
        };
        let target = input
            .borrow()
            .hits
            .iter()
            .find(|(_, b)| {
                pointer.0 >= b.x()
                    && pointer.0 < b.right()
                    && pointer.1 >= b.y()
                    && pointer.1 < b.bottom()
            })
            .map(|(id, _)| *id);
        let Some(moving) = groups
            .iter()
            .find(|g| g.windows.contains(&id))
            .map(|g| &g.windows)
        else {
            return Ok(());
        };
        if target.is_none_or(|target| moving.contains(&target)) {
            return Ok(());
        }
        current.retain(|item| !moving.contains(item));
        let index = target
            .and_then(|target| current.iter().position(|item| *item == target))
            .unwrap_or(current.len());
        current.splice(index..index, moving.iter().copied());
        self.save_task_order(home, current)
    }

    pub(in super::super) fn task_controls(
        self: &Rc<Self>,
        root: &WidgetBox,
        home: &str,
    ) -> Result<()> {
        let button = Button::new("Task grouping, filters and interactions");
        button
            .widget()
            .set_name(Some("panel-task-preferences-open"))?;
        let home = home.to_owned();
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.task_preferences(&home));
            }
        })?;
        add(root, OwnedWidget::new(button), false)
    }

    fn task_preferences(self: &Rc<Self>, home: &str) -> Result<()> {
        let settings = self.task_settings(home)?;
        let baseline = Rc::new(RefCell::new(settings.clone()));
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Task-list settings apply to this panel.\nCtrl-drag tasks in manual order; middle-drag moves the whole panel item.",
            )),
            false,
        )?;
        for (label, key, value) in [
            (
                "Group windows by application",
                "grouping",
                settings.grouping,
            ),
            (
                "Show pictures of the windows in a group",
                "thumbnails",
                settings.thumbnails,
            ),
            (
                "Include all workspaces",
                "all_workspaces",
                settings.all_workspaces,
            ),
            (
                "Include all monitors",
                "all_monitors",
                settings.all_monitors,
            ),
            (
                "Include urgent windows from other workspaces",
                "include_urgent",
                settings.include_urgent,
            ),
            (
                "Only minimized windows",
                "only_minimized",
                settings.only_minimized,
            ),
            (
                "Wheel cycles through tasks",
                "wheel_cycle",
                settings.wheel_cycle,
            ),
            (
                "Wrap cycling at the ends",
                "wrap_cycle",
                settings.wrap_cycle,
            ),
            (
                "Activate when dragging over a task",
                "drag_activate",
                settings.drag_activate,
            ),
        ] {
            let button = hex_toolkit::CheckButton::new(label);
            button.set_active(value)?;
            button
                .widget()
                .set_name(Some(&format!("task-setting-{key}")))?;
            let weak = Rc::downgrade(self);
            let home = home.to_owned();
            let expected = baseline.clone();
            button.connect_toggled(move |change| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.edit_task_settings(&home, &expected, |s| match key {
                        "grouping" => s.grouping = change.current,
                        "thumbnails" => s.thumbnails = change.current,
                        "all_workspaces" => s.all_workspaces = change.current,
                        "all_monitors" => s.all_monitors = change.current,
                        "include_urgent" => s.include_urgent = change.current,
                        "only_minimized" => s.only_minimized = change.current,
                        "wheel_cycle" => s.wheel_cycle = change.current,
                        "wrap_cycle" => s.wrap_cycle = change.current,
                        "drag_activate" => s.drag_activate = change.current,
                        _ => (),
                    }));
                }
            })?;
            add(&root, OwnedWidget::new(button), false)?;
        }
        add(&root, OwnedWidget::new(Label::new("Sort order:")), false)?;
        let order = crate::settings_controls::sorting(settings.sort)?;
        let group = Rc::new(
            order
                .iter()
                .map(|(sort, button)| (*sort, button.downgrade()))
                .collect::<Vec<_>>(),
        );
        for (sort, button) in order {
            let weak = Rc::downgrade(self);
            let target = home.to_owned();
            let expected = baseline.clone();
            let peers = group.clone();
            button.connect_toggled(move |change| {
                if !change.current {
                    return;
                }
                let previous = expected.borrow().sort;
                if previous != sort
                    && let Some(app) = weak.upgrade()
                    && let Err(error) =
                        app.edit_task_settings(&target, &expected, |s| s.sort = sort)
                {
                    if let Some(old) = peers
                        .iter()
                        .find(|(s, _)| *s == previous)
                        .and_then(|(_, b)| b.upgrade())
                    {
                        let _ = old.set_active(true);
                    }
                    app.report(Err(error));
                }
            })?;
            add(&root, OwnedWidget::new(button), false)?;
        }
        for (label, dwell, value, max) in [
            (
                "Drag dwell (milliseconds)",
                true,
                settings.dwell_ms,
                MAX_DWELL_MS,
            ),
            (
                "Preferred task length (logical pixels)",
                false,
                settings.button_length,
                MAX_TASK_BUTTON_LENGTH,
            ),
        ] {
            add(&root, OwnedWidget::new(Label::new(label)), false)?;
            let spin = hex_toolkit::SpinButton::with_range(
                if dwell { 0.0 } else { 1.0 },
                f64::from(max),
                1.0,
            )?;
            spin.set_value(f64::from(value))?;
            let save = Button::new("Save value");
            let weak = Rc::downgrade(self);
            let home = home.to_owned();
            let expected = baseline.clone();
            let field = spin.clone();
            save.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report((|| -> Result<()> {
                        let value = field.value_as_int()? as u32;
                        app.edit_task_settings(&home, &expected, |s| {
                            if dwell {
                                s.dwell_ms = value
                            } else {
                                s.button_length = value
                            }
                        })
                    })());
                }
            })?;
            add(&root, OwnedWidget::new(spin), false)?;
            add(&root, OwnedWidget::new(save), false)?;
        }
        self.dialog("Task list preferences — Hexface", &root)?;
        Ok(())
    }

    fn edit_task_settings(
        &self,
        home: &str,
        expected: &Rc<RefCell<TaskSettings>>,
        edit: impl FnOnce(&mut TaskSettings),
    ) -> Result<()> {
        let path = PanelCustomizationStore::path_for(&self.config);
        let mut store = PanelCustomizationStore::load(&path)?;
        let panel = store.panels.get_mut(home).ok_or("panel disappeared")?;
        if panel.tasks != *expected.borrow() {
            return Err("Task preferences changed elsewhere; reopen this dialog.".into());
        }
        edit(&mut panel.tasks);
        panel.tasks.validate()?;
        let next = panel.tasks.clone();
        store.save(&path)?;
        expected.replace(next);
        Ok(())
    }
}

impl OutputSurfaces {
    fn refresh_task_dwell(
        &mut self,
        app: &Rc<App>,
        snapshot: &DesktopSnapshot,
        pointer: Option<(i64, i64, u16)>,
    ) -> Result<()> {
        let Some((px, py, mask)) = pointer else {
            self.task_view.dwell.observe(
                self.task_view.started.elapsed(),
                None,
                0,
                Duration::ZERO,
                false,
            );
            return Ok(());
        };
        let Some(placement) = &self.placement else {
            return Ok(());
        };
        let Some(panel) = self.panel.as_ref() else {
            return Ok(());
        };
        let input = self.task_view.input.clone();
        if mask & LEFT_BUTTON_MASK == 0 {
            let (drag, grip) = {
                let mut s = input.borrow_mut();
                s.pressed = None;
                s.xdnd_seen = false;
                (s.manual_drag.take(), s.manual_grip.take())
            };
            if let Some(grip) = grip.and_then(|w| w.upgrade()) {
                let _ = grip.grab_remove();
            }
            // Polling can observe the release before the widget dispatches it. Resolve the same
            // checked edit here; taking the gesture makes both paths mutually exclusive.
            if let Some((id, generation, ids)) = drag {
                if input.borrow().generation == generation {
                    app.finish_task_reorder(&self.panel_key, id, &ids, &input)?;
                }
            }
        }
        let hits = self
            .task_view
            .groups
            .iter()
            .zip(self.task_view.rows.iter())
            .take(self.task_view.visible_count)
            .filter_map(|(g, row)| {
                let w = row.widget();
                let b = w.allocation();
                let (x, y) = w
                    .translate_coordinates(&panel.widget(), 0, 0)
                    .ok()
                    .flatten()?;
                let local = hex_toolkit::desktop_ui::physical_rect(
                    x.into(),
                    y.into(),
                    b.width.into(),
                    b.height.into(),
                    placement.scale,
                )
                .ok()?;
                Some((
                    g.windows[0],
                    hex_toolkit::geometry::PixelRect::new(
                        placement.bounds.x() + local.x(),
                        placement.bounds.y() + local.y(),
                        local.width(),
                        local.height(),
                    )
                    .ok()?,
                ))
            })
            .collect();
        input.borrow_mut().hits = hits;
        let own = input.borrow().pressed.is_some()
            || app.customization.borrow().drag_active()
            || panel.get_group().get_current_grab().is_some_and(|grab| {
                grab.widget_state().get_toplevel().is_ok_and(|root| {
                    hex_toolkit::widget::WidgetParentCapture::capture(&panel.widget())
                        .check(&root)
                        .is_ok()
                })
            });
        let menu = input.borrow().menus.iter().any(|m| m.widget().get_mapped());
        use hex_toolkit::gdk_drag::GdkDropPhase;
        let foreign = input.borrow().xdnd.as_ref().and_then(|(id, weak)| {
            weak.upgrade()
                .filter(|c| {
                    matches!(
                        c.observation().phase,
                        GdkDropPhase::Entered | GdkDropPhase::Positioned
                    )
                })
                .map(|c| (*id, c.get_source_window()))
        });
        let foreign_alive = foreign.as_ref().is_some_and(|(_, source)| {
            app.panel_x11(O::PeerAttributes { window: *source }).is_ok()
        });
        let target = input
            .borrow()
            .hits
            .iter()
            .find(|(_, b)| px >= b.x() && px < b.right() && py >= b.y() && py < b.bottom())
            .map(|(id, _)| *id);
        let source_allowed = !input.borrow().xdnd_seen
            || foreign_alive && foreign.as_ref().is_some_and(|(id, _)| Some(*id) == target);
        let allowed = self.task_view.settings.drag_activate
            && mask & LEFT_BUTTON_MASK != 0
            && !own
            && source_allowed
            && !menu
            && panel.widget().is_visible();
        let id = self.task_view.dwell.observe(
            self.task_view.started.elapsed(),
            target,
            input.borrow().generation,
            Duration::from_millis(u64::from(self.task_view.settings.dwell_ms)),
            allowed,
        );
        if let Some(id) = id {
            if snapshot.active != Some(id) {
                app.perform_task_for(
                    &self.panel_key,
                    id,
                    TaskIntent::Explicit(DesktopTaskAction::Activate),
                )?;
            }
        }
        Ok(())
    }
}

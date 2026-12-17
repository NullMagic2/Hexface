//! Module: hexface.hex_desktop.actions
//! Purpose: Execute native desktop cycling, menus and icon arrangement, beyond command admission.
//! Created: 2026-12-09
//! Architecture: Existing Rust catalog/launch policy and installed SDK widgets/desktop requests
//! supply real effects. Callbacks are generation fenced and queued outside widget dispatch.
use super::input::Action as InputAction;
use super::policy::Policy;
use super::{Action, Result};
use crate::application::ApplicationRuntime;
use crate::desktop_shell::{DesktopShell, DesktopTaskAction};
use crate::gdk_desktop::{GdkMonitorSnapshot, GdkNativeDisplay};
use crate::menu::{Menu, MenuEnvironment, MenuItem};
use crate::panel_applications::{self, ApplicationEntry, MenuInventory};
use crate::{Image, Label, OwnedWidget, Window};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_secs(10);
const TRANSFER_HISTORY_LIMIT: usize = 32;
const CUT_OPACITY: f64 = 0.5;
const MENU_ICON_EDGE: u32 = 16;
const OPACITY_QUANTUM: f64 = 1.0 / 255.0;
pub(super) const STYLE: &str = "#hex-desktop-surface box, #hex-desktop-surface flowbox, #hex-desktop-surface flowboxchild, #hex-desktop-surface fixed, #hex-desktop-surface image, #hex-desktop-surface label { background-color: transparent; } #hex-desktop-surface label { color: white; font-size: 14px; } #hex-desktop-surface .desktop-selected { background-color: rgba(55,123,220,0.45); } #hex-desktop-surface .desktop-cursor {border-color:#9cc9ff;} menu, tooltip { background-color: #f9fafb; color: #17202e; font-size: 14px; border: 1px solid #c9d1dc; padding: 4px; } menuitem { color: #17202e; min-height: 24px; padding: 6px 10px; } menuitem:hover { background-color: #dce8f7; } #hex-desktop-surface menu label, #hex-desktop-surface tooltip label, menu label, tooltip label { color: #17202e; } menuitem.desktop-active label {font-weight:bold;font-style:italic;} menuitem.desktop-urgent label {font-weight:bold;}";
struct IconCell {
    item: super::icon_metadata::Item,
    cell: crate::widget_box::WidgetBox,
    icon: String,
    size: i32,
    theme: u64,
    tooltip: bool,
    placement: super::icon_grid::Placement,
    label: Label,
}
struct View {
    key: String,
    output: String,
    bounds: crate::geometry::PixelRect,
    scale: crate::ScaleFactor,
    root: crate::fixed::Fixed,
    window: Window,
    notice: Label,
    files: crate::fixed::Fixed,
    scroll: super::icon_viewport::Viewport,
    workarea: crate::gdk_desktop::GdkMonitorGeometry,
    geometry: crate::gdk_desktop::GdkMonitorGeometry,
    grid: Option<super::icon_grid::Grid>,
    icons: Vec<IconCell>,
    primary: bool,
}
#[derive(Clone)]
struct LayoutChoice {
    monitor: Option<super::icon_positions::Monitor>,
    candidates: Vec<(usize, super::icon_positions::Config)>,
    backup: Option<PathBuf>,
}
struct LayoutDialog {
    dialog: crate::dialog::DialogWindow,
    choice: LayoutChoice,
    buttons: Vec<(i32, crate::widget::Button)>,
}
struct LauncherJob {
    id: u64,
    output: String,
    desktop: PathBuf,
    directory: PathBuf,
    point: Option<[f64; 2]>,
    ticket: Option<u64>,
    started: bool,
    retired: bool,
}
struct CreationJob {
    id: u64,
    output: String,
    desktop: PathBuf,
    kind: super::creation::Kind,
    destination: super::creation::Destination,
    point: Option<[f64; 2]>,
    inflight: bool,
    retired: bool,
}
enum Request {
    Media(
        u64,
        String,
        super::devices::Device,
        u32,
        super::devices::Operation,
    ),
    EmptyTrash(u64, String, String, u32),
    Selection(
        u64,
        String,
        Vec<super::file_actions::Target>,
        u32,
        InputAction,
    ),
    Create(u64, String, super::creation::Kind, Option<[f64; 2]>),
    Rename(u64, String, Vec<u64>, u32),
    Command(u64, Action),
    ManualPositions(u64, bool),
    Launcher(u64, String, super::launcher::Operation, Option<[f64; 2]>),
    Application(u64, u64, ApplicationEntry, u32),
    Preferences(u64),
    Shortcut(u64, super::shortcuts::Shortcut),
    WindowMenu(
        u64,
        std::sync::Arc<super::window_menu::Scene>,
        super::window_menu::Operation,
        u32,
    ),
    Files(u64, String, Vec<super::file_actions::Target>, u32),
    FileOperation(
        u64,
        String,
        Vec<super::file_actions::Target>,
        u32,
        super::file_actions::Operation,
    ),
    WindowIcon(u64, super::window_icons::Receipt, String, DesktopTaskAction),
}
impl Request {
    fn generation(&self) -> u64 {
        match self {
            Self::Media(g, _, _, _, _)
            | Self::EmptyTrash(g, _, _, _)
            | Self::Selection(g, _, _, _, _)
            | Self::Create(g, _, _, _)
            | Self::Rename(g, _, _, _)
            | Self::FileOperation(g, _, _, _, _)
            | Self::Launcher(g, _, _, _)
            | Self::Command(g, _)
            | Self::ManualPositions(g, _)
            | Self::Shortcut(g, _)
            | Self::Preferences(g)
            | Self::Application(g, _, _, _)
            | Self::WindowMenu(g, _, _, _)
            | Self::WindowIcon(g, _, _, _)
            | Self::Files(g, _, _, _) => *g,
        }
    }
}
struct WorkspaceDialog {
    dialog: crate::dialog::DialogWindow,
    buttons: Vec<(i32, crate::widget::Button)>,
}
pub(super) struct Actions {
    popup_app_revision: Option<u64>,
    popup_window_scene: Option<std::sync::Arc<super::window_menu::Scene>>,
    applications_worker: super::applications_menu::Worker,
    window_menu_worker: super::window_menu::Worker,
    workspace_dialog: Option<WorkspaceDialog>,
    workspace_answers: Rc<RefCell<VecDeque<(super::window_menu::Scene, u32, bool)>>>,
    dnd: super::dnd_native::Runtime,
    media_worker: super::devices::Worker,
    media_outcomes: VecDeque<Value>,
    clipboard: super::clipboard::Runtime,
    paste_worker: super::transfers::Worker,
    paste_destination: Option<(String, super::file_actions::Target, u32)>,
    paste_receipt: Option<super::clipboard::Paste>,
    paste_retired: bool,
    transfer_outcomes: VecDeque<Value>,
    creation_worker: super::creation::Worker,
    creation_catalog: super::creation::Catalog,
    creation_catalog_pending: Option<u64>,
    creation_catalog_serial: u64,
    creation_catalog_poll: Instant,
    creation_prompt: Option<super::creation::Prompt>,
    creation_job: Option<CreationJob>,
    creation_serial: u64,
    creation_outcomes: VecDeque<Value>,
    launcher_worker: super::launcher::Worker,
    launcher_job: Option<LauncherJob>,
    launcher_serial: u64,
    launcher_outcomes: VecDeque<Value>,
    pending_drag: Option<(
        u64,
        super::icon_positions::Document,
        super::icon_positions::Document,
    )>,
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    backend: DesktopShell,
    path: PathBuf,
    directory: PathBuf,
    directory_override: Option<PathBuf>,
    file_worker: super::file_model::Worker,
    file_actions: super::file_actions::Worker,
    file_caps: super::file_actions::Status,
    file_serial: u64,
    file_outcomes: Vec<super::file_actions::Outcome>,
    settings_edits: Vec<std::sync::mpsc::Receiver<std::result::Result<(), String>>>,
    input_error: Option<String>,
    popup_override: Option<(String, [i32; 2], Vec<String>, u32)>,
    popup_targets: Vec<super::file_actions::Target>,
    popup_ids: Vec<(u64, String)>,
    popup_mode: u8,
    popup_output: Option<String>,
    popup_context: Option<String>,
    popup_closed: Rc<Cell<bool>>,
    focus_returned: bool,
    window_worker: super::window_icons::Worker,
    window_model: super::window_icons::Model,
    window_error: Option<String>,
    window_positions: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, super::icon_grid::Cell>,
    >,
    current_mode: u8,
    file_items: Vec<super::icon_metadata::Item>,
    file_error: Option<String>,
    file_diagnostics: Vec<String>,
    thumbnail_observation: Option<super::capabilities::Observation>,
    file_events: Vec<super::file_model::Event>,
    file_generation: u64,
    file_observed_generation: u64,
    file_source: Option<super::file_model::Source>,
    position_worker: super::icon_positions::Worker,
    positions: Option<super::icon_positions::Document>,
    position_error: Option<String>,
    position_warning: Option<String>,
    position_read_only: bool,
    layout_error: Option<String>,
    assignments: super::layout_assignment::Assignments,
    layout_loader: super::layout_migration::Worker,
    layout_request: Option<super::layout_migration::Request>,
    layout_epoch: u64,
    density_epoch: Rc<std::cell::Cell<u64>>,
    density_observed: u64,
    layout_loaded: Option<super::layout_migration::Update>,
    layout_dialog: Option<LayoutDialog>,
    layout_answers: Rc<RefCell<VecDeque<(LayoutChoice, i32)>>>,
    position_backup: Option<PathBuf>,
    recovery_dismissed: Option<PathBuf>,
    icon_theme_revision: u64,
    icon_preference: Option<crate::xfconf::Binding<String>>,
    icon_theme_poll: Instant,
    icon_theme_watch: Option<crate::file_watch::FileWatch>,
    policy: Policy,
    views: Vec<View>,
    menus: Vec<Menu>,
    items: Vec<Value>,
    kind: Option<bool>,
    generation: u64,
    pending: Rc<RefCell<VecDeque<Request>>>,
    error: Option<String>,
    settings: Option<super::settings::Snapshot>,
    screen: u32,
    workspaces: super::workspaces::Group,
    workspace_generation: u64,
    session_exit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    renderer: super::backdrop_resources::Renderer,
    backdrop_outputs: Vec<super::monitors::Monitor>,
    span_controller: super::spanning::Controller,
    cycles: RefCell<super::cycle_runtime::Runtime>,
    retirement: Option<Value>,
}
impl Actions {
    pub(super) fn new(
        runtime: &ApplicationRuntime,
        display: &GdkNativeDisplay,
        config: &Path,
        session_exit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            popup_app_revision: None,
            popup_window_scene: None,
            applications_worker: super::applications_menu::Worker::new(),
            window_menu_worker: super::window_menu::Worker::new(display.get_name().to_owned()),
            workspace_dialog: None,
            workspace_answers: Default::default(),
            dnd: super::dnd_native::Runtime::new(runtime, display),
            media_worker: Default::default(),
            media_outcomes: VecDeque::new(),
            clipboard: super::clipboard::Runtime::new(runtime, display),
            paste_worker: Default::default(),
            paste_destination: None,
            paste_receipt: None,
            paste_retired: false,
            transfer_outcomes: VecDeque::new(),
            creation_worker: super::creation::Worker::new(),
            creation_catalog: Default::default(),
            creation_catalog_pending: None,
            creation_catalog_serial: 0,
            creation_catalog_poll: Instant::now() - Duration::from_secs(2),
            creation_prompt: None,
            creation_job: None,
            creation_serial: 0,
            creation_outcomes: VecDeque::new(),
            launcher_worker: super::launcher::Worker::new(),
            launcher_job: None,
            launcher_serial: 0,
            launcher_outcomes: VecDeque::new(),
            pending_drag: None,
            runtime: runtime.clone(),
            display: display.clone(),
            backend: DesktopShell::new(display),
            path: Policy::path_for(config),
            directory: PathBuf::new(),
            directory_override: None,
            file_worker: super::file_model::Worker::new(),
            file_actions: super::file_actions::Worker::new(
                crate::uri_launcher::DesktopDirectories::from_environment()
                    .config
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("/invalid-config"))
                    .join("xfce4/desktop/accels.scm"),
            ),
            file_caps: Default::default(),
            file_serial: 0,
            file_outcomes: vec![],
            settings_edits: vec![],
            input_error: None,
            popup_override: None,
            popup_targets: vec![],
            popup_ids: vec![],
            popup_mode: 0,
            popup_output: None,
            popup_context: None,
            popup_closed: Rc::new(Cell::new(false)),
            focus_returned: false,
            window_worker: super::window_icons::Worker::new(display.get_name().into()),
            window_model: Default::default(),
            window_error: None,
            window_positions: Default::default(),
            current_mode: 0,
            file_items: vec![],
            file_error: None,
            file_diagnostics: vec![],
            thumbnail_observation: None,
            file_events: vec![],
            file_generation: 0,
            file_observed_generation: 0,
            file_source: None,
            position_worker: super::icon_positions::Worker::new({
                let roots = crate::uri_launcher::DesktopDirectories::from_environment();
                roots
                    .config
                    .first()
                    .cloned()
                    .unwrap_or_else(|| std::path::PathBuf::from("/invalid-config"))
                    .join(format!(
                        "xfce4/desktop/icons.screen{}.yaml",
                        display.get_default_screen().get_number()
                    ))
            }),
            positions: None,
            position_error: None,
            position_warning: None,
            position_read_only: false,
            layout_error: None,
            assignments: Default::default(),
            layout_loader: super::layout_migration::Worker::new(),
            layout_request: None,
            layout_epoch: 0,
            density_epoch: Rc::new(std::cell::Cell::new(0)),
            density_observed: 0,
            layout_loaded: None,
            layout_dialog: None,
            layout_answers: Rc::new(RefCell::new(VecDeque::new())),
            position_backup: None,
            recovery_dismissed: None,
            icon_theme_revision: runtime.window_environment().icon_theme().revision(),
            icon_preference: crate::xfconf::Binding::icon_theme(
                runtime.window_environment().icon_theme(),
            )
            .ok(),
            icon_theme_poll: Instant::now(),
            icon_theme_watch: None,
            policy: Policy::default(),
            views: vec![],
            menus: vec![],
            items: vec![],
            kind: None,
            generation: 0,
            pending: Rc::new(RefCell::new(VecDeque::new())),
            error: None,
            settings: None,
            screen: display.get_default_screen().get_number() as u32,
            workspaces: Default::default(),
            workspace_generation: 0,
            session_exit,
            renderer: super::backdrop_resources::Renderer::new(),
            backdrop_outputs: vec![],
            span_controller: Default::default(),
            cycles: RefCell::new(super::cycle_runtime::Runtime::new()),
            retirement: None,
        }
    }
    fn current(&self) -> Result<()> {
        if self.retirement.is_some()
            || super::signals::pending().is_some()
            || self.session_exit.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Desktop action generation is stopping".into());
        }
        Ok(())
    }
    pub(super) fn update_workspaces(&mut self, group: super::workspaces::Group) -> Result<bool> {
        self.current()?;
        group.validate()?;
        if self.workspaces == group {
            return Ok(false);
        }
        self.close();
        self.workspace_generation = self
            .workspace_generation
            .checked_add(1)
            .ok_or("Desktop workspace generation exhausted")?;
        self.renderer.invalidate();
        self.workspaces = group;
        Ok(true)
    }
    pub(super) fn apply_settings(&mut self, settings: super::settings::Snapshot) -> Result<()> {
        self.cancel_paste();
        // Retire the old receipt before admitting replacement settings, including a
        // replacement whose geometry/color validation will refuse publication.
        self.renderer.invalidate();
        self.close();
        self.settings = Some(settings);
        self.watch_files()?;
        self.refresh_icons(false)
    }
    fn configured(&self, path: &str) -> Option<&crate::xfconf::XfconfValue> {
        self.settings.as_ref().and_then(|s| s.explicit(path))
    }
    fn flag(&self, path: &str, fallback: bool) -> bool {
        match self.configured(path) {
            Some(crate::xfconf::XfconfValue::Bool(b)) => *b,
            _ => fallback,
        }
    }
    fn icon_size(&self) -> i32 {
        match self.configured("/desktop-icons/icon-size") {
            Some(crate::xfconf::XfconfValue::U32(n)) => *n as i32,
            _ => 32,
        }
    }
    fn icon_mode(&self) -> u8 {
        if !self.policy.icons {
            return 0;
        }
        match self.configured("/desktop-icons/style") {
            Some(crate::xfconf::XfconfValue::I32(n)) => *n as u8,
            _ => 2,
        }
    }
    fn icons_enabled(&self) -> bool {
        self.icon_mode() == 2
    }
    fn local_backdrop_prefix(&self, output: &str) -> Option<String> {
        let number = match self
            .settings
            .as_ref()
            .and_then(|s| s.values.get("/backdrop/single-workspace-number"))
        {
            Some(super::settings::Observation {
                value: crate::xfconf::XfconfValue::I32(n),
                ..
            }) => *n as u32,
            _ => 0,
        };
        let workspace = self
            .workspaces
            .selected(self.flag("/backdrop/single-workspace-mode", true), number)?;
        super::workspaces::backdrop_key(self.screen, output, workspace).ok()
    }
    pub(super) fn observe_backdrop_outputs(
        &mut self,
        outputs: &[super::monitors::Monitor],
    ) -> Result<()> {
        self.span_controller.update(outputs)?;
        if self.backdrop_outputs != outputs {
            self.renderer.invalidate();
        }
        self.backdrop_outputs = outputs.to_vec();
        Ok(())
    }
    fn span_prefix(&self) -> Option<String> {
        let owner = self.span_controller.output(&self.backdrop_outputs)?;
        let prefix = self.local_backdrop_prefix(owner)?;
        matches!(
            self.configured(&format!("{prefix}/image-style")),
            Some(crate::xfconf::XfconfValue::I32(6))
        )
        .then_some(prefix)
    }
    fn backdrop_prefix(&self, output: &str) -> Option<String> {
        self.span_prefix()
            .or_else(|| self.local_backdrop_prefix(output))
    }
    pub(super) fn reload(&mut self, directory: Option<PathBuf>) -> Result<()> {
        self.cancel_paste();
        self.cancel_creation();
        self.creation_catalog_pending = None;
        self.creation_catalog_poll = Instant::now() - Duration::from_secs(2);
        self.launcher_worker.cancel();
        self.pending_drag = None;
        self.dnd.cancel("Layout policy changed");
        self.dnd.cancel("Desktop generation changed");
        self.close();
        self.renderer.invalidate();
        self.file_actions.cancel();
        self.directory_override = directory;
        self.dismiss_layout();
        self.layout_epoch = self.layout_epoch.wrapping_add(1);
        self.assignments = Default::default();
        self.layout_request = None;
        self.layout_loaded = None;
        self.recovery_dismissed = None;
        self.position_backup = None;
        self.position_read_only = false;
        self.position_error = None;
        self.position_worker.reload();
        self.positions = None;
        self.policy = Policy::load(&self.path)?;
        self.watch_files()?;
        self.refresh_icons(false)
    }
    pub(super) fn view(
        &mut self,
        key: &str,
        monitor: &GdkMonitorSnapshot,
        primary: bool,
        window: &Window,
    ) -> Result<crate::fixed::Fixed> {
        let outer = crate::fixed::Fixed::new();
        let scroll = super::icon_viewport::Viewport::new()?;
        scroll.bind(&window.widget())?;
        self.dnd
            .bind_view(&monitor.plug_name, &window.widget(), &scroll)?;
        let files = scroll.files.clone();
        let notice = Label::new("");
        notice.widget().set_name(Some("hex-desktop-notice"))?;
        notice.set_line_wrap(true)?;
        notice.set_max_width_chars(64)?;
        notice.widget().set_no_show_all(true)?;
        window.widget().set_can_focus(true)?;
        outer.put(&OwnedWidget::new(self.renderer.layer(key)?), 0, 0)?;
        outer.put(&OwnedWidget::new(files.clone()), 0, 0)?;
        outer.put(&OwnedWidget::new(scroll.band.clone()), 0, 0)?;
        outer.put(
            &OwnedWidget::new(notice.clone()),
            8,
            (monitor.geometry.height as i32 - 64).max(8),
        )?;
        let epoch = self.density_epoch.clone();
        window.widget().connect_scale_changed(move |_| {
            epoch.set(epoch.get().wrapping_add(1));
        });
        self.views.push(View {
            key: key.into(),
            output: monitor.plug_name.clone(),
            bounds: monitor.native_bounds,
            scale: monitor.scale,
            root: outer.clone(),
            window: window.clone(),
            notice,
            files,
            scroll,
            workarea: monitor.workarea,
            geometry: monitor.geometry,
            grid: None,
            icons: vec![],
            primary,
        });
        Ok(outer)
    }
    pub(super) fn reconcile_views(&mut self, monitors: &[super::monitors::Monitor]) -> Result<()> {
        self.cancel_paste();
        self.dnd.cancel("Desktop generation changed");
        self.file_actions.cancel();
        self.close();
        self.dismiss_layout();
        self.layout_epoch = self.layout_epoch.wrapping_add(1);
        self.assignments.deferred.clear();
        self.views
            .retain(|view| monitors.iter().any(|m| m.key == view.key));
        for monitor in monitors {
            if let Some(view) = self.views.iter_mut().find(|v| v.key == monitor.key) {
                view.bounds = monitor.snapshot.native_bounds;
                view.scale = monitor.snapshot.scale;
                view.workarea = monitor.snapshot.workarea;
                view.geometry = monitor.snapshot.geometry;
                view.primary = monitor.snapshot.primary;
            }
        }
        self.views.sort_by_key(|v| {
            monitors
                .iter()
                .position(|m| m.key == v.key)
                .unwrap_or(usize::MAX)
        });
        // Primary metadata may be absent on a backend; the first admitted desktop owns files.
        if !self.views.iter().any(|v| v.primary) {
            if let Some(view) = self.views.first_mut() {
                view.primary = true;
            }
        }
        self.watch_files()?;
        self.refresh_icons(false)
    }
    fn cancel_paste(&mut self) {
        self.window_menu_worker.cancel();
        if let Some(d) = self.workspace_dialog.take() {
            d.dialog.window().widget().destroy();
        }
        self.workspace_answers.borrow_mut().clear();
        self.media_worker.cancel();
        self.clipboard.cancel();
        self.paste_destination = None;
        self.paste_retired = true;
        self.paste_worker.cancel();
    }
    pub(super) fn cancel_files(&mut self) {
        self.cancel_paste();
        self.cancel_creation();
        self.launcher_worker.cancel();
        self.dnd.cancel("Desktop generation changed");
        self.window_worker.enable(false);
        self.file_actions.cancel();
        self.file_worker.pause();
    }
    fn watch_files(&mut self) -> Result<()> {
        if !self.icons_enabled() {
            self.file_worker.pause();
            return Ok(());
        }
        let source = super::file_model::Source::environment(
            &self.path.with_extension("json"),
            self.directory_override.clone(),
            self.flag("/desktop-icons/show-thumbnails", true),
        );
        // Source hints are adjacent to the action profile, independent of display scaling.
        let source = super::file_model::Source {
            hints: self.path.with_extension("metadata.json"),
            raster_edge: self
                .views
                .iter()
                .map(|v| super::assets::physical_edge(self.icon_size() as u32, v.scale))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .max()
                .unwrap_or(super::assets::DEFAULT_ICON_EDGE),
            raster_epoch: self.density_epoch.get(),
            ..source
        };
        let density_only = self.file_source.as_ref().is_some_and(|old| {
            let mut same = source.clone();
            same.raster_edge = old.raster_edge;
            same.raster_epoch = old.raster_epoch;
            same == *old
        });
        self.file_source = Some(source.clone());
        let generation = self.file_worker.submit(source)?;
        if self.file_generation != generation {
            self.file_generation = generation;
            if !density_only {
                self.file_items.clear();
            }
            self.file_error = None;
        }
        Ok(())
    }
    pub(super) fn poll_files(&mut self) -> Result<()> {
        self.current()?;
        if self.density_observed != self.density_epoch.get() {
            self.density_observed = self.density_epoch.get();
            self.dnd.cancel("Desktop density changed");
            self.close();
            for view in &mut self.views {
                view.scale = view.window.widget().get_scale_factor()?;
                view.scroll.cancel();
            }
            self.watch_files()?;
            self.refresh_icons(false)?;
        }
        let mut changed = false;
        let caps = self.file_actions.status();
        if caps.revision != self.file_caps.revision {
            // A capability poll completes twice a second. Only shortcut
            // changes require rebinding the icon views.
            changed |= self.file_caps.accels != caps.accels;
            self.file_caps = caps;
        }
        for outcome in self.file_actions.poll() {
            if let Some(error) = &outcome.error {
                self.input_failure(error.clone());
            }
            self.file_outcomes.push(outcome);
            if self.file_outcomes.len() > 64 {
                self.file_outcomes.remove(0);
            }
        }
        let mut completed = vec![];
        for (i, reply) in self.settings_edits.iter().enumerate() {
            if let Ok(result) = reply.try_recv() {
                completed.push((i, result));
            }
        }
        for (i, result) in completed.into_iter().rev() {
            self.settings_edits.remove(i);
            if let Err(error) = result {
                self.input_failure(error);
            }
        }
        for view in &self.views {
            view.scroll.tick();
        }
        self.window_worker.enable(self.icon_mode() == 1);
        if let Some(update) = self.window_worker.poll() {
            let previous = self.window_model.records.clone();
            self.window_error = update.error;
            self.window_model.set_images(update.images);
            if let Err(e) = self.window_model.reconcile(update.windows) {
                self.window_error = Some(e.to_string());
            }
            if self.popup_context.as_deref() == Some("window")
                && previous != self.window_model.records
            {
                self.finish_popup();
            }
            changed = true;
        }
        if let Some(update) = self.position_worker.poll() {
            if let Some((ticket, before, expected)) = self.pending_drag.take() {
                let drag_changed = drag_keys(&before, &expected);
                if update.saved
                    && drag_changed.iter().all(|key| {
                        drag_locations(&update.document, key) == drag_locations(&expected, key)
                    })
                {
                    self.dnd.finish_move(ticket, Ok(()));
                } else if update.read_only || update.error.is_some() {
                    if let Some(current) = &mut self.positions {
                        for c in &mut current.configs {
                            for key in &drag_changed {
                                c.icons.remove(key);
                            }
                        }
                        for (index, c) in before.configs.iter().enumerate() {
                            if let Some(target) = current.configs.get_mut(index) {
                                for key in &drag_changed {
                                    if let Some(pos) = c.icons.get(key) {
                                        target.icons.insert(key.clone(), *pos);
                                    }
                                }
                            }
                        }
                    }
                    self.dnd.finish_move(
                        ticket,
                        Err(std::io::Error::other(
                            update
                                .error
                                .clone()
                                .unwrap_or_else(|| "Position save failed".into()),
                        )),
                    );
                    changed = true;
                } else {
                    self.pending_drag = Some((ticket, before, expected));
                }
            }
            self.position_backup = update.backup;
            self.position_error = update.error;
            self.position_warning = update.warning;
            self.position_read_only = update.read_only;
            if self.positions.is_none() {
                self.positions = Some(update.document);
                changed = true;
            }
        }
        if let Some(update) = self.layout_loader.poll() {
            if self.layout_request.as_ref() == Some(&update.request) {
                self.layout_loaded = Some(update);
                changed = true;
            }
        }
        if self.layout_responses()? {
            changed = true;
        }
        if let Some(snapshot) = self.file_worker.poll() {
            // Keep diagnostics and service state current without redrawing
            // every icon when only a thumbnailer warning has changed.
            let directory = snapshot.directory.unwrap_or_default();
            changed |= self.directory != directory
                || self.file_observed_generation != snapshot.generation
                || self.file_items.len() != snapshot.items.len()
                || self.file_items.iter().zip(&snapshot.items)
                    .any(|(a, b)| a.id != b.id || !a.same_icon(b));
            if !changed {
                for item in snapshot.items.iter().filter(|i| matches!(i.kind,
                    super::icon_policy::Kind::Home | super::icon_policy::Kind::Filesystem)) {
                    for cell in self.views.iter_mut().flat_map(|v| &mut v.icons) {
                        if cell.item.id == item.id {
                            cell.item.stamp = item.stamp.clone();
                            cell.item.target_stamp = item.target_stamp.clone();
                        }
                    }
                }
            }
            self.directory = directory;
            if let Some(mut candidate) = self.positions.clone() {
                match super::rename::carry_positions(
                    &mut candidate,
                    &self.file_items,
                    &snapshot.items,
                ) {
                    Ok(true) => {
                        if self.position_read_only {
                            // Preserve the visible position for this session, while making
                            // clear that the source position store cannot retain the rename.
                            self.positions = Some(candidate);
                            self.position_warning = Some("Renamed icon positions are temporary: the position store is read-only".into());
                        } else {
                            match self.position_worker.submit(candidate.clone()) {
                                Ok(()) => self.positions = Some(candidate),
                                Err(error) => {
                                    self.position_error = Some(format!(
                                        "Renamed icon positions could not be queued: {error}"
                                    ))
                                }
                            }
                        }
                    }
                    Ok(false) => (),
                    Err(error) => self.position_warning = Some(error.to_string()),
                }
            }
            self.file_observed_generation = snapshot.generation;
            self.file_items = snapshot.items;
            self.file_error = snapshot.error;
            self.file_diagnostics = snapshot.diagnostics;
            self.thumbnail_observation = snapshot.thumbnail;
            self.file_events = snapshot.events;
        }
        if let Some(binding) = &self.icon_preference {
            binding.sync();
        }
        let theme = self.runtime.window_environment().icon_theme();
        let interval = if self.icon_theme_watch.is_some() {
            60
        } else {
            1
        };
        if self.icon_theme_poll.elapsed() >= Duration::from_secs(interval)
            || self
                .icon_theme_watch
                .as_ref()
                .is_some_and(|watch| watch.changed())
            || self.icon_theme_revision != theme.revision()
        {
            self.icon_theme_watch = crate::file_watch::FileWatch::new().and_then(|mut watch| {
                for path in theme.get_search_path() {
                    watch.add(&path, true)?;
                    // Theme installers replace index.theme and icon-theme.cache.
                    if let Ok(entries) = std::fs::read_dir(path) {
                        for entry in entries.take(256).flatten() {
                            let child = entry.path();
                            if child.is_dir() {
                                watch.add(&child, true)?;
                            }
                        }
                    }
                }
                Some(watch)
            });
            theme.rescan_if_needed()?;
            self.icon_theme_poll = Instant::now();
        }
        if theme.revision() != self.icon_theme_revision {
            self.icon_theme_revision = theme.revision();
            changed = true;
        }
        if changed {
            self.refresh_icons(false)?;
            if !self.popup_ids.is_empty() && !self.popup_files_current() {
                self.finish_popup();
            }
        }
        Ok(())
    }
    fn visibility(&self) -> super::icon_policy::Visibility {
        let file = "/desktop-icons/file-icons/";
        super::icon_policy::Visibility {
            enabled: self.icons_enabled(),
            primary_only: self.flag("/desktop-icons/primary", false),
            hidden: self.flag("/desktop-icons/show-hidden-files", false),
            // A clean desktop by default: Computer, Documents, Trash and Settings.
            home: self.flag(&format!("{file}show-home"), false),
            documents: self.flag(&format!("{file}show-documents"), true),
            settings: self.flag(&format!("{file}show-settings"), true),
            filesystem: self.flag(&format!("{file}show-filesystem"), true),
            trash: self.flag(&format!("{file}show-trash"), true),
            removable: self.flag(&format!("{file}show-removable"), false),
            network: self.flag(&format!("{file}show-network-removable"), true),
            device: self.flag(&format!("{file}show-device-removable"), true),
            fixed: self.flag(&format!("{file}show-device-fixed"), true),
            unknown: self.flag(&format!("{file}show-unknown-removable"), true),
        }
    }
    fn files(&self, sorted: bool) -> Result<Vec<super::icon_metadata::Item>> {
        let policy = self.visibility();
        let mut items = self
            .file_items
            .iter()
            .filter(|i| policy.accepts(&i.kind, i.available))
            .cloned()
            .collect::<Vec<_>>();
        let rank = |name: &str| {
            self.policy
                .icon_order
                .iter()
                .position(|n| n == name)
                .unwrap_or(usize::MAX)
        };
        // Use the installed SDK's locale-aware string sorter (the same NFKC/runtime
        // collation used by its GTK-compatible stores), then source priority buckets.
        use crate::column_store::{
            ColumnIter, ColumnListStore, ColumnSortColumn, ColumnType, ColumnValue,
        };
        let store = ColumnListStore::new(&[ColumnType::String])?;
        for file in &items {
            store.insert_with_values(-1, &[(0, ColumnValue::String(Some(file.name.clone())))])?;
        }
        store.set_sort_column_id(
            ColumnSortColumn::Column(0),
            crate::tree_model_sort::TreeSortOrder::Ascending,
        )?;
        let mut locale_order = std::collections::BTreeMap::new();
        let mut iter = ColumnIter::default();
        if store.get_iter_first(&mut iter)? {
            loop {
                if let ColumnValue::String(Some(name)) = store.get_value(&iter, 0)? {
                    let position = locale_order.len();
                    locale_order.insert(name, position);
                }
                if !store.iter_next(&mut iter)? {
                    break;
                }
            }
        }
        // System icons lead the grid: Computer, Home, Documents, Trash, Settings.
        let place = |kind: &super::icon_policy::Kind| {
            use super::{icon_policy::Kind, shortcuts::Shortcut};
            match kind {
                Kind::Filesystem => 0,
                Kind::Home => 1,
                Kind::Shortcut(Shortcut::Documents) => 2,
                Kind::Trash | Kind::Shortcut(Shortcut::Trash) => 3,
                Kind::Shortcut(Shortcut::Settings) => 4,
                _ => 5,
            }
        };
        items.sort_by_key(|f| {
            (
                if sorted { 0 } else { rank(&f.order_key()) },
                place(&f.kind),
                !f.directory,
                locale_order.get(&f.name).copied().unwrap_or(usize::MAX),
            )
        });
        Ok(items)
    }
    fn position_path(&self) -> PathBuf {
        crate::uri_launcher::DesktopDirectories::from_environment()
            .config
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("/invalid-config"))
            .join(format!("xfce4/desktop/icons.screen{}.yaml", self.screen))
    }
    fn position_monitor(view: &View) -> super::icon_positions::Monitor {
        super::icon_positions::Monitor {
            id: view.output.clone(),
            display_name: view.output.clone(),
            geometry: [
                view.geometry.x.round() as i32,
                view.geometry.y.round() as i32,
                view.geometry.width.round() as i32,
                view.geometry.height.round() as i32,
            ],
        }
    }
    fn absolute_workarea(view: &View) -> super::icon_grid::Area {
        super::icon_grid::Area {
            x: view.workarea.x.round() as i32,
            y: view.workarea.y.round() as i32,
            width: view.workarea.width.max(0.0).floor() as u32,
            height: view.workarea.height.max(0.0).floor() as u32,
        }
    }
    fn resolve_layouts(&mut self, doc: &mut super::icon_positions::Document) -> Result<()> {
        use super::layout_assignment::Match;
        let outputs = self.views.iter().map(|v| v.output.clone()).collect();
        self.assignments.retain(&outputs, doc);
        let request = super::layout_migration::Request {
            generation: self.layout_epoch,
            directory: self.position_path().parent().unwrap().into(),
            screen: self.screen,
            areas: self.views.iter().map(Self::absolute_workarea).collect(),
        };
        if self.layout_request.as_ref() != Some(&request) {
            self.layout_loader.submit(request.clone());
            self.layout_request = Some(request);
            self.layout_loaded = None;
        }
        let monitors = self
            .views
            .iter()
            .map(|v| {
                (
                    Self::position_monitor(v),
                    u8::from(!v.primary),
                    Self::absolute_workarea(v),
                )
            })
            .collect::<Vec<_>>();
        // Reserve exact identities first so a same-sized newly connected output cannot steal one.
        for (monitor, level, _) in &monitors {
            if doc
                .configs
                .iter()
                .any(|c| c.monitors.contains_key(&monitor.id))
            {
                if let Match::Assigned(i) = self.assignments.find(doc, monitor, *level) {
                    self.assignments
                        .assign(doc, monitor.clone(), i)
                        .map_err(std::io::Error::other)?;
                }
            }
        }
        for (monitor, level, area) in monitors {
            match self.assignments.find(doc, &monitor, level) {
                Match::Assigned(i) => self
                    .assignments
                    .assign(doc, monitor, i)
                    .map_err(std::io::Error::other)?,
                Match::Choose(candidates) => {
                    if self.flag("/desktop-icons/always-auto-assign-layouts", false) {
                        self.assignments
                            .assign(doc, monitor, candidates[0])
                            .map_err(std::io::Error::other)?;
                    } else if self.layout_dialog.is_none() {
                        self.open_layout(LayoutChoice {
                            monitor: Some(monitor),
                            candidates: candidates
                                .iter()
                                .map(|i| (*i, doc.configs[*i].clone()))
                                .collect(),
                            backup: None,
                        })?;
                    }
                }
                Match::Deferred => (),
                Match::Missing => {
                    let Some(loaded) = self.layout_loaded.as_ref() else {
                        continue;
                    };
                    if let Some(error) = &loaded.error {
                        self.layout_error = Some(error.clone());
                        self.assignments.deferred.insert(monitor.id);
                        continue;
                    }
                    if doc.configs.len() >= 64 {
                        self.layout_error = Some("Position config capacity".into());
                        continue;
                    }
                    let mut config = super::icon_positions::Config {
                        level,
                        monitors: Default::default(),
                        icons: Default::default(),
                    };
                    if !loaded.positions.is_empty() {
                        match super::layout_migration::union(&loaded.request.areas).and_then(
                            |total| {
                                super::layout_migration::range(total, area, self.icon_size() as u32)
                            },
                        ) {
                            Ok(range) => {
                                config = super::layout_migration::import(
                                    &loaded.positions,
                                    range,
                                    monitor.clone(),
                                    level,
                                )
                            }
                            Err(error) => {
                                self.layout_error = Some(error.to_string());
                                self.assignments.deferred.insert(monitor.id);
                                continue;
                            }
                        }
                    }
                    let index = doc.configs.len();
                    doc.configs.push(config);
                    self.assignments
                        .assign(doc, monitor, index)
                        .map_err(std::io::Error::other)?;
                }
            }
        }
        Ok(())
    }
    fn open_layout(&mut self, choice: LayoutChoice) -> Result<()> {
        use crate::dialog::{DialogWindow, ResponseId};
        let dialog = DialogWindow::with_environment(
            Some(if choice.monitor.is_some() {
                "Choose desktop icon layout"
            } else {
                "Recover desktop icon positions"
            }),
            false,
            &self.runtime.window_environment(),
        )?;
        dialog.window().set_default_size(520, 360)?;
        if let Some(view) = self
            .views
            .iter()
            .find(|v| choice.monitor.as_ref().is_some_and(|m| m.id == v.output))
            .or_else(|| self.views.first())
        {
            dialog.window().set_transient_for(Some(&view.window))?;
        }
        dialog.window().set_modal(true)?;
        let label = Label::new(&if let Some(m) = &choice.monitor {
            format!(
                "Several saved layouts match {}. Choose a layout, create a new one, or keep a temporary layout.",
                m.display_name
            )
        } else {
            format!(
                "The invalid position file is preserved. A private backup is saved at {}. Reset only if you want a new layout.",
                choice.backup.as_ref().unwrap().display()
            )
        });
        label.set_line_wrap(true)?;
        label.set_max_width_chars(52)?;
        dialog
            .get_content_area()
            .pack_start(OwnedWidget::new(label), false, true, 8)?;
        let list =
            crate::widget_box::WidgetBox::new(crate::box_layout::BoxOrientation::Vertical, 6);
        let mut buttons = vec![];
        for (index, config) in &choice.candidates {
            let names = config
                .monitors
                .values()
                .map(|m| m.display_name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let button = crate::widget::Button::new_with_label(format!(
                "{} — {} saved positions",
                names,
                config.icons.len()
            ));
            let response = 1000 + *index as i32;
            let d = dialog.downgrade();
            button.connect_clicked(move |_| {
                if let Some(d) = d.upgrade() {
                    let _ = d.response(ResponseId::new(response));
                }
            })?;
            list.pack_start(OwnedWidget::new(button.clone()), false, true, 0)?;
            buttons.push((response, button));
        }
        if !choice.candidates.is_empty() {
            let scroller = crate::scrolled_window::ScrolledWindow::new()?;
            scroller.widget().set_size_request(480, 180)?;
            scroller.set_child(Some(OwnedWidget::new(list)))?;
            dialog
                .get_content_area()
                .pack_start(OwnedWidget::new(scroller), true, true, 0)?;
        }
        let accept = dialog.add_button(
            if choice.monitor.is_some() {
                "Create new layout"
            } else {
                "Reset positions"
            },
            ResponseId::APPLY,
        )?;
        buttons.push((ResponseId::APPLY.value(), accept));
        let cancel = dialog.add_button("Keep temporary layout", ResponseId::CANCEL)?;
        buttons.push((ResponseId::CANCEL.value(), cancel));
        let answers = self.layout_answers.clone();
        let captured = choice.clone();
        dialog.connect_response(move |(dialog, response)| {
            if answers.borrow().len() < 16 {
                answers
                    .borrow_mut()
                    .push_back((captured.clone(), response.value()));
            }
            dialog.window().widget().destroy();
        });
        dialog.window().widget().show_all()?;
        super::accessibility::dialog(&self.runtime, &self.display, &dialog.window())?;
        self.layout_dialog = Some(LayoutDialog {
            dialog,
            choice,
            buttons,
        });
        Ok(())
    }
    fn dismiss_layout(&mut self) {
        if let Some(dialog) = self.layout_dialog.take() {
            dialog.dialog.window().widget().destroy();
        }
        self.layout_answers.borrow_mut().clear();
    }
    fn layout_responses(&mut self) -> Result<bool> {
        let answers = self
            .layout_answers
            .borrow_mut()
            .drain(..)
            .collect::<Vec<_>>();
        let mut changed = false;
        for (choice, response) in answers {
            self.layout_dialog = None;
            if let Some(monitor) = choice.monitor {
                if !self
                    .views
                    .iter()
                    .any(|v| Self::position_monitor(v) == monitor)
                    || self.icon_mode() != 2
                {
                    continue;
                }
                let Some(doc) = self.positions.as_mut() else {
                    continue;
                };
                if choice
                    .candidates
                    .iter()
                    .any(|(i, c)| doc.configs.get(*i) != Some(c))
                {
                    self.layout_error = Some("Saved layouts changed; choose again".into());
                    changed = true;
                    continue;
                }
                let index = if response >= 1000 {
                    let i = (response - 1000) as usize;
                    if !choice.candidates.iter().any(|(n, _)| *n == i) {
                        continue;
                    }
                    i
                } else if response == crate::dialog::ResponseId::APPLY.value() {
                    if doc.configs.len() >= 64 {
                        self.layout_error = Some("Position config capacity".into());
                        continue;
                    }
                    let level = self
                        .views
                        .iter()
                        .find(|v| v.output == monitor.id)
                        .map_or(1, |v| u8::from(!v.primary));
                    doc.configs.push(super::icon_positions::Config {
                        level,
                        monitors: Default::default(),
                        icons: Default::default(),
                    });
                    doc.configs.len() - 1
                } else {
                    self.assignments.deferred.insert(monitor.id);
                    changed = true;
                    continue;
                };
                if let Err(error) = self.assignments.assign(doc, monitor, index) {
                    self.layout_error = Some(error);
                } else {
                    self.position_worker.submit(doc.clone())?;
                }
                changed = true;
            } else if choice.backup == self.position_backup && self.position_read_only {
                if response == crate::dialog::ResponseId::APPLY.value() {
                    self.positions = None;
                    self.recovery_dismissed = choice.backup.clone();
                    self.assignments = Default::default();
                    self.layout_request = None;
                    self.layout_loaded = None;
                    self.position_worker.recover();
                } else {
                    self.recovery_dismissed = choice.backup;
                }
                changed = true;
            }
        }
        Ok(changed)
    }
    fn layout_status(&self) -> Value {
        json!({"assigned":self.assignments.live,"deferred":self.assignments.deferred,"legacy_source":self.layout_loaded.as_ref().and_then(|l|l.source.as_ref()),"legacy_error":self.layout_loaded.as_ref().and_then(|l|l.error.as_ref()),"backup":self.position_backup,"chooser":self.layout_dialog.as_ref().map(|d|json!({"monitor":d.choice.monitor.as_ref().map(|m|&m.id),"window":d.dialog.window().widget().get_window().map(|w|w.native_window().id()),"buttons":d.buttons.iter().map(|(id,b)|{let a=b.widget().allocation();let (x,y)=b.widget().translate_coordinates(&d.dialog.window().widget(),0,0).ok().flatten().unwrap_or((a.x,a.y));json!({"response":id,"bounds":[x,y,a.width,a.height]})}).collect::<Vec<_>>()}))})
    }
    fn refresh_icons(&mut self, sorted: bool) -> Result<()> {
        let mode = self.icon_mode();
        if self.current_mode != mode {
            self.dnd.cancel("Desktop icon mode changed");
            self.file_actions.cancel();
            self.close();
            self.window_positions.clear();
            self.window_model = Default::default();
            for view in &self.views {
                view.scroll
                    .selection(super::selection::Mode::None, vec![])?;
            }
            self.current_mode = mode;
        }
        let mut items = if mode == 1 {
            self.window_model
                .records
                .values()
                .map(|r| self.window_model.item(r))
                .collect()
        } else if mode == 2 {
            self.files(sorted)?
        } else {
            vec![]
        };
        if mode == 1 && sorted {
            items.sort_by_key(|i| (i.name.to_lowercase(), i.id));
        }
        let visibility = self.visibility();
        let outputs = self
            .views
            .iter()
            .map(|v| v.output.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let primary = self
            .views
            .iter()
            .find(|v| v.primary)
            .map(|v| v.output.clone());
        let icon_size = self.icon_size();
        let show_tooltips = self.flag("/desktop-icons/show-tooltips", true);
        let single_click = self.flag("/desktop-icons/single-click", false);
        let underline_hover = self.flag("/desktop-icons/single-click-underline-hover", false);
        let overrides = self.file_caps.accels.clone();
        let theme = self.runtime.window_environment().icon_theme();
        let revision = theme.revision();
        let mut positions = self.positions.clone();
        let before = positions.clone();
        let font_px = match self.configured("/desktop-icons/font-size") {
            Some(crate::xfconf::XfconfValue::Double(n))
                if self.flag("/desktop-icons/use-custom-font-size", false) =>
            {
                (*n * 96.0 / 72.0).ceil() as u32
            }
            _ => 14,
        };
        let gravity = match self.configured("/desktop-icons/gravity") {
            Some(crate::xfconf::XfconfValue::I32(n)) => *n as u8,
            _ => 0,
        };
        self.layout_error = None;
        if mode == 2 {
            if let Some(doc) = positions.as_mut().filter(|_| !self.position_read_only) {
                self.resolve_layouts(doc)?;
            }
            if self.position_read_only
                && self.position_backup.is_some()
                && self.recovery_dismissed != self.position_backup
                && self.layout_dialog.is_none()
            {
                self.open_layout(LayoutChoice {
                    monitor: None,
                    candidates: vec![],
                    backup: self.position_backup.clone(),
                })?;
            }
        } else {
            self.dismiss_layout();
        }
        self.window_model.outputs_changed(&outputs);
        for view in &mut self.views {
            let desired = items
                .iter()
                .filter(|i| {
                    if mode == 1 {
                        return self
                            .window_model
                            .records
                            .values()
                            .find(|r| r.identity == i.id)
                            .is_some_and(|r| {
                                self.window_model.visible(
                                    r,
                                    &view.output,
                                    view.bounds,
                                    self.workspaces.active,
                                )
                            });
                    }
                    visibility.owner(
                        i.assigned.as_deref().or_else(|| {
                            positions.as_ref().and_then(|p| {
                                self.assignments
                                    .owner(p, i.position_key())
                                    .or_else(|| self.assignments.owner(p, &i.uri))
                                    .or_else(|| p.owner(i.position_key(), &outputs))
                                    .or_else(|| p.owner(&i.uri, &outputs))
                            })
                        }),
                        primary.as_deref(),
                        &outputs,
                    ) == Some(view.output.as_str())
                })
                .collect::<Vec<_>>();
            let start_x = view.workarea.x.max(view.geometry.x);
            let start_y = view.workarea.y.max(view.geometry.y);
            let left = (start_x - view.geometry.x)
                .max(0.0)
                .min(view.geometry.width)
                .ceil() as i32;
            let top = (start_y - view.geometry.y)
                .max(0.0)
                .min(view.geometry.height)
                .ceil() as i32;
            let width = ((view.workarea.x + view.workarea.width)
                .min(view.geometry.x + view.geometry.width)
                - start_x)
                .max(0.0)
                .floor() as u32;
            let height = ((view.workarea.y + view.workarea.height)
                .min(view.geometry.y + view.geometry.height)
                - start_y)
                .max(0.0)
                .floor() as u32;
            let area = super::icon_grid::Area {
                x: left,
                y: top,
                width,
                height,
            };
            let mut metrics = super::icon_grid::Metrics::source(icon_size as u32, font_px)?;
            for cell in &view.icons {
                if let Ok(size) = cell
                    .label
                    .widget()
                    .get_preferred_height_for_width(metrics.label_width as i32)
                {
                    metrics.label_height = metrics.label_height.max(size.natural.max(0) as u32);
                }
            }
            let grid = match super::icon_grid::Grid::new(area, metrics, gravity) {
                Ok(grid) => grid,
                Err(error) => {
                    self.layout_error = Some(error.to_string());
                    None
                }
            };
            if let Some(id) = view.root.child_id(&OwnedWidget::new(view.files.clone())) {
                view.root.move_child(id, left, top)?;
            }
            if let Some(id) = view
                .root
                .child_id(&OwnedWidget::new(view.scroll.band.clone()))
            {
                view.root.move_child(id, left, top)?;
            }
            let ids = desired
                .iter()
                .map(|i| i.identity_key().to_owned())
                .collect::<Vec<_>>();
            let config = if mode == 2 {
                self.assignments.live.get(&view.output).copied()
            } else {
                None
            };
            let manual = self.policy.manual_positions;
            let mut saved: std::collections::BTreeMap<String, super::icon_grid::Cell> = config
                .filter(|_| manual)
                .and_then(|index| {
                    positions.as_ref().map(|doc| {
                        desired
                            .iter()
                            .filter_map(|item| {
                                doc.configs[index]
                                    .icons
                                    .get(item.position_key())
                                    .or_else(|| doc.configs[index].icons.get(&item.uri))
                                    .or_else(|| {
                                        item.path
                                            .as_deref()
                                            .and_then(|p| p.to_str())
                                            .and_then(|p| doc.configs[index].icons.get(p))
                                    })
                                    .map(|p| (item.identity_key().to_owned(), p.cell))
                            })
                            .collect()
                    })
                })
                .unwrap_or_default();
            // Ubuntu Desktop and Hexface share file positions (GVfs metadata);
            // Hexface writes them back on every move.
            if let (Some(grid), Some(_), true) = (grid.as_ref(), config, manual) {
                let paths: Vec<_> = desired.iter().filter_map(|i| i.path.as_deref()).collect();
                let shared = super::shared_positions::read(&paths);
                let g = &view.geometry;
                for item in &desired {
                    if let Some([x, y]) = item.path.as_ref().and_then(|p| shared.get(p)) {
                        let point = [x - g.x as i32, y - g.y as i32];
                        if (0..g.width as i32).contains(&point[0])
                            && (0..g.height as i32).contains(&point[1])
                        {
                            saved.insert(item.identity_key().to_owned(), grid.cell_at(point));
                        }
                    }
                }
            }
            if mode == 1 {
                saved = self
                    .window_positions
                    .get(&view.output)
                    .cloned()
                    .unwrap_or_default();
            }
            let planned = grid
                .as_ref()
                .map(|g| g.place(&ids, &saved))
                .transpose()?
                .unwrap_or_default();
            if mode == 1 {
                let live = self
                    .window_positions
                    .entry(view.output.clone())
                    .or_default();
                live.retain(|id, _| items.iter().any(|i| &i.uri == id));
                for (id, p) in &planned {
                    if p.page == 0 {
                        live.insert(id.clone(), p.cell);
                    }
                }
            }
            if let (Some(doc), Some(index)) = (positions.as_mut(), config) {
                for (id, p) in &planned {
                    let key = items
                        .iter()
                        .find(|item| item.identity_key() == id)
                        .map(|i| i.position_key())
                        .unwrap_or(id);
                    if p.page == 0 && !manual {
                        // The arranged grid becomes the layout manual placement starts from.
                        doc.configs[index].icons.insert(
                            key.to_string(),
                            super::icon_positions::Position {
                                cell: p.cell,
                                last_seen: 0,
                            },
                        );
                    } else if p.page == 0
                        && !doc.configs[index].icons.contains_key(key)
                        && !doc.configs[index].icons.contains_key(id)
                    {
                        // A transient fallback from an absent/overridden monitor must not steal its saved owner.
                        let has_saved_owner = doc
                            .configs
                            .iter()
                            .any(|c| c.icons.contains_key(key) || c.icons.contains_key(id));
                        if !has_saved_owner {
                            doc.configs[index].icons.insert(
                                key.to_string(),
                                super::icon_positions::Position {
                                    cell: p.cell,
                                    last_seen: 0,
                                },
                            );
                        }
                    }
                }
            }
            let pages = planned
                .values()
                .map(|p| u32::from(p.page) + 1)
                .max()
                .unwrap_or(1);
            let content_width = grid.as_ref().map_or(width, |g| width.max(g.slot[0]));
            let page_height = grid.as_ref().map_or(height, |g| height.max(g.slot[1]));
            view.scroll.configure(
                [width, height],
                [content_width, page_height.saturating_mul(pages)],
            )?;
            if view.grid == grid
                && view.icons.len() == desired.len()
                && view.icons.iter().zip(&desired).all(|(old, item)| {
                    old.item.id == item.id
                        && old.item.same(item)
                        && old.size == icon_size
                        && old.theme == revision
                        && old.tooltip == show_tooltips
                        && planned.get(item.identity_key()) == Some(&old.placement)
                })
            {
                if let Err(error) = view.scroll.configure_input(
                    single_click,
                    underline_hover,
                    view.icons
                        .iter()
                        .map(|c| (c.item.id.to_string(), c.item.label.clone(), c.label.clone()))
                        .collect(),
                    overrides.as_deref(),
                ) {
                    self.input_error = Some(error.to_string());
                }
                continue;
            }
            view.grid = grid;
            view.scroll.begin();
            for child in view.files.children() {
                if let Some(id) = view.files.child_id(&child) {
                    view.files.remove(id)?;
                }
            }
            let mut old = std::mem::take(&mut view.icons);
            for item in desired {
                let Some(placement) = planned.get(item.identity_key()).cloned() else {
                    continue;
                };
                let reusable = old.iter().position(|o| {
                    o.item.id == item.id
                        && o.item.same(item)
                        && o.size == icon_size
                        && o.theme == revision
                        && o.tooltip == show_tooltips
                        && o.placement.bounds.width == placement.bounds.width
                        && o.placement.bounds.height == placement.bounds.height
                });
                let mut cell = if let Some(index) = reusable {
                    old.remove(index)
                } else {
                    let cell = crate::widget_box::WidgetBox::new(
                        crate::box_layout::BoxOrientation::Vertical,
                        4,
                    );
                    cell.widget()
                        .set_name(Some(&format!("hex-desktop-icon-{}", item.id)))?;
                    super::accessibility::name(
                        &cell.widget(),
                        &item.label,
                        crate::accessibility::AccessibleRole::ICON,
                    )?;
                    cell.widget()
                        .get_accessible()?
                        .set_description(Some(&item.tooltip));
                    cell.widget().set_size_request(
                        placement.bounds.width as i32,
                        placement.bounds.height as i32,
                    )?;
                    let chosen = item
                        .icons
                        .iter()
                        .find(|n| theme.has_icon(n))
                        .cloned()
                        .unwrap_or_else(|| "image-missing".into());
                    let image = if let Some(pixels) = &item.custom {
                        Image::new_from_scaled_pixels(
                            pixels.clone(),
                            crate::geometry::PixelDimensions::new(
                                icon_size as u32,
                                icon_size as u32,
                            )?,
                        )?
                    } else {
                        let image = Image::new_from_icon_name(
                            Some(&chosen),
                            crate::icon_set::IconSize::DIALOG,
                            Rc::new(theme.clone()),
                        )?;
                        image.set_pixel_size(icon_size)?;
                        image
                    };
                    let art = crate::fixed::Fixed::new();
                    art.widget().set_size_request(icon_size, icon_size)?;
                    // Center the image over its label.
                    art.widget().set_alignment(
                        crate::WidgetLayoutAxis::Horizontal,
                        crate::WidgetAlignment::Center,
                    )?;
                    art.put(&OwnedWidget::new(image), 0, 0)?;
                    for (index, emblem) in item.emblems.iter().take(4).enumerate() {
                        let size = (icon_size / 2).clamp(12, 32);
                        let image = Image::new_from_icon_name(
                            Some(emblem),
                            crate::icon_set::IconSize::MENU,
                            Rc::new(theme.clone()),
                        )?;
                        image.set_pixel_size(size)?;
                        art.put(
                            &OwnedWidget::new(image),
                            if index % 2 == 0 { icon_size - size } else { 0 },
                            if index < 2 { icon_size - size } else { 0 },
                        )?;
                    }
                    let label = super::caption::label(&item.label, true)?;
                    cell.pack_start(OwnedWidget::new(art), false, true, 0)?;
                    cell.pack_start(OwnedWidget::new(label.clone()), false, true, 0)?;
                    cell.widget().set_tooltip_text(if show_tooltips {
                        Some(&item.tooltip)
                    } else {
                        None
                    })?;
                    IconCell {
                        item: item.clone(),
                        cell,
                        icon: if item.custom.is_some() {
                            "file-content".into()
                        } else {
                            chosen
                        },
                        size: icon_size,
                        theme: revision,
                        tooltip: show_tooltips,
                        placement: placement.clone(),
                        label,
                    }
                };
                cell.cell.widget().show_all()?;
                let cut = super::file_actions::Target::capture(&cell.item)
                    .is_ok_and(|t| self.clipboard.cut(&t));
                cell.cell
                    .widget()
                    .set_opacity(if cut { CUT_OPACITY } else { 1.0 })?;
                view.scroll.add(
                    &OwnedWidget::new(cell.cell.clone()),
                    placement.bounds.x,
                    placement.bounds.y,
                )?;
                cell.placement = placement;
                view.icons.push(cell);
            }
            for cell in old {
                cell.cell.widget().destroy();
            }
            view.scroll.selection(
                if mode == 1 {
                    super::selection::Mode::Single
                } else if mode == 2 {
                    super::selection::Mode::Multiple
                } else {
                    super::selection::Mode::None
                },
                view.icons
                    .iter()
                    .map(|c| {
                        (
                            super::selection::Item {
                                id: c.item.id.to_string(),
                                bounds: super::selection::Rect {
                                    x: f64::from(c.placement.bounds.x),
                                    y: f64::from(c.placement.bounds.y),
                                    width: f64::from(c.placement.bounds.width),
                                    height: f64::from(c.placement.bounds.height),
                                },
                                order: (
                                    c.placement.page,
                                    c.placement.cell.row,
                                    c.placement.cell.col,
                                ),
                            },
                            c.cell.widget(),
                        )
                    })
                    .collect(),
            )?;
        }
        for view in &self.views {
            if let Err(error) = view.scroll.configure_input(
                single_click,
                underline_hover,
                view.icons
                    .iter()
                    .map(|c| (c.item.id.to_string(), c.item.label.clone(), c.label.clone()))
                    .collect(),
                overrides.as_deref(),
            ) {
                self.input_error = Some(error.to_string());
            }
        }
        if positions != before {
            self.positions = positions.clone();
            if !self.position_read_only {
                if let Some(doc) = positions {
                    if let Err(error) = self.position_worker.submit(doc) {
                        self.position_error = Some(error.to_string());
                        self.position_read_only = true;
                    }
                }
            }
        }
        self.update_dnd_scene();
        Ok(())
    }
    fn update_dnd_scene(&self) {
        let outputs = self
            .views
            .iter()
            .filter_map(|v| {
                v.grid.clone().map(|grid| {
                    (
                        v.output.clone(),
                        super::dnd_native::Output {
                            grid,
                            offset: v.scroll.offset(),
                            icons: v
                                .icons
                                .iter()
                                .map(|c| super::dnd_native::CellIcon {
                                    item: c.item.clone(),
                                    placement: c.placement.clone(),
                                })
                                .collect(),
                        },
                    )
                })
            })
            .collect();
        self.dnd.refresh(super::dnd_native::Scene {
            mode: self.icon_mode(),
            blocked: self.popup_context.is_some()
                || self.layout_dialog.is_some()
                || self.creation_prompt.is_some(),
            editor_active: self.launcher_job.is_some(),
            directory: self.directory.clone(),
            outputs,
            service: self.file_caps.xfce_available(),
            owner: self.file_caps.owner.clone(),
        });
    }
    fn poll_dnd(&mut self) -> Result<()> {
        self.update_dnd_scene();
        self.dnd.tick();
        for drop in self.dnd.urls() {
            let ticket = drop.ticket;
            let op = super::launcher::Operation::Create {
                kind: super::launcher::Kind::Link,
                name: drop.value.title,
                value: drop.value.url,
            };
            if let Err(error) = self.start_launcher(
                drop.output,
                drop.directory,
                op,
                Some(drop.point),
                Some(ticket),
            ) {
                self.dnd
                    .finish_url(ticket, Err(std::io::Error::other(error.to_string())));
            }
        }
        self.poll_launchers()?;
        for m in self.dnd.moves() {
            match self.commit_drag(&m) {
                Ok(wait) => {
                    if !wait {
                        self.dnd.finish_move(m.ticket, Ok(()));
                    }
                }
                Err(e) => self
                    .dnd
                    .finish_move(m.ticket, Err(std::io::Error::other(e.to_string()))),
            }
            self.refresh_icons(false)?;
        }
        for error in self.dnd.errors() {
            self.input_failure(error);
        }
        Ok(())
    }
    fn creation_catalog_status(&self) -> Value {
        fn nodes(ns: &[super::creation::Node]) -> Value {
            json!(ns.iter().map(|n|json!({"label":n.label,"path":n.template.as_ref().map(|t|&t.path),"children":nodes(&n.children)})).collect::<Vec<_>>())
        }
        json!({"root":self.creation_catalog.root,"entries":nodes(&self.creation_catalog.entries),"truncated":self.creation_catalog.truncated,"diagnostics":self.creation_catalog.diagnostics})
    }
    fn creation_item(
        &mut self,
        menu: &Menu,
        caption: &str,
        output: &str,
        kind: super::creation::Kind,
        point: Option<[f64; 2]>,
        root: bool,
    ) -> Result<()> {
        let item = MenuItem::new_with_label(caption)?;
        let enabled = self.creation_job.is_none()
            && self.launcher_job.is_none()
            && super::dnd::writable(&self.directory);
        item.widget().set_sensitive(enabled)?;
        let pending = self.pending.clone();
        let generation = self.generation;
        let output = output.to_string();
        item.connect_activate(move |_| {
            Self::queue(
                &pending,
                Request::Create(generation, output.clone(), kind.clone(), point),
            )
        });
        menu.shell().append(&item)?;
        if root {
            self.items
                .push(json!({"caption":caption,"enabled":enabled,"action":"create-folder"}));
        }
        Ok(())
    }
    fn template_nodes(
        &mut self,
        menu: &Menu,
        nodes: &[super::creation::Node],
        output: &str,
        point: Option<[f64; 2]>,
    ) -> Result<()> {
        for node in nodes {
            if let Some(template) = &node.template {
                self.creation_item(
                    menu,
                    &node.label,
                    output,
                    super::creation::Kind::Template(template.clone()),
                    point,
                    false,
                )?;
            } else {
                let child = self.menu()?;
                self.template_nodes(&child, &node.children, output, point)?;
                child.widget().show_all()?;
                let item = MenuItem::new_with_label(&node.label)?;
                item.set_submenu(Some(&child))?;
                menu.shell().append(&item)?;
                self.menus.push(child);
            }
        }
        Ok(())
    }
    fn start_creation(
        &mut self,
        output: String,
        kind: super::creation::Kind,
        point: Option<[f64; 2]>,
    ) -> Result<()> {
        if self.icon_mode() != 2 || self.creation_job.is_some() || self.launcher_job.is_some() {
            return Err("Desktop creation is unavailable or busy".into());
        }
        let parent = self
            .views
            .iter()
            .find(|v| v.output == output)
            .ok_or("Creation output retired")?
            .window
            .clone();
        let destination = super::creation::Destination::capture(self.directory.clone())?;
        if let super::creation::Kind::Template(template) = &kind {
            template.current()?;
        }
        let name = super::creation::suggested_name(&self.directory, &kind.default_name()?)?;
        self.close();
        self.dnd.cancel("Creation prompt opened");
        let prompt = super::creation::Prompt::new(&self.runtime, &parent, &kind, &name)?;
        self.creation_serial = self
            .creation_serial
            .checked_add(1)
            .ok_or("Creation serial exhausted")?;
        self.creation_job = Some(CreationJob {
            id: self.creation_serial,
            output,
            desktop: self.directory.clone(),
            kind,
            destination,
            point,
            inflight: false,
            retired: false,
        });
        self.creation_prompt = Some(prompt);
        Ok(())
    }
    fn record_creation(&mut self, record: Value) {
        if self.creation_outcomes.len() >= 32 {
            self.creation_outcomes.pop_front();
        }
        self.creation_outcomes.push_back(record);
    }
    fn cancel_creation(&mut self) {
        self.creation_worker.cancel();
        self.creation_catalog_pending = None;
        self.creation_catalog_poll = Instant::now() - Duration::from_secs(2);
        if let Some(prompt) = self.creation_prompt.take() {
            prompt.cancel();
        }
        if let Some(job) = self.creation_job.as_mut() {
            job.retired = true;
            if !job.inflight {
                let id = job.id;
                self.creation_job = None;
                self.record_creation(
                    json!({"id":id,"cancelled":true,"retired":true,"created":false}),
                );
            }
        }
    }
    fn poll_creation(&mut self, catalog: bool) -> Result<()> {
        if self.creation_job.as_ref().is_some_and(|j| {
            !j.retired
                && (self.icon_mode() != 2
                    || self.directory != j.desktop
                    || !self.views.iter().any(|v| v.output == j.output))
        }) {
            self.cancel_creation();
        }
        if let Some(answer) = self.creation_prompt.as_ref().and_then(|p| p.poll()) {
            self.creation_prompt = None;
            if let Some(name) = answer {
                if let Some(mut job) = self.creation_job.take() {
                    let result = self.creation_worker.submit(super::creation::Request {
                        id: job.id,
                        destination: job.destination.clone(),
                        kind: job.kind.clone(),
                        name,
                    });
                    match result {
                        Ok(()) => {
                            job.inflight = true;
                            self.creation_job = Some(job);
                        }
                        Err(error) => {
                            self.creation_worker.cancel();
                            self.creation_catalog_pending = None;
                            self.record_creation(
                                json!({"id":job.id,"created":false,"error":error.to_string()}),
                            );
                            self.input_failure(error.to_string());
                        }
                    }
                }
            } else if let Some(job) = self.creation_job.take() {
                self.record_creation(json!({"id":job.id,"created":false,"cancelled":true}));
            }
        }
        for event in self.creation_worker.poll() {
            match event {
                super::creation::Event::Catalog(id, result) => {
                    if self.creation_catalog_pending == Some(id) {
                        self.creation_catalog_pending = None;
                        match result {
                            Ok(value) => self.creation_catalog = value,
                            Err(error) => self.creation_catalog.diagnostics = vec![error],
                        }
                    }
                }
                super::creation::Event::Created(id, result) => {
                    let Some(job) = self.creation_job.take() else {
                        continue;
                    };
                    if job.id != id {
                        self.creation_job = Some(job);
                        continue;
                    }
                    let mut record = json!({"id":id,"retired":job.retired,"created":false});
                    match result {
                        Ok(saved) => {
                            record["created"] = json!(true);
                            record["path"] = json!(saved.path);
                            record["warning"] = json!(saved.warning);
                            if !job.retired {
                                if let Some(point) = job.point {
                                    if let Err(error) =
                                        self.place_launcher(&job.output, &saved.path, point)
                                    {
                                        record["position_error"] = json!(error.to_string());
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            record["error"] = json!(error);
                            if !job.retired {
                                self.input_failure(error);
                            }
                        }
                    }
                    self.record_creation(record);
                }
            }
        }
        while self.creation_outcomes.len() > 32 {
            self.creation_outcomes.pop_front();
        }
        if catalog
            && self.creation_catalog_pending.is_none()
            && self.creation_catalog_poll.elapsed() > Duration::from_secs(1)
        {
            let limit = match self.configured("/desktop-menu/max-template-files") {
                Some(crate::xfconf::XfconfValue::I32(n)) => Some(*n),
                _ => None,
            };
            let limits = super::creation::Limits::configured(limit)?;
            self.creation_catalog_serial = self.creation_catalog_serial.wrapping_add(1);
            let id = self.creation_catalog_serial;
            self.creation_worker
                .catalog(id, super::creation::Source::environment(), limits)?;
            self.creation_catalog_pending = Some(id);
            self.creation_catalog_poll = Instant::now();
        }
        Ok(())
    }
    fn media_menu(
        &mut self,
        menu: &Menu,
        output: String,
        device: super::devices::Device,
        time: u32,
    ) -> Result<()> {
        use super::devices::Operation;
        for (caption, operation, capability) in [
            (
                "Open",
                Operation::Open,
                device.mounted().is_some() || device.can_mount,
            ),
            ("Mount", Operation::Mount, device.can_mount),
            ("Unmount", Operation::Unmount, device.can_unmount),
            ("Eject", Operation::Eject, device.can_eject),
        ] {
            let item = MenuItem::new_with_label(caption)?;
            let enabled = capability && !self.media_worker.busy();
            item.widget().set_sensitive(enabled)?;
            if enabled {
                let q = self.pending.clone();
                let g = self.generation;
                let d = device.clone();
                let output = output.clone();
                item.connect_activate(move |_| {
                    Self::queue(
                        &q,
                        Request::Media(g, output.clone(), d.clone(), time, operation),
                    )
                });
            }
            menu.shell().append(&item)?;
            self.items.push(json!({"caption":caption,"action":operation.name(),"enabled":enabled,"media":device.id}));
        }
        Ok(())
    }
    fn trash_menu(
        &mut self,
        menu: &Menu,
        output: String,
        trash: super::icon_metadata::Item,
        time: u32,
    ) -> Result<()> {
        let target = super::file_actions::Target::capture(&trash)?;
        self.popup_targets = vec![target.clone()];
        let open = MenuItem::new_with_label("Open")?;
        let enabled = self.file_caps.available();
        open.widget().set_sensitive(enabled)?;
        if enabled {
            let q = self.pending.clone();
            let g = self.generation;
            let output = output.clone();
            open.connect_activate(move |_| {
                Self::queue(
                    &q,
                    Request::Files(g, output.clone(), vec![target.clone()], time),
                )
            });
        }
        menu.shell().append(&open)?;
        self.items
            .push(json!({"caption":"Open","action":"open","enabled":enabled}));
        let item = MenuItem::new_with_label("Empty Trash")?;
        let owner = trash
            .trash
            .as_ref()
            .filter(|t| t.full == Some(true))
            .and_then(|t| t.owner.clone());
        let enabled = owner.is_some() && self.file_caps.xfce_available();
        item.widget().set_sensitive(enabled)?;
        if let Some(owner) = owner.filter(|_| enabled) {
            let q = self.pending.clone();
            let g = self.generation;
            item.connect_activate(move |_| {
                Self::queue(
                    &q,
                    Request::EmptyTrash(g, output.clone(), owner.clone(), time),
                )
            });
        }
        menu.shell().append(&item)?;
        self.items
            .push(json!({"caption":"Empty Trash","action":"empty-trash","enabled":enabled}));
        Ok(())
    }
    fn empty_trash(&mut self, output: &str, owner: String, time: u32) -> Result<()> {
        if self.icon_mode() != 2
            || !self.views.iter().any(|v| v.output == output)
            || !self.file_items.iter().any(|i| {
                i.trash
                    .as_ref()
                    .is_some_and(|t| t.owner.as_deref() == Some(&owner) && t.full == Some(true))
            })
        {
            return Err("Trash state/authority retired".into());
        }
        self.file_serial = self
            .file_serial
            .checked_add(1)
            .ok_or("File action serial exhausted")?;
        self.file_actions.submit_operation(
            super::file_actions::Request {
                serial: self.file_serial,
                epoch: 0,
                expected_owner: Some(owner),
                targets: vec![],
                display: self.display.get_name().into(),
                time,
            },
            super::file_actions::Operation::EmptyTrash,
        )?;
        Ok(())
    }
    fn start_media(
        &mut self,
        output: String,
        device: super::devices::Device,
        time: u32,
        operation: super::devices::Operation,
    ) -> Result<()> {
        if self.icon_mode() != 2
            || !self.views.iter().any(|v| v.output == output)
            || !self
                .file_items
                .iter()
                .any(|i| i.device.as_ref().is_some_and(|d| d.authority_eq(&device)))
        {
            return Err("Media selection/authority retired".into());
        }
        let name = device.label.clone();
        let display = self.display.get_name().to_string();
        let manager = self.file_caps.owner.clone();
        let exit = self.session_exit.clone();
        self.media_worker.submit(move |current| {
            let current = || current() && !exit.load(std::sync::atomic::Ordering::SeqCst);
            let open = |target| -> std::io::Result<()> {
                if !current() {
                    return Err(std::io::Error::other("Open-after-mount retired"));
                }
                let mut bus = crate::desktop_bus::DesktopBusConnection::connect_session()
                    .map_err(std::io::Error::other)?;
                let request = super::file_actions::Request {
                    serial: 0,
                    epoch: 0,
                    expected_owner: manager.clone(),
                    targets: vec![target],
                    display: display.clone(),
                    time,
                };
                let result = super::file_actions::execute_operation(
                    &mut bus,
                    &request,
                    &super::file_actions::Operation::Open,
                    None,
                    &current,
                );
                result
                    .error
                    .map_or(Ok(()), |e| Err(std::io::Error::other(e)))
            };
            if device.fstab.is_some() {
                return super::devices::execute_fstab(
                    &device,
                    operation,
                    &current,
                    super::devices::run_helper,
                    open,
                );
            }
            if device.owner.is_empty() {
                return super::devices::open_mount(&device, operation, &current, open);
            }
            match crate::desktop_bus::DesktopBusConnection::connect_system() {
                Ok(mut bus) => {
                    super::devices::execute(&mut bus, &device, operation, &current, open)
                }
                Err(e) => super::devices::Outcome {
                    id: device.id,
                    operation,
                    state: "rejected",
                    error: Some(e.to_string()),
                    open_attempted: false,
                    retired: !current(),
                },
            }
        })?;
        for v in &self.views {
            let _ = v
                .notice
                .set_text(&format!("Media {}: {}…", operation.name(), name));
            let _ = v.notice.widget().show();
        }
        Ok(())
    }
    fn selection_action(
        &mut self,
        output: &str,
        targets: Vec<super::file_actions::Target>,
        time: u32,
        action: InputAction,
    ) -> Result<()> {
        if self.icon_mode() != 2 || !self.views.iter().any(|v| v.output == output) {
            return Err("File selection/output retired".into());
        }
        let current = self.file_targets(
            output,
            &targets.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(),
        )?;
        if current != targets {
            return Err("Selected files changed before dispatch".into());
        }
        if action == InputAction::Paste {
            if self.paste_worker.busy() || self.paste_destination.is_some() {
                return Err("A paste is already pending".into());
            }
            let destination = if targets.is_empty() {
                super::transfers::destination(self.directory.clone())?
            } else if targets.len() == 1 && targets[0].directory {
                targets[0].clone()
            } else {
                return Err("Paste needs one writable folder".into());
            };
            destination.current()?;
            if !destination
                .path
                .as_deref()
                .is_some_and(super::dnd::writable)
            {
                return Err("Paste folder is not writable".into());
            }
            self.clipboard.paste()?;
            self.paste_destination = Some((output.into(), destination, time));
            self.paste_retired = false;
            return Ok(());
        }
        let targets = targets
            .into_iter()
            .filter(|t| {
                self.file_items.iter().any(|i| {
                    i.id == t.id
                        && matches!(i.kind, super::icon_policy::Kind::File { .. })
                        && (!matches!(
                            action,
                            InputAction::Cut | InputAction::Trash | InputAction::Delete
                        ) || super::transfers::deletable(i))
                })
            })
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return Err("None of the selected icons support this file action".into());
        }
        match action {
            InputAction::Copy | InputAction::Cut => {
                if self.paste_worker.busy() {
                    return Err("Paste is pending".into());
                }
                self.clipboard.offer(super::clipboard::Offer::new(
                    targets,
                    action == InputAction::Cut,
                )?)?;
                Ok(())
            }
            InputAction::Trash | InputAction::Delete => self.dispatch_file_operation(
                output,
                targets,
                time,
                if action == InputAction::Trash {
                    super::file_actions::Operation::Trash
                } else {
                    super::file_actions::Operation::Delete
                },
            ),
            _ => Err("Unsupported selection action".into()),
        }
    }
    fn poll_clipboard(&mut self) -> Result<()> {
        if let Some(result) = self.clipboard.tick() {
            match result {
                Err(e) => {
                    self.paste_destination = None;
                    self.input_failure(e.to_string());
                }
                Ok(paste) => {
                    if let Some((output, destination, time)) = self.paste_destination.take() {
                        if self.icon_mode() != 2 || !self.views.iter().any(|v| v.output == output) {
                            return Err("Paste destination retired".into());
                        }
                        let receipt = paste.clone();
                        let expected = self.file_caps.owner.clone();
                        let display = self.display.get_name().to_string();
                        let worker = self.display.worker();
                        self.paste_worker.submit(move |current| {
                            let result = (|| -> std::io::Result<super::transfers::Report> {
                                let sources = match receipt.owned {
                                    Some(v) => v,
                                    None => receipt
                                        .contents
                                        .uris
                                        .iter()
                                        .map(|u| super::transfers::capture(u))
                                        .collect::<std::io::Result<_>>()?,
                                };
                                let plan = super::transfers::Plan::new(
                                    sources,
                                    destination,
                                    if receipt.contents.cut {
                                        super::dnd::Action::Move
                                    } else {
                                        super::dnd::Action::Copy
                                    },
                                )?;
                                let wire = plan.wire(&display, time)?;
                                let context = crate::context::MainContext::new();
                                let mut bus =
                                    crate::desktop_bus::DesktopBusConnection::connect_session()
                                        .map_err(std::io::Error::other)?;
                                Ok(super::transfers::dispatch(
                                    &mut bus,
                                    expected.as_deref(),
                                    &wire,
                                    || {
                                        if !current() {
                                            return Err(std::io::Error::other(
                                                "Paste generation retired",
                                            ));
                                        }
                                        let owner = context
                                            .wait_future(
                                                super::clipboard::owner(&worker),
                                                super::clipboard::NATIVE_TIMEOUT,
                                            )
                                            .map_err(std::io::Error::other)??;
                                        if owner != Some(receipt.owner) {
                                            return Err(std::io::Error::other(
                                                "Clipboard owner replaced before paste dispatch",
                                            ));
                                        }
                                        plan.current()
                                    },
                                ))
                            })();
                            result.unwrap_or_else(super::transfers::Report::failed)
                        })?;
                        self.paste_receipt = Some(paste);
                    }
                }
            }
        }
        if let Some(report) = self.paste_worker.poll() {
            let receipt = self.paste_receipt.take();
            if report.admitted() && !self.paste_retired {
                if let Some(r) = receipt {
                    if let Err(e) = self.clipboard.consume_cut(&r) {
                        self.input_failure(e.to_string());
                    }
                }
            }
            if let Some(e) = &report.error {
                self.input_failure(e.clone());
            }
            self.transfer_outcomes.push_back(json!({"state":report.state,"error":report.error,"completed_io":false,"retired":self.paste_retired}));
            if self.transfer_outcomes.len() > TRANSFER_HISTORY_LIMIT {
                self.transfer_outcomes.pop_front();
            }
        }
        for view in &self.views {
            for c in &view.icons {
                let cut = super::file_actions::Target::capture(&c.item)
                    .is_ok_and(|t| self.clipboard.cut(&t));
                let opacity = if cut { CUT_OPACITY } else { 1.0 };
                if (c.cell.widget().get_opacity() - opacity).abs() > OPACITY_QUANTUM {
                    c.cell.widget().set_opacity(opacity)?;
                }
            }
        }
        Ok(())
    }
    fn start_rename(&mut self, output: &str, ids: &[u64], time: u32) -> Result<()> {
        if self.icon_mode() != 2 {
            return Err("Rename icon mode retired".into());
        }
        let view = self
            .views
            .iter()
            .find(|v| v.output == output)
            .ok_or("Rename output retired")?;
        let items = ids
            .iter()
            .map(|id| {
                view.icons
                    .iter()
                    .find(|c| c.item.id == *id)
                    .map(|c| c.item.clone())
                    .ok_or("Rename selection changed")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let plan = super::rename::plan(&items)?;
        self.dispatch_file_operation(output, plan.targets, time, plan.operation)
    }
    fn launcher_item(
        &mut self,
        menu: &Menu,
        caption: &str,
        output: String,
        operation: super::launcher::Operation,
        point: Option<[f64; 2]>,
    ) -> Result<()> {
        let item = MenuItem::new_with_label(caption)?;
        let enabled = self.launcher_job.is_none() && super::dnd::writable(&self.directory);
        item.widget().set_sensitive(enabled)?;
        let queue = self.pending.clone();
        let generation = self.generation;
        item.connect_activate(move |_| {
            Self::queue(
                &queue,
                Request::Launcher(generation, output.clone(), operation.clone(), point),
            )
        });
        menu.shell().append(&item)?;
        self.items
            .push(json!({"caption":caption,"launcher_editor":true,"enabled":enabled}));
        Ok(())
    }
    fn start_launcher(
        &mut self,
        output: String,
        directory: PathBuf,
        operation: super::launcher::Operation,
        point: Option<[f64; 2]>,
        ticket: Option<u64>,
    ) -> Result<()> {
        if self.icon_mode() != 2 || !self.views.iter().any(|v| v.output == output) {
            return Err("Launcher output/mode retired".into());
        }
        if self.launcher_job.is_some() || self.creation_job.is_some() {
            return Err("A desktop creation/editor operation is already open".into());
        }
        let directory_receipt = super::launcher::Directory::capture(directory.clone())?;
        self.launcher_serial = self
            .launcher_serial
            .checked_add(1)
            .ok_or("Launcher serial exhausted")?;
        let id = self.launcher_serial;
        self.launcher_worker.submit(super::launcher::Request {
            id,
            program: super::launcher::configured_program(),
            directory: directory_receipt,
            display: self.display.get_name().into(),
            operation,
        })?;
        self.launcher_job = Some(LauncherJob {
            id,
            output,
            desktop: self.directory.clone(),
            directory,
            point,
            ticket,
            started: false,
            retired: false,
        });
        Ok(())
    }
    fn poll_launchers(&mut self) -> Result<()> {
        if self.launcher_job.as_ref().is_some_and(|j| {
            !j.retired
                && (self.icon_mode() != 2
                    || j.desktop != self.directory
                    || !self.views.iter().any(|v| v.output == j.output))
        }) {
            self.launcher_worker.cancel();
            if let Some(job) = self.launcher_job.as_mut() {
                job.retired = true;
            }
        }
        for event in self.launcher_worker.poll() {
            match event {
                super::launcher::Event::Started(id) => {
                    if let Some(job) = self.launcher_job.as_mut().filter(|j| j.id == id) {
                        job.started = true;
                        // Upstream acknowledges URL drop admission when the editor starts.
                        // Saving/cancelling the editor is a separate operation receipt.
                        if let Some(ticket) = job.ticket.take() {
                            self.dnd.finish_url(ticket, Ok(()));
                        }
                    }
                }
                super::launcher::Event::Finished(id, result) => {
                    let Some(job) = self.launcher_job.take() else {
                        continue;
                    };
                    if job.id != id {
                        self.launcher_job = Some(job);
                        continue;
                    }
                    if let Some(ticket) = job.ticket {
                        self.dnd.finish_url(
                            ticket,
                            Err(std::io::Error::other("Launcher editor did not start")),
                        );
                    }
                    let mut record = json!({"id":id,"started":job.started,"retired":job.retired,"saved":false,"cancelled":false});
                    match result {
                        Ok(Some(saved)) => {
                            record["saved"] = json!(true);
                            record["path"] = json!(saved.path);
                            record["backup"] = json!(saved.backup);
                            record["warning"] = json!(saved.warning);
                            if !job.retired && job.directory == self.directory {
                                if let Some(point) = job.point {
                                    if let Err(error) =
                                        self.place_launcher(&job.output, &saved.path, point)
                                    {
                                        record["position_error"] = json!(error.to_string());
                                    }
                                }
                            }
                        }
                        Ok(None) => record["cancelled"] = json!(true),
                        Err(error) => {
                            record["error"] = json!(error);
                            self.input_failure(error);
                        }
                    }
                    if self.launcher_outcomes.len() >= 32 {
                        self.launcher_outcomes.pop_front();
                    }
                    self.launcher_outcomes.push_back(record);
                }
            }
        }
        Ok(())
    }
    fn place_launcher(&mut self, output: &str, path: &Path, point: [f64; 2]) -> Result<()> {
        if self.position_read_only {
            return Err("Saved launcher; position store is read-only".into());
        }
        let view = self
            .views
            .iter()
            .find(|v| v.output == output)
            .ok_or("Launcher output retired")?;
        let grid = view.grid.as_ref().ok_or("Launcher grid unavailable")?;
        let offset = view.scroll.offset();
        let (cell, page) = super::dnd::cell_at(
            grid,
            [
                point[0] - f64::from(grid.area.x) + f64::from(offset[0]),
                point[1] - f64::from(grid.area.y) + f64::from(offset[1]),
            ],
        )
        .ok_or("Saved launcher; requested position is outside the grid")?;
        if page != 0
            || view
                .icons
                .iter()
                .any(|i| i.placement.cell == cell && i.item.path.as_deref() != Some(path))
        {
            return Err("Saved launcher; requested position is occupied".into());
        }
        let index = *self
            .assignments
            .live
            .get(output)
            .ok_or("Launcher layout unassigned")?;
        let mut doc = self
            .positions
            .clone()
            .ok_or("Launcher positions unavailable")?;
        let key = path.to_str().ok_or("Launcher path encoding")?;
        let uri = super::policy::file_uri(path)?;
        for config in &mut doc.configs {
            config.icons.remove(key);
            config.icons.remove(&uri);
        }
        doc.configs
            .get_mut(index)
            .ok_or("Launcher layout retired")?
            .icons
            .insert(
                path.to_str().ok_or("Launcher path encoding")?.into(),
                super::icon_positions::Position { cell, last_seen: 0 },
            );
        self.position_worker.submit(doc.clone())?;
        self.positions = Some(doc);
        self.refresh_icons(false)?;
        Ok(())
    }
    fn commit_drag(&mut self, m: &super::dnd_native::MoveDrop) -> Result<bool> {
        if self.icon_mode() != m.mode {
            return Err("Drag icon mode retired".into());
        }
        let source = self
            .views
            .iter()
            .find(|v| v.output == m.origin)
            .ok_or("Drag source output retired")?;
        if !m.icons.iter().all(|old| {
            source.icons.iter().any(|c| {
                c.item.id == old.item.id
                    && c.item.uri == old.item.uri
                    && c.item.stamp == old.item.stamp
                    && c.placement.cell == old.placement.cell
                    && c.placement.page == old.placement.page
                    && c.placement.bounds == old.placement.bounds
            })
        }) {
            return Err("Dragged file/layout changed".into());
        }
        for i in &m.icons {
            if let (Some(path), Some(stamp)) = (&i.item.path, &i.item.stamp) {
                if super::icon_metadata::Stamp::at(path).as_ref() != Some(stamp) {
                    return Err("Dragged file changed before placement".into());
                }
            }
        }
        let target = self
            .views
            .iter()
            .find(|v| v.output == m.output)
            .ok_or("Drag target output retired")?;
        if m.mode == 1 {
            let outputs = self.views.iter().map(|v| v.output.clone()).collect();
            for i in &m.icons {
                let record = self
                    .window_model
                    .records
                    .values()
                    .find(|r| r.identity == i.item.id)
                    .ok_or("Dragged window retired")?
                    .clone();
                self.window_model
                    .monitor_override(record.window.id, Some(&m.output), &outputs)?;
                for map in self.window_positions.values_mut() {
                    map.remove(&i.item.uri);
                }
                self.window_positions
                    .entry(m.output.clone())
                    .or_default()
                    .insert(i.item.uri.clone(), m.cells[&i.item.id]);
            }
        } else {
            if !self.policy.manual_positions {
                return Err("Icons are arranged on the grid. Choose “Allow manual icon placement” from the desktop menu to move them freely".into());
            }
            if self.position_read_only {
                return Err("Desktop positions are read-only".into());
            }
            // Ubuntu Desktop keeps file positions in global logical pixels.
            let shared: Vec<_> = target
                .grid
                .as_ref()
                .map(|grid| {
                    m.icons
                        .iter()
                        .filter_map(|i| {
                            let [x, y] = grid.origin(*m.cells.get(&i.item.id)?);
                            let g = &target.geometry;
                            Some((i.item.path.clone()?, [x + g.x as i32, y + g.y as i32]))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let index = *self
                .assignments
                .live
                .get(&target.output)
                .ok_or("Target layout has no admitted assignment")?;
            let mut doc = self
                .positions
                .clone()
                .ok_or("Desktop positions are not loaded")?;
            for i in &m.icons {
                for c in &mut doc.configs {
                    c.icons.remove(i.item.position_key());
                    c.icons.remove(&i.item.uri);
                }
                doc.configs
                    .get_mut(index)
                    .ok_or("Target layout retired")?
                    .icons
                    .insert(
                        i.item.position_key().into(),
                        super::icon_positions::Position {
                            cell: m.cells[&i.item.id],
                            last_seen: 0,
                        },
                    );
            }
            if self.pending_drag.is_some() {
                return Err("Another position transaction is pending".into());
            }
            let before = self.positions.clone().ok_or("Position receipt retired")?;
            if before == doc {
                return Ok(false);
            }
            self.position_worker.submit(doc.clone())?;
            self.pending_drag = Some((m.ticket, before, doc.clone()));
            self.positions = Some(doc);
            for (path, point) in shared {
                super::shared_positions::write(&path, point);
            }
        }
        Ok(m.mode == 2)
    }
    fn set_manual_positions(&mut self, enabled: bool) -> Result<()> {
        let mut next = Policy::load(&self.path)?;
        next.manual_positions = enabled;
        next.save(&self.path)?;
        self.policy = next;
        self.refresh_icons(true)
    }
    pub(super) fn arrange(&mut self) -> Result<()> {
        self.pending_drag = None;
        self.dnd.cancel("Layout policy changed");
        self.current()?;
        if self.views.is_empty() {
            return Ok(());
        }
        self.policy = Policy::load(&self.path)?;
        if self.icon_mode() == 1 {
            self.window_positions.clear();
            return self.refresh_icons(true);
        }
        if !self.icons_enabled() {
            return Ok(());
        }
        let current = self.policy.clone();
        let mut next = current.clone();
        let sorted = self
            .files(true)?
            .into_iter()
            .filter(|f| matches!(f.kind, super::icon_policy::Kind::File { .. }))
            .map(|f| f.order_key())
            .collect::<Vec<_>>();
        // Filtered records keep their former durable hints when visible files are arranged.
        let visible = sorted
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        next.icon_order = sorted;
        next.icon_order.extend(
            current
                .icon_order
                .iter()
                .filter(|n| !visible.contains(*n))
                .cloned(),
        );
        if Policy::load(&self.path)? != current {
            return Err("Desktop action settings changed during icon arrangement".into());
        }
        next.save(&self.path)?;
        self.policy = next;
        if let Some(doc) = self.positions.as_mut() {
            let visible = self
                .file_items
                .iter()
                .filter(|i| {
                    self.views
                        .iter()
                        .any(|v| v.icons.iter().any(|c| c.item.uri == i.uri))
                })
                .flat_map(|i| [i.uri.clone(), i.position_key().to_string()])
                .collect::<std::collections::BTreeSet<_>>();
            for (index, config) in doc.configs.iter_mut().enumerate() {
                if !self.assignments.live.values().any(|i| *i == index) {
                    continue;
                }
                config.icons.retain(|id, _| !visible.contains(id));
            }
        }
        self.refresh_icons(true)
    }
    fn cycle_specs(&self) -> Result<Vec<super::cycling::Spec>> {
        use super::{
            cycle_catalog::Source,
            cycling::{Period, Spec},
        };
        use crate::xfconf::XfconfValue as V;
        let mut specs = std::collections::BTreeMap::<String, Spec>::new();
        if self.workspaces.workspaces.is_empty() {
            return Ok(vec![]);
        }
        for view in &self.views {
            let Some(prefix) = self.backdrop_prefix(&view.output) else {
                continue;
            };
            let owner = if self.span_prefix().is_some() {
                self.span_controller
                    .output(&self.backdrop_outputs)
                    .unwrap_or(&view.output)
            } else {
                &view.output
            };
            let native_key = if self.policy.backdrops.contains_key(owner) {
                owner
            } else {
                "*"
            };
            let fallback = self.policy.backdrop(owner);
            let channel = self.configured(&format!("{prefix}/last-image"));
            let (key, current, source) = match channel {
                Some(V::String(value)) => {
                    let current = (!value.is_empty()).then(|| PathBuf::from(value));
                    if current.as_ref().is_some_and(|p| !p.is_absolute()) {
                        return Err("Wallpaper path must be absolute".into());
                    }
                    let source = current
                        .as_ref()
                        .and_then(|p| p.parent())
                        .map(|p| Source::Directory(p.into()))
                        .unwrap_or(Source::Explicit(vec![]));
                    (prefix.clone(), current, source)
                }
                _ => {
                    let Some(b) = fallback else { continue };
                    (
                        format!("native:{native_key}"),
                        b.current.clone(),
                        Source::Explicit(b.images.clone()),
                    )
                }
            };
            let enabled = self.flag(
                &format!("{prefix}/backdrop-cycle-enable"),
                if channel.is_some() {
                    false
                } else {
                    fallback.is_some_and(|b| b.enabled)
                },
            ) && !matches!(
                self.configured(&format!("{prefix}/image-style")),
                Some(V::I32(0))
            );
            let period = match self.configured(&format!("{prefix}/backdrop-cycle-period")) {
                Some(V::I32(n)) => Period::try_from(*n)?,
                Some(V::U32(n)) => Period::try_from(i32::try_from(*n)?)?,
                _ => Period::Minutes,
            };
            let timer = match self.configured(&format!("{prefix}/backdrop-cycle-timer")) {
                Some(V::U32(n)) => u16::try_from(*n)?,
                _ => 10,
            };
            let random = self.flag(&format!("{prefix}/backdrop-cycle-random-order"), false);
            specs
                .entry(key.clone())
                .and_modify(|s| s.outputs.push(view.output.clone()))
                .or_insert(Spec {
                    key,
                    outputs: vec![view.output.clone()],
                    current,
                    enabled,
                    period,
                    timer,
                    random,
                    source,
                });
        }
        Ok(specs.into_values().collect())
    }
    fn sync_cycles(&self) -> Result<()> {
        self.cycles.borrow_mut().sync(self.cycle_specs()?)
    }
    fn qualify_cycle(
        &self,
        wire: &mut crate::x11::X11Connection,
        observer: &mut super::workspaces::Observer,
    ) -> Result<()> {
        self.current()?;
        if observer.observe(wire)? != self.workspaces {
            return Err("Wallpaper workspace generation changed before publication".into());
        }
        match wire.discover_outputs(&Default::default()) {
            Ok(outputs) => {
                if !outputs.stable_topology
                    || outputs.outputs.len() != self.backdrop_outputs.len()
                    || self.backdrop_outputs.iter().any(|m| {
                        !outputs.outputs.iter().any(|o| {
                            o.id.native_id() == m.native
                                && o.name == m.snapshot.plug_name
                                && o.bounds == m.snapshot.native_bounds
                                && o.scale == m.snapshot.scale
                        })
                    })
                {
                    return Err("Wallpaper output generation changed before publication".into());
                }
            }
            Err(crate::x11::X11Error::Unsupported(_)) => (),
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
    pub(super) fn next(
        &mut self,
        worker: &super::settings::Worker,
        wire: &mut crate::x11::X11Connection,
        observer: &mut super::workspaces::Observer,
    ) -> Result<()> {
        self.current()?;
        self.policy = Policy::load(&self.path)?;
        self.sync_cycles()?;
        let keys = self.cycles.borrow().model.keys();
        for key in keys {
            if !self
                .cycles
                .borrow()
                .model
                .spec(&key)
                .is_some_and(|s| s.enabled && s.current.is_some())
            {
                continue;
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                self.current()?;
                self.cycles.borrow_mut().poll();
                if let Some(result) = self.cycles.borrow().model.ready(&key) {
                    result.map_err(|e| e.to_string())?;
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err("Wallpaper catalog timed out".into());
                }
                self.runtime.main_loop().main_iteration_do(false)?;
                std::thread::sleep(Duration::from_millis(2));
            }
            let plan = self.cycles.borrow_mut().plan(&key, false);
            if let Some(plan) = plan {
                self.publish_cycle(plan, worker, wire, observer)?;
            }
        }
        Ok(())
    }
    pub(super) fn poll_cycles(
        &mut self,
        worker: &super::settings::Worker,
        wire: &mut crate::x11::X11Connection,
        observer: &mut super::workspaces::Observer,
    ) -> Result<bool> {
        self.sync_cycles()?;
        let keys = self.cycles.borrow().model.keys();
        let mut changed = false;
        for key in keys {
            let plan = self.cycles.borrow_mut().plan(&key, true);
            if let Some(plan) = plan {
                changed |= self.publish_cycle(plan, worker, wire, observer)?;
            }
        }
        Ok(changed)
    }
    fn publish_cycle(
        &mut self,
        plan: super::cycling::Plan,
        worker: &super::settings::Worker,
        wire: &mut crate::x11::X11Connection,
        observer: &mut super::workspaces::Observer,
    ) -> Result<bool> {
        use crate::xfconf::XfconfValue as V;
        self.qualify_cycle(wire, observer)?;
        if !self.cycles.borrow().model.current(&plan) {
            return Err("Wallpaper cycling receipt retired".into());
        }
        if plan.expected.as_ref() == Some(&plan.selected.path) {
            self.cycles.borrow_mut().model.commit(plan);
            return Ok(false);
        }
        let current = Policy::load(&self.path)?;
        if current != self.policy {
            return Err("Native wallpaper profile changed; reload before cycling".into());
        }
        let ticket = self.renderer.probe_revisions(
            vec![plan.selected.path.clone()],
            vec![Some(plan.selected.revision.clone())],
        )?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            self.current()?;
            match ticket.result.try_recv() {
                Ok(result) => {
                    result.map_err(|e| e.to_string())?;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("Wallpaper validation worker disconnected".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => (),
            }
            if std::time::Instant::now() >= deadline {
                return Err("Wallpaper candidate validation timed out".into());
            }
            self.runtime.main_loop().main_iteration_do(false)?;
            std::thread::sleep(Duration::from_millis(2));
        }
        self.qualify_cycle(wire, observer)?;
        self.cycles.borrow_mut().poll();
        if !self.cycles.borrow().model.current(&plan) {
            return Err("Wallpaper catalog changed during validation".into());
        }
        if let Some(key) = plan.key.strip_prefix("native:") {
            let mut next = current.clone();
            let b = next
                .backdrops
                .get_mut(key)
                .ok_or("Native wallpaper group disappeared")?;
            if b.current != plan.expected || !b.enabled {
                return Err("Native wallpaper group changed".into());
            }
            b.current = Some(plan.selected.path.clone());
            if Policy::load(&self.path)? != current {
                return Err("Native wallpaper profile changed during validation".into());
            }
            next.save(&self.path)?;
            self.policy = next;
        } else {
            let property = format!("{}/last-image", plan.key);
            let snapshot = self
                .settings
                .as_ref()
                .ok_or("Wallpaper channel is unavailable")?;
            let expected = snapshot
                .values
                .get(&property)
                .filter(|v| v.explicit)
                .ok_or("Wallpaper setting disappeared")?;
            if expected.locked {
                return Err(format!("Desktop wallpaper property is locked: {property}").into());
            }
            if expected.value
                != V::String(
                    plan.expected
                        .as_ref()
                        .and_then(|p| p.to_str())
                        .unwrap_or("")
                        .into(),
                )
            {
                return Err("Wallpaper selection changed before publication".into());
            }
            let paths = [
                format!("{}/image-style", plan.key),
                format!("{}/backdrop-cycle-enable", plan.key),
                format!("{}/backdrop-cycle-period", plan.key),
                format!("{}/backdrop-cycle-timer", plan.key),
                format!("{}/backdrop-cycle-random-order", plan.key),
                "/backdrop/single-workspace-mode".into(),
                "/backdrop/single-workspace-number".into(),
            ];
            let guards = paths
                .into_iter()
                .map(|path| {
                    let value = snapshot.explicit(&path).cloned();
                    (path, value)
                })
                .collect();
            let value = V::String(
                plan.selected
                    .path
                    .to_str()
                    .ok_or("Wallpaper path is not UTF-8")?
                    .into(),
            );
            let write = worker.guarded_edit(
                snapshot.owner.clone(),
                property.clone(),
                Some(expected.value.clone()),
                Some(value.clone()),
                guards,
            )?;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                self.current()?;
                match write.result.try_recv() {
                    Ok(result) => {
                        result.map_err(|e| e.to_string())?;
                        let _ = worker.poll();
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Err("Wallpaper settings worker disconnected".into());
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => (),
                }
                if std::time::Instant::now() >= deadline {
                    return Err("Wallpaper settings publication timed out; inspect readback".into());
                }
                self.runtime.main_loop().main_iteration_do(false)?;
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(snapshot) = &mut self.settings {
                if let Some(old) = snapshot.values.get_mut(&property) {
                    old.value = value;
                }
            }
        }
        if !self.cycles.borrow_mut().model.commit(plan) {
            return Err("Wallpaper cycling receipt retired after publication".into());
        }
        self.renderer.invalidate();
        Ok(true)
    }
    pub(super) fn cancel_wallpaper(&self) {
        self.cycles.borrow_mut().cancel();
        self.renderer.invalidate();
    }
    pub(super) fn finished_wallpaper(&self) -> Result<Option<super::backdrop_resources::Prepared>> {
        self.renderer.poll()
    }
    pub(super) fn render_error(&self) -> Option<String> {
        self.renderer.take_error()
    }
    pub(super) fn image_resources(&self) -> crate::image::ImageResourceNamespace {
        self.renderer.namespace()
    }
    pub(super) fn wallpaper_style(
        &self,
        fallback: &str,
    ) -> Result<Option<super::backdrop_resources::Prepared>> {
        use super::backdrop::{Color, ColorStyle, ImageStyle};
        use crate::xfconf::XfconfValue as V;
        let default_color = fallback.eq_ignore_ascii_case("#253b53");
        let parsed = crate::color::GdkRgba::parse(fallback)?;
        let fallback = Color::new([parsed.red, parsed.green, parsed.blue, parsed.alpha])?;
        let white = Color::new([1.0; 4])?;
        let mut inputs = vec![];
        let span_canvas = if self.span_prefix().is_some() {
            super::spanning::Canvas::from_outputs(&self.backdrop_outputs)?
        } else {
            None
        };
        for (index, view) in self.views.iter().enumerate() {
            let mut color_style = ColorStyle::Solid;
            let mut colors = [fallback; 2];
            let mut image_style = ImageStyle::None;
            let mut image = None;
            let mut verano = default_color
                && self.policy.backdrop(&view.output).is_none()
                && span_canvas.is_none();
            if let Some(prefix) = self.backdrop_prefix(&view.output) {
                verano &= ["last-image", "image-style", "color-style", "rgba1", "rgba2"]
                    .iter()
                    .all(|key| self.configured(&format!("{prefix}/{key}")).is_none());
                if let Some(V::I32(value)) = self.configured(&format!("{prefix}/color-style")) {
                    color_style = ColorStyle::try_from(*value)?;
                    colors = [white; 2];
                    for (i, color) in colors.iter_mut().enumerate() {
                        if let Some(V::Array(values)) =
                            self.configured(&format!("{prefix}/rgba{}", i + 1))
                        {
                            if values.len() != 4 {
                                return Err("Invalid desktop color channel count".into());
                            }
                            let mut rgba = [0.0; 4];
                            for (j, value) in values.iter().enumerate() {
                                let V::Double(value) = value else {
                                    return Err("Invalid desktop color channel type".into());
                                };
                                rgba[j] = *value;
                            }
                            *color = Color::new(rgba)?;
                        }
                    }
                }
                let mode = match self.configured(&format!("{prefix}/image-style")) {
                    Some(V::I32(value)) => *value,
                    _ => 5,
                };
                image_style = ImageStyle::try_from(mode)?;
                if image_style != ImageStyle::None {
                    image = match self.configured(&format!("{prefix}/last-image")) {
                        Some(V::String(path)) if path.is_empty() => None,
                        Some(V::String(path)) => {
                            let path = PathBuf::from(path);
                            if !path.is_absolute() {
                                return Err("Xfconf wallpaper path must be absolute".into());
                            }
                            Some(path)
                        }
                        _ => {
                            let owner = if self.span_prefix().is_some() {
                                self.span_controller
                                    .output(&self.backdrop_outputs)
                                    .unwrap_or(&view.output)
                            } else {
                                &view.output
                            };
                            self.policy.backdrop(owner).and_then(|b| b.current.clone())
                        }
                    };
                }
            }
            if verano {
                image_style = ImageStyle::Zoomed;
            }
            inputs.push(super::backdrop_resources::Input {
                verano,
                key: view.key.clone(),
                primary_index: if view.primary {
                    self.backdrop_outputs
                        .iter()
                        .find(|m| m.key == view.key)
                        .map(|m| m.index)
                } else {
                    None
                },
                selection: self.backdrop_prefix(&view.output),
                canvas: span_canvas.map_or([view.bounds.width(), view.bounds.height()], |c| {
                    [c.bounds.width(), c.bounds.height()]
                }),
                crop: span_canvas
                    .map(|c| c.crop(view.bounds))
                    .transpose()?
                    .unwrap_or([0, 0]),
                index,
                size: [view.bounds.width(), view.bounds.height()],
                scale: view.scale,
                color_style,
                colors,
                image_style,
                image,
            });
        }
        let mut extra = String::new();
        if self.flag("/desktop-icons/use-custom-font-size", false) {
            if let Some(V::Double(size)) = self.configured("/desktop-icons/font-size") {
                extra.push_str(&format!(
                    "#hex-desktop-surface label {{ font-size: {size}pt; }}"
                ));
            }
        }
        self.renderer.request(inputs, extra)
    }
    pub(super) fn publication_receipt(
        &self,
        generation: u64,
    ) -> super::backdrop_loader::PublicationReceipt {
        self.renderer.receipt(generation)
    }
    pub(super) fn publish_style(
        &self,
        style: &crate::css::CssProvider,
        source: &str,
        prepared: super::backdrop_resources::Prepared,
    ) -> Result<()> {
        self.current()?;
        self.renderer.publish(style, source, prepared)
    }
    fn menu(&self) -> Result<Menu> {
        let env = MenuEnvironment::default();
        env.set_window_environment(&self.runtime.window_environment());
        Ok(Menu::new(&env)?)
    }
    fn queue(pending: &Rc<RefCell<VecDeque<Request>>>, request: Request) {
        let mut q = pending.borrow_mut();
        if q.len() < 64 {
            q.push_back(request)
        }
    }
    fn command_item(&mut self, menu: &Menu, caption: &str, action: Action) -> Result<()> {
        let item = MenuItem::new_with_label(caption)?;
        let q = self.pending.clone();
        let generation = self.generation;
        item.connect_activate(move |_| Self::queue(&q, Request::Command(generation, action)));
        menu.shell().append(&item)?;
        self.items
            .push(json!({"caption":caption,"action":action.name()}));
        Ok(())
    }
    fn menu_item(&self, caption: &str, icon: Option<&str>, show: bool) -> Result<MenuItem> {
        if !show {
            return Ok(MenuItem::new_with_label(caption)?);
        }
        let image = crate::menu::ImageMenuItem::new_with_label(caption)?;
        if let Some(icon) = icon.filter(|s| !s.is_empty()) {
            let art = if Path::new(icon).is_absolute() {
                Image::new_from_file(icon, Default::default())
            } else {
                Image::new_from_icon_name(
                    Some(icon),
                    crate::IconSize::MENU,
                    Rc::new(self.runtime.window_environment().icon_theme()),
                )
            };
            if let Ok(art) = art {
                image.set_image(Some(&art))?;
                image.set_always_show_image(true)?;
            }
        }
        Ok(image.item())
    }
    fn applications_populate(&mut self, menu: &Menu, time: u32) -> Result<()> {
        if !cfg!(feature = "desktop-applications-menu")
            || !self.flag("/desktop-menu/show", self.policy.menu)
        {
            return Ok(());
        }
        let snapshot = self.applications_worker.snapshot();
        let target = if self.icon_mode() == 0 {
            menu.clone()
        } else {
            self.menu()?
        };
        if let Some(inventory) = snapshot.inventory {
            self.popup_app_revision = Some(inventory.model.revision);
            let mut budget = panel_applications::MAX_ENTRIES;
            self.app_nodes(
                &target,
                &inventory.model.entries,
                &inventory,
                &mut budget,
                time,
            )?;
        } else {
            let item = MenuItem::new_with_label("Applications unavailable")?;
            item.widget().set_sensitive(false)?;
            target.shell().append(&item)?;
            self.items.push(json!({"caption":"Applications unavailable","enabled":false,"error":snapshot.error}));
        }
        if self.icon_mode() != 0 {
            target.widget().show_all()?;
            let item = self.menu_item(
                "Applications",
                Some("applications-other"),
                self.flag("/desktop-menu/show-icons", true),
            )?;
            item.set_submenu(Some(&target))?;
            menu.shell()
                .append(&crate::menu::SeparatorMenuItem::new()?.menu_item())?;
            menu.shell().append(&item)?;
            self.menus.push(target);
        }
        Ok(())
    }
    fn window_settings(&self) -> super::window_menu::Settings {
        super::window_menu::Settings {
            icons: self.flag("/windowlist-menu/show-icons", true),
            names: self.flag("/windowlist-menu/show-workspace-names", true),
            submenus: self.flag("/windowlist-menu/show-submenus", false),
            sticky_once: self.flag("/windowlist-menu/show-sticky-once", false),
            urgent: self.flag("/windowlist-menu/show-urgent-windows-section", false),
            actions: self.flag("/windowlist-menu/show-add-remove-workspaces", true),
            all: self.flag("/windowlist-menu/show-all-workspaces", true),
        }
    }
    fn window_nodes_current(&mut self, menu: &Menu, time: u32) -> Result<()> {
        let snapshot = self.window_menu_worker.snapshot();
        if let Some(scene) = snapshot.scene {
            self.popup_window_scene = Some(scene.clone());
            let settings = self.window_settings();
            let nodes = super::window_menu::nodes(&scene, &settings);
            let mut images = std::collections::BTreeMap::new();
            self.window_nodes(menu, &nodes, &scene, settings.icons, time, &mut images)?;
        } else {
            let item = MenuItem::new_with_label("Window list unavailable")?;
            item.widget().set_sensitive(false)?;
            menu.shell().append(&item)?;
            self.items.push(
                json!({"caption":"Window list unavailable","enabled":false,"error":snapshot.error}),
            );
        }
        Ok(())
    }
    fn window_nodes(
        &mut self,
        menu: &Menu,
        nodes: &[super::window_menu::Node],
        scene: &std::sync::Arc<super::window_menu::Scene>,
        icons: bool,
        time: u32,
        images: &mut std::collections::BTreeMap<
            u32,
            Option<std::sync::Arc<crate::image::ImagePixels>>,
        >,
    ) -> Result<()> {
        use super::window_menu::{Node as N, Operation as O};
        for node in nodes {
            match node {
                N::Separator => {
                    menu.shell()
                        .append(&crate::menu::SeparatorMenuItem::new()?.menu_item())?;
                }
                N::Header(caption) => {
                    let item = MenuItem::new_with_label(caption)?;
                    item.widget().set_sensitive(false)?;
                    menu.shell().append(&item)?;
                    self.items.push(json!({"caption":caption,"enabled":false}));
                }
                N::Submenu {
                    caption,
                    active,
                    children,
                } => {
                    let child = self.menu()?;
                    self.window_nodes(&child, children, scene, icons, time, images)?;
                    child.widget().show_all()?;
                    let item = MenuItem::new_with_label(caption)?;
                    if *active {
                        item.widget()
                            .get_style_context()?
                            .add_class("desktop-active")?;
                    }
                    item.set_submenu(Some(&child))?;
                    menu.shell().append(&item)?;
                    self.menus.push(child);
                }
                N::Item {
                    caption,
                    icon,
                    operation,
                    enabled,
                    active,
                    urgent,
                } => {
                    let item = self.menu_item(caption, icon.as_deref(), icons)?;
                    if icons {
                        if let O::Activate(w) = operation {
                            let pixels = images
                                .entry(w.client.id)
                                .or_insert_with(|| {
                                    scene
                                        .windows
                                        .iter()
                                        .find(|v| v.client.id == w.client.id)
                                        .and_then(|v| {
                                            super::window_icons::icon_pixels(&v.client.icon).ok()
                                        })
                                })
                                .clone();
                            if let Some(pixels) = pixels {
                                // Full raster retained; the SDK chooses physical density for the menu.
                                let art = Image::new_from_scaled_pixels(
                                    pixels,
                                    crate::geometry::PixelDimensions::new(
                                        MENU_ICON_EDGE,
                                        MENU_ICON_EDGE,
                                    )?,
                                )?;
                                item.button().set_image(Some(&art))?;
                                item.button().set_always_show_image(true)?;
                            }
                        }
                    }
                    let style = item.widget().get_style_context()?;
                    if *active {
                        style.add_class("desktop-active")?;
                    }
                    if *urgent {
                        style.add_class("desktop-urgent")?;
                    }
                    item.widget().set_sensitive(*enabled)?;
                    if *enabled {
                        let q = self.pending.clone();
                        let g = self.generation;
                        let scene = scene.clone();
                        let op = operation.clone();
                        item.connect_activate(move |_| {
                            Self::queue(&q, Request::WindowMenu(g, scene.clone(), op.clone(), time))
                        });
                    }
                    menu.shell().append(&item)?;
                    self.items.push(json!({"caption":caption,"enabled":enabled,"window":match operation{O::Activate(w)=>Some(w.client.id),_=>None},"active":active,"urgent":urgent,"icon":if icons{icon.clone()}else{None}}));
                }
            }
        }
        Ok(())
    }
    fn confirm_workspace(&mut self, scene: super::window_menu::Scene, time: u32) -> Result<()> {
        use crate::dialog::{DialogWindow, ResponseId};
        if self.workspace_dialog.is_some() {
            return Err("Workspace confirmation already open".into());
        }
        let dialog = DialogWindow::with_environment(
            Some("Remove workspace?"),
            false,
            &self.runtime.window_environment(),
        )?;
        dialog.window().set_modal(true)?;
        dialog.window().set_default_size(440, 160)?;
        if let Some(v) = self.views.get(self.active_view()) {
            dialog.window().set_transient_for(Some(&v.window))?;
        }
        let name = scene
            .names
            .last()
            .cloned()
            .unwrap_or_else(|| format!("Workspace {}", scene.count));
        let label = Label::new(&format!(
            "Remove the last workspace, {name}? Its windows will be moved by the window manager."
        ));
        label.set_line_wrap(true)?;
        dialog
            .get_content_area()
            .pack_start(OwnedWidget::new(label), true, true, 12)?;
        let cancel = dialog.add_button("Cancel", ResponseId::CANCEL)?;
        let remove = dialog.add_button("Remove", ResponseId::ACCEPT)?;
        dialog.set_default_response(ResponseId::CANCEL)?;
        let answers = self.workspace_answers.clone();
        dialog.connect_response(move |(d, r)| {
            if answers.borrow().len() < 16 {
                answers
                    .borrow_mut()
                    .push_back((scene.clone(), time, *r == ResponseId::ACCEPT));
            }
            d.window().widget().destroy();
        });
        dialog.window().widget().show_all()?;
        super::accessibility::dialog(&self.runtime, &self.display, &dialog.window())?;
        self.workspace_dialog = Some(WorkspaceDialog {
            dialog,
            buttons: vec![
                (ResponseId::CANCEL.value(), cancel),
                (ResponseId::ACCEPT.value(), remove),
            ],
        });
        Ok(())
    }
    fn applications_status(&self) -> Value {
        let s = self.applications_worker.snapshot();
        json!({"compiled":cfg!(feature="desktop-applications-menu"),"environment":"XFCE","source":s.inventory.as_ref().and_then(|i|i.model.source.clone()),"revision":s.inventory.as_ref().map(|i|i.model.revision),"error":s.error})
    }
    fn window_list_status(&self) -> Value {
        let s = self.window_menu_worker.snapshot();
        json!({"error":s.error,"workspaces":s.scene.as_ref().map(|s|s.count),"current":s.scene.as_ref().map(|s|s.current),"windows":s.scene.as_ref().map(|s|s.windows.len()),"authority":s.scene.as_ref().and_then(|s|s.authority.as_ref().map(|a|json!({"selection":a.selection,"check":a.check}))),"confirmation":self.workspace_dialog.as_ref().map(|d|json!({"window":d.dialog.window().widget().get_window().map(|w|w.native_window().id()),"buttons":d.buttons.iter().map(|(r,b)|{let a=b.widget().allocation();let (x,y)=b.widget().translate_coordinates(&d.dialog.window().widget(),0,0).ok().flatten().unwrap_or((a.x,a.y));json!({"response":r,"bounds":[x,y,a.width,a.height]})}).collect::<Vec<_>>()}))})
    }

    fn app_nodes(
        &mut self,
        menu: &Menu,
        nodes: &[panel_applications::MenuNode],
        inventory: &MenuInventory,
        budget: &mut usize,
        timestamp: u32,
    ) -> Result<()> {
        for node in nodes {
            if *budget == 0 {
                return Err("Desktop menu item budget exceeded".into());
            }
            *budget -= 1;
            match node {
                panel_applications::MenuNode::Application(id) => {
                    if let Some(app) = inventory.catalog.entries.get(id).filter(|a| a.visible) {
                        let item = self.menu_item(
                            &app.name,
                            app.icon.as_deref(),
                            self.flag("/desktop-menu/show-icons", true),
                        )?;
                        let q = self.pending.clone();
                        let generation = self.generation;
                        let expected = app.clone();
                        let revision = inventory.model.revision;
                        item.widget().set_tooltip_text(
                            Some(app.comment.as_str()).filter(|s| !s.is_empty()),
                        )?;
                        item.connect_activate(move |_| {
                            Self::queue(
                                &q,
                                Request::Application(
                                    generation,
                                    revision,
                                    expected.clone(),
                                    timestamp,
                                ),
                            )
                        });
                        menu.shell().append(&item)?;
                        self.items
                            .push(json!({"caption":app.name,"application":app.id}));
                    }
                }
                panel_applications::MenuNode::Menu {
                    name,
                    icon,
                    children,
                    ..
                } => {
                    let child = self.menu()?;
                    let item = self.menu_item(
                        name,
                        icon.as_deref(),
                        self.flag("/desktop-menu/show-icons", true),
                    )?;
                    self.app_nodes(&child, children, inventory, budget, timestamp)?;
                    child.widget().show_all()?;
                    item.set_submenu(Some(&child))?;
                    menu.shell().append(&item)?;
                    self.menus.push(child);
                }
                panel_applications::MenuNode::Separator => {
                    menu.shell()
                        .append(&crate::menu::SeparatorMenuItem::new()?.menu_item())?;
                }
            }
        }
        Ok(())
    }
    fn active_view(&self) -> usize {
        if let Some(pointer) = self
            .display
            .get_default_seat()
            .and_then(|s| s.get_pointer())
        {
            if let Ok((_, x, y)) = pointer.get_position() {
                if let Some(index) = self.views.iter().position(|v| {
                    i64::from(x) >= v.bounds.x()
                        && i64::from(x) < v.bounds.right()
                        && i64::from(y) >= v.bounds.y()
                        && i64::from(y) < v.bounds.bottom()
                }) {
                    return index;
                }
            }
        }
        0
    }
    pub(super) fn popup(&mut self, primary: bool, windows: &[Window]) -> Result<()> {
        self.dnd.cancel("Desktop context menu opened");
        self.current()?;
        let supplied = self.popup_override.take();
        let index = supplied
            .as_ref()
            .and_then(|(output, _, _, _)| self.views.iter().position(|v| &v.output == output))
            .unwrap_or_else(|| self.active_view());
        let ids = supplied
            .as_ref()
            .map(|(_, _, ids, _)| ids.clone())
            .unwrap_or_else(|| {
                self.views
                    .get(index)
                    .map(|v| v.scroll.selected())
                    .unwrap_or_default()
            });
        let timestamp = supplied.as_ref().map_or(0, |(_, _, _, time)| *time);
        self.close();
        if windows.is_empty() {
            return Ok(());
        }
        self.policy = Policy::load(&self.path)?;
        if (!primary && !self.flag("/windowlist-menu/show", self.policy.windowlist))
            || (primary
                && self.icon_mode() == 0
                && (!cfg!(feature = "desktop-applications-menu")
                    || !self.flag("/desktop-menu/show", self.policy.menu)))
        {
            return Ok(());
        }
        let window = windows
            .get(index)
            .ok_or("No active desktop surface for the menu")?;
        let menu = self.menu()?;
        self.menus.push(menu.clone());
        self.kind = Some(primary);
        self.focus_returned = false;
        self.popup_output = self.views.get(index).map(|v| v.output.clone());
        self.popup_mode = self.icon_mode();
        self.popup_ids = if primary {
            self.views
                .get(index)
                .map(|v| {
                    v.icons
                        .iter()
                        .filter(|c| ids.contains(&c.item.id.to_string()))
                        .map(|c| (c.item.id, c.item.uri.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            vec![]
        };
        self.popup_context = Some(
            if !primary {
                "window-list"
            } else if ids.is_empty() {
                "background"
            } else if self.icon_mode() == 1 {
                "window"
            } else {
                "file"
            }
            .into(),
        );
        let retired = self.popup_closed.clone();
        menu.shell().connect_deactivate(move |_| retired.set(true));
        for view in &self.views {
            view.scroll.suspend(true);
        }
        let build = (|| -> Result<()> {
            let populate = (|| -> Result<()> {
                if primary && self.icon_mode() == 0 {
                    return Ok(());
                }
                if primary && self.icon_mode() == 2 && ids.len() == 1 {
                    let item = self
                        .views
                        .get(index)
                        .and_then(|v| v.icons.iter().find(|c| c.item.id.to_string() == ids[0]))
                        .map(|c| c.item.clone());
                    if let Some(item) = item {
                        if let super::icon_policy::Kind::Shortcut(shortcut) = item.kind {
                            let open = MenuItem::new_with_label("Open")?;
                            let q = self.pending.clone();
                            let g = self.generation;
                            open.connect_activate(move |_| {
                                Self::queue(&q, Request::Shortcut(g, shortcut))
                            });
                            menu.shell().append(&open)?;
                            self.items.push(json!({"caption":"Open","enabled":true}));
                            return Ok(());
                        }
                        if let Some(device) = item.device {
                            self.media_menu(
                                &menu,
                                self.popup_output.clone().unwrap(),
                                device,
                                timestamp,
                            )?;
                            return Ok(());
                        }
                        if matches!(item.kind, super::icon_policy::Kind::Trash) {
                            self.trash_menu(
                                &menu,
                                self.popup_output.clone().unwrap(),
                                item,
                                timestamp,
                            )?;
                            return Ok(());
                        }
                    }
                }
                if primary {
                    if !ids.is_empty() && self.icon_mode() != 0 {
                        let output = self.popup_output.clone().ok_or("Context output retired")?;
                        let mut caps = self.caps();
                        let targets = if self.icon_mode() == 2 {
                            match self.file_targets(&output, &ids) {
                                Ok(targets) => targets,
                                Err(_) => {
                                    caps.file_open = false;
                                    caps.file_reveal = false;
                                    caps.file_operations = false;
                                    caps.file_properties_multi = false;
                                    vec![]
                                }
                            }
                        } else {
                            vec![]
                        };
                        self.popup_targets = targets.clone();
                        for (action, caption, enabled) in
                            super::input::menu_actions(self.icon_mode(), ids.len(), caps)
                        {
                            if action == InputAction::Delete
                                && !self.flag("/desktop-menu/show-delete", true)
                            {
                                continue;
                            }
                            let item = MenuItem::new_with_label(caption)?;
                            let eligible = self.views.get(index).is_some_and(|v| {
                                v.icons.iter().any(|c| {
                                    ids.contains(&c.item.id.to_string())
                                        && matches!(
                                            c.item.kind,
                                            super::icon_policy::Kind::File { .. }
                                        )
                                        && (!matches!(
                                            action,
                                            InputAction::Cut
                                                | InputAction::Trash
                                                | InputAction::Delete
                                        ) || super::transfers::deletable(&c.item))
                                })
                            });
                            let enabled = enabled
                                && (!matches!(
                                    action,
                                    InputAction::Copy
                                        | InputAction::Cut
                                        | InputAction::Trash
                                        | InputAction::Delete
                                ) || eligible)
                                && (action != InputAction::Paste
                                    || (targets.len() == 1
                                        && targets[0].directory
                                        && targets[0]
                                            .path
                                            .as_deref()
                                            .is_some_and(super::dnd::writable)));
                            let enabled = enabled
                                && (action != InputAction::Rename
                                    || self.views.get(index).is_some_and(|v| {
                                        v.icons.iter().any(|c| {
                                            ids.contains(&c.item.id.to_string())
                                                && super::rename::eligible(&c.item)
                                        })
                                    }));
                            item.widget().set_sensitive(enabled)?;
                            if matches!(
                                action,
                                InputAction::Cut
                                    | InputAction::Copy
                                    | InputAction::Trash
                                    | InputAction::Delete
                                    | InputAction::Paste
                            ) && enabled
                            {
                                let pending = self.pending.clone();
                                let generation = self.generation;
                                let output = output.clone();
                                let targets = targets.clone();
                                item.connect_activate(move |_| {
                                    Self::queue(
                                        &pending,
                                        Request::Selection(
                                            generation,
                                            output.clone(),
                                            targets.clone(),
                                            timestamp,
                                            action,
                                        ),
                                    )
                                });
                            } else if action == InputAction::Rename && enabled {
                                let pending = self.pending.clone();
                                let generation = self.generation;
                                let output = output.clone();
                                let ids = ids
                                    .iter()
                                    .filter_map(|id| id.parse::<u64>().ok())
                                    .collect::<Vec<_>>();
                                item.connect_activate(move |_| {
                                    Self::queue(
                                        &pending,
                                        Request::Rename(
                                            generation,
                                            output.clone(),
                                            ids.clone(),
                                            timestamp,
                                        ),
                                    )
                                });
                            } else if enabled {
                                let pending = self.pending.clone();
                                let generation = self.generation;
                                if self.icon_mode() == 1 {
                                    let expected = self
                                        .window_model
                                        .records
                                        .values()
                                        .find(|r| ids.contains(&r.identity.to_string()))
                                        .cloned()
                                        .ok_or("Window context target retired")?;
                                    let output = output.clone();
                                    item.connect_activate(move |_| {
                                        Self::queue(
                                            &pending,
                                            Request::WindowIcon(
                                                generation,
                                                expected.clone(),
                                                output.clone(),
                                                if action == InputAction::Open {
                                                    DesktopTaskAction::Activate
                                                } else {
                                                    DesktopTaskAction::Close
                                                },
                                            ),
                                        )
                                    });
                                } else {
                                    let targets = targets.clone();
                                    let output = output.clone();
                                    item.connect_activate(move |_| {
                                        Self::queue(
                                            &pending,
                                            if action == InputAction::Open {
                                                Request::Files(
                                                    generation,
                                                    output.clone(),
                                                    targets.clone(),
                                                    timestamp,
                                                )
                                            } else {
                                                Request::FileOperation(
                                                generation,
                                                output.clone(),
                                                targets.clone(),
                                                timestamp,
                                                match action {
                                                    InputAction::Reveal => {
                                                        super::file_actions::Operation::Reveal
                                                    }
                                                    InputAction::Properties => {
                                                        super::file_actions::Operation::Properties
                                                    }
                                                    InputAction::SetDefaultApp => {
                                                        super::file_actions::Operation::OpenWith {
                                                            open: true,
                                                            preselect_default: true,
                                                        }
                                                    }
                                                    _ => super::file_actions::Operation::OpenWith {
                                                        open: true,
                                                        preselect_default: false,
                                                    },
                                                },
                                            )
                                            },
                                        )
                                    });
                                }
                            }
                            menu.shell().append(&item)?;
                            self.items.push(json!({"caption":caption,"action":action.name(),"enabled":enabled,"uris":targets.iter().map(|t|&t.uri).collect::<Vec<_>>()}));
                        }
                        if self.icon_mode() == 2 && self.popup_targets.len() == 1 {
                            let target = &self.popup_targets[0];
                            if let (Some(path), Some(stamp)) = (&target.path, &target.stamp) {
                                if path.extension().is_some_and(|s| s == "desktop") {
                                    self.launcher_item(
                                        &menu,
                                        "Edit Launcher",
                                        self.popup_output.clone().unwrap(),
                                        super::launcher::Operation::Edit {
                                            path: path.clone(),
                                            stamp: stamp.clone(),
                                        },
                                        None,
                                    )?;
                                }
                            }
                        }
                    } else {
                        self.command_item(&menu, "Arrange desktop icons", Action::Arrange)?;
                        if self.icon_mode() == 2 {
                            let manual = self.policy.manual_positions;
                            let check = crate::menu::CheckMenuItem::new_with_label(
                                "Allow manual icon placement",
                            )?;
                            check.set_active(manual)?;
                            let item = check.item().clone();
                            let q = self.pending.clone();
                            let g = self.generation;
                            item.connect_activate(move |_| {
                                Self::queue(&q, Request::ManualPositions(g, !manual))
                            });
                            menu.shell().append(&item)?;
                            self.items.push(json!({"caption":"Allow manual icon placement","action":"manual-positions","active":manual}));
                        }
                        self.command_item(&menu, "Next background", Action::Next)?;
                        self.command_item(&menu, "Reload desktop", Action::Reload)?;
                        if self.icon_mode() == 2 {
                            let output = self.popup_output.clone().unwrap();
                            let paste = MenuItem::new_with_label("Paste")?;
                            let enabled = self.caps().paste;
                            paste.widget().set_sensitive(enabled)?;
                            if enabled {
                                let q = self.pending.clone();
                                let g = self.generation;
                                let o = output.clone();
                                paste.connect_activate(move |_| {
                                    Self::queue(
                                        &q,
                                        Request::Selection(
                                            g,
                                            o.clone(),
                                            vec![],
                                            timestamp,
                                            InputAction::Paste,
                                        ),
                                    )
                                });
                            }
                            menu.shell().append(&paste)?;
                            self.items.push(
                                json!({"caption":"Paste","action":"paste","enabled":enabled}),
                            );
                            let point = supplied
                                .as_ref()
                                .map(|(_, p, _, _)| [f64::from(p[0]), f64::from(p[1])]);
                            self.creation_item(
                                &menu,
                                "Create folder",
                                &output,
                                super::creation::Kind::Folder,
                                point,
                                true,
                            )?;
                            let child = self.menu()?;
                            let nodes = self.creation_catalog.entries.clone();
                            self.template_nodes(&child, &nodes, &output, point)?;
                            if nodes.is_empty() {
                                let empty = MenuItem::new_with_label("No templates installed")?;
                                empty.widget().set_sensitive(false)?;
                                child.shell().append(&empty)?;
                            }
                            self.creation_item(
                                &child,
                                "Empty File",
                                &output,
                                super::creation::Kind::Empty,
                                point,
                                false,
                            )?;
                            child.widget().show_all()?;
                            let item = MenuItem::new_with_label("Create Document")?;
                            item.set_submenu(Some(&child))?;
                            menu.shell().append(&item)?;
                            self.menus.push(child);
                            self.items.push(json!({"caption":"Create Document","enabled":self.creation_job.is_none(),"templates":self.creation_catalog.entries.len()}));
                            for (kind, caption) in [
                                (super::launcher::Kind::Application, "Create Launcher"),
                                (super::launcher::Kind::Link, "Create URL Link"),
                            ] {
                                self.launcher_item(
                                    &menu,
                                    caption,
                                    self.popup_output.clone().unwrap(),
                                    super::launcher::Operation::Create {
                                        kind,
                                        name: String::new(),
                                        value: String::new(),
                                    },
                                    supplied
                                        .as_ref()
                                        .map(|(_, p, _, _)| [f64::from(p[0]), f64::from(p[1])]),
                                )?;
                            }
                        }
                    }
                } else {
                    self.window_nodes_current(&menu, timestamp)?;
                }
                Ok(())
            })();
            populate?;
            if primary {
                self.applications_populate(&menu, timestamp)?;
                if ids.is_empty() && self.icon_mode() == 2 {
                    let item = MenuItem::new_with_label("Desktop Settings")?;
                    let q = self.pending.clone();
                    let g = self.generation;
                    item.connect_activate(move |_| Self::queue(&q, Request::Preferences(g)));
                    menu.shell().append(&item)?;
                    self.items
                        .push(json!({"caption":"Desktop Settings","enabled":true}));
                }
            }
            for popup in &self.menus {
                super::accessibility::menu(popup)?;
            }
            menu.widget().show_all()?;
            menu.attach_to_widget(&window.widget(), None)?;
            let native = window
                .widget()
                .get_window()
                .ok_or("Desktop menu anchor disappeared")?;
            let position = if let Some((_, point, _, _)) = &supplied {
                (point[0], point[1])
            } else if let Some(pointer) = self
                .display
                .get_default_seat()
                .and_then(|s| s.get_pointer())
            {
                let p = self
                    .runtime
                    .context()
                    .wait_future(native.get_device_position(&pointer), WAIT)??;
                (p.x, p.y)
            } else {
                let a = window.widget().allocation();
                (a.width / 2, a.height / 2)
            };
            menu.popup_at_rect(crate::menu::MenuNativePopupAnchor {
                rect: crate::geometry::GdkRectangle {
                    x: position.0,
                    y: position.1,
                    width: 1,
                    height: 1,
                },
                rect_anchor: crate::gdk_window::GdkGravity::SouthWest,
                menu_anchor: crate::gdk_window::GdkGravity::NorthWest,
            })?;
            // Mapping precedes the SDK's asynchronous native grab handoff. Do not
            // acknowledge the command until both input devices target this popup;
            // otherwise an immediate keyboard action can reach the old window.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let target = menu
                    .widget()
                    .get_window()
                    .map(|w| u64::from(w.native_window().id()));
                let seat = self.display.get_default_seat();
                let devices = seat
                    .as_ref()
                    .and_then(|seat| Some([seat.get_pointer()?, seat.get_keyboard()?]));
                let ready = menu.widget().get_mapped()
                    && target.is_some()
                    && devices.as_ref().is_some_and(|devices| {
                        devices.iter().all(|device| {
                            device
                                .grab_info_libgtk_only()
                                .ok()
                                .flatten()
                                .is_some_and(|grab| Some(grab.window.native_id()) == target)
                        })
                    });
                if ready {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err("Desktop menu did not acquire its native input grab".into());
                }
                self.runtime.main_loop().main_iteration_do(false)?;
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(())
        })();
        if build.is_err() {
            self.close()
        }
        build
    }
    fn input_failure(&mut self, error: String) {
        self.error = Some(error.clone());
        for view in &self.views {
            let _ = view.notice.set_text(&format!(
                "Desktop action unavailable: {}",
                error.chars().take(240).collect::<String>()
            ));
            let _ = view.notice.widget().show();
        }
    }
    fn caps(&self) -> super::input::Capabilities {
        super::input::Capabilities {
            file_open: self.file_caps.available(),
            file_reveal: self.file_caps.xfce_available() || self.file_caps.fdo_available(),
            file_operations: self.file_caps.xfce_available(),
            file_properties_multi: self.file_caps.fdo_available(),
            creation: self.creation_job.is_none()
                && self.launcher_job.is_none()
                && super::dnd::writable(&self.directory),
            clipboard: self.clipboard.available()
                && !self.paste_worker.busy()
                && self.paste_destination.is_none(),
            paste: self.clipboard.available()
                && self.clipboard.can_paste
                && self.file_caps.xfce_available()
                && !self.paste_worker.busy()
                && self.paste_destination.is_none(),
            windows: true,
        }
    }
    fn submit_files(&mut self, targets: Vec<super::file_actions::Target>, time: u32) -> Result<()> {
        self.file_serial = self
            .file_serial
            .checked_add(1)
            .ok_or("Activation serial exhausted")?;
        self.file_actions.submit_operation(
            super::file_actions::Request {
                serial: self.file_serial,
                epoch: 0,
                expected_owner: self.file_caps.owner.clone(),
                targets,
                display: self.display.get_name().into(),
                time,
            },
            super::file_actions::Operation::Open,
        )?;
        Ok(())
    }
    fn dispatch_file_operation(
        &mut self,
        output: &str,
        targets: Vec<super::file_actions::Target>,
        time: u32,
        operation: super::file_actions::Operation,
    ) -> Result<()> {
        if self.icon_mode() != 2 {
            return Err("File icon manager retired".into());
        }
        let current = self.file_targets(
            output,
            &targets.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(),
        )?;
        if current != targets {
            return Err("Selected files changed before dispatch".into());
        }
        self.file_serial = self
            .file_serial
            .checked_add(1)
            .ok_or("Activation serial exhausted")?;
        self.file_actions.submit_operation(
            super::file_actions::Request {
                serial: self.file_serial,
                epoch: 0,
                expected_owner: self.file_caps.owner.clone(),
                targets,
                display: self.display.get_name().into(),
                time,
            },
            operation,
        )?;
        Ok(())
    }
    fn file_targets(
        &self,
        output: &str,
        ids: &[String],
    ) -> Result<Vec<super::file_actions::Target>> {
        let view = self
            .views
            .iter()
            .find(|v| v.output == output)
            .ok_or("Desktop output retired")?;
        ids.iter()
            .map(|id| {
                let item = view
                    .icons
                    .iter()
                    .find(|c| c.item.id.to_string() == *id)
                    .ok_or("Selected icon retired")?;
                Ok(super::file_actions::Target::capture(&item.item)?)
            })
            .collect()
    }
    fn popup_files_current(&self) -> bool {
        if self.icon_mode() != self.popup_mode {
            return false;
        }
        self.popup_output
            .as_ref()
            .and_then(|o| self.views.iter().find(|v| &v.output == o))
            .is_some_and(|v| {
                self.popup_ids.iter().all(|(id, uri)| {
                    v.icons
                        .iter()
                        .any(|c| c.item.id == *id && &c.item.uri == uri)
                }) && self.popup_targets.iter().all(|target| {
                    v.icons
                        .iter()
                        .find(|i| i.item.id == target.id)
                        .and_then(|i| super::file_actions::Target::capture(&i.item).ok())
                        .as_ref()
                        == Some(target)
                })
            })
    }
    fn finish_popup(&mut self) {
        let output = self.popup_output.clone();
        self.close();
        self.focus_returned = false;
        if let Some(view) = output
            .as_ref()
            .and_then(|o| self.views.iter().find(|v| &v.output == o))
        {
            let _ = view.window.widget().grab_focus();
            if let Some(native) = view.window.widget().get_window() {
                self.focus_returned = self
                    .runtime
                    .context()
                    .wait_future(native.focus(crate::x11::X11FocusTime::current_time()), WAIT)
                    .is_ok();
            }
        }
    }
    fn input_intents(&mut self, settings: &super::settings::Worker) -> Result<()> {
        let inputs = self
            .views
            .iter()
            .flat_map(|v| {
                v.scroll
                    .take_actions()
                    .into_iter()
                    .map(|intent| (v.output.clone(), intent))
            })
            .collect::<Vec<_>>();
        for (output, intent) in inputs {
            if !self.menus.is_empty() || self.creation_prompt.is_some() {
                continue;
            }
            if matches!(
                intent.action,
                InputAction::PrimaryMenu | InputAction::SecondaryMenu
            ) {
                self.popup_override = Some((output, intent.point, intent.ids, intent.time));
                let windows = self
                    .views
                    .iter()
                    .map(|v| v.window.clone())
                    .collect::<Vec<_>>();
                self.popup(intent.action == InputAction::PrimaryMenu, &windows)?;
                continue;
            }
            if intent.action == InputAction::Open && self.icon_mode() == 2 && intent.ids.len() == 1
            {
                let selected = self
                    .views
                    .iter()
                    .find(|v| v.output == output)
                    .and_then(|v| {
                        v.icons
                            .iter()
                            .find(|c| c.item.id.to_string() == intent.ids[0])
                    });
                use super::{icon_policy::Kind, shortcuts::Shortcut};
                let shortcut = match selected.map(|c| &c.item.kind) {
                    Some(Kind::Shortcut(s)) => Some(*s),
                    Some(Kind::Trash) if !self.file_caps.available() => Some(Shortcut::Trash),
                    Some(Kind::Filesystem) if !self.file_caps.available() => {
                        Some(Shortcut::Computer)
                    }
                    _ => None,
                };
                if let Some(shortcut) = shortcut {
                    Self::queue(&self.pending, Request::Shortcut(self.generation, shortcut));
                    continue;
                }
                if let Some(device) = selected.and_then(|c| c.item.device.clone()) {
                    Self::queue(
                        &self.pending,
                        Request::Media(
                            self.generation,
                            output,
                            device,
                            intent.time,
                            super::devices::Operation::Open,
                        ),
                    );
                    continue;
                }
            }
            if !super::input::available(
                intent.action,
                self.icon_mode(),
                intent.ids.len(),
                self.caps(),
            ) {
                self.input_failure(format!(
                    "{} is not available for this selection",
                    intent.action.name()
                ));
                continue;
            }
            for view in &self.views {
                let _ = view.notice.widget().hide();
            }
            match intent.action {
                InputAction::Open | InputAction::Close if self.icon_mode() == 1 => {
                    for id in intent.ids {
                        if let Some(expected) = self
                            .window_model
                            .records
                            .values()
                            .find(|r| r.identity.to_string() == id)
                            .cloned()
                        {
                            Self::queue(
                                &self.pending,
                                Request::WindowIcon(
                                    self.generation,
                                    expected,
                                    output.clone(),
                                    if intent.action == InputAction::Open {
                                        DesktopTaskAction::Activate
                                    } else {
                                        DesktopTaskAction::Close
                                    },
                                ),
                            );
                        }
                    }
                }
                InputAction::Open => {
                    let targets = self.file_targets(&output, &intent.ids)?;
                    Self::queue(
                        &self.pending,
                        Request::Files(self.generation, output, targets, intent.time),
                    );
                }
                InputAction::Reveal
                | InputAction::Properties
                | InputAction::OpenWith
                | InputAction::SetDefaultApp => {
                    let targets = self.file_targets(&output, &intent.ids)?;
                    let operation = match intent.action {
                        InputAction::Reveal => super::file_actions::Operation::Reveal,
                        InputAction::Properties => super::file_actions::Operation::Properties,
                        InputAction::SetDefaultApp => super::file_actions::Operation::OpenWith {
                            open: true,
                            preselect_default: true,
                        },
                        _ => super::file_actions::Operation::OpenWith {
                            open: true,
                            preselect_default: false,
                        },
                    };
                    Self::queue(
                        &self.pending,
                        Request::FileOperation(
                            self.generation,
                            output,
                            targets,
                            intent.time,
                            operation,
                        ),
                    );
                }
                InputAction::Copy
                | InputAction::Cut
                | InputAction::Paste
                | InputAction::Trash
                | InputAction::Delete => {
                    let targets = if intent.action == InputAction::Paste {
                        vec![]
                    } else {
                        self.file_targets(&output, &intent.ids)?
                    };
                    Self::queue(
                        &self.pending,
                        Request::Selection(
                            self.generation,
                            output,
                            targets,
                            intent.time,
                            intent.action,
                        ),
                    );
                }
                InputAction::CreateFolder | InputAction::CreateDocument => {
                    Self::queue(
                        &self.pending,
                        Request::Create(
                            self.generation,
                            output,
                            if intent.action == InputAction::CreateFolder {
                                super::creation::Kind::Folder
                            } else {
                                super::creation::Kind::Empty
                            },
                            None,
                        ),
                    );
                }
                InputAction::Rename => Self::queue(
                    &self.pending,
                    Request::Rename(
                        self.generation,
                        output,
                        intent.ids.iter().filter_map(|id| id.parse().ok()).collect(),
                        intent.time,
                    ),
                ),
                InputAction::HomeFolder => {
                    let home = std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .ok_or("Home directory is unavailable")?;
                    self.submit_files(
                        vec![super::file_actions::Target::directory(home)?],
                        intent.time,
                    )?;
                }
                InputAction::Reload => Self::queue(
                    &self.pending,
                    Request::Command(self.generation, Action::Reload),
                ),
                InputAction::Arrange => Self::queue(
                    &self.pending,
                    Request::Command(self.generation, Action::Arrange),
                ),
                InputAction::Next => Self::queue(
                    &self.pending,
                    Request::Command(self.generation, Action::Next),
                ),
                InputAction::ShowHidden => {
                    let snapshot = self
                        .settings
                        .as_ref()
                        .ok_or("Desktop settings service is unavailable")?;
                    let path = "/desktop-icons/show-hidden-files";
                    let value = !self.flag(path, false);
                    if self.settings_edits.len() >= 16 {
                        return Err("Desktop settings queue is busy".into());
                    }
                    self.settings_edits.push(settings.edit(
                        snapshot.owner.clone(),
                        path.into(),
                        snapshot.explicit(path).cloned(),
                        Some(crate::xfconf::XfconfValue::Bool(value)),
                    )?);
                }
                _ => (),
            }
        }
        Ok(())
    }
    pub(super) fn callbacks(&mut self, settings: &super::settings::Worker) -> Vec<Action> {
        for popup in &self.menus {
            if let Err(e) = super::accessibility::menu(popup) {
                self.error = Some(e.to_string());
            }
        }
        if self.popup_app_revision.is_some_and(|r| {
            self.applications_worker
                .snapshot()
                .inventory
                .as_ref()
                .is_none_or(|i| i.model.revision != r)
        }) || self.popup_window_scene.as_ref().is_some_and(|expected| {
            self.window_menu_worker.snapshot().scene.as_ref() != Some(expected)
        }) {
            self.close();
        }

        for outcome in self.window_menu_worker.outcomes() {
            if let Err(e) = outcome {
                self.input_failure(e);
            }
        }
        let answers = self
            .workspace_answers
            .borrow_mut()
            .drain(..)
            .collect::<Vec<_>>();
        for (scene, time, accept) in answers {
            self.workspace_dialog = None;
            if accept {
                if let Err(e) = self.window_menu_worker.submit(
                    scene,
                    super::window_menu::Operation::Remove,
                    time,
                ) {
                    self.input_failure(e.to_string());
                }
            }
        }

        if let Some(outcome) = self.media_worker.poll() {
            if let Some(e) = &outcome.error {
                self.input_failure(e.clone());
            } else {
                for v in &self.views {
                    let _ = v
                        .notice
                        .set_text(&format!("Media {} completed", outcome.operation.name()));
                    let _ = v.notice.widget().show();
                }
            }
            self.media_outcomes.push_back(json!({"id":outcome.id,"operation":outcome.operation.name(),"state":outcome.state,"error":outcome.error,"open_attempted":outcome.open_attempted,"retired":outcome.retired}));
            if self.media_outcomes.len() > TRANSFER_HISTORY_LIMIT {
                self.media_outcomes.pop_front();
            }
        }
        if let Err(e) = self.poll_clipboard() {
            self.input_failure(e.to_string());
        }
        if let Err(e) = self.poll_creation(true) {
            self.input_failure(e.to_string());
        }
        if let Err(e) = self.poll_dnd() {
            self.input_failure(e.to_string());
        }
        if let Err(e) = self.input_intents(settings) {
            self.input_failure(e.to_string());
        }
        let mut requests = vec![];
        for _ in 0..16 {
            if let Some(r) = self.pending.borrow_mut().pop_front() {
                requests.push(r)
            } else {
                break;
            }
        }
        let mut commands = vec![];
        for request in requests {
            if self.current().is_err() {
                self.close();
                break;
            }
            if request.generation() != self.generation {
                continue;
            }
            let result = (|| -> Result<()> {
                match request {
                    Request::Media(_, output, device, time, operation) => {
                        self.start_media(output, device, time, operation)
                    }
                    Request::EmptyTrash(_, output, owner, time) => {
                        self.empty_trash(&output, owner, time)
                    }
                    Request::Selection(_, output, targets, time, action) => {
                        self.selection_action(&output, targets, time, action)
                    }
                    Request::Create(_, output, kind, point) => {
                        self.start_creation(output, kind, point)
                    }
                    Request::Rename(_, output, ids, time) => self.start_rename(&output, &ids, time),
                    Request::Launcher(_, output, operation, point) => {
                        let directory = match &operation {
                            super::launcher::Operation::Edit { path, .. } => path
                                .parent()
                                .ok_or("Launcher parent unavailable")?
                                .to_path_buf(),
                            _ => self.directory.clone(),
                        };
                        self.start_launcher(output, directory, operation, point, None)
                    }
                    Request::Command(_, action) => {
                        commands.push(action);
                        Ok(())
                    }
                    Request::ManualPositions(_, enabled) => self.set_manual_positions(enabled),
                    Request::Shortcut(_, shortcut) => Ok(shortcut.open()?),
                    Request::Preferences(_) => {
                        let binary = std::env::current_exe()?
                            .parent()
                            .ok_or("Desktop binary directory unavailable")?
                            .join("hex-desktop-settings");
                        let mut child = std::process::Command::new(binary)
                            .env("DISPLAY", self.display.get_name())
                            .spawn()?;
                        std::thread::Builder::new()
                            .name("hex-desktop-preferences-reaper".into())
                            .spawn(move || {
                                let _ = child.wait();
                            })?;
                        Ok(())
                    }
                    Request::Application(_, revision, expected, time) => {
                        if !self.flag("/desktop-menu/show", self.policy.menu) {
                            return Err("Applications menu retired".into());
                        }
                        let inventory = super::applications_menu::current()?;
                        let current = inventory
                            .catalog
                            .entries
                            .get(&expected.id)
                            .ok_or("Application was removed")?;
                        if inventory.model.revision != revision
                            || current != &expected
                            || !current.visible
                            || !super::applications_menu::contains(
                                &inventory.model.entries,
                                &current.id,
                            )
                        {
                            return Err(
                                "Application or menu changed while its menu was open".into()
                            );
                        }
                        panel_applications::execute_plan_with_context(
                            panel_applications::launch_plan(current, &[], None)?,
                            &self.display.get_name(),
                            Some(time),
                        )?;
                        Ok(())
                    }
                    Request::FileOperation(_, output, targets, time, operation) => {
                        self.dispatch_file_operation(&output, targets, time, operation)
                    }
                    Request::Files(_, output, targets, time) => {
                        if self.icon_mode() != 2 {
                            return Err("File icon manager retired".into());
                        }
                        let current = self.file_targets(
                            &output,
                            &targets.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(),
                        )?;
                        if current != targets {
                            return Err("Selected files changed before dispatch".into());
                        }
                        self.submit_files(targets, time)?;
                        Ok(())
                    }
                    Request::WindowIcon(_, expected, output, action) => {
                        let view = self
                            .views
                            .iter()
                            .find(|v| v.output == output)
                            .ok_or("Window icon output retired")?;
                        if self.icon_mode() != 1
                            || !self.window_model.qualify(
                                &expected,
                                &output,
                                view.bounds,
                                self.workspaces.active,
                            )
                        {
                            return Err("Window icon receipt retired".into());
                        }
                        let scene = self
                            .runtime
                            .context()
                            .wait_future(self.backend.snapshot(), WAIT)??;
                        if !scene.tasks.iter().any(|t| {
                            t.window == expected.window.id
                                && t.minimized
                                && t.title == expected.window.title
                                && t.workspace.is_none_or(|w| w == scene.workspace)
                        }) {
                            return Err("Window changed before icon action".into());
                        }
                        self.runtime.context().wait_future(
                            self.backend.task_action(expected.window.id, action),
                            WAIT,
                        )??;
                        Ok(())
                    }
                    Request::WindowMenu(_, scene, op, time) => {
                        if !self.flag("/windowlist-menu/show", self.policy.windowlist) {
                            return Err("Window list retired".into());
                        }
                        if matches!(op, super::window_menu::Operation::Remove) {
                            self.confirm_workspace((*scene).clone(), time)
                        } else {
                            self.window_menu_worker.submit((*scene).clone(), op, time)?;
                            Ok(())
                        }
                    }
                }
            })();
            if let Err(error) = result {
                self.input_failure(error.to_string());
            } else {
                self.error = None;
            }
        }
        if self.popup_closed.get() {
            self.finish_popup();
        }
        commands
    }
    fn menu_popups_status(&self) -> Value {
        json!(self.menus.iter().map(|menu|{
            let widget=menu.widget();
            json!({"window":widget.get_window().map(|w|w.native_window().id()),"mapped":widget.get_mapped(),"items":menu.shell().items().iter().map(|item|{
                let w=item.widget();let a=w.allocation();let (x,y)=w.translate_coordinates(&widget,0,0).ok().flatten().unwrap_or((a.x,a.y));
                json!({"accessibility":super::accessibility::snapshot(&w),"caption":item.get_label().ok().flatten(),"sensitive":w.is_sensitive(),"selected":item.is_selected(),"image":item.button().image().is_some(),"bounds":[x,y,a.width,a.height]})
            }).collect::<Vec<_>>()})
        }).collect::<Vec<_>>())
    }
    pub(super) fn capability_manifest(&self, active: bool) -> super::capabilities::Manifest {
        use super::capabilities::{Context, Feature, Manifest, Observation};
        let mut c = Context {
            runtime: true,
            backend: Some(super::Backend::X11),
            active: Some(active),
            icon_mode: Some(self.icon_mode()),
            applications_menu: Some(self.flag("/desktop-menu/show", self.policy.menu)),
            window_menu: Some(self.flag("/windowlist-menu/show", self.policy.windowlist)),
            thumbnails: Some(self.flag("/desktop-icons/show-thumbnails", true)),
            ..Default::default()
        };
        c.observations.insert(
            Feature::FileIcons,
            Observation::local(
                active
                    && (self.file_generation > 0
                        && self.file_generation == self.file_observed_generation)
                    && self.file_error.is_none(),
                self.file_error.clone().unwrap_or_else(|| {
                    "Current file model; each action requalifies its targets".into()
                }),
            ),
        );
        c.observations.insert(
            Feature::FileBackend,
            Observation::owner(
                self.file_caps
                    .owner
                    .clone()
                    .or(self.file_caps.fdo_owner.clone()),
                self.file_caps.error.clone(),
            ),
        );
        c.observations.insert(
            Feature::FileActivation,
            Observation::unknown("URI handler intent is distinct from a completed launch"),
        );
        if let Some(o) = &self.thumbnail_observation {
            c.observations.insert(Feature::Thumbnails, o.clone());
        }
        let apps = self.applications_worker.snapshot();
        c.observations.insert(
            Feature::ApplicationsMenu,
            if let Some(error) = apps.error {
                Observation::local(false, error)
            } else if apps.inventory.is_some() {
                Observation::local(
                    true,
                    "Current bounded application catalog; launch revalidates entry",
                )
            } else {
                Observation::unknown("Application catalog not observed")
            },
        );
        if self.window_menu_worker.snapshot().scene.is_some() {
            c.observations.insert(
                Feature::WindowMenu,
                Observation::local(
                    true,
                    "Current WM/window-list scene; operation receipts remain authoritative",
                ),
            );
        }
        if let Some(s) = &self.settings {
            c.observations.insert(
                Feature::Settings,
                Observation {
                    available: Some(true),
                    owner: Some(s.owner.clone()),
                    reason: "Observed settings owner; individual locks apply".into(),
                },
            );
        }
        Manifest::new(c)
    }
    pub(super) fn status(&self) -> Value {
        json!({"retirement":self.retirement,"applications_menu":self.applications_status(),"window_list":self.window_list_status(),"media":{"busy":self.media_worker.busy(),"notifications":"disabled","outcomes":self.media_outcomes},"clipboard":{"owner":self.clipboard.owner,"can_paste":self.clipboard.can_paste,"busy":self.paste_worker.busy()||self.paste_destination.is_some(),"error":self.clipboard.error,"outcomes":self.transfer_outcomes},"creation":{"prompt":self.creation_prompt.as_ref().map(|p|p.status()),"busy":self.creation_job.is_some(),"catalog":self.creation_catalog_status(),"outcomes":self.creation_outcomes},"launcher_editor":{"busy":self.launcher_job.is_some(),"outcomes":self.launcher_outcomes},"drag_drop":self.dnd.status(),"input":{"error":self.input_error,"actions":super::input::capabilities_json(self.icon_mode(),self.views.iter().map(|v|v.scroll.selected().len()).sum(),self.caps())},"activation":{"owner":self.file_caps.owner,"fdo_owner":self.file_caps.fdo_owner,"available":self.file_caps.available(),"outcomes":self.file_outcomes.iter().map(|o|json!({"serial":o.serial,"accepted":o.accepted,"error":o.error,"uncertain":o.uncertain,"state":if o.uncertain{"uncertain"}else if o.error.is_some(){"rejected"}else{"admitted"},"completed_io":false})).collect::<Vec<_>>()},"layouts":self.layout_status(),"icon_mode":self.icon_mode(),"window_icons":{"error":self.window_error,"records":self.window_model.records.values().map(|r|json!({"id":r.identity,"window":r.window.id,"title":r.window.title,"workspace":r.window.workspace,"minimized":r.window.minimized,"skip":r.window.skip})).collect::<Vec<_>>()},"cycling":self.cycles.borrow().status(),"wallpaper":self.renderer.status(),"spanning":{"controller":self.span_controller.key(),"prefix":self.span_prefix()},"profile":self.path,"workspace_generation":self.workspace_generation,"workspaces":{"numbers":self.workspaces.workspaces,"active":self.workspaces.active,"fallback":self.workspaces.fallback},"backdrop_keys":self.views.iter().map(|v|json!({"output":v.output,"prefix":self.backdrop_prefix(&v.output)})).collect::<Vec<_>>(),"backdrops":self.policy.value()["backdrops"],"menu":{"popups":self.menu_popups_status(),"context":self.popup_context,"output":self.popup_output,"focus_returned":self.focus_returned,"target_ids":self.popup_ids.iter().map(|(id,_)|id).collect::<Vec<_>>(),"primary":self.kind,"open":self.menus.first().is_some_and(|m|m.widget().get_mapped()),"window":self.menus.first().and_then(|m|m.widget().get_window()).map(|w|w.native_window().id()),"items":self.items},"positions":{"loaded":self.positions.is_some(),"read_only":self.position_read_only,"error":self.position_error,"warning":self.position_warning,"layout_error":self.layout_error,"configs":self.positions.as_ref().map(|p|p.configs.len())},"file_model":{"directory":self.directory,"generation":self.file_generation,"records":self.file_items.iter().map(|i|i.status()).collect::<Vec<_>>(),"error":self.file_error,"diagnostics":self.file_diagnostics,"events":self.file_events.iter().map(|e|json!({"kind":e.kind,"id":e.id,"old_uri":e.old_uri,"uri":e.uri})).collect::<Vec<_>>()},"icons":self.views.iter().map(|v|json!({"output":v.output,"grid":v.grid.as_ref().map(|g|json!({"workarea":[g.area.x,g.area.y,g.area.width,g.area.height],"rows":g.rows,"cols":g.cols,"slot":g.slot,"gravity":g.gravity})),"scroll_y":v.scroll.status()["offset"][1],"scroll":v.scroll.status(),"items":v.icons.iter().map(|c|{let w=c.cell.widget();let a=w.allocation();let (x,y)=w.translate_coordinates(&v.root.widget(),0,0).ok().flatten().unwrap_or((a.x,a.y));let mut item=c.item.status();item["accessibility"]=super::accessibility::snapshot(&w);item["density"]=json!({"numerator":v.scale.numerator(),"denominator":v.scale.denominator(),"physical_icon_edge":super::assets::physical_edge(c.size as u32,v.scale).ok()});item["opacity"]=json!(c.cell.widget().get_opacity());item["regular"]=json!(matches!(c.item.kind,super::icon_policy::Kind::File{..}));item["resolved_icon"]=json!(c.icon);item["tooltip_enabled"]=json!(c.tooltip);item["theme_revision"]=json!(c.theme);item["bounds"]=json!([x,y,a.width,a.height]);item["cell"]=json!([c.placement.cell.row,c.placement.cell.col]);item["page"]=json!(c.placement.page);item}).collect::<Vec<_>>()})).collect::<Vec<_>>(),"error":self.error})
    }
    pub(super) fn retire_views(&mut self) {
        if self.retirement.is_some() {
            return;
        }
        // Fence callbacks before joining any producer; final writer readback never rebuilds views.
        self.retirement = Some(json!({"complete":false}));
        self.cancel_wallpaper();
        self.cancel_files();
        self.close();
        self.applications_worker.shutdown();
        self.window_menu_worker.shutdown();
        if let Some(d) = self.workspace_dialog.take() {
            d.dialog.window().widget().destroy();
        }
        self.media_worker.shutdown();
        self.clipboard.shutdown();
        self.paste_worker.shutdown();
        self.cancel_creation();
        self.creation_worker.shutdown();
        let _ = self.poll_creation(false);
        self.launcher_worker.shutdown();
        let _ = self.poll_launchers();
        self.dnd.shutdown();
        self.close();
        self.views.clear();
        self.file_worker.shutdown();
        self.file_actions.shutdown();
        self.window_worker.shutdown();
        self.position_worker.shutdown();
        let final_save = self.position_worker.poll();
        if let Some(update) = &final_save {
            self.positions = Some(update.document.clone());
            self.position_error = update.error.clone();
            self.position_warning = update.warning.clone();
            self.position_read_only = update.read_only;
            self.position_backup = update.backup.clone();
        }
        self.layout_loader.shutdown();
        self.dismiss_layout();
        self.cycles.borrow_mut().shutdown();
        let render_error = self.renderer.retire().err().map(|e| e.to_string());
        self.retirement = Some(json!({"complete":true,"callbacks_fenced":true,
            "final_position_update":final_save.as_ref().map(|u|json!({"saved":u.saved,"error":u.error,"warning":u.warning,"read_only":u.read_only})),
            "render_error":render_error,"position_error":self.position_error,
            "preservation":"last complete document; failed or foreign targets require reload"}));
    }
    pub(super) fn close(&mut self) {
        for view in &self.views {
            view.scroll.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending.borrow_mut().clear();
        for menu in self.menus.drain(..) {
            if !menu.widget().is_destroyed() {
                let _ = menu.popdown();
                menu.widget().destroy();
            }
        }
        self.items.clear();
        self.popup_app_revision = None;
        self.popup_window_scene = None;
        self.kind = None;
        self.popup_closed.set(false);
        self.popup_targets.clear();
        self.popup_ids.clear();
        self.popup_output = None;
        self.popup_context = None;
        for view in &self.views {
            view.scroll.suspend(false);
        }
    }
}
impl Drop for Actions {
    fn drop(&mut self) {
        self.retire_views()
    }
}

fn drag_locations(
    doc: &super::icon_positions::Document,
    key: &str,
) -> Vec<(usize, super::icon_positions::Position)> {
    doc.configs
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.icons.get(key).map(|p| (i, *p)))
        .collect()
}
fn drag_keys(
    a: &super::icon_positions::Document,
    b: &super::icon_positions::Document,
) -> std::collections::BTreeSet<String> {
    a.configs
        .iter()
        .chain(&b.configs)
        .flat_map(|c| c.icons.keys().cloned())
        .filter(|key| drag_locations(a, key) != drag_locations(b, key))
        .collect()
}

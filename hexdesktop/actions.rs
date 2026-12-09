//! Module: hexface.hexdesktop.actions
//! Purpose: Execute native desktop cycling, menus and icon arrangement, beyond command admission.
//! Created: 2026-12-09
//! Architecture: Existing Rust catalog/launch policy and installed SDK widgets/desktop requests
//! supply real effects. Callbacks are generation fenced and queued outside widget dispatch.
use super::policy::{self, MAX_ITEMS, Policy};
use super::{Action, Result};
use crate::application::ApplicationRuntime;
use crate::desktop_shell::{DesktopShell, DesktopTask, DesktopTaskAction};
use crate::gdk_desktop::{GdkMonitorSnapshot, GdkNativeDisplay};
use crate::menu::{Menu, MenuEnvironment, MenuItem};
use crate::panel_applications::{self, ApplicationEntry, ApplicationsSettings, MenuInventory};
use crate::uri_launcher::DesktopDirectories;
use crate::{FlowBox, Image, Label, OwnedWidget, Window};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
const WAIT: Duration = Duration::from_secs(10);
pub(super) const STYLE: &str = "#hexdesktop-surface box, #hexdesktop-surface flowbox, #hexdesktop-surface flowboxchild { background-color: transparent; } #hexdesktop-surface label { color: white; font-size: 14px; } menu, tooltip { background-color: #f9fafb; color: #17202e; font-size: 14px; border: 1px solid #c9d1dc; padding: 4px; } menuitem { color: #17202e; min-height: 24px; padding: 6px 10px; } menuitem:hover { background-color: #dce8f7; }";
#[derive(Clone)]
struct FileItem {
    name: String,
    directory: bool,
}
struct View {
    key: String,
    output: String,
    bounds: crate::geometry::PixelRect,
    scale: crate::ScaleFactor,
    root: crate::widget_box::WidgetBox,
    files: FlowBox,
    icons: Vec<(String, crate::widget::WidgetState)>,
    primary: bool,
}
enum Request {
    Command(u64, Action),
    Application(u64, ApplicationEntry),
    Window(u64, DesktopTask),
}
impl Request {
    fn generation(&self) -> u64 {
        match self {
            Self::Command(g, _) | Self::Application(g, _) | Self::Window(g, _) => *g,
        }
    }
}
pub(super) struct Actions {
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    backend: DesktopShell,
    path: PathBuf,
    directory: PathBuf,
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
}
impl Actions {
    pub(super) fn new(
        runtime: &ApplicationRuntime,
        display: &GdkNativeDisplay,
        config: &Path,
        session_exit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            runtime: runtime.clone(),
            display: display.clone(),
            backend: DesktopShell::new(display),
            path: Policy::path_for(config),
            directory: policy::desktop_directory(),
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
        }
    }
    fn current(&self) -> Result<()> {
        if super::signals::pending().is_some()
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
        // Retire the old receipt before admitting replacement settings, including a
        // replacement whose geometry/color validation will refuse publication.
        self.renderer.invalidate();
        self.close();
        self.settings = Some(settings);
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
    fn icons_enabled(&self) -> bool {
        self.policy.icons
            && !matches!(
                self.configured("/desktop-icons/style"),
                Some(crate::xfconf::XfconfValue::I32(0 | 1))
            )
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
        self.close();
        self.renderer.invalidate();
        self.directory = directory.unwrap_or_else(policy::desktop_directory);
        self.policy = Policy::load(&self.path)?;
        self.refresh_icons(false)
    }
    pub(super) fn view(
        &mut self,
        key: &str,
        monitor: &GdkMonitorSnapshot,
        primary: bool,
    ) -> Result<crate::fixed::Fixed> {
        let root =
            crate::widget_box::WidgetBox::new(crate::box_layout::BoxOrientation::Vertical, 0);
        root.widget()
            .set_margins(crate::widget_layout::WidgetMargins {
                left: 8,
                right: 8,
                top: 8,
                bottom: 8,
            })?;
        root.widget().set_size_request(
            super::backdrop::logical(monitor.native_bounds.width() as f64, monitor.scale).ceil()
                as i32,
            super::backdrop::logical(monitor.native_bounds.height() as f64, monitor.scale).ceil()
                as i32,
        )?;
        let files = FlowBox::new();
        files.set_min_children_per_line(1)?;
        files.set_max_children_per_line(((monitor.workarea.width / 112.0) as u32).clamp(1, 64))?;
        files.set_column_spacing(8)?;
        files.set_row_spacing(8)?;
        root.pack_start(OwnedWidget::new(files.clone()), false, true, 0)?;
        self.views.push(View {
            key: key.into(),
            output: monitor.plug_name.clone(),
            bounds: monitor.native_bounds,
            scale: monitor.scale,
            root: root.clone(),
            files,
            icons: vec![],
            primary,
        });
        let outer = crate::fixed::Fixed::new();
        outer.put(&OwnedWidget::new(self.renderer.layer(key)?), 0, 0)?;
        outer.put(&OwnedWidget::new(root), 0, 0)?;
        Ok(outer)
    }
    pub(super) fn reconcile_views(&mut self, monitors: &[super::monitors::Monitor]) -> Result<()> {
        self.close();
        self.views
            .retain(|view| monitors.iter().any(|m| m.key == view.key));
        for monitor in monitors {
            if let Some(view) = self.views.iter_mut().find(|v| v.key == monitor.key) {
                view.bounds = monitor.snapshot.native_bounds;
                view.scale = monitor.snapshot.scale;
                view.root.widget().set_size_request(
                    super::backdrop::logical(view.bounds.width() as f64, view.scale).ceil() as i32,
                    super::backdrop::logical(view.bounds.height() as f64, view.scale).ceil() as i32,
                )?;
                view.primary = monitor.snapshot.primary;
                view.files.set_max_children_per_line(
                    ((monitor.snapshot.geometry.width / 112.0) as u32).clamp(1, 64),
                )?;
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
        self.refresh_icons(false)
    }
    fn files(&self, sorted: bool) -> Result<Vec<FileItem>> {
        let entries = match std::fs::read_dir(&self.directory) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut items = vec![];
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') && !self.flag("/desktop-icons/show-hidden-files", false) {
                continue;
            }
            if items.len() >= MAX_ITEMS {
                return Err("Desktop icon count exceeds native action budget".into());
            }
            items.push(FileItem {
                name,
                directory: entry.file_type()?.is_dir(),
            });
        }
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
        items.sort_by_key(|f| {
            (
                if sorted { 0 } else { rank(&f.name) },
                !f.directory,
                locale_order.get(&f.name).copied().unwrap_or(usize::MAX),
            )
        });
        Ok(items)
    }
    fn refresh_icons(&mut self, sorted: bool) -> Result<()> {
        let items = if self.icons_enabled() {
            self.files(sorted)?
        } else {
            vec![]
        };
        let icon_size = self.icon_size();
        let show_tooltips = self.flag("/desktop-icons/show-tooltips", true);
        for view in &mut self.views {
            for child in view.files.children() {
                view.files.remove(&child)?;
                child.widget().destroy();
            }
            view.icons.clear();
            if !view.primary {
                continue;
            }
            for file in &items {
                let cell = crate::widget_box::WidgetBox::new(
                    crate::box_layout::BoxOrientation::Vertical,
                    4,
                );
                cell.widget()
                    .set_size_request((icon_size + 32).max(96), (icon_size + 44).max(76))?;
                let image = Image::new_from_icon_name(
                    Some(if file.directory {
                        "folder"
                    } else {
                        "text-x-generic"
                    }),
                    crate::icon_set::IconSize::DIALOG,
                    Rc::new(self.runtime.window_environment().icon_theme()),
                )?;
                image.set_pixel_size(icon_size)?;
                let label = Label::new(&file.name);
                label.set_line_wrap(true)?;
                label.set_max_width_chars(12)?;
                cell.pack_start(OwnedWidget::new(image), false, true, 0)?;
                cell.pack_start(OwnedWidget::new(label), false, true, 0)?;
                cell.widget().set_tooltip_text(if show_tooltips {
                    Some(&file.name)
                } else {
                    None
                })?;
                cell.widget().show_all()?;
                view.files.insert(OwnedWidget::new(cell.clone()), -1)?;
                view.icons.push((file.name.clone(), cell.widget()));
            }
        }
        Ok(())
    }
    pub(super) fn arrange(&mut self) -> Result<()> {
        self.current()?;
        if self.views.is_empty() {
            return Ok(());
        }
        self.policy = Policy::load(&self.path)?;
        if !self.icons_enabled() {
            return Ok(());
        }
        let current = self.policy.clone();
        let mut next = current.clone();
        next.icon_order = self.files(true)?.into_iter().map(|f| f.name).collect();
        if Policy::load(&self.path)? != current {
            return Err("Desktop action settings changed during icon arrangement".into());
        }
        next.save(&self.path)?;
        self.policy = next;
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
            if let Some(prefix) = self.backdrop_prefix(&view.output) {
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
            inputs.push(super::backdrop_resources::Input {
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
                    "#hexdesktop-surface label {{ font-size: {size}pt; }}"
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
    fn inventory(&self) -> Result<MenuInventory> {
        let languages = std::env::var("LANGUAGE")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_else(|_| "C".into())
            .split(':')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok(MenuInventory::load(
            &DesktopDirectories::from_environment(),
            &languages,
            &ApplicationsSettings::default(),
        )?)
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
    fn app_nodes(
        &mut self,
        menu: &Menu,
        nodes: &[panel_applications::MenuNode],
        inventory: &MenuInventory,
        budget: &mut usize,
    ) -> Result<()> {
        for node in nodes {
            if *budget == 0 {
                return Err("Desktop menu item budget exceeded".into());
            }
            *budget -= 1;
            match node {
                panel_applications::MenuNode::Application(id) => {
                    if let Some(app) = inventory.catalog.entries.get(id).filter(|a| a.visible) {
                        let item = MenuItem::new_with_label(&app.name)?;
                        let q = self.pending.clone();
                        let generation = self.generation;
                        let expected = app.clone();
                        item.connect_activate(move |_| {
                            Self::queue(&q, Request::Application(generation, expected.clone()))
                        });
                        menu.shell().append(&item)?;
                        self.items
                            .push(json!({"caption":app.name,"application":app.id}));
                    }
                }
                panel_applications::MenuNode::Menu { name, children, .. } => {
                    let child = self.menu()?;
                    let item = MenuItem::new_with_label(name)?;
                    self.app_nodes(&child, children, inventory, budget)?;
                    child.widget().show_all()?;
                    item.set_submenu(Some(&child))?;
                    menu.shell().append(&item)?;
                    self.menus.push(child);
                }
                panel_applications::MenuNode::Separator => {}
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
        self.current()?;
        self.close();
        if windows.is_empty() {
            return Ok(());
        }
        self.policy = Policy::load(&self.path)?;
        if (primary && !self.flag("/desktop-menu/show", self.policy.menu))
            || (!primary && !self.flag("/windowlist-menu/show", self.policy.windowlist))
        {
            return Ok(());
        }
        let index = self.active_view();
        let window = windows
            .get(index)
            .ok_or("No active desktop surface for the menu")?;
        let menu = self.menu()?;
        self.menus.push(menu.clone());
        self.kind = Some(primary);
        let build = (|| -> Result<()> {
            if primary {
                self.command_item(&menu, "Arrange desktop icons", Action::Arrange)?;
                self.command_item(&menu, "Next background", Action::Next)?;
                self.command_item(&menu, "Reload desktop", Action::Reload)?;
                let inventory = self.inventory()?;
                self.app_nodes(&menu, &inventory.model.entries, &inventory, &mut 4096)?;
            } else {
                let scene = self
                    .runtime
                    .context()
                    .wait_future(self.backend.snapshot(), WAIT)??;
                let mut tasks = scene.tasks;
                tasks.sort_by_key(|t| {
                    (
                        t.workspace.unwrap_or(scene.workspace),
                        t.title.to_lowercase(),
                        t.window,
                    )
                });
                for task in tasks {
                    let item = MenuItem::new_with_label(&task.title)?;
                    let q = self.pending.clone();
                    let generation = self.generation;
                    let expected = task.clone();
                    item.connect_activate(move |_| {
                        Self::queue(&q, Request::Window(generation, expected.clone()))
                    });
                    menu.shell().append(&item)?;
                    self.items
                        .push(json!({"caption":task.title,"window":task.window}));
                }
                if self.items.is_empty() {
                    let item = MenuItem::new_with_label("No windows")?;
                    item.widget().set_sensitive(false)?;
                    menu.shell().append(&item)?;
                    self.items.push(json!({"caption":"No windows"}));
                }
            }
            menu.widget().show_all()?;
            menu.attach_to_widget(&window.widget(), None)?;
            let native = window
                .widget()
                .get_window()
                .ok_or("Desktop menu anchor disappeared")?;
            let position = if let Some(pointer) = self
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
    pub(super) fn callbacks(&mut self) -> Vec<Action> {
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
                    Request::Command(_, action) => {
                        commands.push(action);
                        Ok(())
                    }
                    Request::Application(_, expected) => {
                        let inventory = self.inventory()?;
                        let current = inventory
                            .catalog
                            .entries
                            .get(&expected.id)
                            .ok_or("Application was removed")?;
                        if current != &expected {
                            return Err("Application changed while its menu was open".into());
                        }
                        panel_applications::execute_plan(
                            panel_applications::launch_plan(current, &[], None)?,
                            &self.display.get_name(),
                        )?;
                        Ok(())
                    }
                    Request::Window(_, expected) => {
                        let scene = self
                            .runtime
                            .context()
                            .wait_future(self.backend.snapshot(), WAIT)??;
                        if !scene.tasks.contains(&expected) {
                            return Err("Window changed while its menu was open".into());
                        }
                        self.runtime.context().wait_future(
                            self.backend
                                .task_action(expected.window, DesktopTaskAction::Activate),
                            WAIT,
                        )??;
                        Ok(())
                    }
                }
            })();
            self.error = result.err().map(|e| e.to_string());
        }
        commands
    }
    pub(super) fn status(&self) -> Value {
        json!({"cycling":self.cycles.borrow().status(),"wallpaper":self.renderer.status(),"spanning":{"controller":self.span_controller.key(),"prefix":self.span_prefix()},"profile":self.path,"workspace_generation":self.workspace_generation,"workspaces":{"numbers":self.workspaces.workspaces,"active":self.workspaces.active,"fallback":self.workspaces.fallback},"backdrop_keys":self.views.iter().map(|v|json!({"output":v.output,"prefix":self.backdrop_prefix(&v.output)})).collect::<Vec<_>>(),"backdrops":self.policy.value()["backdrops"],"menu":{"primary":self.kind,"open":self.menus.first().is_some_and(|m|m.widget().get_mapped()),"window":self.menus.first().and_then(|m|m.widget().get_window()).map(|w|w.native_window().id()),"items":self.items},"icons":self.views.iter().map(|v|json!({"output":v.output,"items":v.icons.iter().map(|(name,w)|{let a=w.allocation();let (x,y)=w.translate_coordinates(&v.root.widget(),0,0).ok().flatten().unwrap_or((a.x,a.y));json!({"name":name,"bounds":[x,y,a.width,a.height]})}).collect::<Vec<_>>()})).collect::<Vec<_>>(),"error":self.error})
    }
    pub(super) fn retire_views(&mut self) {
        self.close();
        self.views.clear();
        self.cycles.borrow_mut().shutdown();
        self.renderer.retire();
    }
    pub(super) fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.borrow_mut().clear();
        for menu in self.menus.drain(..) {
            if !menu.widget().is_destroyed() {
                let _ = menu.popdown();
                menu.widget().destroy();
            }
        }
        self.items.clear();
        self.kind = None;
    }
}
impl Drop for Actions {
    fn drop(&mut self) {
        self.close()
    }
}

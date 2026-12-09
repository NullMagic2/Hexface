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
use std::collections::{BTreeSet, VecDeque};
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
    fn effective_policy(&self, mut policy: Policy) -> Result<Policy> {
        use crate::xfconf::XfconfValue as V;
        if self.workspaces.workspaces.is_empty() {
            policy.backdrops.clear();
            return Ok(policy);
        }
        let shared = self
            .span_prefix()
            .and_then(|_| self.span_controller.output(&self.backdrop_outputs))
            .and_then(|owner| policy.backdrop(owner))
            .cloned();
        for view in &self.views {
            if self.span_prefix().is_some() {
                if let Some(shared) = &shared {
                    policy.backdrops.insert(view.output.clone(), shared.clone());
                } else {
                    policy.backdrops.remove(&view.output);
                }
            }
            let Some(prefix) = self.backdrop_prefix(&view.output) else {
                continue;
            };
            if matches!(
                self.configured(&format!("{prefix}/image-style")),
                Some(V::I32(0))
            ) {
                policy.backdrops.insert(
                    view.output.clone(),
                    super::policy::Backdrop {
                        enabled: false,
                        images: vec![],
                        current: None,
                    },
                );
                continue;
            }
            let Some(V::String(image)) = self.configured(&format!("{prefix}/last-image")) else {
                continue;
            };
            let current = if image.is_empty() {
                None
            } else {
                Some(PathBuf::from(image))
            };
            if current.as_ref().is_some_and(|p| !p.is_absolute()) {
                return Err("Xfconf wallpaper path must be absolute".into());
            }
            let mut images = policy
                .backdrop(&view.output)
                .map(|b| b.images.clone())
                .unwrap_or_default();
            if let Some(file) = &current {
                if !images.contains(file) {
                    images = match file.parent().map(std::fs::read_dir) {
                        Some(Ok(entries)) => entries
                            .filter_map(|e| e.ok())
                            .map(|e| e.path())
                            .filter(|p| {
                                p.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                                    ["png", "jpg", "jpeg", "webp", "bmp"]
                                        .contains(&s.to_ascii_lowercase().as_str())
                                })
                            })
                            .take(MAX_ITEMS)
                            .collect(),
                        _ => vec![],
                    };
                    images.sort();
                    if !images.contains(file) {
                        images.push(file.clone());
                    }
                }
            }
            let enabled = self.flag(&format!("{prefix}/backdrop-cycle-enable"), false)
                && !matches!(
                    self.configured(&format!("{prefix}/image-style")),
                    Some(V::I32(0))
                );
            policy.backdrops.insert(
                view.output.clone(),
                super::policy::Backdrop {
                    enabled,
                    images,
                    current,
                },
            );
        }
        Ok(policy)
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
    pub(super) fn next(&mut self, worker: &super::settings::Worker) -> Result<()> {
        self.current()?;
        if self.workspaces.workspaces.is_empty() {
            return Ok(());
        }
        if self.views.is_empty() {
            return Ok(());
        }
        let current = Policy::load(&self.path)?;
        let effective = self.effective_policy(current.clone())?;
        let mut next = effective.clone();
        let outputs = self
            .views
            .iter()
            .map(|v| v.output.clone())
            .collect::<Vec<_>>();
        if !next.advance(&outputs) {
            self.policy = current;
            return Ok(());
        }
        self.validate_images(&next, &outputs)?;
        if Policy::load(&self.path)? != current {
            return Err("Desktop action settings changed during wallpaper selection".into());
        }
        let mut native = current.clone();
        let mut edits = vec![];
        for output in &outputs {
            let Some(prefix) = self.backdrop_prefix(output) else {
                continue;
            };
            let property = format!("{prefix}/last-image");
            if let Some(snapshot) = &self.settings {
                if let Some(old) = snapshot.values.get(&property).filter(|v| v.explicit) {
                    if effective.backdrop(output).and_then(|b| b.current.as_ref())
                        == next.backdrop(output).and_then(|b| b.current.as_ref())
                    {
                        continue;
                    }
                    if old.locked {
                        return Err(
                            format!("Desktop wallpaper property is locked: {property}").into()
                        );
                    }
                    let value = next
                        .backdrop(output)
                        .and_then(|b| b.current.as_ref())
                        .ok_or("Next wallpaper disappeared")?;
                    if edits.iter().any(|(_, path, _, _)| path == &property) {
                        continue;
                    }
                    edits.push((
                        snapshot.owner.clone(),
                        property,
                        old.value.clone(),
                        crate::xfconf::XfconfValue::String(
                            value.to_str().ok_or("Wallpaper path is not UTF-8")?.into(),
                        ),
                    ));
                    continue;
                }
            }
            if let Some(backdrop) = next.backdrop(output) {
                let key = if current.backdrops.contains_key(output) {
                    output.clone()
                } else {
                    "*".into()
                };
                native.backdrops.insert(key, backdrop.clone());
            }
        }
        for (owner, path, expected, value) in edits {
            let response = worker.edit(owner, path.clone(), Some(expected), Some(value.clone()))?;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                self.current()?;
                match response.try_recv() {
                    Ok(result) => {
                        result.map_err(|e|format!("Wallpaper settings publication failed: {e}; earlier outputs may have changed"))?;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Err("Desktop settings worker disconnected".into());
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => (),
                }
                if std::time::Instant::now() >= deadline {
                    return Err(
                        "Desktop settings publication timed out; inspect readback before retrying"
                            .into(),
                    );
                }
                self.runtime.main_loop().main_iteration_do(false)?;
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(snapshot) = &mut self.settings {
                if let Some(old) = snapshot.values.get_mut(&path) {
                    old.value = value;
                }
            }
        }
        if native != current {
            if Policy::load(&self.path)? != current {
                return Err("Native desktop settings changed during Xfconf publication; inspect earlier output updates before retrying".into());
            }
            native.save(&self.path)?;
        }
        self.renderer.invalidate();
        self.policy = native;
        Ok(())
    }
    fn validate_images(&self, policy: &Policy, outputs: &[String]) -> Result<()> {
        let files = outputs
            .iter()
            .filter_map(|o| policy.backdrop(o).and_then(|b| b.current.clone()))
            .collect::<BTreeSet<_>>();
        let ticket = self.renderer.probe(files.into_iter().collect())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            self.current()?;
            match ticket.result.try_recv() {
                Ok(result) => return result.map_err(|e| e.to_string().into()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("Wallpaper validation worker disconnected".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => (),
            }
            if std::time::Instant::now() >= deadline {
                return Err("Wallpaper validation timed out".into());
            }
            self.runtime.main_loop().main_iteration_do(false)?;
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    pub(super) fn cancel_wallpaper(&self) {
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
        json!({"wallpaper":self.renderer.status(),"spanning":{"controller":self.span_controller.key(),"prefix":self.span_prefix()},"profile":self.path,"workspace_generation":self.workspace_generation,"workspaces":{"numbers":self.workspaces.workspaces,"active":self.workspaces.active,"fallback":self.workspaces.fallback},"backdrop_keys":self.views.iter().map(|v|json!({"output":v.output,"prefix":self.backdrop_prefix(&v.output)})).collect::<Vec<_>>(),"backdrops":self.policy.value()["backdrops"],"menu":{"primary":self.kind,"open":self.menus.first().is_some_and(|m|m.widget().get_mapped()),"window":self.menus.first().and_then(|m|m.widget().get_window()).map(|w|w.native_window().id()),"items":self.items},"icons":self.views.iter().map(|v|json!({"output":v.output,"items":v.icons.iter().map(|(name,w)|{let a=w.allocation();let (x,y)=w.translate_coordinates(&v.root.widget(),0,0).ok().flatten().unwrap_or((a.x,a.y));json!({"name":name,"bounds":[x,y,a.width,a.height]})}).collect::<Vec<_>>()})).collect::<Vec<_>>(),"error":self.error})
    }
    pub(super) fn retire_views(&mut self) {
        self.close();
        self.views.clear();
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

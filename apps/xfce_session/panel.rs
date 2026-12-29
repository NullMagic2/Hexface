//! Module: hex_toolkit.apps.xfce_session.panel
//! Purpose: Apply native panel control requests, launcher edits and restart intent.
//! Created: 2026-12-06
//! Architecture: D-Bus workers send typed calls to the owning UI loop. Persistent desktop-entry
//! launcher IDs feed output-specific widgets. Imported entries use the SDK registry parser;
//! preferences embed with the public Rust Plug API. Legacy binary plugins remain excluded.

use super::*;
use hex_toolkit::desktop_panel::{
    MAX_PANEL_HEIGHT, MIN_PANEL_HEIGHT, PanelError, PanelItems, PanelRequest, PanelResponse,
};
use hex_toolkit::uri_launcher::file_uri_path;
use hex_toolkit::x11::{X11DesktopOperation, X11DesktopResult};
use hex_toolkit::{Entry, SpinButton};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

const MAX_IMPORT_BYTES: u64 = 64 * 1024;
const IMPORT_PREFIX: &str = "hexface-import-";
const PREFERENCES_WIDTH: i32 = 420;
const PREFERENCES_HEIGHT: i32 = 220;
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;

struct ImportedLauncher {
    id: String,
    original_id: String,
    directory: PathBuf,
}

#[derive(Default)]
pub(super) struct PanelObservation {
    pub pointer: Option<(i64, i64, u16)>,
    pub active_bounds: Option<hex_toolkit::geometry::PixelRect>,
    pub active_fullscreen: bool,
    pub active_borderless: bool,
    pub fullscreen_outputs: BTreeSet<String>,
    pub fullscreen_global: bool,
}

impl App {
    fn panel_property_words(
        &self,
        window: hex_toolkit::x11::X11PeerWindow,
        name: &[u8],
    ) -> Vec<u32> {
        let Ok(atom_name) = hex_toolkit::x11::X11AtomName::new(name.to_vec()) else {
            return Vec::new();
        };
        let Ok(X11DesktopResult::Property(Some(property))) =
            self.panel_x11(X11DesktopOperation::ReadProperty {
                window: Some(window),
                name: atom_name,
            })
        else {
            return Vec::new();
        };
        if property.format != 32 || property.bytes_after != 0 {
            return Vec::new();
        }
        let Some(data) = property.data else {
            return Vec::new();
        };
        data.encoded()
            .chunks_exact(size_of::<u32>())
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect()
    }

    pub(super) fn panel_observation(
        &self,
        snapshot: &hex_toolkit::desktop_shell::DesktopSnapshot,
    ) -> PanelObservation {
        if self.display.is_wayland() {
            if snapshot.showing_desktop {
                return PanelObservation::default();
            }
            let mut observation = PanelObservation::default();
            for task in snapshot.tasks.iter().filter(|t| !t.minimized) {
                if let Some(meta) = self.backend.window_meta(task.window)
                    && meta.visible
                    && meta.fullscreen
                {
                    if meta.fullscreen_global {
                        observation.fullscreen_global = true;
                    } else if let Some(output) = meta.output {
                        observation.fullscreen_outputs.insert(output);
                    }
                }
            }
            let active = snapshot.active.filter(|id| {
                snapshot.tasks.iter().any(|t| {
                    t.window == *id
                        && !t.minimized
                        && t.workspace.is_none_or(|w| w == snapshot.workspace)
                })
            });
            if let Some(meta) = active.and_then(|id| self.backend.window_meta(id)) {
                observation.active_bounds = meta.bounds;
                if meta.fullscreen {
                    observation.active_fullscreen = true;
                    if meta.fullscreen_global {
                        observation.fullscreen_global = true;
                    } else if let Some(output) = meta.output {
                        observation.fullscreen_outputs.insert(output);
                    }
                }
            }
            return observation;
        }
        let observe = || -> Result<PanelObservation> {
            use hex_toolkit::geometry::PixelRect;
            use hex_toolkit::x11::X11WindowMapState;
            const MAX_FRAME_DEPTH: usize = 8;
            let (screen, root) = match self.panel_x11(X11DesktopOperation::Setup)? {
                X11DesktopResult::Setup {
                    selected_screen,
                    roots,
                    ..
                } => (
                    selected_screen,
                    *roots.get(selected_screen).ok_or("missing root")?,
                ),
                _ => return Err("missing X11 screen".into()),
            };
            let pointer = match self.panel_x11(X11DesktopOperation::RootPointer { screen })? {
                X11DesktopResult::Pointer(p) if p.same_screen => {
                    Some((i64::from(p.root_x), i64::from(p.root_y), p.modifiers))
                }
                _ => None,
            };
            let active = snapshot.active.filter(|id| {
                !snapshot.showing_desktop
                    && snapshot.tasks.iter().any(|t| {
                        t.window == *id
                            && !t.minimized
                            && t.workspace.is_none_or(|w| w == snapshot.workspace)
                    })
            });
            let mut active_fullscreen = false;
            let mut active_borderless = false;
            let active_bounds = active.and_then(|id| {
                (|| -> Result<PixelRect> {
                    let client = match self.panel_x11(X11DesktopOperation::PeerWindow { id })? {
                        X11DesktopResult::PeerWindow(p) => p,
                        _ => return Err("missing active client".into()),
                    };
                    let states = self.panel_property_words(client, b"_NET_WM_STATE");
                    if !states.is_empty() {
                        let fs = self.task_atom(b"_NET_WM_STATE_FULLSCREEN").ok().map(|a| a.id());
                        let max_h = self
                            .task_atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")
                            .ok()
                            .map(|a| a.id());
                        let max_v = self
                            .task_atom(b"_NET_WM_STATE_MAXIMIZED_VERT")
                            .ok()
                            .map(|a| a.id());
                        active_fullscreen = fs.is_some_and(|atom| states.contains(&atom));
                        let maximized = max_h.is_some_and(|atom| states.contains(&atom))
                            || max_v.is_some_and(|atom| states.contains(&atom));
                        if !maximized {
                            let extents = self.panel_property_words(client, b"_NET_FRAME_EXTENTS");
                            active_borderless = extents.get(2).copied().unwrap_or(0) == 0;
                        }
                    } else {
                        let extents = self.panel_property_words(client, b"_NET_FRAME_EXTENTS");
                        active_borderless = extents.get(2).copied().unwrap_or(0) == 0;
                    }
                    let mut window = client;
                    for _ in 0..MAX_FRAME_DEPTH {
                        let tree = match self.panel_x11(X11DesktopOperation::PeerTree { window })? {
                            X11DesktopResult::Tree(tree) => tree,
                            _ => return Err("missing active hierarchy".into()),
                        };
                        match tree.parent {
                            Some(parent) if parent != root => window = parent,
                            _ => break,
                        }
                    }
                    match self.panel_x11(X11DesktopOperation::PeerAttributes { window })? {
                        X11DesktopResult::Attributes(a)
                            if a.map_state == X11WindowMapState::Viewable =>
                        {
                            ()
                        }
                        _ => return Err("active client is not viewable".into()),
                    }
                    let g = match self.panel_x11(X11DesktopOperation::PeerGeometry { window })? {
                        X11DesktopResult::Geometry(g) => g,
                        _ => return Err("missing active geometry".into()),
                    };
                    Ok(PixelRect::new(
                        i64::from(g.geometry.x),
                        i64::from(g.geometry.y),
                        u32::from(g.geometry.width) + u32::from(g.border_width) * 2,
                        u32::from(g.geometry.height) + u32::from(g.border_width) * 2,
                    )?)
                })()
                .ok()
            });
            Ok(PanelObservation {
                pointer,
                active_bounds,
                active_fullscreen,
                active_borderless,
                fullscreen_outputs: BTreeSet::new(),
                fullscreen_global: false,
            })
        };
        observe().unwrap_or_default()
    }

    pub(super) fn panel_layout_for(
        &self,
        key: &str,
    ) -> hex_toolkit::desktop_panel::layout::PanelLayout {
        self.panel_items
            .borrow()
            .for_panel(key)
            .map(|panel| panel.layout.clone())
            .unwrap_or_default()
    }

    fn panel_monitors(&self) -> Vec<GdkMonitorSnapshot> {
        (0..self.display.get_n_monitors())
            .filter_map(|i| self.display.get_monitor(i).map(|m| m.snapshot()))
            .collect()
    }

    /// Lets a button move the panel. Released where it was pressed, it is clicked.
    pub(super) fn connect_panel_drag(self: &Rc<Self>, button: &Button, key: &str) -> Result<()> {
        use crate::session_host::window_kit::{KEY_ESCAPE as ESCAPE, PRIMARY_BUTTON};
        use hex_toolkit::{desktop_panel::layout::PanelEdge, widget::WidgetEventKind};
        const DRAG_TIMEOUT_MS: u64 = 30_000;
        const DRAG_MIN_DISTANCE: i64 = 4;
        let widget = button.widget();
        let active = Rc::new(RefCell::new(None));
        let weak = Rc::downgrade(self);
        let key = key.to_owned();
        let state = active.clone();
        let grip = widget.clone();
        widget.connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            if event.event.get_button() != Some(PRIMARY_BUTTON) {
                state.borrow_mut().take();
                let _ = grip.grab_remove();
                return false;
            }
            let Some(start) = event.event.get_root_coords() else {
                return false;
            };
            let layout = app.panel_layout_for(&key);
            let result = (|| -> Result<()> {
                if grip.grab_add()? {
                    *state.borrow_mut() =
                        Some((key.clone(), layout, std::time::Instant::now(), start));
                    let stamp = state.borrow().as_ref().unwrap().2;
                    let state = state.clone();
                    let grip = grip.clone();
                    app.session_application.main_loop().timeout_add(
                        DRAG_TIMEOUT_MS,
                        move || {
                            if state
                                .borrow()
                                .as_ref()
                                .is_some_and(|(_, _, time, _)| *time == stamp)
                            {
                                state.borrow_mut().take();
                                let _ = grip.grab_remove();
                            }
                            false
                        },
                    )?;
                }
                Ok(())
            })();
            app.report(result);
            true
        })?;
        let weak = Rc::downgrade(self);
        let state = active.clone();
        let grip = widget.clone();
        let clicked = button.downgrade();
        widget.connect_specific_event(WidgetEventKind::ButtonRelease, move |event| {
            let Some((key, baseline, _, start)) = state.borrow_mut().take() else {
                return false;
            };
            let _ = grip.grab_remove();
            if event.event.get_button() != Some(PRIMARY_BUTTON) {
                return true;
            }
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    let monitors = app.panel_monitors();
                    // A panel at an edge has nowhere to go within its own height.
                    let distance = match baseline.edge {
                        PanelEdge::Floating => DRAG_MIN_DISTANCE,
                        _ => i64::from(app.panel_height_for(&key)),
                    };
                    let threshold = baseline
                        .monitor(&key, &monitors)
                        .map(|m| m.scale.snap_edge(distance))
                        .transpose()?
                        .unwrap_or(distance) as f64;
                    let end = event.event.get_root_coords().unwrap_or(start);
                    if (end.x - start.x).abs().max((end.y - start.y).abs()) < threshold {
                        if let Some(button) = clicked.upgrade() {
                            button.clicked()?;
                        }
                        return Ok(());
                    }
                    if baseline.locked {
                        return Ok(());
                    }
                    let path = PanelItems::path_for(&app.config);
                    let mut items = PanelItems::load(&path)?;
                    let panel = items.panel_mut(&key).ok_or("panel disappeared")?;
                    if panel.layout != baseline {
                        return Err("Panel preferences changed during the drag; try again.".into());
                    }
                    panel.layout = baseline.dropped(
                        &monitors,
                        end.x.round() as i64,
                        end.y.round() as i64,
                    )?;
                    items.save(&path)?;
                    app.panel_items.replace(items);
                    app.refresh()
                })());
            }
            true
        })?;
        let state = active;
        let grip = widget.clone();
        widget.connect_specific_event(WidgetEventKind::KeyPress, move |event| {
            if event.event.get_keyval() == Some(ESCAPE) && state.borrow_mut().take().is_some() {
                let _ = grip.grab_remove();
                true
            } else {
                false
            }
        })?;
        Ok(())
    }

    pub(super) fn publish_panel_reservation(
        &self,
        id: u32,
        edge: hex_toolkit::desktop_panel::layout::PanelEdge,
        bounds: hex_toolkit::geometry::PixelRect,
        reserve: bool,
    ) -> Result<()> {
        use hex_toolkit::desktop_panel::layout::PanelEdge;
        use hex_toolkit::x11::{X11NativeDesktopOperation, X11PropertyData};
        const STRUT_WORDS: usize = 12;
        let peer = match self.panel_x11(X11DesktopOperation::PeerWindow { id })? {
            X11DesktopResult::PeerWindow(peer) => peer,
            _ => return Err("missing panel window".into()),
        };
        let atom = |name: &[u8]| self.task_atom(name);
        let screen = match self.panel_x11(X11DesktopOperation::Setup)? {
            X11DesktopResult::Setup {
                selected_screen, ..
            } => selected_screen,
            _ => return Err("missing X11 screen".into()),
        };
        let root = match self.panel_x11(X11DesktopOperation::RootGeometry { screen })? {
            X11DesktopResult::Geometry(g) => g.geometry,
            _ => return Err("missing root geometry".into()),
        };
        let mut struts = [0; STRUT_WORDS];
        if reserve && bounds.width() > 0 && bounds.height() > 0 {
            if self.display.is_wayland() {
                match edge {
                    PanelEdge::Top => struts[2] = bounds.height(),
                    PanelEdge::Bottom => struts[3] = bounds.height(),
                    PanelEdge::Left => struts[0] = bounds.width(),
                    PanelEdge::Right => struts[1] = bounds.width(),
                    PanelEdge::Floating => (),
                }
            } else if bounds.x() >= 0 && bounds.y() >= 0 {
                match edge {
                    PanelEdge::Top if bounds.y() == 0 => {
                        struts[2] = bounds.height();
                        struts[8] = bounds.x() as u32;
                        struts[9] = (bounds.right() - 1) as u32;
                    }
                    PanelEdge::Bottom if bounds.bottom() == i64::from(root.height) => {
                        struts[3] = bounds.height();
                        struts[10] = bounds.x() as u32;
                        struts[11] = (bounds.right() - 1) as u32;
                    }
                    PanelEdge::Left if bounds.x() == 0 => {
                        struts[0] = bounds.width();
                        struts[4] = bounds.y() as u32;
                        struts[5] = (bounds.bottom() - 1) as u32;
                    }
                    PanelEdge::Right if bounds.right() == i64::from(root.width) => {
                        struts[1] = bounds.width();
                        struts[6] = bounds.y() as u32;
                        struts[7] = (bounds.bottom() - 1) as u32;
                    }
                    _ => (),
                }
            }
        }
        let native = if reserve && edge == PanelEdge::Top {
            [
                bounds.x() as i32 as u32,
                bounds.y() as i32 as u32,
                bounds.width(),
                bounds.height(),
            ]
        } else {
            [0; 4]
        };
        use hex_toolkit::desktop_panel::reservation::{PanelReservation, RESERVATION_PROPERTY};
        let record = PanelReservation::encode(if reserve && edge != PanelEdge::Floating {
            Some(PanelReservation { edge, bounds })
        } else {
            None
        });
        let cardinal = atom(b"CARDINAL")?;
        let wayland = self.display.is_wayland();
        for (name, words) in [
            (RESERVATION_PROPERTY, record.as_slice()),
            (
                hex_toolkit::desktop_wm::PANEL_RESERVATION_PROPERTY,
                native.as_slice(),
            ),
            (b"_NET_WM_STRUT_PARTIAL".as_slice(), struts.as_slice()),
            (b"_NET_WM_STRUT".as_slice(), &struts[..4]),
        ] {
            if wayland && name != b"_NET_WM_STRUT_PARTIAL" {
                continue;
            }
            self.panel_x11(X11DesktopOperation::Native(
                X11NativeDesktopOperation::PeerPropertyChange {
                    window: peer,
                    property: atom(name)?,
                    property_type: cardinal,
                    data: X11PropertyData::from_words(words.to_vec())?,
                },
            ))?;
        }
        Ok(())
    }

    pub(super) fn request_panel_items(&self) -> Result<()> {
        self.request_panel_dialog(
            "DisplayItemsDialog",
            vec![hex_toolkit::desktop_bus::BusValue::U32(0)],
            "items",
        )
    }

    pub(super) fn request_panel_preferences(&self) -> Result<()> {
        self.request_panel_dialog(
            "DisplayPreferencesDialog",
            vec![
                hex_toolkit::desktop_bus::BusValue::U32(0),
                hex_toolkit::desktop_bus::BusValue::U32(0),
            ],
            "preferences",
        )
    }

    fn request_panel_dialog(
        &self,
        member: &'static str,
        body: Vec<hex_toolkit::desktop_bus::BusValue>,
        purpose: &'static str,
    ) -> Result<()> {
        self.pending_jobs.set(self.pending_jobs.get() + 1);
        let completed = self.job_sender.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut bus = hex_toolkit::desktop_bus::DesktopBusConnection::connect_session()?;
                let reply = bus.call(
                    hex_toolkit::desktop_panel::PANEL_SERVICE,
                    hex_toolkit::desktop_panel::PANEL_PATH,
                    hex_toolkit::desktop_panel::PANEL_SERVICE,
                    member,
                    body,
                )?;
                if reply.kind != hex_toolkit::desktop_bus::BusMessageKind::MethodReturn {
                    return Err("The native panel could not open its dialog.".into());
                }
                Ok(())
            })()
            .map_err(|_| {
                format!(
                    "The native panel could not open its {purpose}. Start Hexface and try again."
                )
            });
            let _ = completed.send(result);
        });
        Ok(())
    }

    pub(super) fn poll_panel(self: &Rc<Self>) -> Result<()> {
        self.panel_plugs
            .borrow_mut()
            .retain(|plug| !plug.widget().is_destroyed());
        let Some(service) = &self.panel_service else {
            return Ok(());
        };
        while let Some(call) = service.try_next()? {
            if !call.is_active() {
                continue;
            }
            let terminate = match &call.request {
                PanelRequest::Terminate { restart } => Some(*restart),
                _ => None,
            };
            let result = self.panel_action(&call.request);
            let succeeded = result.is_ok();
            call.complete(result);
            if succeeded {
                if let Some(restart) = terminate {
                    self.restart.set(restart);
                    self.session_application.quit();
                    break;
                }
            }
        }
        Ok(())
    }

    fn panel_action(
        self: &Rc<Self>,
        request: &PanelRequest,
    ) -> std::result::Result<PanelResponse, PanelError> {
        let action = || -> Result<PanelResponse> {
            match request {
                PanelRequest::DisplayPreferences { active, socket_id } => {
                    let output = self.select_panel(*active)?;
                    self.panel_preferences_dialog(&output, *socket_id)?;
                }
                PanelRequest::DisplayItems { active } => {
                    self.select_panel(*active)?;
                    self.panel_items_dialog()?;
                }
                PanelRequest::Save => {
                    let path = hex_toolkit::desktop_shell::DesktopComponentPreferences::path_for(
                        &self.config,
                    );
                    let preferences = self.component_preferences()?;
                    preferences.save(&path)?;
                    let path = PanelItems::path_for(&self.config);
                    let items = PanelItems::load(&path)?;
                    items.save(&path)?;
                    self.panel_items.replace(items);
                    let path =
                        hex_toolkit::panel_plugins::PanelPluginRegistry::path_for(&self.config);
                    let registry = hex_toolkit::panel_plugins::PanelPluginRegistry::load(&path)?;
                    registry.save(&path)?;
                    self.extensions.borrow_mut().registry = registry;
                }
                PanelRequest::AddNewItem { plugin, arguments } => {
                    if plugin != "launcher" {
                        self.add_native_plugin(plugin, arguments)?;
                        return Ok(PanelResponse::Done);
                    }
                    if arguments.is_empty() {
                        self.panel_items_dialog()?;
                    } else {
                        self.add_launchers(arguments)?;
                    }
                }
                PanelRequest::PluginEvent {
                    plugin,
                    name,
                    value,
                } => {
                    if plugin == "applicationsmenu" && name == "popup" {
                        if !matches!(value, hex_toolkit::desktop_bus::BusValue::Bool(_)) {
                            return Ok(PanelResponse::EventHandled(false));
                        }
                        let selected = self.panel_items.borrow().selected_panel.clone();
                        let Some(key) = selected else {
                            return Ok(PanelResponse::EventHandled(false));
                        };
                        return self
                            .toggle_start(
                                &key,
                                matches!(value, hex_toolkit::desktop_bus::BusValue::Bool(true)),
                            )
                            .map(PanelResponse::EventHandled);
                    }
                    return Ok(PanelResponse::EventHandled(
                        self.native_plugin_event(plugin, name, value)?,
                    ));
                }
                PanelRequest::Terminate { .. } => (),
            }
            Ok(PanelResponse::Done)
        };
        action().map_err(|error| match error.downcast::<PanelError>() {
            Ok(error) => *error,
            Err(error) => PanelError::failed(error.to_string()),
        })
    }

    fn select_panel(&self, active: u32) -> Result<String> {
        let mut items = self.panel_items.borrow().clone();
        let output = items
            .output_for_id(active)
            .filter(|key| {
                self.surfaces
                    .try_borrow()
                    .is_ok_and(|surfaces| surfaces.contains_key(*key))
            })
            .ok_or_else(|| PanelError::invalid("the selected native panel does not exist"))?
            .to_owned();
        items.selected_panel = Some(output.clone());
        items.save(&PanelItems::path_for(&self.config))?;
        self.panel_items.replace(items);
        Ok(output)
    }

    fn selected_panel(&self) -> Result<String> {
        self.panel_items
            .borrow()
            .selected_panel
            .clone()
            .filter(|key| {
                self.surfaces
                    .try_borrow()
                    .is_ok_and(|surfaces| surfaces.contains_key(key))
            })
            .ok_or_else(|| PanelError::invalid("no selected connected panel").into())
    }

    pub(super) fn panel_height_for(&self, output: &str) -> i32 {
        self.panel_items
            .borrow()
            .for_panel(output)
            .and_then(|panel| panel.height)
            .unwrap_or_else(|| self.panel_height())
    }

    fn import_registry(&self, id: &str) -> DesktopAppRegistry {
        DesktopAppRegistry::new(&DesktopDirectories {
            config: Vec::new(),
            data: vec![PanelItems::imports_path_for(&self.config).join(id)],
            desktops: self.directories.desktops.clone(),
        })
    }

    fn add_launchers(self: &Rc<Self>, arguments: &[String]) -> Result<()> {
        let output = self.selected_panel()?;
        self.ensure_panel_layout_unlocked(&output)?;
        let path = PanelItems::path_for(&self.config);
        let mut items = PanelItems::load(&path)?;
        items.selected_panel = Some(output.clone());
        let mut created = Vec::new();
        let mut publication_started = false;
        let result = (|| -> Result<()> {
            let applications = self.registry.applications();
            let mut ids = Vec::new();
            for argument in arguments {
                if applications
                    .iter()
                    .any(|application| application.id == *argument)
                {
                    ids.push(argument.clone());
                } else {
                    let imported = self.import_launcher(argument, &items)?;
                    created.push(imported.directory);
                    items
                        .imports
                        .insert(imported.id.clone(), imported.original_id);
                    ids.push(imported.id);
                }
            }
            items
                .panel_mut(&output)
                .ok_or("selected panel disappeared")?
                .launchers
                .extend(ids);
            publication_started = true;
            items.save(&path)?;
            Ok(())
        })();
        if let Err(error) = result {
            let observed = publication_started.then(|| PanelItems::load(&path));
            let mut committed = false;
            for directory in created {
                let id = directory.file_name().and_then(|name| name.to_str());
                let referenced = match &observed {
                    Some(Ok(items)) => id.is_some_and(|id| items.imports.contains_key(id)),
                    Some(Err(_)) => true,
                    None => false,
                };
                if referenced {
                    committed = true;
                } else {
                    let _ = std::fs::remove_dir_all(directory);
                }
            }
            if let Some(Ok(observed)) = observed {
                self.panel_items.replace(observed);
            }
            return if committed {
                Err(format!("launcher publication could not be confirmed; retained referenced or uncertain import copies: {error}").into())
            } else {
                Err(error)
            };
        }
        self.panel_items.replace(items);
        self.refresh()?;
        Ok(())
    }

    /// A private registry per copied entry preserves its original desktop-file identity and
    /// delegates validation and Exec tokenization to the installed SDK. Import never launches.
    fn import_launcher(&self, argument: &str, items: &PanelItems) -> Result<ImportedLauncher> {
        let source = if argument.to_ascii_lowercase().starts_with("file:") {
            file_uri_path(argument)
                .ok_or_else(|| PanelError::invalid("invalid local desktop-file URI"))?
        } else {
            PathBuf::from(argument)
        };
        if !source.is_absolute() {
            return Err(PanelError::invalid("launcher arguments require an installed ID, absolute desktop-file path or local file URI").into());
        }
        let original = source
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.ends_with(".desktop") && !name.chars().any(char::is_control))
            .ok_or_else(|| PanelError::invalid("import requires a desktop-file name"))?
            .to_owned();
        if !std::fs::metadata(&source).is_ok_and(|metadata| metadata.is_file()) {
            return Err(PanelError::invalid("desktop-file import must name a regular file").into());
        }
        let mut bytes = Vec::new();
        let file = std::fs::File::open(&source)
            .map_err(|error| PanelError::invalid(format!("desktop-file import: {error}")))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_IMPORT_BYTES {
            return Err(
                PanelError::invalid("desktop-file import must be a bounded regular file").into(),
            );
        }
        file.take(MAX_IMPORT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_IMPORT_BYTES {
            return Err(PanelError::invalid("desktop-file import too large").into());
        }
        let imports = PanelItems::imports_path_for(&self.config);
        create_private_directory(&imports)?;
        let reserved: std::collections::BTreeSet<_> = self
            .registry
            .applications()
            .into_iter()
            .map(|application| application.id)
            .chain(items.launchers.iter().cloned())
            .chain(
                items
                    .panels
                    .values()
                    .flat_map(|panel| panel.launchers.iter().cloned()),
            )
            .collect();
        let mut ordinal = 0u32;
        let (id, directory) = loop {
            let id = format!("{IMPORT_PREFIX}{ordinal}.desktop");
            let directory = imports.join(&id);
            if !items.imports.contains_key(&id) && !reserved.contains(&id) {
                match std::fs::create_dir(&directory) {
                    Ok(()) => break (id, directory),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error.into()),
                }
            }
            ordinal = ordinal.checked_add(1).ok_or("import ID capacity")?;
        };
        let result = (|| -> Result<()> {
            private_permissions(&directory)?;
            let applications = directory.join("applications");
            create_private_directory(&applications)?;
            hex_toolkit::display_scaling::replace_private_file(
                &applications.join(&original),
                &bytes,
            )?;
            let registry = self.import_registry(&id);
            if !registry.applications().iter().any(|application| {
                application.id == original
                    && (application.executable.is_some() || desktop_activation_enabled(&bytes))
            }) {
                return Err(PanelError::invalid(
                    "desktop-file is not a valid launchable Application entry",
                )
                .into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&directory);
            return Err(error);
        }
        Ok(ImportedLauncher {
            id,
            original_id: original,
            directory,
        })
    }

    fn panel_preferences_dialog(self: &Rc<Self>, output: &str, socket_id: u32) -> Result<()> {
        let root = column();
        self.customization_controls(&root, &output)?;
        self.profile_controls(&root)?;
        self.task_controls(&root, output)?;
        self.navigation_controls(&root, output)?;
        self.application_controls(&root, output)?;
        add(
            &root,
            OwnedWidget::new(Label::new(format!("Panel on {output}"))),
            false,
        )?;
        add(
            &root,
            OwnedWidget::new(Label::new("Row size (logical pixels)")),
            false,
        )?;
        let height = SpinButton::with_range(
            f64::from(MIN_PANEL_HEIGHT),
            f64::from(MAX_PANEL_HEIGHT),
            1.0,
        )?;
        height.set_value(f64::from(self.panel_height_for(output)))?;
        height.widget().set_name(Some("panel-height"))?;
        add(&root, OwnedWidget::new(height.clone()), false)?;
        use hex_toolkit::CheckButton;
        use hex_toolkit::desktop_panel::layout::{
            MAX_ICON_SIZE, MAX_ROWS, PERCENT_UNITS, PanelEdge, PanelLayout, PanelMode,
        };
        let original = self
            .panel_items
            .borrow()
            .for_panel(output)
            .cloned()
            .ok_or("panel disappeared")?;
        let baseline = Rc::new(RefCell::new(original.clone()));
        let visibility_settings = original.visibility;
        let layout = original.layout;
        let field = |caption: &str,
                     name: &str,
                     min: f64,
                     max: f64,
                     value: f64,
                     digits: u32|
         -> Result<SpinButton> {
            let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            add(&row, OwnedWidget::new(Label::new(caption)), true)?;
            let spin = SpinButton::with_range(min, max, 1.0)?;
            spin.set_digits(digits);
            spin.set_value(value)?;
            spin.widget().set_name(Some(name))?;
            add(&row, OwnedWidget::new(spin.clone()), false)?;
            add(&root, OwnedWidget::new(row), false)?;
            Ok(spin)
        };
        let binding = Entry::new(layout.output.as_deref().unwrap_or(output))?;
        binding.widget().set_name(Some("panel-output"))?;
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Output binding (a disconnected connector keeps its saved panel)",
            )),
            false,
        )?;
        add(&root, OwnedWidget::new(binding.clone()), false)?;
        let outputs = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        for monitor in self.panel_monitors() {
            let button = Button::new(&monitor.plug_name);
            let entry = binding.clone();
            button.connect_clicked(move |_| {
                let _ = entry.set_text(&monitor.plug_name);
            })?;
            add(&outputs, OwnedWidget::new(button), false)?;
        }
        add(&root, OwnedWidget::new(outputs), false)?;
        let (edge, mode) = crate::settings_controls::placement(layout.edge, layout.mode)?;
        for (caption, control) in [("Panel position", &edge), ("Orientation", &mode)] {
            add(&root, OwnedWidget::new(Label::new(caption)), false)?;
            add(&root, OwnedWidget::new(control.clone()), false)?;
        }
        let position = field(
            "Position (% of available travel)",
            "panel-position",
            0.0,
            100.0,
            f64::from(layout.position) / 100.0,
            2,
        )?;
        let float_x = field(
            "Floating X (%)",
            "panel-floating-x",
            0.0,
            100.0,
            f64::from(layout.floating_x) / 100.0,
            2,
        )?;
        let float_y = field(
            "Floating Y (%)",
            "panel-floating-y",
            0.0,
            100.0,
            f64::from(layout.floating_y) / 100.0,
            2,
        )?;
        let rows = field(
            "Rows",
            "panel-rows",
            1.0,
            f64::from(MAX_ROWS),
            f64::from(layout.rows),
            0,
        )?;
        let length = field(
            "Minimum / fixed length (%)",
            "panel-length",
            1.0,
            100.0,
            f64::from(layout.length) / 100.0,
            2,
        )?;
        let maximum = field(
            "Maximum automatic length (%)",
            "panel-maximum-length",
            1.0,
            100.0,
            f64::from(layout.maximum_length) / 100.0,
            2,
        )?;
        let icons = field(
            "Icon size (logical pixels; 0 = automatic)",
            "panel-icon-size",
            0.0,
            f64::from(MAX_ICON_SIZE),
            f64::from(layout.icon_size),
            0,
        )?;
        use hex_toolkit::desktop_panel::visibility::{
            AutohideMode, MAX_DELAY_MS, MAX_REVEAL_SIZE, VisibilitySettings,
        };
        let autohide = crate::settings_controls::autohide(visibility_settings.mode)?;
        add(&root, OwnedWidget::new(Label::new("Autohide")), false)?;
        add(&root, OwnedWidget::new(autohide.clone()), false)?;
        let show_delay = field(
            "Reveal delay (milliseconds)",
            "panel-show-delay",
            0.0,
            f64::from(MAX_DELAY_MS),
            f64::from(visibility_settings.show_delay_ms),
            0,
        )?;
        let hide_delay = field(
            "Hide delay (milliseconds)",
            "panel-hide-delay",
            0.0,
            f64::from(MAX_DELAY_MS),
            f64::from(visibility_settings.hide_delay_ms),
            0,
        )?;
        let reveal_size = field(
            "Reveal strip (logical pixels)",
            "panel-reveal-size",
            1.0,
            f64::from(MAX_REVEAL_SIZE),
            f64::from(visibility_settings.reveal_size),
            0,
        )?;
        let reserve_space = CheckButton::new("Reserve workarea space when autohide is off");
        reserve_space.set_active(visibility_settings.reserve_space)?;
        reserve_space
            .widget()
            .set_name(Some("panel-reserve-space"))?;
        add(&root, OwnedWidget::new(reserve_space.clone()), false)?;
        let locked = CheckButton::new("Lock panel dragging");
        locked.set_active(layout.locked)?;
        locked.widget().set_name(Some("panel-position-locked"))?;
        let span = CheckButton::new("Span contiguous aligned outputs at the same scale");
        span.set_active(layout.span)?;
        let auto = CheckButton::new("Grow to content between the length limits");
        auto.set_active(layout.auto_length)?;
        for button in [&locked, &span, &auto] {
            add(&root, OwnedWidget::new(button.clone()), false)?;
        }
        let status = Label::new("");
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply");
        apply.widget().set_name(Some("panel-preferences-apply"))?;
        let weak = Rc::downgrade(self);
        let output = output.to_owned();
        apply.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let result = (|| -> Result<()> {
                    let path = PanelItems::path_for(&app.config);
                    let mut items = PanelItems::load(&path)?;
                    let panel = items.panel_mut(&output).ok_or("panel disappeared")?;
                    if panel != &*baseline.borrow() {
                        return Err(
                            "Panel preferences changed elsewhere. Reopen this dialog before applying."
                                .into(),
                        );
                    }
                    let percent =
                        |spin: &SpinButton| ((spin.value() * 100.0).round() as u32).min(PERCENT_UNITS);
                    let name = binding.get_text()?;
                    panel.layout = PanelLayout {
                        output: if name.is_empty() || (name == output && panel.layout.output.is_none())
                        {
                            None
                        } else {
                            Some(name)
                        },
                        edge: PanelEdge::parse(&edge.get_active_id().ok_or("Choose a panel edge")?)?,
                        mode: PanelMode::parse(&mode.get_active_id().ok_or("Choose a panel mode")?)?,
                        position: percent(&position),
                        floating_x: percent(&float_x),
                        floating_y: percent(&float_y),
                        locked: locked.is_active(),
                        span: span.is_active(),
                        rows: rows.value_as_int()? as u32,
                        length: percent(&length),
                        maximum_length: percent(&maximum),
                        auto_length: auto.is_active(),
                        icon_size: icons.value_as_int()? as u32,
                    };
                    panel.visibility = VisibilitySettings {
                        mode: AutohideMode::parse(
                            &autohide.get_active_id().ok_or("Choose a panel autohide")?,
                        )?,
                        show_delay_ms: show_delay.value_as_int()? as u32,
                        hide_delay_ms: hide_delay.value_as_int()? as u32,
                        reveal_size: reveal_size.value_as_int()? as u32,
                        reserve_space: reserve_space.is_active(),
                    };
                    panel.height = Some(height.value_as_int()?);
                    panel.layout.validate()?;
                    panel.visibility.validate()?;
                    let next = panel.clone();
                    items.save(&path)?;
                    baseline.replace(next);
                    app.panel_items.replace(items);
                    app.refresh()?;
                    status.set_text("Panel preferences saved.")?;
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = status.set_text(error.to_string());
                }
            }
        })?;
        add(&root, OwnedWidget::new(apply), false)?;
        if socket_id == 0 {
            self.dialog(
                &format!("Panel Preferences — {DESKTOP_SESSION_NAME}"),
                &root,
            )?;
            return Ok(());
        }
        let peer = match self.panel_x11(X11DesktopOperation::PeerWindow { id: socket_id }) {
            Ok(X11DesktopResult::PeerWindow(peer)) => peer,
            _ => {
                return Err(
                    PanelError::invalid("socket_id does not name an existing X11 window").into(),
                );
            }
        };
        match self.panel_x11(X11DesktopOperation::PeerAttributes { window: peer }) {
            Ok(X11DesktopResult::Attributes(attributes)) if !attributes.input_only => (),
            _ => {
                return Err(PanelError::invalid(
                    "socket_id requires a live InputOutput X11 socket window",
                )
                .into());
            }
        }
        let plug = hex_toolkit::xembed::Plug::new_for_display(
            &self.runtime.window_environment(),
            &self.display,
            socket_id,
        )?;
        if !plug.get_embedded() {
            return Err(PanelError::invalid(
                "socket_id could not accept the native preferences plug",
            )
            .into());
        }
        let window = plug.window();
        window.set_title(Some(&format!("Panel Preferences — {DESKTOP_SESSION_NAME}")))?;
        window.set_default_size(PREFERENCES_WIDTH, PREFERENCES_HEIGHT);
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.set_min_content_width(1);
        viewport.set_min_content_height(1);
        viewport.set_child(Some(OwnedWidget::new(root)))?;
        window.set_child(Some(&OwnedWidget::new(viewport)))?;
        window.widget().show_all()?;
        plug.get_id()?;
        self.runtime
            .context()
            .wait_future(self.display.sync(), NATIVE_TIMEOUT)??;
        if let Some(error) = plug.take_failure() {
            return Err(error.into());
        }
        if let Some(error) = window.take_native_error() {
            return Err(error.into());
        }
        self.panel_plugs.borrow_mut().push(plug);
        Ok(())
    }

    pub(super) fn panel_x11(&self, operation: X11DesktopOperation) -> Result<X11DesktopResult> {
        self.runtime
            .context()
            .wait_future(self.backend.execute(operation), NATIVE_TIMEOUT)?
    }

    fn panel_items_dialog(self: &Rc<Self>) -> Result<()> {
        let output = self.selected_panel()?;
        let root = column();
        self.customization_controls(&root, &output)?;
        self.profile_controls(&root)?;
        add(
            &root,
            OwnedWidget::new(Label::new(format!("Panel items on {output}"))),
            false,
        )?;
        self.native_plugin_items(&root, &output)?;
        let items = self.panel_items.borrow().clone();
        let panel = items.for_panel(&output).ok_or("selected panel missing")?;
        for (index, id) in panel.launchers.iter().enumerate() {
            let remove = Button::new(&format!("Remove launcher: {id}"));
            let weak = Rc::downgrade(self);
            let id = id.clone();
            let output = output.clone();
            remove.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    let result = (|| -> Result<()> {
                        app.ensure_panel_layout_unlocked(&output)?;
                        let path = PanelItems::path_for(&app.config);
                        let mut items = PanelItems::load(&path)?;
                        let panel = items.panel_mut(&output).ok_or("panel disappeared")?;
                        if panel.launchers.get(index) != Some(&id) {
                            return Err("panel items changed; reopen the dialog".into());
                        }
                        panel.launchers.remove(index);
                        let unused = items.discard_unused_imports();
                        items.save(&path)?;
                        app.panel_items.replace(items);
                        app.refresh()?;
                        for id in unused {
                            let directory = PanelItems::imports_path_for(&app.config).join(id);
                            match std::fs::remove_dir_all(directory) {
                                Ok(()) => (),
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                                Err(error) => {
                                    return Err(format!(
                                        "launcher removed; unused import cleanup failed: {error}"
                                    )
                                    .into());
                                }
                            }
                        }
                        Ok(())
                    })();
                    app.report(result);
                }
            })?;
            add(&root, OwnedWidget::new(remove), false)?;
        }
        add(
            &root,
            OwnedWidget::new(Label::new("Add an installed application launcher:")),
            false,
        )?;
        let mut applications = self.registry.applications();
        applications.retain(|application| application.should_show);
        applications.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        for application in applications {
            let button = Button::new(&application.name);
            let id = application.id;
            let output = output.clone();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report((|| -> Result<()> {
                        app.panel_items.borrow_mut().selected_panel = Some(output.clone());
                        app.add_launchers(std::slice::from_ref(&id))
                    })());
                }
            })?;
            add(&root, OwnedWidget::new(button), false)?;
        }
        let entry = Entry::new("")?;
        entry.widget().set_name(Some("panel-import-path"))?;
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Import an absolute desktop-file path or file URI:",
            )),
            false,
        )?;
        add(&root, OwnedWidget::new(entry.clone()), false)?;
        let import = Button::new("Import launcher");
        let weak = Rc::downgrade(self);
        import.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    app.panel_items.borrow_mut().selected_panel = Some(output.clone());
                    app.add_launchers(&[entry.get_text()?])
                })());
            }
        })?;
        add(&root, OwnedWidget::new(import), false)?;
        self.dialog(&format!("Panel Items — {DESKTOP_SESSION_NAME}"), &root)?;
        Ok(())
    }

    pub(super) fn bind_panel_outputs(&self, outputs: &[String]) -> Result<()> {
        let path = PanelItems::path_for(&self.config);
        let mut items = PanelItems::load(&path)?;
        let existing: std::collections::BTreeSet<_> = items.panels.keys().cloned().collect();
        let fresh = !path.try_exists()?;
        if items.bind_panels(outputs)? {
            for (key, panel) in &mut items.panels {
                if !existing.contains(key) {
                    panel.layout.edge = hex_toolkit::desktop_panel::layout::PanelEdge::Bottom;
                    // Zero selects automatic sizing as the panel height changes.
                    panel.layout.icon_size = 0;
                    if fresh && panel.launchers.is_empty() {
                        for choices in [
                            &[
                                "thunar.desktop",
                                "org.gnome.Nautilus.desktop",
                                "org.kde.dolphin.desktop",
                            ][..],
                            &[
                                "firefox.desktop",
                                "org.mozilla.firefox.desktop",
                                "chromium.desktop",
                                "xfce4-web-browser.desktop",
                            ],
                            &[
                                "xfce4-terminal.desktop",
                                "org.gnome.Terminal.desktop",
                                "debian-xterm.desktop",
                            ],
                        ] {
                            if let Some(id) =
                                choices.iter().find(|id| self.launcher_entry(id).is_ok())
                            {
                                panel.launchers.push((*id).to_owned());
                            }
                        }
                    }
                }
            }
            items.save(&path)?;
        }
        self.panel_items.replace(items);
        Ok(())
    }
}

fn private_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        path,
        std::fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
    )
}

fn create_private_directory(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    private_permissions(path)
}

// The registry validates all desktop-entry metadata and Exec. Its public application projection
// omits DBusActivatable, so this additional check rejects entries with neither activation path.
fn desktop_activation_enabled(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut desktop_group = false;
    for line in text.lines().map(str::trim_start) {
        if let Some(group) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            desktop_group = group == "Desktop Entry";
        } else if desktop_group {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim_end() == "DBusActivatable" {
                    return value.trim() == "true";
                }
            }
        }
    }
    false
}

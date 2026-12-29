//! Module: hexface.hex_desktop.native
//! Purpose: Run an SDK-backed desktop-only host with explicit backend and command capabilities.
//! Created: 2026-12-09
//! Architecture: Caller-thread windows own desktop surfaces, never a panel/WM/session service.
//! One SDK runtime pumps native drawing; the command lease is polled with bounded UI work.
use super::ownership::DesktopOwner;
use super::{Action, Backend, Options, Result, Service};
use crate::application::ApplicationRuntime;
use crate::desktop_shell::DesktopComponentPreferences;
use crate::display_scaling::OutputScaleConfig;
use crate::gdk_desktop::{GdkMonitorSnapshot, GdkNativeDisplay};
use crate::gdk_window::GdkWindowTypeHint;
use crate::toolkit_init::GtkInitialization;
use crate::x11::{X11Atom, X11AtomName, X11Connection, X11Display};
use crate::{OwnedWidget, Window};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_secs(10);
const WM_WAIT: Duration = Duration::from_secs(5);
const TICK_MS: u64 = 50;

struct Host {
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    config: PathBuf,
    status: Option<PathBuf>,
    windows: Vec<Window>,
    monitors: Vec<super::monitors::Monitor>,
    observed: Vec<super::monitors::Monitor>,
    output_wire: X11Connection,
    output_watch: crate::display_modes::OutputWatch,
    appearance_watch: Option<crate::file_watch::FileWatch>,
    appearance_active: std::cell::Cell<bool>,
    surface_generation: u64,
    workspace_observer: super::workspaces::Observer,
    workspaces: super::workspaces::Group,
    workspace_watch: Option<crate::shell_watch::ShellWatch>,
    workspace_error: Option<String>,
    settings_worker: super::settings::Worker,
    settings: Option<super::settings::Snapshot>,
    settings_error: Option<String>,
    settings_apply_error: Option<String>,
    settings_topology_pending: Option<(Vec<super::settings::MonitorName>, u32)>,
    ownership: Option<DesktopOwner>,
    actions: super::actions::Actions,
    style: crate::css::CssProvider,
    publication: super::publication::Publisher,
    debug: bool,
    quitting: bool,
    stopped: bool,
    cleanup_runs: u32,
    reload_generation: u64,
    stop_reason: Option<String>,
    normal_exit: bool,
    runtime_error: Option<String>,
    session: super::session::Client,
    active: bool,
    warning: Option<String>,
    commands: Vec<Value>,
    sequence: u64,
}
impl Host {
    fn request_stop(&mut self, reason: String, normal: bool) {
        if self.quitting || self.stopped {
            return;
        }
        self.quitting = true;
        self.stop_reason = Some(reason);
        self.normal_exit = normal;
        self.session.cancel(normal);
        self.settings_worker.cancel();
        self.actions.cancel_wallpaper();
        self.actions.cancel_files();
        self.actions.close();
        self.runtime.main_loop().main_quit();
    }
    fn poll_lifecycle(&mut self) {
        if let Some(signal) = super::signals::pending() {
            self.request_stop(format!("signal-{signal}"), false);
        }
        if self.session.requested_exit() {
            self.request_stop("session-stop".into(), false);
        }
    }
    fn current(&self) -> Result<()> {
        if self.quitting
            || self.stopped
            || super::signals::pending().is_some()
            || self.session.requested_exit()
        {
            return Err("Desktop generation is stopping".into());
        }
        Ok(())
    }
    fn reload(&mut self) -> Result<()> {
        self.current()?;
        self.actions.cancel_wallpaper();
        self.actions.cancel_files();
        self.actions.close();
        self.settings_worker.shutdown()?;
        self.current()?;
        self.settings_worker = super::settings::Worker::with_session(self.session.exit_flag());
        self.reload_generation = self
            .reload_generation
            .checked_add(1)
            .ok_or("Desktop reload generation exhausted")?;
        self.settings_topology_pending = Some((
            self.observed
                .iter()
                .map(|m| super::settings::MonitorName {
                    screen: self.display.get_default_screen().get_number() as u32,
                    index: m.index,
                    connector: m.snapshot.plug_name.clone(),
                    model: m.snapshot.model.clone(),
                })
                .collect(),
            self.workspaces.workspaces.len() as u32,
        ));
        self.load_settings()?;
        if self.active {
            self.ownership
                .as_mut()
                .ok_or("Desktop ownership is missing")?
                .refresh_identity()?;
        }
        Ok(())
    }
    fn watch_appearance(config: &std::path::Path) -> Option<crate::file_watch::FileWatch> {
        let mut watch = crate::file_watch::FileWatch::new()?;
        for extension in ["appearance-extra.json", "bridge.json"] {
            watch.add(&config.with_extension(extension), false)?;
        }
        Some(watch)
    }
    fn sync_display_appearance(&self) -> Result<()> {
        crate::desktop_scale_bridge::sync_native_display_appearance(
            &self.runtime.context(),
            &self.display,
            &self.config,
            &self.appearance_active,
            WAIT,
        )
    }
    fn load_settings(&mut self) -> Result<()> {
        OutputScaleConfig::load(&self.config)?;
        self.sync_display_appearance()?;
        let preferences = DesktopComponentPreferences::load(
            &DesktopComponentPreferences::path_for(&self.config),
        )?;
        self.actions.reload(preferences.desktop_directory.clone())?;
        if !self.apply_appearance_changed(&preferences.desktop_color)? {
            for window in &self.windows {
                window.widget().queue_draw()?;
            }
        }
        Ok(())
    }
    fn apply_appearance(&self, color: &str) -> Result<()> {
        let _ = self.apply_appearance_changed(color)?;
        Ok(())
    }
    fn apply_appearance_changed(&self, color: &str) -> Result<bool> {
        self.current()?;
        if let Some(prepared) = self.actions.wallpaper_style(color)? {
            self.install_appearance(prepared)?;
            return Ok(true);
        }
        Ok(false)
    }
    fn install_appearance(&self, prepared: super::backdrop_resources::Prepared) -> Result<()> {
        self.current()?;
        let source = format!(
            "#hex-desktop-surface {{ background-color: #253b53; color: #ffffff; background-image: none; }} {} {} {}",
            super::actions::STYLE,
            crate::session_host::window_kit::question_style(),
            prepared.css
        );
        let generation = prepared.generation;
        let publication = prepared.publication.clone();
        let receipt = self.actions.publication_receipt(generation);
        self.actions.publish_style(&self.style, &source, prepared)?;
        if let Some(owner) = &self.ownership {
            self.publication
                .submit(generation, owner.lease(), publication, receipt);
        }
        for window in &self.windows {
            window
                .widget()
                .size_allocate(window.widget().allocation())?;
            window.widget().queue_draw()?;
        }
        Ok(())
    }
    fn start_surfaces(&mut self) -> Result<()> {
        self.current()?;
        if self.ownership.is_none() {
            self.ownership = Some(DesktopOwner::acquire(&self.display.get_name())?);
        }
        self.ownership.as_mut().unwrap().check()?;
        self.active = true;
        self.refresh_surfaces(true)?;
        self.load_settings()
    }
    fn refresh_surfaces(&mut self, force: bool) -> Result<()> {
        if !self.output_watch.due() && !force {
            return Ok(());
        }
        let Some(monitors) =
            super::monitors::observe(&self.runtime, &self.display, &mut self.output_wire)?
        else {
            self.output_watch.retry();
            return Ok(());
        };
        if let Err(error) = self.sync_display_appearance() {
            self.warning = Some(format!("Desktop appearance sync: {error}"));
        }
        // Compare identities/geometry/scale/primary, not enumeration positions.
        let mut canonical = monitors.clone();
        canonical.sort_by(|a, b| a.key.cmp(&b.key));
        if !force
            && self.observed.len() == canonical.len()
            && self
                .observed
                .iter()
                .zip(&canonical)
                .all(|(a, b)| a.key == b.key && a.snapshot == b.snapshot)
        {
            return Ok(());
        }
        self.current()?;
        let chosen = super::monitors::representatives(&canonical)?;
        self.actions.close(); // retire callbacks before touching an active desktop
        self.surface_generation = self
            .surface_generation
            .checked_add(1)
            .ok_or("Desktop surface generation exhausted")?;
        let mut previous = self
            .monitors
            .drain(..)
            .zip(self.windows.drain(..))
            .collect::<Vec<_>>();
        let mut next = vec![];
        let result = (|| -> Result<()> {
            for (index, monitor) in chosen.iter().enumerate() {
                let window = if let Some(position) =
                    previous.iter().position(|(old, _)| old.key == monitor.key)
                {
                    let (_, window) = previous.remove(position);
                    let style = window.widget().get_style_context()?;
                    // Remove all bounded former position classes, including mirror promotion.
                    for i in 0..64 {
                        let _ = style.remove_class(&format!("hex-desktop-output-{i}"));
                    }
                    style.add_class(&format!("hex-desktop-output-{index}"))?;
                    self.place_surface(&window, &monitor.snapshot)?;
                    window
                } else {
                    self.surface(
                        &monitor.snapshot,
                        monitor.snapshot.primary,
                        index,
                        &monitor.key,
                    )?
                };
                next.push(window);
            }
            self.current()?;
            self.actions.observe_backdrop_outputs(&canonical)?;
            self.actions.reconcile_views(&chosen)?;
            let primary = chosen.iter().position(|m| m.snapshot.primary).unwrap_or(0);
            let identity = next
                .get(primary)
                .and_then(|w| w.widget().get_window())
                .map(|w| w.native_window().id());
            self.ownership
                .as_mut()
                .ok_or("Desktop ownership disappeared")?
                .publish(identity)?;
            Ok(())
        })();
        for (_, window) in previous {
            window.widget().destroy();
        }
        if let Err(error) = result {
            for window in next {
                window.widget().destroy();
            }
            return Err(error);
        }
        self.windows = next;
        self.monitors = chosen;
        self.observed = canonical;
        self.settings_topology_pending = Some((
            self.observed
                .iter()
                .map(|m| super::settings::MonitorName {
                    screen: self.display.get_default_screen().get_number() as u32,
                    index: m.index,
                    connector: m.snapshot.plug_name.clone(),
                    model: m.snapshot.model.clone(),
                })
                .collect(),
            self.workspaces.workspaces.len() as u32,
        ));
        self.apply_appearance(
            &DesktopComponentPreferences::load(&DesktopComponentPreferences::path_for(
                &self.config,
            ))?
            .desktop_color,
        )?;
        Ok(())
    }
    fn refresh_workspaces(&mut self, force: bool) -> Result<()> {
        self.current()?;
        if !force
            && self.workspace_error.is_none()
            && self
                .workspace_watch
                .as_mut()
                .is_some_and(|watch| !watch.changed())
        {
            return Ok(());
        }
        let group = match self.workspace_observer.observe(&mut self.output_wire) {
            Ok(group) => {
                self.workspace_error = None;
                group
            }
            Err(error) => {
                self.workspace_error = Some(error.to_string());
                super::workspaces::Group {
                    workspaces: vec![],
                    active: None,
                    fallback: false,
                }
            }
        };
        if self.actions.update_workspaces(group.clone())? {
            self.workspaces = group;
            self.settings_topology_pending = Some((
                self.observed
                    .iter()
                    .map(|m| super::settings::MonitorName {
                        screen: self.display.get_default_screen().get_number() as u32,
                        index: m.index,
                        connector: m.snapshot.plug_name.clone(),
                        model: m.snapshot.model.clone(),
                    })
                    .collect(),
                self.workspaces.workspaces.len() as u32,
            ));
            self.apply_appearance(
                &DesktopComponentPreferences::load(&DesktopComponentPreferences::path_for(
                    &self.config,
                ))?
                .desktop_color,
            )?;
        }
        Ok(())
    }
    fn poll_settings(&mut self) {
        if self.current().is_err() {
            return;
        }
        if let Some((monitors, count)) = &self.settings_topology_pending {
            if self
                .settings_worker
                .topology(monitors.clone(), *count)
                .is_ok()
            {
                self.settings_topology_pending = None;
            }
        }
        if let Some(update) = self.settings_worker.poll() {
            match update {
                Ok(snapshot) => {
                    self.settings_error = None;
                    if self.settings.as_ref() != Some(&snapshot) {
                        self.settings = Some(snapshot.clone());
                        let result = (|| -> Result<()> {
                            self.actions.apply_settings(snapshot)?;
                            let preferences = DesktopComponentPreferences::load(
                                &DesktopComponentPreferences::path_for(&self.config),
                            )?;
                            self.apply_appearance(&preferences.desktop_color)
                        })();
                        self.settings_apply_error = result.err().map(|e| e.to_string());
                    }
                }
                Err(error) => self.settings_error = Some(error),
            }
        }
    }
    fn place_surface(&self, window: &Window, monitor: &GdkMonitorSnapshot) -> Result<()> {
        let native = window
            .widget()
            .get_window()
            .ok_or("Desktop surface disappeared")?;
        crate::session_host::prefer_large_image_renderer(
            window, monitor.native_bounds.width(), monitor.native_bounds.height(),
        );
        native.set_scale_factor(monitor.scale)?;
        self.runtime.context().wait_future(
            window
                .native_adapter()
                .ok_or("Desktop surface has no native adapter")?
                .set_physical_bounds(Some(monitor.native_bounds)),
            WAIT,
        )??;
        Ok(())
    }
    fn surface(
        &mut self,
        monitor: &GdkMonitorSnapshot,
        primary: bool,
        index: usize,
        key: &str,
    ) -> Result<Window> {
        self.current()?;
        let window = Window::with_environment(&self.runtime.window_environment())?;
        crate::session_host::prefer_large_image_renderer(
            &window, monitor.native_bounds.width(), monitor.native_bounds.height(),
        );
        window.set_title(Some("Hex-desktop"))?;
        window.widget().set_name(Some("hex-desktop-surface"))?;
        window.request_decorated(false)?;
        window.set_default_size(1, 1);
        window
            .widget()
            .get_style_context()?
            .add_class(&format!("hex-desktop-output-{index}"))?;
        let root = self.actions.view(key, monitor, primary, &window)?;
        window.set_child(Some(&OwnedWidget::new(root)))?;
        window.widget().realize()?;
        let result = (|| -> Result<()> {
            let native = window
                .widget()
                .get_window()
                .ok_or("Desktop surface did not realize")?;
            let context = self.runtime.context();
            context.wait_future(native.set_type_hint(GdkWindowTypeHint::Desktop), WAIT)??;
            context.wait_future(native.set_skip_taskbar_hint(true), WAIT)??;
            context.wait_future(native.set_skip_pager_hint(true), WAIT)??;
            context.wait_future(native.stick(), WAIT)??;
            native.set_scale_factor(monitor.scale)?;
            context.wait_future(
                window
                    .native_adapter()
                    .ok_or("Desktop surface has no native adapter")?
                    .set_physical_bounds(Some(monitor.native_bounds)),
                WAIT,
            )??;
            context.wait_future(native.lower(), WAIT)??;
            self.current()?;
            window.widget().show_all()?;
            if let Some(error) = window.take_native_error() {
                return Err(error.into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            window.widget().destroy();
            return Err(error);
        }
        Ok(window)
    }
    fn execute(&mut self, action: Action) -> Result<()> {
        if action == Action::Menu(true) {
            super::capabilities::Feature::ApplicationsMenu.require()?;
        }
        self.poll_lifecycle();
        self.current()?;
        let result = match action {
            Action::Quit => {
                self.request_stop("explicit-quit".into(), true);
                Ok(())
            }
            Action::Debug(value) => {
                self.debug = value;
                Ok(())
            }
            Action::Reload => self.reload(),
            Action::Next => (|| -> Result<()> {
                self.refresh_workspaces(true)?;
                self.actions.next(
                    &self.settings_worker,
                    &mut self.output_wire,
                    &mut self.workspace_observer,
                )?;
                self.refresh_workspaces(true)?;
                let preferences = DesktopComponentPreferences::load(
                    &DesktopComponentPreferences::path_for(&self.config),
                )?;
                self.apply_appearance(&preferences.desktop_color)
            })(),
            Action::Menu(primary) => self.actions.popup(primary, &self.windows),
            Action::Arrange => self.actions.arrange(),
        };
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("Desktop command sequence exhausted")?;
        self.commands.push(json!({"sequence":self.sequence,"action":action.name(),"parameter":action.parameter(),"completed":result.is_ok(),"error":result.as_ref().err().map(ToString::to_string)}));
        if self.commands.len() > 64 {
            self.commands.remove(0);
        }
        if self.debug {
            eprintln!(
                "hex-desktop: {} -> {}",
                action.name(),
                if result.is_ok() {
                    "completed"
                } else {
                    "rejected"
                }
            );
        }
        self.publish()?;
        result
    }
    fn state(&self) -> Value {
        json!({"component":"hex-desktop","version":super::VERSION,"backend":"x11","role":"desktop-only","active":self.active&&!self.quitting,"phase":if self.stopped{"stopped"}else if self.quitting{"stopping"}else if self.active{"active"}else{"waiting-for-wm"},"display":self.display.get_name(),"config":self.config,"settings":self.settings.as_ref().map(|s|s.status()),"settings_error":self.settings_error,"workspace_error":self.workspace_error,"settings_apply_error":self.settings_apply_error,"session":self.session.status(),"lifecycle":{"reload_generation":self.reload_generation,"reason":self.stop_reason,"cleanup_runs":self.cleanup_runs,"stopped":self.stopped,"error":self.runtime_error},"surface_generation":self.surface_generation,"outputs":self.monitors.iter().map(|m|json!({"key":m.key,"name":m.snapshot.plug_name,"native":m.native,"primary":m.snapshot.primary,"bounds":[m.snapshot.native_bounds.x(),m.snapshot.native_bounds.y(),i64::from(m.snapshot.native_bounds.width()),i64::from(m.snapshot.native_bounds.height())]})).collect::<Vec<_>>(),"observed_outputs":self.observed.len(),"debug":self.debug,"warning":self.warning,"surfaces":self.windows.iter().filter_map(|w|w.widget().get_window()).map(|w|json!({"id":w.native_window().id(),"scale":{"numerator":w.get_scale_factor().numerator(),"denominator":w.get_scale_factor().denominator()}})).collect::<Vec<_>>(),"capability_manifest":self.actions.capability_manifest(self.active&&!self.quitting).value(),"capabilities":{"reload":true,"debug":true,"quit":true,"next":true,"menu":true,"windowlist":true,"arrange":true,"native_wayland":false},"commands":self.commands,"x11_ownership":self.ownership.as_ref().map(DesktopOwner::snapshot),"wallpaper_publication":self.publication.status(),"desktop_actions":self.actions.status()})
    }
    fn publish(&self) -> Result<()> {
        if let Some(path) = &self.status {
            let temporary = path.with_extension(format!("hex-desktop-{}.tmp", std::process::id()));
            std::fs::write(&temporary, serde_json::to_vec_pretty(&self.state())?)?;
            if let Err(error) = std::fs::rename(&temporary, path) {
                let _ = std::fs::remove_file(&temporary);
                return Err(error.into());
            }
        }
        Ok(())
    }
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.cleanup_runs += 1;
        self.quitting = true;
        if self.stop_reason.is_none() {
            self.stop_reason = Some("runtime-exit".into());
        }
        self.settings_worker.cancel();
        self.actions.cancel_wallpaper();
        self.actions.cancel_files();
        self.actions.close();
        if let Err(error) = self.settings_worker.shutdown() {
            self.warning = Some(error.to_string());
        }
        if let Err(error) = self.session.shutdown(self.normal_exit) {
            self.warning = Some(error.to_string());
        }
        self.publication.shutdown();
        self.actions.retire_views();
        drop(self.ownership.take());
        for window in self.windows.drain(..) {
            window.widget().destroy();
        }
        self.active = false;
        self.stopped = true;
        let _ = self.publish();
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn run(options: Options, service: Service) -> Result<()> {
    let backend = options.backend.unwrap_or_else(|| {
        if std::env::var("XDG_SESSION_TYPE").ok().as_deref() == Some("wayland") {
            Backend::Wayland
        } else {
            Backend::X11
        }
    });
    if backend == Backend::Wayland {
        return Err("Native Wayland is not implemented; see XD57–XD64. An explicit --backend x11 selects X11 compatibility.".into());
    }
    if !cfg!(target_os = "linux") {
        return Err("Hex-desktop currently supports Linux/X11 only".into());
    }
    let name = options
        .display
        .or_else(|| std::env::var("DISPLAY").ok())
        .filter(|s| !s.is_empty())
        .ok_or("No X11 display; use --display or set DISPLAY")?;
    let _signal_guard = super::signals::Guard::install()?;
    let config = crate::display_scaling::policy_path(&match options.config {
        Some(path) => path,
        None => OutputScaleConfig::user_path()?,
    })?;
    OutputScaleConfig::load(&config)?;
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut arguments = vec!["hex-desktop".into(), "--display".into(), name.clone()];
    if !runtime
        .context()
        .wait_future(initialization.init_check(&mut arguments), WAIT)?
    {
        return Err("Could not initialize the native X11 display".into());
    }
    let display = runtime
        .display_manager()
        .get_default_display()
        .ok_or("No native X11 display")?;
    let quit = runtime.main_loop();
    display.connect_closed(move |_| quit.main_quit());
    runtime.context().wait_future(
        display.desktop_scale_policy(crate::scale_policy::ScalePolicyCommand::Inspect {
            path: config.clone(),
        }),
        WAIT,
    )??;
    let screen_id = display.get_default_screen().identity();
    crate::session_host::window_kit::bind_screen_theme(
        &initialization.style_environment(),
        &screen_id,
        Some(&config),
    );
    let style = crate::css::CssProvider::new();
    initialization
        .style_environment()
        .add_css_provider_for_screen(&screen_id, &style, crate::session_host::window_kit::PRIORITY);
    let mut restart = vec![
        std::env::current_exe()?
            .to_str()
            .ok_or("Desktop executable is not UTF-8")?
            .into(),
        "--backend".into(),
        "x11".into(),
        "--display".into(),
        name.clone(),
        "--config".into(),
        config.to_str().ok_or("Desktop config is not UTF-8")?.into(),
    ];
    if options.disable_wm_check {
        restart.push("--disable-wm-check".into());
    }
    let session = super::session::Client::start(restart);
    let actions = super::actions::Actions::new(&runtime, &display, &config, session.exit_flag());
    initialization
        .style_environment()
        .set_image_resources(Some(&actions.image_resources()));
    let mut output_wire = X11Connection::connect(
        X11Display::parse(&name)?,
        crate::toolkit_init::xauthority_cookie(&name).as_ref(),
        Duration::from_secs(2),
    )?;
    let workspace_observer = super::workspaces::Observer::new(&mut output_wire)?;
    let mut host = Host {
        runtime: runtime.clone(),
        display: display.clone(),
        config: config.clone(),
        status: options.status_file,
        windows: vec![],
        monitors: vec![],
        observed: vec![],
        output_wire,
        workspace_observer,
        workspaces: Default::default(),
        workspace_watch: crate::shell_watch::ShellWatch::new(&name,false),
        workspace_error: None,
        output_watch: crate::display_modes::OutputWatch::new(&name),
        appearance_watch: Host::watch_appearance(&config),
        appearance_active: std::cell::Cell::new(false),
        surface_generation: 0,
        settings_worker: super::settings::Worker::with_session(session.exit_flag()),
        settings: None,
        settings_error: None,
        settings_apply_error: None,
        settings_topology_pending: None,
        ownership: None,
        actions,
        publication: super::publication::Publisher::new(name.clone()),
        style,
        debug: options.action == Some(Action::Debug(true)),
        quitting: false,
        stopped: false,
        cleanup_runs: 0,
        reload_generation: 0,
        stop_reason: None,
        normal_exit: false,
        runtime_error: None,
        session,
        active: false,
        warning: None,
        commands: vec![],
        sequence: 0,
    };
    host.poll_lifecycle();
    if host.quitting {
        host.stop();
        return Ok(());
    }
    if let Err(error) = host.load_settings() {
        host.poll_lifecycle();
        if host.quitting {
            host.stop();
            return Ok(());
        }
        return Err(error);
    }
    let mut wm = if options.disable_wm_check {
        None
    } else {
        Some(X11Connection::connect(
            X11Display::parse(&name)?,
            crate::toolkit_init::xauthority_cookie(&name).as_ref(),
            WAIT,
        )?)
    };
    let atoms = if let Some(wm) = wm.as_mut() {
        let count = wm.setup().screens.len();
        (0..count)
            .map(|i| {
                wm.intern_atom(&X11AtomName::new(format!("WM_S{i}").into_bytes())?, false)?
                    .ok_or("WM selection atom missing")
                    .map_err(Into::into)
            })
            .collect::<Result<Vec<X11Atom>>>()?
    } else {
        vec![]
    };
    if let Err(error) = host.refresh_workspaces(true) {
        host.poll_lifecycle();
        if host.quitting {
            host.stop();
            return Ok(());
        }
        return Err(error);
    }
    if options.disable_wm_check {
        if let Err(error) = host.start_surfaces() {
            host.poll_lifecycle();
            if host.quitting {
                host.stop();
                return Ok(());
            }
            return Err(error);
        }
    }
    host.publish()?;
    let host = Rc::new(RefCell::new(host));
    let service = Rc::new(RefCell::new(service));
    let weak_host = Rc::downgrade(&host);
    let weak_service = Rc::downgrade(&service);
    let start = Instant::now();
    let failure = Rc::new(RefCell::new(None::<String>));
    let result = failure.clone();
    let timer=runtime.main_loop().timeout_add(TICK_MS,move||{
        let (Some(host),Some(service))=(weak_host.upgrade(),weak_service.upgrade())else{return false};
        let (Ok(mut host),Ok(mut service))=(host.try_borrow_mut(),service.try_borrow_mut())else{return true};
        let tick=(||->Result<()> {
            host.poll_lifecycle();
            if options.duration.is_some_and(|seconds|start.elapsed()>=Duration::from_secs(seconds)){host.request_stop("duration".into(),true);}
            if host.quitting {return Ok(());}
            // Observe both authorities before consuming a completed job or a queued callback.
            service.check_owner()?;
            if let Some(owner) = host.ownership.as_mut() { owner.check()?; }
            if host.active&&!host.quitting {
                host.refresh_surfaces(false)?;
                host.refresh_workspaces(false)?;
                if host.appearance_watch.as_ref().is_some_and(|w| w.changed()) {
                    host.appearance_watch = Host::watch_appearance(&host.config);
                    if let Err(error) = host.sync_display_appearance() {
                        host.warning = Some(format!("Desktop appearance sync: {error}"));
                    }
                }
            }
            host.poll_settings();
            if host.active&&!host.quitting {host.actions.poll_files()?;}
            if host.active&&!host.quitting {
                let Host{actions,settings_worker,output_wire,workspace_observer,..}=&mut *host;
                match actions.poll_cycles(settings_worker,output_wire,workspace_observer){
                    Ok(true)=>{let preferences=DesktopComponentPreferences::load(&DesktopComponentPreferences::path_for(&host.config))?;host.apply_appearance(&preferences.desktop_color)?;},
                    Ok(false)=>(),Err(error)=>host.warning=Some(format!("Wallpaper cycling: {error}")),
                }
            }
            if !host.quitting {if let Some(prepared)=host.actions.finished_wallpaper()?{host.install_appearance(prepared)?;}}
            if let Some(error)=host.actions.render_error(){host.settings_apply_error=Some(error);}
            service.poll(&mut *host, Host::execute, |h| h.state().to_string())?;
            if host.active&&!host.quitting {
                service.check_owner()?;
                host.refresh_surfaces(false)?;
                if let Some(owner)=host.ownership.as_mut(){owner.check()?;}
                let callbacks={let h=&mut *host;h.actions.callbacks(&h.settings_worker)};
                for action in callbacks {if let Err(error)=host.execute(action){host.warning=Some(error.to_string());}}
            }
            if !host.active&&!host.quitting {
                let ready=match wm.as_mut(){Some(wm)=>atoms.iter().map(|a|wm.get_selection_owner(*a).map(|o|o.window.is_some())).collect::<std::result::Result<Vec<_>,_>>()?.into_iter().all(|v|v),None=>true};
                if ready||start.elapsed()>=WM_WAIT {
                    if !ready {host.warning=Some("No window manager registered after five seconds; continuing desktop startup".into());eprintln!("hex-desktop: {}",host.warning.as_deref().unwrap());}
                    host.start_surfaces()?;
                }
            }
            host.publish()?;Ok(())
        })();
        if let Err(error)=tick{host.poll_lifecycle();if !host.quitting{host.runtime_error=Some(error.to_string());*result.borrow_mut()=Some(error.to_string());host.request_stop("runtime-error".into(),false);}return false;}
        !host.quitting
    })?;
    let main_result = runtime.main_loop().main();
    runtime.main_loop().source_remove(timer);
    if let Err(error) = &main_result {
        let mut h = host.borrow_mut();
        h.runtime_error = Some(error.to_string());
        h.request_stop("display-runtime-error".into(), false);
    }
    host.borrow_mut().poll_lifecycle();
    host.borrow_mut().stop();
    main_result?;
    if let Some(error) = failure.borrow_mut().take() {
        return Err(error.into());
    }
    Ok(())
}

use hex_toolkit::scale_policy::DisplayPolicy;

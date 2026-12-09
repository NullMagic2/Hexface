//! Module: hexface.hexdesktop.native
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
const OUTPUT_POLL: Duration = Duration::from_millis(250);
struct Host {
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    config: PathBuf,
    status: Option<PathBuf>,
    windows: Vec<Window>,
    monitors: Vec<super::monitors::Monitor>,
    observed: Vec<super::monitors::Monitor>,
    output_wire: X11Connection,
    output_poll: Instant,
    surface_generation: u64,
    settings_worker: super::settings::Worker,
    settings: Option<super::settings::Snapshot>,
    settings_error: Option<String>,
    settings_apply_error: Option<String>,
    settings_topology_pending: Option<(Vec<super::settings::MonitorName>, u32)>,
    ownership: Option<DesktopOwner>,
    actions: super::actions::Actions,
    style: crate::css::CssProvider,
    debug: bool,
    quitting: bool,
    active: bool,
    warning: Option<String>,
    commands: Vec<Value>,
    sequence: u64,
}
impl Host {
    fn load_settings(&mut self) -> Result<()> {
        OutputScaleConfig::load(&self.config)?;
        let preferences = DesktopComponentPreferences::load(
            &DesktopComponentPreferences::path_for(&self.config),
        )?;
        self.actions.reload(preferences.desktop_directory.clone())?;
        self.apply_appearance(&preferences.desktop_color)?;
        for window in &self.windows {
            window.widget().queue_draw()?;
        }
        Ok(())
    }
    fn apply_appearance(&self, color: &str) -> Result<()> {
        self.style.load_from_data(&format!("#hexdesktop-surface {{ background-color: {color}; color: #ffffff; background-image: none; }} {} {}", super::actions::STYLE, self.actions.wallpaper_style()?),600)?;
        for window in &self.windows {
            window.widget().queue_draw()?;
        }
        Ok(())
    }
    fn start_surfaces(&mut self) -> Result<()> {
        if self.ownership.is_none() {
            self.ownership = Some(DesktopOwner::acquire(&self.display.get_name())?);
        }
        self.ownership.as_mut().unwrap().check()?;
        self.active = true;
        self.refresh_surfaces(true)?;
        self.load_settings()
    }
    fn refresh_surfaces(&mut self, force: bool) -> Result<()> {
        if !force && self.output_poll.elapsed() < OUTPUT_POLL {
            return Ok(());
        }
        self.output_poll = Instant::now();
        // The SDK deliberately provides a whole-root fallback even when all RandR outputs
        // are off. A desktop must distinguish that case from a server without RandR.
        let observed = match self.output_wire.discover_outputs(&Default::default()) {
            Ok(snapshot) if !snapshot.stable_topology => return Ok(()),
            Ok(snapshot) => Some(
                snapshot
                    .outputs
                    .into_iter()
                    .map(|o| o.id.native_id())
                    .collect::<Vec<_>>(),
            ),
            Err(crate::x11::X11Error::Invalid("RandR screen size records")) => {
                // An all-off RandR server legitimately reports zero legacy screen sizes.
                // The installed SDK rejects that record, so independently qualify the
                // zero-output case through the existing Rust RandR resource observer.
                let mut probe = crate::display_modes::Randr::connect(&self.display.get_name())?;
                let snapshot = probe.snapshot()?;
                if snapshot
                    .crtcs
                    .iter()
                    .any(|c| c.mode != 0 && !c.outputs.is_empty())
                {
                    return Err("Invalid RandR screen information while outputs are active".into());
                }
                Some(vec![])
            }
            Err(crate::x11::X11Error::Unsupported(_)) => None,
            Err(error) => return Err(error.into()),
        };
        if !observed.as_ref().is_some_and(Vec::is_empty) {
            match self
                .runtime
                .context()
                .wait_future(self.display.refresh_outputs(Default::default()), WAIT)?
            {
                Ok(()) => (),
                Err(crate::gdk_desktop::GdkNativeDesktopError::Stale) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        let screen = self.display.get_default_screen().get_number();
        let monitors = (0..self.display.get_n_monitors())
            .filter_map(|index| {
                let monitor = self.display.get_monitor(index)?;
                let native = monitor.native_output().native_id();
                let admitted = match &observed {
                    Some(outputs) => outputs.contains(&native),
                    None => index == screen as usize,
                };
                if !admitted || !monitor.is_valid() {
                    return None;
                }
                let snapshot = monitor.snapshot();
                Some(super::monitors::Monitor {
                    key: format!("{screen}:{native}:{}", snapshot.plug_name),
                    native,
                    index,
                    snapshot,
                })
            })
            .collect::<Vec<_>>();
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
                        let _ = style.remove_class(&format!("hexdesktop-output-{i}"));
                    }
                    style.add_class(&format!("hexdesktop-output-{index}"))?;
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
            self.actions.workspace_count()?,
        ));
        self.apply_appearance(
            &DesktopComponentPreferences::load(&DesktopComponentPreferences::path_for(
                &self.config,
            ))?
            .desktop_color,
        )?;
        Ok(())
    }
    fn poll_settings(&mut self) {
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
        let window = Window::with_environment(&self.runtime.window_environment())?;
        window.set_title(Some("Hexdesktop"))?;
        window.widget().set_name(Some("hexdesktop-surface"))?;
        window.request_decorated(false)?;
        window.set_default_size(1, 1)?;
        window
            .widget()
            .get_style_context()?
            .add_class(&format!("hexdesktop-output-{index}"))?;
        let root = self.actions.view(key, monitor, primary)?;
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
        if self.quitting {
            return Err("Desktop is stopping".into());
        }
        let result = match action {
            Action::Quit => {
                self.quitting = true;
                self.runtime.main_loop().main_quit();
                Ok(())
            }
            Action::Debug(value) => {
                self.debug = value;
                Ok(())
            }
            Action::Reload => (|| -> Result<()> {
                self.load_settings()?;
                if self.active {
                    self.ownership
                        .as_mut()
                        .ok_or("Desktop ownership is missing")?
                        .refresh_identity()?;
                }
                Ok(())
            })(),
            Action::Next => (|| -> Result<()> {
                self.actions.next(&self.settings_worker)?;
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
                "hexdesktop: {} -> {}",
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
        json!({"component":"hexdesktop","version":super::VERSION,"backend":"x11","role":"desktop-only","active":self.active&&!self.quitting,"phase":if self.quitting{"stopping"}else if self.active{"active"}else{"waiting-for-wm"},"display":self.display.get_name(),"config":self.config,"settings":self.settings.as_ref().map(|s|s.status()),"settings_error":self.settings_error,"settings_apply_error":self.settings_apply_error,"surface_generation":self.surface_generation,"outputs":self.monitors.iter().map(|m|json!({"key":m.key,"name":m.snapshot.plug_name,"native":m.native,"primary":m.snapshot.primary,"bounds":[m.snapshot.native_bounds.x(),m.snapshot.native_bounds.y(),i64::from(m.snapshot.native_bounds.width()),i64::from(m.snapshot.native_bounds.height())]})).collect::<Vec<_>>(),"observed_outputs":self.observed.len(),"debug":self.debug,"warning":self.warning,"surfaces":self.windows.iter().filter_map(|w|w.widget().get_window()).map(|w|json!({"id":w.native_window().id(),"scale":{"numerator":w.get_scale_factor().numerator(),"denominator":w.get_scale_factor().denominator()}})).collect::<Vec<_>>(),"capabilities":{"reload":true,"debug":true,"quit":true,"next":true,"menu":true,"windowlist":true,"arrange":true,"native_wayland":false},"commands":self.commands,"x11_ownership":self.ownership.as_ref().map(DesktopOwner::snapshot),"desktop_actions":self.actions.status()})
    }
    fn publish(&self) -> Result<()> {
        if let Some(path) = &self.status {
            let temporary = path.with_extension(format!("hexdesktop-{}.tmp", std::process::id()));
            std::fs::write(&temporary, serde_json::to_vec_pretty(&self.state())?)?;
            if let Err(error) = std::fs::rename(&temporary, path) {
                let _ = std::fs::remove_file(&temporary);
                return Err(error.into());
            }
        }
        Ok(())
    }
    fn stop(&mut self) {
        self.quitting = true;
        self.actions.close();
        drop(self.ownership.take());
        for window in self.windows.drain(..) {
            window.widget().destroy();
        }
        self.active = false;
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
        return Err("Hexdesktop currently supports Linux/X11 only".into());
    }
    let name = options
        .display
        .or_else(|| std::env::var("DISPLAY").ok())
        .filter(|s| !s.is_empty())
        .ok_or("No X11 display; use --display or set DISPLAY")?;
    let config = crate::display_scaling::policy_path(&match options.config {
        Some(path) => path,
        None => OutputScaleConfig::user_path()?,
    })?;
    OutputScaleConfig::load(&config)?;
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut arguments = vec!["hexdesktop".into(), "--display".into(), name.clone()];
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
        display.desktop_scale_policy(crate::x11::scale_policy::ScalePolicyCommand::Inspect {
            path: config.clone(),
        }),
        WAIT,
    )??;
    let style = crate::css::CssProvider::new();
    initialization
        .style_environment()
        .add_css_provider_for_screen(&display.get_default_screen().identity(), &style, 600);
    let mut host = Host {
        runtime: runtime.clone(),
        display: display.clone(),
        config: config.clone(),
        status: options.status_file,
        windows: vec![],
        monitors: vec![],
        observed: vec![],
        output_wire: X11Connection::connect(
            X11Display::parse(&name)?,
            crate::toolkit_init::xauthority_cookie(&name).as_ref(),
            Duration::from_secs(2),
        )?,
        output_poll: Instant::now(),
        surface_generation: 0,
        settings_worker: super::settings::Worker::start(),
        settings: None,
        settings_error: None,
        settings_apply_error: None,
        settings_topology_pending: None,
        ownership: None,
        actions: super::actions::Actions::new(&runtime, &display, &config),
        style,
        debug: options.action == Some(Action::Debug(true)),
        quitting: false,
        active: false,
        warning: None,
        commands: vec![],
        sequence: 0,
    };
    host.load_settings()?;
    let mut wm = if options.disable_wm_check {
        None
    } else {
        Some(X11Connection::connect(
            X11Display::parse(&name)?,
            None,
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
    if options.disable_wm_check {
        host.start_surfaces()?;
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
            if options.duration.is_some_and(|seconds|start.elapsed()>=Duration::from_secs(seconds)){host.quitting=true;host.runtime.main_loop().main_quit();}
            if let Some(owner) = host.ownership.as_mut() { owner.check()?; }
            if host.active&&!host.quitting { host.refresh_surfaces(false)?; }
            host.poll_settings();
            let state=host.state().to_string();service.poll(|action|host.execute(action),&state)?;
            if host.active&&!host.quitting {
                service.check_owner()?;
                host.refresh_surfaces(false)?;
                if let Some(owner)=host.ownership.as_mut(){owner.check()?;}
                for action in host.actions.callbacks() {if let Err(error)=host.execute(action){host.warning=Some(error.to_string());}}
            }
            if !host.active&&!host.quitting {
                let ready=match wm.as_mut(){Some(wm)=>atoms.iter().map(|a|wm.get_selection_owner(*a).map(|o|o.window.is_some())).collect::<std::result::Result<Vec<_>,_>>()?.into_iter().all(|v|v),None=>true};
                if ready||start.elapsed()>=WM_WAIT {
                    if !ready {host.warning=Some("No window manager registered after five seconds; continuing desktop startup".into());eprintln!("hexdesktop: {}",host.warning.as_deref().unwrap());}
                    host.start_surfaces()?;
                }
            }
            host.publish()?;Ok(())
        })();
        if let Err(error)=tick{*result.borrow_mut()=Some(error.to_string());host.quitting=true;host.runtime.main_loop().main_quit();return false;}
        !host.quitting
    })?;
    runtime.main_loop().main()?;
    runtime.main_loop().source_remove(timer);
    host.borrow_mut().stop();
    if let Some(error) = failure.borrow_mut().take() {
        return Err(error.into());
    }
    Ok(())
}

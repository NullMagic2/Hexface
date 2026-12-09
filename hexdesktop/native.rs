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
const MAX_SURFACES: usize = 64;
struct Host {
    runtime: ApplicationRuntime,
    display: GdkNativeDisplay,
    config: PathBuf,
    status: Option<PathBuf>,
    windows: Vec<Window>,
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
        self.runtime
            .context()
            .wait_future(self.display.refresh_outputs(Default::default()), WAIT)??;
        let count = self.display.get_n_monitors();
        if count as usize > MAX_SURFACES {
            return Err("Desktop output count exceeds supported surface budget".into());
        }
        let monitors = (0..count)
            .filter_map(|i| self.display.get_monitor(i))
            .map(|m| m.snapshot())
            .collect::<Vec<_>>();
        let mut next = Vec::new();
        let primary = monitors.iter().position(|m| m.primary).unwrap_or(0);
        for (index, monitor) in monitors.iter().enumerate() {
            match self.surface(monitor, index == primary, index) {
                Ok(window) => next.push(window),
                Err(error) => {
                    for window in next {
                        window.widget().destroy();
                    }
                    return Err(error);
                }
            }
        }
        let identity = next
            .get(primary)
            .and_then(|w| w.widget().get_window())
            .map(|w| w.native_window().id());
        if let Err(error) = self.ownership.as_mut().unwrap().publish(identity) {
            for window in next {
                window.widget().destroy();
            }
            return Err(error.into());
        }
        for window in self.windows.drain(..) {
            window.widget().destroy();
        }
        self.windows = next;
        self.active = true;
        self.load_settings()?;
        Ok(())
    }
    fn surface(
        &mut self,
        monitor: &GdkMonitorSnapshot,
        primary: bool,
        index: usize,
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
        let root = self.actions.view(monitor, primary)?;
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
                self.actions.next()?;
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
        json!({"component":"hexdesktop","version":super::VERSION,"backend":"x11","role":"desktop-only","active":self.active&&!self.quitting,"phase":if self.quitting{"stopping"}else if self.active{"active"}else{"waiting-for-wm"},"display":self.display.get_name(),"config":self.config,"debug":self.debug,"warning":self.warning,"surfaces":self.windows.iter().filter_map(|w|w.widget().get_window()).map(|w|json!({"id":w.native_window().id(),"scale":{"numerator":w.get_scale_factor().numerator(),"denominator":w.get_scale_factor().denominator()}})).collect::<Vec<_>>(),"capabilities":{"reload":true,"debug":true,"quit":true,"next":true,"menu":true,"windowlist":true,"arrange":true,"native_wayland":false},"commands":self.commands,"x11_ownership":self.ownership.as_ref().map(DesktopOwner::snapshot),"desktop_actions":self.actions.status()})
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
            if let Some(owner) = host.ownership.as_mut() { owner.check()?; }
            let state=host.state().to_string();service.poll(|action|host.execute(action),&state)?;
            if options.duration.is_some_and(|seconds|start.elapsed()>=Duration::from_secs(seconds)){host.quitting=true;host.runtime.main_loop().main_quit();}
            if host.active&&!host.quitting {
                service.check_owner()?;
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

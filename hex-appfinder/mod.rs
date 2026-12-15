//! Module: hexface.hex_appfinder
//! Purpose: Own the finder process, warm catalog and application windows.
//! Created: 2026-12-12
//! Architecture: The standalone binary and managed aliases share this coordinator.
//! The session host supplies HexTk initialization and the same registry for all windows.
pub(super) mod actions;
pub(super) mod catalog;
mod cli;
pub(super) mod search;
mod service;
pub(super) mod settings;
pub(super) mod storage;
#[cfg(hextk_xdg_toplevel)]
pub(super) mod wayland;
use super::{App, NATIVE_TIMEOUT, Result, Window, closed_window};
use hex_toolkit::xfconf::{XfconfChannel, XfconfValue};
use service::{Service, Startup};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

const MAX_STARTUP_ID: usize = 4096;
struct Request {
    expanded: bool,
    toggle: bool,
    startup_id: String,
}

pub fn command(name: Option<&str>, args: impl Iterator<Item = String>) -> Result<()> {
    let opts = cli::Options::parse(name, args)?;
    if opts.help {
        println!("{}", cli::HELP);
        return Ok(());
    }
    if opts.version {
        println!(
            "hex-appfinder {} (xfce4-appfinder 4.20.0 compatibility)",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    let native = wayland_display(&opts);
    let request = Request {
        expanded: !opts.collapsed,
        toggle: opts.toggle,
        startup_id: std::env::var(if native.is_some() {
            "XDG_ACTIVATION_TOKEN"
        } else {
            "DESKTOP_STARTUP_ID"
        })
        .unwrap_or_default(),
    };
    if !opts.quit && request.startup_id.len() > MAX_STARTUP_ID {
        return Err("Startup ID too long".into());
    }
    let Startup::Local(service) = service::start(&opts, &request)? else {
        return Ok(());
    };
    if let Some(display) = native {
        #[cfg(hextk_xdg_toplevel)]
        return wayland::run(opts, request, service, display);
        #[cfg(not(hextk_xdg_toplevel))]
        return Err(format!("{display} requires libhextk-dev 0.5.0-1+hexface6 or later for native application windows").into());
    }
    let host = Host {
        settings: None,
        service,
        initial: (!opts.daemon).then_some(request),
        windows: Vec::new(),
        idle_check: Instant::now(),
    };
    super::run_host(opts.host.into_iter(), Some(host))
}

struct Policy {
    enabled: bool,
    single: bool,
}
impl Policy {
    // Read at decision boundaries so another settings client can change either
    // flag while the service is running. Missing properties default to true.
    fn read(channel: &mut Option<XfconfChannel>) -> Self {
        if channel.is_none() {
            *channel = XfconfChannel::connect_session("xfce4-appfinder").ok();
        }
        let mut enabled = |property: &str| match channel.as_mut().map(|c| c.get(property)) {
            Some(Ok(raw)) => matches!(
                settings::value(property, raw.as_ref())
                    .unwrap_or_else(|| settings::default_for(property)),
                XfconfValue::Bool(true)
            ),
            Some(Err(_)) => {
                *channel = None;
                true
            }
            _ => true,
        };
        Self {
            enabled: enabled("/enable-service"),
            single: enabled("/single-window"),
        }
    }
}

pub(super) struct Host {
    service: Option<Service>,
    settings: Option<XfconfChannel>,
    initial: Option<Request>,
    windows: Vec<Window>,
    idle_check: Instant,
}

impl Host {
    pub(super) fn start(&mut self, app: &Rc<App>) -> Result<()> {
        if let Some(service) = &mut self.service {
            service.verify()?;
            app.start_catalog()?;
        }
        if let Some(initial) = self.initial.take() {
            Self::open(&mut self.windows, &mut self.settings, app, initial)?;
        }
        // Daemons already own App's registry. Defer widget construction to the
        // first open so a hidden daemon can serve either requested mode.
        Ok(())
    }

    fn open(
        windows: &mut Vec<Window>,
        settings: &mut Option<XfconfChannel>,
        app: &Rc<App>,
        request: Request,
    ) -> Result<()> {
        windows.retain(|w| !closed_window(w));
        if let Some(window) = windows.last() {
            let policy = Policy::read(settings);
            if policy.enabled && policy.single {
                if request.toggle && window.widget().is_visible() {
                    window.widget().destroy();
                    windows.pop();
                } else {
                    app.renew_finder(window, &request.startup_id)?;
                    let native = window
                        .native_adapter()
                        .ok_or("Finder window is no longer available")?;
                    app.runtime
                        .context()
                        .wait_future(native.present(), NATIVE_TIMEOUT)??;
                }
                return Ok(());
            }
        }
        if windows.len() >= 32 {
            return Err("Too many application finder windows".into());
        }
        let window = app.finder_window(request.expanded, &request.startup_id)?;
        windows.push(window);
        Ok(())
    }

    pub(super) fn tick(&mut self, app: &Rc<App>) -> Result<bool> {
        let had_windows = !self.windows.is_empty();
        if let Some(service) = &mut self.service {
            if !service.poll(app.display.get_name(), |request| {
                Self::open(&mut self.windows, &mut self.settings, app, request)
            })? {
                return Ok(false);
            }
        }
        self.windows.retain(|w| !closed_window(w));
        app.dialogs.borrow_mut().retain(|w| !closed_window(w));
        if !self.windows.is_empty() {
            return Ok(true);
        }
        if self.service.is_none() {
            return Ok(false);
        }
        if had_windows || Instant::now() >= self.idle_check {
            self.idle_check = Instant::now() + Duration::from_secs(1);
            return Ok(Policy::read(&mut self.settings).enabled);
        }
        Ok(true)
    }
}

pub(crate) fn x11_command(collapsed: bool) -> std::io::Result<std::process::Command> {
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg(if collapsed {
        "--collapsed"
    } else {
        "--applications"
    });
    cmd.env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    Ok(cmd)
}

// Explicit X11 display overrides are also the opt-in XWayland route.
fn wayland_display(opts: &cli::Options) -> Option<String> {
    if opts.host.chunks_exact(2).any(|pair| pair[0] == "--display") {
        return None;
    }
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if session == "wayland"
        || (session != "x11"
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_some())
    {
        Some(format!(
            "wayland:{}",
            std::env::var("WAYLAND_DISPLAY").unwrap_or_default()
        ))
    } else {
        None
    }
}

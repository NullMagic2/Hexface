//! Module: hex_toolkit.apps.display_scaling
//! Purpose: Provide a native session controller for persistent per-connector UI scales.
//! Created: 2026-11-24
//! Architecture: Explicit commands atomically save preferences and publish HexTk RandR metadata.
//! Watch mode reloads and reconciles once per second, including newly connected outputs.

#[path = "settings.rs"]
mod settings;

use hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile;
use hex_toolkit::display_scaling::{
    OutputScaleConfig, OutputScaleInstallation, OutputScaleStartup,
};
use hex_toolkit::scale_policy::ScalePolicyCommand as Policy;
use hex_toolkit::{GdkNativeDisplayManager, MainContext, ScaleFactor};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const NATIVE_TIMEOUT: Duration = Duration::from_secs(10);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);
const PERCENT_DENOMINATOR: u32 = 100;
const HELP: &str = "HexTk display scale controller
  --install                 Install a stable executable and enable login restoration
  --uninstall               Remove installed files; retain preferences and disable login restoration
  --prefix PATH             Install prefix (default: $HOME/.local)
  --applications-dir PATH   Override the desktop launcher directory (default: XDG data directory)
  --settings                Open display scaling settings (default with no actions)
  --enable-autostart        Enable restoration at login
  --disable-autostart       Disable restoration at login
  --autostart-file PATH     Select a login entry instead of the user default
  --policy-status           Report the current owner, configuration and revision (read-only)
  --list                    List active output names and effective scales
  --set OUTPUT PERCENT      Save and apply a scale, for example --set eDP-1 125
  --reset OUTPUT            Save removal of the HexTk override (desktop default)
  --watch                   Own or follow the session scale policy; recover after owner exit
  --autostart               Managed login entry; skip when the session supervises the controller
  --bridge-xfce             Enable shared appearance and compatible GTK/Xfce integer scaling
  --bridge-off              Stop bridge publication; retain current Xfconf choices
  --bridge-status           Report bridge capability for the current active outputs
  --bridge-status-json      Report structured capabilities without writing settings
  --config PATH             Configuration file (default: XDG_CONFIG_HOME/hextk/display-scales.json)
  --display DISPLAY         X11 display (default: DISPLAY)
  --duration SECONDS        Bound watch mode, for testing
  --help                    Show this help
Preferences match connector names. The opt-in bridge requires one selected XSETTINGS publisher. Shared font/cursor
settings work on fractional/mixed layouts; GTK window scaling requires explicit identical integer
scales on every output. GTK fractional/mixed window scaling still needs component adaptation.
Run --watch at session start; --bridge-status is read-only.";

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let mut path = None;
    let mut display_name = None;
    let mut change = None;
    let mut watch = false;
    let mut list = false;
    let mut duration = None;
    let mut settings = false;
    let mut startup_change = None;
    let mut startup_path = None;
    let mut installation_change = None;
    let mut prefix = None;
    let mut applications = None;
    let mut bridge_change = None;
    let mut bridge_status = false;
    let mut bridge_json = false;
    let mut autostart = false;
    let mut policy_status = false;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--autostart" => autostart = true,
            "--policy-status" => policy_status = true,
            "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--config" => {
                path = Some(PathBuf::from(
                    arguments.next().ok_or("--config needs a path")?,
                ))
            }
            "--display" => display_name = Some(arguments.next().ok_or("--display needs a name")?),
            "--duration" => {
                duration = Some(Duration::from_secs(
                    arguments
                        .next()
                        .ok_or("--duration needs seconds")?
                        .parse()?,
                ))
            }
            "--settings" => settings = true,
            "--install" | "--uninstall" => {
                if installation_change.is_some() {
                    return Err("choose one installation action".into());
                }
                installation_change = Some(argument == "--install");
            }
            "--prefix" | "--applications-dir" => {
                let value = absolute(PathBuf::from(
                    arguments
                        .next()
                        .ok_or("installation directory is missing")?,
                ))?;
                if argument == "--prefix" {
                    prefix = Some(value);
                } else {
                    applications = Some(value);
                }
            }
            "--enable-autostart" | "--disable-autostart" => {
                if startup_change.is_some() {
                    return Err("choose one login startup action".into());
                }
                startup_change = Some(argument == "--enable-autostart");
            }
            "--autostart-file" => {
                startup_path = Some(PathBuf::from(
                    arguments.next().ok_or("--autostart-file needs a path")?,
                ))
            }
            "--list" => list = true,
            "--bridge-status" => bridge_status = true,
            "--bridge-status-json" => {
                bridge_status = true;
                bridge_json = true;
            }
            "--bridge-xfce" | "--bridge-off" => {
                if bridge_change.is_some() {
                    return Err("choose one bridge action".into());
                }
                bridge_change = Some(argument == "--bridge-xfce");
            }
            "--watch" => watch = true,
            "--set" | "--reset" => {
                if change.is_some() {
                    return Err("one preference change per invocation is supported".into());
                }
                let name = arguments.next().ok_or("output name is missing")?;
                let preference = if argument == "--set" {
                    let percent = arguments.next().ok_or("--set needs a percentage")?;
                    let percent = percent.strip_suffix('%').unwrap_or(&percent).parse()?;
                    Some(ScaleFactor::new(percent, PERCENT_DENOMINATOR)?)
                } else {
                    None
                };
                change = Some((name, preference));
            }
            _ => return Err(format!("unknown argument {argument}; use --help").into()),
        }
    }
    if autostart && std::env::var_os("HEXTK_POLICY_SUPERVISED").is_some() {
        return Ok(());
    }
    if !list
        && !policy_status
        && !watch
        && change.is_none()
        && startup_change.is_none()
        && installation_change.is_none()
        && bridge_change.is_none()
        && !bridge_status
    {
        settings = true;
    }
    if installation_change.is_some()
        && (settings
            || list
            || watch
            || change.is_some()
            || duration.is_some()
            || bridge_change.is_some()
            || bridge_status
            || policy_status)
    {
        return Err("installation is a separate action".into());
    }
    if installation_change == Some(false) && startup_change.is_some() {
        return Err("uninstall already disables login restoration".into());
    }
    if (prefix.is_some() || applications.is_some() || startup_path.is_some())
        && !settings
        && startup_change.is_none()
        && installation_change.is_none()
    {
        return Err(
            "installation paths require settings, startup or an installation action".into(),
        );
    }
    if duration.is_some() && !watch && !settings {
        return Err("--duration requires --watch or --settings".into());
    }
    if settings
        && (list
            || watch
            || change.is_some()
            || bridge_change.is_some()
            || bridge_status
            || policy_status)
    {
        return Err("--settings is a separate action".into());
    }
    let preferences_path = if settings
        || startup_change.is_some()
        || installation_change.is_some()
        || watch
        || change.is_some()
        || bridge_change.is_some()
        || bridge_status
        || policy_status
    {
        Some(match path {
            Some(path) => absolute(path)?,
            None => OutputScaleConfig::user_path()?,
        })
    } else {
        None
    };
    if settings || startup_change.is_some() || installation_change.is_some() {
        let preferences_path = preferences_path
            .as_ref()
            .ok_or("missing configuration path")?;
        let startup_path = match startup_path {
            Some(path) => absolute(path)?,
            None => OutputScaleStartup::user_entry_path()?,
        };
        let installation = OutputScaleInstallation::for_user(
            prefix.as_deref(),
            applications.as_deref(),
            startup_path,
            preferences_path.clone(),
            display_name.clone(),
        )?;
        if let Some(install) = installation_change {
            if install {
                installation.install(&std::env::current_exe()?, startup_change)?;
                println!("Installed {}", installation.executable_path().display());
                println!(
                    "Settings launcher: {}",
                    installation.application_entry_path().display()
                );
                println!(
                    "Login entry: {}",
                    installation.startup().entry_path().display()
                );
            } else {
                installation.uninstall()?;
                println!(
                    "Removed {}; preferences retained",
                    installation.executable_path().display()
                );
            }
            return Ok(());
        }
        let startup = installation.startup();
        // A development/example invocation may bootstrap the stable executable. Merely opening
        // settings preserves disabled login restoration; explicit enable selects it intentionally.
        if startup_change == Some(true) || (settings && !installation.is_installed()?) {
            let enabled = startup_change.unwrap_or(startup.is_enabled()?);
            installation.install(&std::env::current_exe()?, Some(enabled))?;
        }
        if let Some(enabled) = startup_change {
            startup.set_enabled(enabled)?;
            println!(
                "Login restoration {}: {}",
                if enabled { "enabled" } else { "disabled" },
                startup.entry_path().display()
            );
            if !settings
                && !list
                && !watch
                && change.is_none()
                && bridge_change.is_none()
                && !bridge_status
            {
                return Ok(());
            }
        }
        if settings {
            return run_settings(preferences_path.clone(), startup, display_name, duration);
        }
    }
    let context = MainContext::new();
    let manager = GdkNativeDisplayManager::new();
    let name = display_name
        .or_else(|| std::env::var("DISPLAY").ok())
        .ok_or("DISPLAY is unset")?;
    let display = context.wait_future(
        manager.open_display(
            &name,
            hex_toolkit::toolkit_init::xauthority_cookie(&name),
            NATIVE_TIMEOUT,
        ),
        NATIVE_TIMEOUT,
    )??;
    let path = preferences_path;
    if let Some((name, scale)) = change {
        let path = path.as_ref().ok_or("missing configuration path")?;
        let report = context.wait_future(
            display.desktop_scale_policy(Policy::EditScale {
                path: path.clone(),
                name,
                scale,
            }),
            NATIVE_TIMEOUT,
        )??;
        println!(
            "Saved {}; {}",
            path.display(),
            if report.publisher {
                "applied"
            } else {
                "queued for the session controller"
            }
        );
        if let Some(status) = report.bridge_status {
            println!("{status}");
        }
        if let Some(application) = report.application {
            for name in application.unavailable {
                println!("{name}: saved for reconnect");
            }
        }
    }
    if let Some(enabled) = bridge_change {
        let path = path.as_ref().ok_or("missing configuration path")?;
        let report = context.wait_future(
            display.desktop_scale_policy(Policy::SetBridge {
                path: path.clone(),
                enabled,
            }),
            NATIVE_TIMEOUT,
        )??;
        println!(
            "Saved {}; {}",
            DesktopScaleBridgeProfile::path_for(path).display(),
            report
                .bridge_status
                .as_deref()
                .unwrap_or("queued for the session controller")
        );
    }
    if list || bridge_status {
        context.wait_future(display.refresh_outputs(Default::default()), NATIVE_TIMEOUT)??;
    }
    if bridge_status {
        let path = path.as_ref().ok_or("missing configuration path")?;
        let report =
            hex_toolkit::desktop_scale_bridge::compatibility_status(&context, &display, path)?;
        println!(
            "{}",
            if bridge_json {
                report.value().to_string()
            } else {
                report.message()
            }
        );
    }
    if policy_status {
        let report = context.wait_future(
            display.desktop_scale_policy(Policy::Inspect {
                path: path.as_ref().ok_or("missing configuration path")?.clone(),
            }),
            NATIVE_TIMEOUT,
        )??;
        println!(
            "{}",
            serde_json::json!({"owner":report.owner,"revision":report.revision,"configuration":report.configuration})
        );
    }
    if list {
        for index in 0..display.get_n_monitors() {
            let monitor = display.get_monitor(index).ok_or("monitor disappeared")?;
            let snapshot = monitor.snapshot();
            let scale = snapshot.scale;
            let percent = f64::from(scale.numerator()) * f64::from(PERCENT_DENOMINATOR)
                / f64::from(scale.denominator());
            println!(
                "{}\t{}/{}\t{percent}%",
                snapshot.plug_name,
                scale.numerator(),
                scale.denominator()
            );
        }
    }
    if watch {
        context.wait_future(
            display.desktop_scale_policy(Policy::Inspect {
                path: path.as_ref().ok_or("missing configuration path")?.clone(),
            }),
            NATIVE_TIMEOUT,
        )??;
        let start = Instant::now();
        let mut previous_error = None;
        let mut previous_bridge = None;
        // Reconciling refreshes the outputs, which makes Xorg probe every connector
        // and reread EDID. Only do it when outputs or the preferences change.
        let mut outputs = hex_toolkit::display_modes::OutputWatch::new(&name);
        let stamp = || {
            path.as_ref().map(|path| {
                [path.clone(), DesktopScaleBridgeProfile::path_for(path)]
                    .map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            })
        };
        let mut seen = None;
        loop {
            let now = Some(stamp());
            let changed = seen != now;
            seen = now;
            if !(outputs.due() || changed) {
                if let Ok(Ok(_)) = context.wait_future(display.poll_events(256), NATIVE_TIMEOUT) {
                    while display.pop_queued_event().is_some() {}
                }
                if duration.is_some_and(|duration| start.elapsed() >= duration) {
                    break;
                }
                std::thread::sleep(RECONCILE_INTERVAL);
                continue;
            }
            let result = (|| -> Result<(), Box<dyn std::error::Error>> {
                context.wait_future(display.sync(), NATIVE_TIMEOUT)??;
                let report = context.wait_future(
                    display.desktop_scale_policy(Policy::Reconcile {
                        path: path.as_ref().ok_or("missing configuration path")?.clone(),
                        claim: true,
                    }),
                    NATIVE_TIMEOUT,
                )??;
                let status = report
                    .bridge_status
                    .unwrap_or_else(|| format!("Scale policy: following owner {:?}", report.owner));
                if previous_bridge.as_ref() != Some(&status) {
                    println!("{status}");
                    previous_bridge = Some(status);
                }
                context.wait_future(display.poll_events(256), NATIVE_TIMEOUT)??;
                while display.pop_queued_event().is_some() {}
                Ok(())
            })();
            match result {
                Ok(()) => previous_error = None,
                Err(error) => {
                    if display.worker().is_closed() {
                        return Err(error);
                    }
                    let message = error.to_string();
                    if previous_error.as_ref() != Some(&message) {
                        eprintln!("scale reconciliation: {message}");
                    }
                    previous_error = Some(message);
                }
            }
            if duration.is_some_and(|duration| start.elapsed() >= duration) {
                break;
            }
            std::thread::sleep(RECONCILE_INTERVAL);
        }
        context.wait_future(
            display.desktop_scale_policy(Policy::Release),
            NATIVE_TIMEOUT,
        )??;
    }
    Ok(())
}

fn absolute(path: PathBuf) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn run_settings(
    path: PathBuf,
    startup: OutputScaleStartup,
    display_name: Option<String>,
    duration: Option<Duration>,
) -> Result<(), Box<dyn std::error::Error>> {
    use hex_toolkit::application::ApplicationRuntime;
    use hex_toolkit::toolkit_init::GtkInitialization;
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut arguments = vec!["display_scaling".to_owned()];
    if let Some(name) = display_name {
        arguments.extend(["--display".to_owned(), name]);
    }
    if !runtime
        .context()
        .wait_future(initialization.init_check(&mut arguments), NATIVE_TIMEOUT)?
    {
        return Err("could not initialize the native display".into());
    }
    let display = runtime
        .display_manager()
        .get_default_display()
        .ok_or("no native display")?;
    let dialog = settings::ScalingSettings::new(
        &runtime,
        &display,
        path,
        startup,
        &initialization.style_environment(),
    )?;
    let main_loop = runtime.main_loop();
    let quit = main_loop.clone();
    dialog.window.widget().connect_changed(move |change| {
        if matches!(change, hex_toolkit::widget::WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    dialog.show()?;
    if let Some(error) = dialog.window.take_native_error() {
        return Err(Box::new(error));
    }
    if let Some(duration) = duration {
        let milliseconds = u64::try_from(duration.as_millis())?;
        let quit = main_loop.clone();
        main_loop.timeout_add(milliseconds, move || {
            quit.main_quit();
            false
        })?;
    }
    main_loop.main()?;
    if let Some(error) = dialog.window.widget().take_native_draw_error() {
        return Err(Box::new(error));
    }
    dialog.window.widget().destroy();
    Ok(())
}

use hex_toolkit::scale_policy::DisplayPolicy;

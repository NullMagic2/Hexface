//! Read-only platform inspection. No implicit fallback, plugin loading or session startup.
#[cfg(feature = "native-wayland")]
use hexface::hex_desktop::wayland_session::protocols;
use hextk::x11::{X11AtomName, X11Connection, X11DesktopOperation, X11DesktopResult, X11Display};
#[cfg(feature = "native-wayland")]
use hextk_wayland::Client;
use serde_json::{Value, json};
use std::{env, error::Error, path::Path, process::ExitCode, time::Duration};
mod plugins;
type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TIMEOUT: Duration = Duration::from_secs(3);

fn catalog() -> Result<Value> {
    Ok(serde_json::from_str(include_str!("catalog.json"))?)
}

#[cfg(not(feature = "native-wayland"))]
fn wayland() -> Result<Value> {
    Err("Wayland is unavailable in the X11-only build. Install the Hexface Wayland bundle.".into())
}
#[cfg(feature = "native-wayland")]
fn wayland() -> Result<Value> {
    let mut client = Client::connect_environment(TIMEOUT)?;
    let catalog = catalog()?;
    let globals = client.globals();
    let offered = protocols::versions(&globals);
    let blockers = protocols::blockers(&client);
    let registry = offered
        .iter()
        .map(|(&name, &version)| {
            let reference = &catalog["protocols"][name];
            json!({"interface":name, "advertised":version, "reference":reference,
               "minimum":protocols::REQUIRED.iter().find(|p| p.0==name).map(|p|p.1)})
        })
        .collect::<Vec<_>>();
    let result = json!({"backend":"wayland", "managed_login_ready":blockers.is_empty(),
        "blockers":blockers, "registry":registry, "outputs":client.outputs().len(),
        "fractional_scale":client.fractional_supported(), "workspaces":client.workspaces_supported(),
        "foreign_toplevels":client.toplevels_supported(), "xwayland_required":false});
    client.shutdown();
    Ok(result)
}

fn x11(guest: bool) -> Result<Value> {
    let display = env::var("DISPLAY")?;
    let mut connection = X11Connection::connect(
        X11Display::parse(&display)?,
        hextk::toolkit_init::xauthority_cookie(&display).as_ref(),
        TIMEOUT,
    )?;
    let X11DesktopResult::Extension { present, .. } =
        connection.desktop_operation(X11DesktopOperation::Extension {
            name: X11AtomName::new(b"XWAYLAND".to_vec())?,
        })?
    else {
        return Err("Unexpected X11 extension reply".into());
    };
    if guest != present {
        return Err(if guest {
            "Server does not advertise XWAYLAND"
        } else {
            "XWAYLAND detected. Use the xwayland probe for this guest."
        }
        .into());
    }
    let screen = connection.screen();
    Ok(json!({"backend":if present {"xwayland"} else {"x11"},
        "xwayland_extension":present, "screen_pixels":[screen.width,screen.height],
        "native_wayland":false}))
}

const USAGE: &str =
    "Usage: hexface-platform catalog | plugins [directory] | wayland | x11 | xwayland";
fn run() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mode = args.first().and_then(|s| s.to_str());
    let output = match (mode, args.len()) {
        (Some("--help" | "-h"), 1) => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        (Some("catalog"), 1) => catalog()?,
        (Some("plugins"), 1 | 2) => plugins::scan(
            args.get(1)
                .map(Path::new)
                .unwrap_or(Path::new("/usr/share/xfce4/panel/plugins")),
            &catalog()?,
        )?,
        (Some("wayland"), 1) => wayland()?,
        (Some("x11" | "xwayland"), 1) => x11(mode == Some("xwayland"))?,
        _ => return Err(USAGE.into()),
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(if output["managed_login_ready"] == false {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("hexface-platform: {e}");
        ExitCode::FAILURE
    })
}

#[cfg(feature = "native-wayland")]
#[cfg(test)]
mod tests {
    use super::*;
    use hextk_wayland::Global;
    #[test]
    fn required_versions_match_sources() {
        let data = catalog().unwrap();
        let mut globals = vec![];
        for &(name, version) in protocols::REQUIRED {
            assert!(data["protocols"][name]["version"].as_u64().unwrap() >= u64::from(version));
            globals.push(Global {
                name: globals.len() as u32 + 1,
                interface: name.into(),
                version,
            });
        }
        assert!(protocols::missing(&globals).is_empty());
        for g in 0..globals.len() {
            globals[g].version -= 1;
            assert_eq!(protocols::missing(&globals).len(), 1);
            let mut late = globals[g].clone();
            late.name += 100;
            late.version += 1;
            globals.push(late);
            assert!(protocols::missing(&globals).is_empty());
            globals.pop();
            globals[g].version += 1;
        }
    }
}

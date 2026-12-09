//! Module: hexface.color_policy.cli
//! Purpose: Expose explicit profile validation/import, assignment and policy-owner commands.
//! Created: 2026-12-08
//! Architecture: Edits serialize through the private catalog lock; only the elected native
//! publisher activates them. Read-only queries never claim ownership or publish external ICC data.
use super::*;
use std::time::Duration;
const NATIVE_TIMEOUT: Duration = Duration::from_secs(2);
pub fn command(arguments: impl Iterator<Item = String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = arguments;
    let mut config = None;
    let mut display = None;
    let mut duration = None;
    let mut action = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config = Some(PathBuf::from(
                    args.next().ok_or("Missing color configuration path")?,
                ))
            }
            "--display" => display = Some(args.next().ok_or("Missing color display")?),
            "--duration" => {
                duration = Some(Duration::from_secs(
                    args.next().ok_or("Missing duration")?.parse()?,
                ))
            }
            "--color-policy" | "--color-status" => {
                if action.replace((arg, vec![])).is_some() {
                    return Err("Choose one color action".into());
                }
            }
            "--color-import"
            | "--color-validate"
            | "--color-reset"
            | "--color-renderer"
            | "--color-publication" => {
                let operand = args.next().ok_or("Missing color operand")?;
                if action.replace((arg, vec![operand])).is_some() {
                    return Err("Choose one color action".into());
                }
            }
            "--color-assign"
            | "--color-default"
            | "--color-remove"
            | "--color-enable"
            | "--color-calibration" => {
                let output = args.next().ok_or("Missing output")?;
                let value = args.next().ok_or("Missing profile ID or boolean")?;
                if action.replace((arg, vec![output, value])).is_some() {
                    return Err("Choose one color action".into());
                }
            }
            _ => return Err(format!("Unknown color argument {arg}").into()),
        }
    }
    let (action, operands) = action.ok_or("Missing color action")?;
    if action == "--color-validate" {
        println!(
            "{}",
            ValidatedProfile::load(Path::new(&operands[0]))?.capabilities()
        );
        return Ok(());
    }
    let config = crate::display_scaling::policy_path(
        &config.unwrap_or(crate::display_scaling::OutputScaleConfig::user_path()?),
    )?;
    let store = ColorStore::for_config(&config);
    if action == "--color-import" {
        let source = Path::new(&operands[0]);
        let label = source
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid ICC file name")?;
        let id = store.import(source, label)?;
        println!(
            "{}",
            json!({"profile":id,"catalog_revision":store.load()?.revision,"imported_copy":store.profile_path(id)})
        );
        return Ok(());
    }
    let display = display
        .or_else(|| std::env::var("DISPLAY").ok())
        .ok_or("No X11 display")?;
    if action == "--color-policy" {
        return native::run(&display, &config, duration).map_err(Into::into);
    }
    let mut client = ColorClient::connect(&display, "color-command")?;
    if action == "--color-status" {
        client.refresh()?;
        let presentation = client
            .presentation()
            .unwrap_or_else(|e| json!({"state":"invalid-receipt","error":e.to_string()}));
        let participants = client
            .participants()
            .unwrap_or_else(|e| json!({"error":e.to_string()}));
        println!(
            "{}",
            json!({"participants":participants,"version":VERSION,"catalog":store.load()?.value(),"active":client.current.as_ref().map(|s|s.summary()),"presentation":presentation,"scope":"Native final ICC composition and separate explicitly owned CRTC calibration; external ICC metadata targets working sRGB; application awareness is unknown"})
        );
        return Ok(());
    }
    if client
        .configuration()?
        .as_deref()
        .is_some_and(|p| p != config.to_string_lossy())
    {
        return Err(
            "Another configuration owns the native color policy; no assignment changed".into(),
        );
    }
    if action == "--color-publication" {
        let enabled = match operands[0].as_str() {
            "true" => true,
            "false" => false,
            _ => return Err("Publication requires true or false".into()),
        };
        store.edit(|c| {
            c.external_metadata = enabled;
            Ok(())
        })?;
        println!(
            "{}",
            json!({"saved_revision":store.load()?.revision,"external_metadata":enabled})
        );
        return Ok(());
    }
    if action == "--color-renderer" {
        let renderer = FinalBackend::parse(&operands[0])?;
        store.edit(|catalog| {
            catalog.renderer = renderer;
            Ok(())
        })?;
        println!(
            "{}",
            json!({"saved_revision":store.load()?.revision,"renderer":renderer.name()})
        );
        return Ok(());
    }
    let mut x = sdk_connect(&display)?;
    let mut randr = crate::display_modes::Randr::connect(&display)?;
    let outputs = native::discover(&mut x, &mut randr)?;
    let profile = if matches!(
        action.as_str(),
        "--color-enable" | "--color-reset" | "--color-calibration"
    ) {
        None
    } else {
        Some(operands[1].parse::<u32>()?)
    };
    let device = store.edit(|catalog| {
        if let Some(id) = profile {
            let record = catalog
                .profiles
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| invalid("Unknown imported profile"))?;
            if action != "--color-remove" {
                store.load_profile(record)?;
            }
        }
        let device = catalog.device_for_edit(&outputs, &operands[0])?;
        match action.as_str() {
            "--color-assign" => catalog.assign(device, profile.unwrap(), false)?,
            "--color-default" => catalog.assign(device, profile.unwrap(), true)?,
            "--color-remove" => catalog.remove_assignment(device, profile.unwrap())?,
            "--color-reset" => catalog.reset(device)?,
            "--color-calibration" => {
                catalog
                    .devices
                    .iter_mut()
                    .find(|d| d.id == device)
                    .unwrap()
                    .calibration = CalibrationMode::parse(&operands[1])?;
            }
            "--color-enable" => {
                let enabled = match operands[1].as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(invalid("Color enable requires true or false")),
                };
                catalog
                    .devices
                    .iter_mut()
                    .find(|d| d.id == device)
                    .unwrap()
                    .enabled = enabled;
            }
            _ => return Err(invalid("Unknown color mutation")),
        }
        Ok(device)
    })?;
    let catalog = store.load()?;
    println!(
        "{}",
        json!({"device":device,"saved_revision":catalog.revision,"publication":"Saved; the elected native color-policy owner reconciles this catalog. Use --color-status to observe activation."})
    );
    Ok(())
}
fn sdk_connect(display: &str) -> io::Result<crate::x11::X11Connection> {
    crate::x11::X11Connection::connect(
        crate::x11::X11Display::parse(display).map_err(io::Error::other)?,
        crate::toolkit_init::xauthority_cookie(display).as_ref(),
        NATIVE_TIMEOUT,
    )
    .map_err(io::Error::other)
}

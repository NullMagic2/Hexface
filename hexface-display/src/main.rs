//! Apply connector-specific scale ratios on the selected X screen.
use hexface_display::{publish::Publisher, scale::OutputScaleConfig};
use hextk::ScaleFactor;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut cfg = OutputScaleConfig::default();
    match args.as_slice() {
        [] => (),
        [flag, file] if flag == "--apply" => {
            cfg = OutputScaleConfig::load(std::path::Path::new(file))?
        }
        [flag, name, value] if flag == "--set" => {
            let scale = if value == "auto" {
                None
            } else {
                let (n, d) = value
                    .split_once('/')
                    .ok_or("Use an exact ratio such as 5/4")?;
                let ratio = ScaleFactor::new(n.parse()?, d.parse()?)?;
                Some(ratio)
            };
            cfg.set(name, scale)?;
        }
        _ => return Err("Usage: hexface-display [--set CONNECTOR N/D|auto | --apply FILE]".into()),
    }
    let mut native = Publisher::connect(&std::env::var("DISPLAY")?)?;
    if !args.is_empty() {
        let report = native.apply(&cfg)?;
        if !report.unavailable.is_empty() {
            return Err(format!("Disconnected outputs: {:?}", report.unavailable).into());
        }
    }
    for o in native.outputs()? {
        println!(
            "{} {}/{}",
            o.name,
            o.scale.numerator(),
            o.scale.denominator()
        );
    }
    Ok(())
}

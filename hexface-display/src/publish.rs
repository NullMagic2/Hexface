//! Publish overrides through the owning RandR connection and verify readback.
use super::scale::{OutputScaleApplication, OutputScaleApplicationReport, OutputScaleConfig};
use hextk::{
    ScaleFactor,
    x11::{
        X11Connection, X11Display,
        outputs::{X11Output, X11OutputOptions, X11OutputScaleSource},
    },
};
use std::{io, time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub struct Publisher(X11Connection, usize);
impl Publisher {
    pub fn connect(display: &str) -> Result<Self> {
        Ok(Self(
            X11Connection::connect(
                X11Display::parse(display)?,
                hextk::toolkit_init::xauthority_cookie(display).as_ref(),
                Duration::from_secs(3),
            )?,
            usize::from(X11Display::parse(display)?.screen),
        ))
    }
    pub fn screen_count(&self) -> usize {
        self.0.setup().screens.len()
    }
    pub fn outputs(&mut self) -> Result<Vec<X11Output>> {
        let snapshot = self.0.discover_outputs(&X11OutputOptions::default())?;
        if !snapshot.stable_topology {
            return Err(io::Error::other("Output list changed during discovery").into());
        }
        Ok(snapshot.outputs)
    }
    fn write(&mut self, o: &X11Output, value: Option<ScaleFactor>) -> Result<()> {
        if let Some(v) = value {
            self.0.set_output_scale(o.id, v)?;
        } else {
            self.0.clear_output_scale(o.id)?;
        }
        self.0.synchronize()?;
        Ok(())
    }
    pub fn apply(&mut self, config: &OutputScaleConfig) -> Result<OutputScaleApplicationReport> {
        let before = self.outputs()?;
        let mut report = OutputScaleApplicationReport::default();
        let mut changes = Vec::new();
        for (name, preference) in config.preferences() {
            if preference.is_some_and(|s| {
                !(0.5..=4.).contains(&(f64::from(s.numerator()) / f64::from(s.denominator())))
            }) {
                return Err(format!("Scale for {name} must be between 50% and 400%").into());
            }
            let Some(output) = before.iter().find(|o| o.name == name) else {
                report.unavailable.push(name.to_owned());
                continue;
            };
            let changed = override_of(output) != preference;
            if changed {
                changes.push((output, preference));
            }
            report.outputs.push(OutputScaleApplication {
                screen: self.1,
                name: name.into(),
                preference,
                changed,
            });
        }
        if changes.is_empty() {
            return Ok(report);
        }
        let mut attempted = 0;
        let result = (|| -> Result<()> {
            for &(o, v) in &changes {
                attempted += 1;
                self.write(o, v)?;
            }
            let after = self.outputs()?;
            for &(o, v) in &changes {
                if !after
                    .iter()
                    .any(|p| p.name == o.name && p.id == o.id && override_of(p) == v)
                {
                    return Err(format!("Scale readback changed for {}", o.name).into());
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            let current = self.outputs().unwrap_or_default();
            for &(o, v) in changes[..attempted].iter().rev() {
                if current
                    .iter()
                    .any(|p| p.name == o.name && p.id == o.id && override_of(p) == v)
                {
                    self.write(o, override_of(o))?;
                }
            }
            return Err(e);
        }
        Ok(report)
    }
}
fn override_of(o: &X11Output) -> Option<ScaleFactor> {
    (o.scale_source == X11OutputScaleSource::NativeProperty).then_some(o.scale)
}

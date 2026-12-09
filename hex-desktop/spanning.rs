//! Module: hexface.hex_desktop.spanning
//! Purpose: Select a stable source controller and qualify one physical desktop canvas.
//! Created: 2026-12-09
//! Architecture: Initial source enumeration chooses the controller. Its native identity survives
//! reordering; removal elects the first remaining source monitor. Mirror representatives keep
//! independent viewport crops and SDK-owned final output encoding; scales never alter the union.
use super::{Result, monitors::Monitor};
use crate::geometry::PixelRect;
#[derive(Default)]
pub struct Controller {
    key: Option<String>,
}
impl Controller {
    pub fn update(&mut self, outputs: &[Monitor]) -> Result<()> {
        super::monitors::representatives(outputs)?;
        if !outputs.iter().any(|m| Some(&m.key) == self.key.as_ref()) {
            self.key = outputs
                .iter()
                .min_by(|a, b| a.index.cmp(&b.index).then(a.key.cmp(&b.key)))
                .map(|m| m.key.clone());
        }
        Ok(())
    }
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    pub fn output<'a>(&self, outputs: &'a [Monitor]) -> Option<&'a str> {
        outputs
            .iter()
            .find(|m| Some(&m.key) == self.key.as_ref())
            .map(|m| m.snapshot.plug_name.as_str())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub bounds: PixelRect,
}
impl Canvas {
    pub fn from_outputs(outputs: &[Monitor]) -> Result<Option<Self>> {
        if outputs.is_empty() {
            return Ok(None);
        }
        super::monitors::representatives(outputs)?;
        let left = outputs
            .iter()
            .map(|m| m.snapshot.native_bounds.x())
            .min()
            .unwrap();
        let top = outputs
            .iter()
            .map(|m| m.snapshot.native_bounds.y())
            .min()
            .unwrap();
        let right = outputs
            .iter()
            .map(|m| m.snapshot.native_bounds.right())
            .max()
            .unwrap();
        let bottom = outputs
            .iter()
            .map(|m| m.snapshot.native_bounds.bottom())
            .max()
            .unwrap();
        let w = u32::try_from(right.checked_sub(left).ok_or("Desktop union overflow")?)?;
        let h = u32::try_from(bottom.checked_sub(top).ok_or("Desktop union overflow")?)?;
        super::backdrop::dimensions(w, h)?;
        Ok(Some(Self {
            bounds: PixelRect::new(left, top, w, h)?,
        }))
    }
    pub fn crop(self, output: PixelRect) -> Result<[u32; 2]> {
        if output.x() < self.bounds.x()
            || output.y() < self.bounds.y()
            || output.right() > self.bounds.right()
            || output.bottom() > self.bounds.bottom()
        {
            return Err("Wallpaper viewport lies outside the desktop union".into());
        }
        Ok([
            u32::try_from(output.x() - self.bounds.x())?,
            u32::try_from(output.y() - self.bounds.y())?,
        ])
    }
}

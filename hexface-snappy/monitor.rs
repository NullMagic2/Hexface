//! Module: hexface.snappy.monitor
//! Purpose: Take the picture of the monitor in use and say what the display can do there.
//! Created: 2026-12-22
//! Architecture: The monitor in use has the pointer on X11 and the focused workspace on
//! Wayland, which does not tell programs where the pointer is.
use super::files::Result;
use crate::{
    capture::{Output, Picture, Screen},
    desktop_shell,
};

const USUAL_RATE: u32 = 60;
const RATES: [u32; 2] = [24, 240];

/// The monitor in use and what it showed, without and with the pointer.
pub struct Shot {
    pub output: Output,
    /// Its place among all monitors from left to right, then top to bottom.
    pub index: usize,
    pub picture: Picture,
    pub with_pointer: Picture,
    pub wayland: bool,
}

impl Shot {
    pub fn take() -> Result<Self> {
        let mut screen = Screen::connect()?;
        let mut outputs = screen.outputs()?;
        let focused = match screen.pointer()? {
            Some([x, y]) => outputs.iter().position(|o| o.logical.contains(x, y)),
            None => desktop_shell::focused_output()
                .and_then(|name| outputs.iter().position(|o| o.name == name)),
        };
        let index = focused.unwrap_or(0);
        let output = outputs.remove(index);
        let (name, wayland) = (output.name.clone(), screen.is_wayland());
        let [picture, with_pointer] = std::thread::scope(|scope| {
            let pointed = scope.spawn(|| Screen::connect()?.picture(&name, true));
            let plain = screen.picture(&name, false);
            let pointed = pointed
                .join()
                .unwrap_or_else(|_| Err("Capture failed".into()));
            [plain, pointed]
        });
        Ok(Self {
            picture: picture?,
            with_pointer: with_pointer?,
            output,
            index,
            wayland,
        })
    }

    pub fn size(&self) -> [i32; 2] {
        [self.picture.width as i32, self.picture.height as i32]
    }

    pub fn rate(&self) -> u32 {
        rate(&self.output)
    }
}

/// Frames per second for a recording: as many as the monitor shows.
pub fn rate(output: &Output) -> u32 {
    match output.refresh {
        0 => USUAL_RATE,
        rate => rate.clamp(RATES[0], RATES[1]),
    }
}

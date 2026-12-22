//! Read-only keyboard geometry shared with the desktop. No lock state or input
//! channel is shared. Each caller opens its own display keymap.
pub use super::layout::{ALT, CAPS, LEVEL3, ROW_WIDTH, SHIFT};
use super::{Action, keyboard, layout};
use std::io;

pub fn icon(name: &str, active: bool) -> Option<&'static [u8]> {
    macro_rules! shape {
        ($color:literal, $path:literal) => {
            concat!(
                r#"<svg viewBox="0 0 24 24" fill="none" stroke=""#,
                $color,
                r#"" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d=""#,
                $path,
                r#""/></svg>"#
            )
            .as_bytes()
        };
    }
    macro_rules! symbol {
        ($path:literal) => {
            if active {
                shape!("#ffffff", $path)
            } else {
                shape!("#282039", $path)
            }
        };
    }
    Some(match name {
        "Shift" => symbol!("M3 13L12 4L21 13H16V20H8V13Z"),
        "Tab" => symbol!("M3 12H16M10 6L16 12L10 18M20 5V19"),
        "Backspace" => symbol!("M2 12L8 5H22V19H8ZM12 9L18 15M18 9L12 15"),
        _ => return None,
    })
}

pub struct Key {
    pub width: u32,
    pub code: Option<u8>,
    pub name: &'static str,
    pub modifier: usize,
    pub shifted: bool,
    symbols: Option<layout::Levels>,
}
impl Key {
    pub fn label(&self, layer: usize) -> String {
        match self.symbols {
            Some(levels) => keyboard::legend(levels[layer & 15]),
            None => self.name.into(),
        }
    }
}
fn build_rows(map: &mut keyboard::Keyboard, group: u8) -> Vec<Vec<Key>> {
    let keys = map.keys(0, 0, 0, group.into());
    keys.rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|key| {
                    let (position, name, modifier, symbols, shifted) = match key.face {
                        layout::Face::Control(action, label) => {
                            let (pos, bit) = match action {
                                Action::Back => ("BKSP", 0),
                                Action::Tab => ("TAB", 0),
                                Action::Submit => ("RTRN", 0),
                                Action::Shift => ("LFSH", SHIFT),
                                Action::Caps => ("CAPS", CAPS),
                                Action::AltGr => ("RALT", LEVEL3),
                                Action::Ctrl => ("LCTL", 16),
                                Action::Alt => ("LALT", ALT),
                                _ => return None,
                            };
                            (pos, label, bit, None, false)
                        }
                        layout::Face::Character(i, levels) => {
                            (layout::POSITIONS[i], "", 0, Some(levels), false)
                        }
                        layout::Face::Shortcut(pair) => {
                            let i = row.iter().find_map(|k| match k.face {
                                layout::Face::Character(i, levels)
                                    if levels[1] == pair[0] && levels[0] == pair[1] =>
                                {
                                    Some(i)
                                }
                                _ => None,
                            })?;
                            (
                                layout::POSITIONS[i],
                                "",
                                0,
                                Some(std::array::from_fn(|i| pair[i & SHIFT])),
                                true,
                            )
                        }
                    };
                    Some(Key {
                        width: key.width,
                        code: map.code(position),
                        name,
                        modifier,
                        symbols,
                        shifted,
                    })
                })
                .collect()
        })
        .collect()
}

pub fn rows(display: &str, group: u8) -> io::Result<Vec<Vec<Key>>> {
    let display = std::ffi::CString::new(display)?;
    let mut map = keyboard::Keyboard::from_display(Some(&display))?;
    Ok(build_rows(&mut map, group))
}

pub fn rows_from_xkb(keymap: &[u8], group: u8) -> io::Result<Vec<Vec<Key>>> {
    let mut map = keyboard::Keyboard::from_wayland(keymap)?;
    Ok(build_rows(&mut map, group))
}

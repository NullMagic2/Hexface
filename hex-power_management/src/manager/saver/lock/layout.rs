//! Keyway's typing block in quarter-key units. The lock worker resolves the
//! actual XKB positions locally and never forwards typed keys to the desktop.
use super::{Action, keyboard::caption};
use std::rc::Rc;

pub const SHIFT: usize = 1;
pub const LEVEL3: usize = 2;
pub const CAPS: usize = 4;
pub const ALT: usize = 8;
pub const ROW_WIDTH: u32 = 60;
pub type Levels = [u32; 16];

#[derive(Clone, PartialEq, Default)]
pub struct Keys {
    pub rows: Rc<[Vec<Key>; 5]>,
    pub held: usize,
}

#[derive(Clone, PartialEq)]
pub struct Key {
    pub width: u32,
    pub face: Face,
}

#[derive(Clone, PartialEq)]
pub enum Face {
    Control(Action, &'static str),
    Character(usize, Levels),
    Shortcut([u32; 2]),
}

impl Face {
    pub fn symbol(&self, layer: usize) -> Option<u32> {
        match self {
            Self::Character(_, levels) => Some(levels[layer]),
            // Keep the companion useful when Shift already shows the accent.
            Self::Shortcut(pair) => Some(pair[layer & SHIFT]),
            Self::Control(..) => None,
        }
    }
}

fn control(width: u32, action: Action, label: &'static str) -> Key {
    Key {
        width,
        face: Face::Control(action, label),
    }
}

// Reserve positions even when a layer has no symbol. Keyway makes a shifted
// dead accent or the matching bracket available beside its source key when
// space permits. Only the wider controls and these shortcuts can shrink.
fn fit(row: &mut Vec<Key>) {
    while row.len() > (ROW_WIDTH / 4) as usize {
        let Some(i) = row
            .iter()
            .rposition(|k| matches!(k.face, Face::Shortcut(_)))
        else {
            break;
        };
        row.remove(i);
    }
    let mut extra = row
        .iter()
        .map(|k| k.width)
        .sum::<u32>()
        .saturating_sub(ROW_WIDTH);
    for key in row.iter_mut().rev() {
        let take = extra.min(key.width - 4);
        key.width -= take;
        extra -= take;
    }
    debug_assert_eq!(row.iter().map(|k| k.width).sum::<u32>(), ROW_WIDTH);
}

pub const POSITIONS: [&str; 51] = [
    "TLDE", "AE01", "AE02", "AE03", "AE04", "AE05", "AE06", "AE07", "AE08", "AE09", "AE10", "AE11",
    "AE12", "AD01", "AD02", "AD03", "AD04", "AD05", "AD06", "AD07", "AD08", "AD09", "AD10", "AD11",
    "AD12", "BKSL", "AC01", "AC02", "AC03", "AC04", "AC05", "AC06", "AC07", "AC08", "AC09", "AC10",
    "AC11", "AB01", "AB02", "AB03", "AB04", "AB05", "AB06", "AB07", "AB08", "AB09", "AB10", "LSGT",
    "AB11", "AE13", "SPCE",
];

pub fn build(chars: &[Levels; POSITIONS.len()], level3: bool) -> [Vec<Key>; 5] {
    let mut rows: [Vec<Key>; 5] = Default::default();
    let ordinary = &chars[..47];
    let unique = |extra: &Levels| {
        extra[..2]
            .iter()
            .any(|s| caption(*s).is_some() && !ordinary.iter().any(|k| k[..2].contains(s)))
    };
    let iso = unique(&chars[47]);
    let abnt = unique(&chars[48]);
    let yen = chars[49][..2].iter().any(|s| caption(*s).is_some());
    let drawn = ordinary.iter().chain(
        chars[47..]
            .iter()
            .zip([iso, abnt, yen])
            .filter_map(|(k, show)| show.then_some(k)),
    );
    let plain: Vec<_> = drawn.filter_map(|k| caption(k[0])).collect();
    let mut added = Vec::new();
    let mut add = |row: &mut Vec<Key>, i: usize, width| {
        let levels = chars[i];
        row.push(Key {
            width,
            face: Face::Character(i, levels),
        });
        let sym = levels[SHIFT];
        let Some(ch) = caption(sym) else { return };
        let pair = ["()", "[]", "{}", "<>", "«»", "‹›"]
            .iter()
            .any(|p| p.contains(ch) && p.chars().any(|other| plain.contains(&other)));
        if (super::keyboard::dead(sym) || pair) && !plain.contains(&ch) && !added.contains(&ch) {
            row.push(Key {
                width: 4,
                face: Face::Shortcut([sym, levels[0]]),
            });
            added.push(ch);
        }
    };
    for i in 0..13 {
        add(&mut rows[0], i, 4);
    }
    if yen {
        add(&mut rows[0], 49, 4);
    }
    rows[0].push(control(8, Action::Back, "Backspace"));
    rows[1].push(control(6, Action::Tab, "Tab"));
    for i in 13..26 {
        add(&mut rows[1], i, if i == 25 { 6 } else { 4 });
    }
    rows[2].push(control(7, Action::Caps, "Caps"));
    for i in 26..37 {
        add(&mut rows[2], i, 4);
    }
    rows[2].push(control(9, Action::Submit, "Enter"));
    rows[3].push(control(if iso { 5 } else { 9 }, Action::Shift, "Shift"));
    if iso {
        add(&mut rows[3], 47, 4);
    }
    for i in 37..47 {
        add(&mut rows[3], i, 4);
    }
    if abnt {
        add(&mut rows[3], 48, 4);
    }
    rows[3].push(control(if abnt { 7 } else { 11 }, Action::Shift, "Shift"));
    // Keep the bottom row local to the prompt. No desktop or menu shortcuts.
    rows[4] = vec![
        control(8, Action::Ctrl, "Ctrl"),
        control(7, Action::Alt, "Alt"),
        Key {
            width: 30,
            face: Face::Character(50, chars[50]),
        },
        if level3 {
            control(7, Action::AltGr, "AltGr")
        } else {
            control(7, Action::Alt, "Alt")
        },
        control(8, Action::Ctrl, "Ctrl"),
    ];
    for row in &mut rows {
        fit(row);
    }
    rows
}

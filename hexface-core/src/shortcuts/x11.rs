//! Module: hexface_core.shortcuts.x11
//! Purpose: Resolve accelerators to exact current core key/modifier tuples.
//! Created: 2026-12-08
//! Architecture: WM and command shortcuts share installed-SDK parsing and map snapshots.
//! Semantic modifier roles reject ambiguous slots; physical ModN stays explicit. Shift levels
//! and lock variants are derived before callers acquire only their own exact passive grants.
use hextk::accelerator::*;
use hextk::x11::drag_grab::X11DragKey;
use hextk::x11_keyboard::{X11CoreKeymap, X11CoreModifierMap, X11CoreModifierSlot as Slot};
use std::io;
const CORE_MASK: u16 = u8::MAX as u16;
const CORE_LEVEL_COLUMNS: usize = 4;
const LEVELS_PER_GROUP: usize = 2;
const SHIFT: u16 = ACCEL_SHIFT as u16;
const LOCKS: [u32; 4] = [0xffe5, 0xffe6, 0xff7f, 0xff14];
const ALT: [u32; 4] = [0xffe9, 0xffea, 0xffe7, 0xffe8];
const CONTROL: [u32; 2] = [0xffe3, 0xffe4];
const SUPER: [u32; 2] = [0xffeb, 0xffec];
const HYPER: [u32; 2] = [0xffed, 0xffee];
const SLOTS: [Slot; 8] = [
    Slot::Shift,
    Slot::Lock,
    Slot::Control,
    Slot::Mod1,
    Slot::Mod2,
    Slot::Mod3,
    Slot::Mod4,
    Slot::Mod5,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedShortcut {
    pub keys: Vec<X11DragKey>,
    pub modifiers: u16,
    pub locks: u16,
}

fn symbols(keys: &X11CoreKeymap, map: &X11CoreModifierMap, slot: Slot) -> Vec<u32> {
    map.slot(slot)
        .iter()
        .filter(|c| **c != 0)
        .flat_map(|c| keys.row(*c).unwrap_or_default().iter().copied())
        .filter(|s| *s != 0)
        .collect()
}

fn role(
    keys: &X11CoreKeymap,
    map: &X11CoreModifierMap,
    allowed: &[u32],
    control: bool,
) -> io::Result<u16> {
    let candidates = SLOTS
        .into_iter()
        .filter(|s| !matches!(s, Slot::Shift | Slot::Lock) && (control || *s != Slot::Control))
        .filter(|slot| {
            let symbols = map
                .slot(*slot)
                .iter()
                .filter(|code| **code != 0)
                .filter_map(|code| keys.row(*code).ok().and_then(|row| row.first()).copied())
                .filter(|symbol| *symbol != 0)
                .collect::<Vec<_>>();
            !symbols.is_empty() && symbols.iter().all(|s| allowed.contains(s))
        })
        .collect::<Vec<_>>();
    if candidates.len() != 1 {
        return Err(io::Error::other(
            "Missing or ambiguous accelerator modifier role",
        ));
    }
    Ok(candidates[0].mask())
}

pub fn resolve(
    text: &str,
    keys: &X11CoreKeymap,
    map: &X11CoreModifierMap,
) -> io::Result<ResolvedShortcut> {
    let key = AcceleratorPolicy::default()
        .parse(text)
        .map_err(|_| io::Error::other("Invalid accelerator"))?;
    if key.modifiers & !(u32::from(CORE_MASK) | ACCEL_SUPER | ACCEL_HYPER | ACCEL_META) != 0 {
        return Err(io::Error::other("Unsupported accelerator modifier"));
    }
    let mut mask = (key.modifiers & u32::from(CORE_MASK)) as u16;
    let mut semantic = 0;
    let mut remaining = text;
    while remaining.starts_with('<') {
        let end = remaining
            .find('>')
            .ok_or_else(|| io::Error::other("Invalid accelerator tag"))?;
        match remaining[1..end].to_ascii_lowercase().as_str() {
            "alt" => {
                mask &= !(ACCEL_ALT as u16);
                semantic |= role(keys, map, &ALT, false)?;
            }
            "control" | "ctrl" | "ctl" | "primary" => {
                mask &= !(ACCEL_CONTROL as u16);
                semantic |= role(keys, map, &CONTROL, true)?;
            }
            _ => (),
        }
        remaining = &remaining[end + 1..];
    }
    mask |= semantic;
    for (flag, allowed) in [
        (ACCEL_SUPER, SUPER.as_slice()),
        (ACCEL_HYPER, HYPER.as_slice()),
        (ACCEL_META, ALT.as_slice()),
    ] {
        if key.modifiers & flag != 0 {
            mask |= role(keys, map, allowed, false)?;
        }
    }
    let locks = SLOTS
        .into_iter()
        .filter(|s| !matches!(s, Slot::Shift | Slot::Control))
        .filter(|s| {
            let symbols = symbols(keys, map, *s);
            !symbols.is_empty() && symbols.iter().all(|s| LOCKS.contains(s))
        })
        .fold(0, |mask, s| mask | s.mask());
    if mask & locks != 0 {
        return Err(io::Error::other(
            "Accelerator uses an ignored lock modifier",
        ));
    }
    let query = keys.query();
    let mut resolved = Vec::new();
    for code in u16::from(query.first_keycode())
        ..u16::from(query.first_keycode()) + u16::from(query.keycode_count())
    {
        let code = code as u8;
        let row = keys.row(code).unwrap_or_default();
        let row = &row[..row.len().min(CORE_LEVEL_COLUMNS)];
        let unshifted = row
            .iter()
            .step_by(LEVELS_PER_GROUP)
            .any(|s| *s == key.keyval);
        let shifted = row
            .iter()
            .skip(1)
            .step_by(LEVELS_PER_GROUP)
            .any(|s| *s == key.keyval);
        if !unshifted && !shifted {
            continue;
        }
        for variant in (0..=CORE_MASK).filter(|v| v & !locks == 0) {
            let native = X11DragKey {
                keycode: code,
                modifiers: mask | variant | if unshifted { 0 } else { SHIFT },
            };
            if !resolved.contains(&native) {
                resolved.push(native);
            }
        }
    }
    if resolved.is_empty() {
        return Err(io::Error::other(
            "Accelerator key is absent from the native map",
        ));
    }
    Ok(ResolvedShortcut {
        keys: resolved,
        modifiers: mask,
        locks,
    })
}

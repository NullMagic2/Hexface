//! Decode physical input using the compositor's current keymap or the X
//! server's core keyboard. No text is accepted from IPC or synthetic X events.
use super::*;
use std::ffi::{CStr, c_char, c_void};
type Ptr = *mut c_void;
#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_context_new(flags: u32) -> Ptr;
    fn xkb_context_unref(c: Ptr);
    fn xkb_keymap_new_from_string(c: Ptr, data: *const c_char, format: u32, flags: u32) -> Ptr;
    fn xkb_keymap_unref(k: Ptr);
    fn xkb_keymap_num_layouts(k: Ptr) -> u32;
    fn xkb_keymap_layout_get_name(k: Ptr, index: u32) -> *const c_char;
    fn xkb_keymap_key_by_name(k: Ptr, name: *const c_char) -> u32;
    fn xkb_keymap_mod_get_index(k: Ptr, name: *const c_char) -> u32;
    fn xkb_state_new(k: Ptr) -> Ptr;
    fn xkb_state_unref(s: Ptr);
    fn xkb_state_update_mask(
        s: Ptr,
        down: u32,
        latched: u32,
        locked: u32,
        dep: u32,
        lat: u32,
        group: u32,
    ) -> u32;
    fn xkb_state_key_get_one_sym(s: Ptr, key: u32) -> u32;
    fn xkb_state_key_get_utf32(s: Ptr, key: u32) -> u32;
    fn xkb_state_led_name_is_active(s: Ptr, name: *const c_char) -> i32;
}
#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect(display: *const c_char, screen: *mut i32) -> Ptr;
    fn xcb_get_setup(conn: Ptr) -> *const u8;
    fn xcb_connection_has_error(conn: Ptr) -> i32;
    fn xcb_disconnect(conn: Ptr);
}
#[link(
    name = "libxkbcommon-x11.so.0",
    kind = "dylib",
    modifiers = "+verbatim"
)]
unsafe extern "C" {
    fn xkb_x11_setup_xkb_extension(
        conn: Ptr,
        major: u16,
        minor: u16,
        flags: u32,
        maj: *mut u16,
        min: *mut u16,
        event: *mut u8,
        error: *mut u8,
    ) -> i32;
    fn xkb_x11_get_core_keyboard_device_id(conn: Ptr) -> i32;
    fn xkb_x11_keymap_new_from_device(context: Ptr, conn: Ptr, id: i32, flags: u32) -> Ptr;
}

pub(super) struct Keyboard {
    keymap: Ptr,
    state: Ptr,
    pub layouts: Vec<String>,
    masks: [u32; 4],
    local_group: Option<u32>,
    cache: Option<((u32, u32), layout::Keys)>,
}
impl Drop for Keyboard {
    fn drop(&mut self) {
        unsafe {
            xkb_state_unref(self.state);
            xkb_keymap_unref(self.keymap)
        }
    }
}
impl Keyboard {
    fn load(create: impl FnOnce(Ptr) -> Ptr) -> io::Result<Self> {
        // No user keymap search paths or environment overrides.
        unsafe {
            let ctx = xkb_context_new(3);
            if ctx.is_null() {
                return Err(other("XKB context"));
            }
            let keymap = create(ctx);
            xkb_context_unref(ctx);
            if keymap.is_null() {
                return Err(other("missing keyboard map"));
            }
            let state = xkb_state_new(keymap);
            if state.is_null() {
                xkb_keymap_unref(keymap);
                return Err(other("XKB state"));
            }
            let layouts = (0..xkb_keymap_num_layouts(keymap).min(4))
                .map(|group| {
                    let ptr = xkb_keymap_layout_get_name(keymap, group);
                    if !ptr.is_null() {
                        let name = display_text(&CStr::from_ptr(ptr).to_string_lossy());
                        if !name.is_empty() {
                            return name;
                        }
                    }
                    format!("Layout {}", group + 1)
                })
                .collect();
            Ok(Self {
                keymap,
                state,
                layouts,
                masks: [0; 4],
                local_group: None,
                cache: None,
            })
        }
    }
    pub fn from_wayland(data: &[u8]) -> io::Result<Self> {
        let map = CStr::from_bytes_with_nul(data).map_err(other)?;
        Self::load(|ctx| unsafe { xkb_keymap_new_from_string(ctx, map.as_ptr(), 1, 0) })
    }
    pub fn from_x() -> io::Result<Self> {
        Self::from_display(None)
    }
    pub(super) fn from_display(display: Option<&CStr>) -> io::Result<Self> {
        use std::ptr::null_mut;
        Self::load(|ctx| unsafe {
            let conn = xcb_connect(display.map_or(std::ptr::null(), CStr::as_ptr), null_mut());
            if conn.is_null() {
                return null_mut();
            }
            // The X11 setup header stores roots_len at byte 28. RandR monitors
            // share a root, but separate X screens need independent covers.
            let setup = xcb_get_setup(conn);
            let map = if xcb_connection_has_error(conn) == 0
                && !setup.is_null()
                && *setup.add(28) == 1
                && xkb_x11_setup_xkb_extension(
                    conn,
                    1,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) != 0
            {
                let id = xkb_x11_get_core_keyboard_device_id(conn);
                if id < 0 {
                    null_mut()
                } else {
                    xkb_x11_keymap_new_from_device(ctx, conn, id, 0)
                }
            } else {
                null_mut()
            };
            xcb_disconnect(conn);
            map
        })
    }
    // Select only in this worker. A change from the display server takes precedence.
    pub fn select(&mut self, index: usize) -> Option<Event> {
        self.layouts.get(index)?;
        self.local_group = Some(index as u32);
        let [down, latched, locked, group] = self.masks;
        Some(self.modifiers(down, latched, locked, group))
    }
    pub fn modifiers(&mut self, down: u32, latched: u32, locked: u32, group: u32) -> Event {
        if self.masks[3] != group {
            self.local_group = None;
        }
        self.masks = [down, latched, locked, group];
        let group = self.local_group.unwrap_or(group);
        unsafe {
            xkb_state_update_mask(self.state, down, latched, locked, 0, 0, group);
            let caps = xkb_state_led_name_is_active(self.state, c"Caps Lock".as_ptr()) > 0;
            let layout = self
                .layouts
                .get(group as usize)
                .cloned()
                .unwrap_or_default();
            Event::Modifiers(caps, layout, self.keys(down, latched, locked, group))
        }
    }
    pub fn key(&self, key: u32) -> Event {
        let sym = unsafe { xkb_state_key_get_one_sym(self.state, key) };
        match sym {
            _ if dead(sym) || sym == 0xff20 => Event::Symbol(sym),
            0xff0d | 0xff8d => Event::Submit,
            0xff08 => Event::Back,
            0xff1b => Event::Cancel,
            0xff09 => Event::Next,
            0xfe20 => Event::Previous,
            0xff50..=0xff54 if (self.masks[0] | self.masks[1]) & 1 != 0 => {
                let (x, y) = [(0, 0), (-1, 0), (0, -1), (1, 0), (0, 1)][(sym - 0xff50) as usize];
                Event::Nudge(x, y)
            }
            0xff51 => Event::Move(-1, 0),
            0xff52 => Event::Move(0, -1),
            0xff53 => Event::Move(1, 0),
            0xff54 => Event::Move(0, 1),
            0xffc1 => Event::Layouts,
            0xffbf => Event::Keyboard,
            0xffc3 => Event::Switch,
            0xffc5 => Event::Logout,
            _ => char::from_u32(unsafe { xkb_state_key_get_utf32(self.state, key) })
                .filter(|c| !c.is_control())
                .map_or(Event::Wake, Event::Text),
        }
    }
}

// The same XKB keysyms drive physical and virtual composition. Read the
// system Compose table directly, without evaluating a user's Compose file.
#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_compose_table_new_from_buffer(
        c: Ptr,
        buf: *const u8,
        len: usize,
        locale: *const c_char,
        format: u32,
        flags: u32,
    ) -> Ptr;
    fn xkb_compose_table_unref(t: Ptr);
    fn xkb_compose_state_new(t: Ptr, flags: u32) -> Ptr;
    fn xkb_compose_state_unref(s: Ptr);
    fn xkb_compose_state_feed(s: Ptr, key: u32) -> u32;
    fn xkb_compose_state_reset(s: Ptr);
    fn xkb_compose_state_get_status(s: Ptr) -> u32;
    fn xkb_compose_state_get_utf8(s: Ptr, buffer: *mut c_char, size: usize) -> i32;
    fn xkb_keysym_to_utf32(sym: u32) -> u32;
    fn xkb_utf32_to_keysym(c: u32) -> u32;
}
pub(super) struct Compose(Ptr);
impl Default for Compose {
    fn default() -> Self {
        let Ok(data) = std::fs::read("/usr/share/X11/locale/en_US.UTF-8/Compose") else {
            return Self(std::ptr::null_mut());
        };
        // SAFETY: the parser copies this immutable buffer. The state holds
        // its own reference to the table until it is released.
        unsafe {
            let ctx = xkb_context_new(3);
            if ctx.is_null() {
                return Self(ctx);
            }
            let t = xkb_compose_table_new_from_buffer(
                ctx,
                data.as_ptr(),
                data.len(),
                c"en_US.UTF-8".as_ptr(),
                1,
                0,
            );
            xkb_context_unref(ctx);
            if t.is_null() {
                return Self(t);
            }
            let st = xkb_compose_state_new(t, 0);
            xkb_compose_table_unref(t);
            Self(st)
        }
    }
}
impl Drop for Compose {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { xkb_compose_state_unref(self.0) }
        }
    }
}
impl Compose {
    pub fn clear(&mut self) {
        if !self.0.is_null() {
            unsafe { xkb_compose_state_reset(self.0) }
        }
    }
    pub fn pending(&self) -> bool {
        !self.0.is_null() && unsafe { xkb_compose_state_get_status(self.0) } == 1
    }
    pub fn character(&mut self, c: char, output: &mut auth::Secret) {
        self.feed(unsafe { xkb_utf32_to_keysym(c as u32) }, output)
    }
    pub fn feed(&mut self, sym: u32, output: &mut auth::Secret) {
        unsafe {
            if !self.0.is_null() {
                xkb_compose_state_feed(self.0, sym);
                match xkb_compose_state_get_status(self.0) {
                    1 => return,
                    2 => {
                        // Some accents produce a base letter and combining mark,
                        // with no single corresponding keysym.
                        let mut bytes = [0u8; 64];
                        let n = xkb_compose_state_get_utf8(
                            self.0,
                            bytes.as_mut_ptr().cast(),
                            bytes.len(),
                        ) as usize;
                        if n < bytes.len() {
                            if let Ok(text) = std::str::from_utf8(&bytes[..n]) {
                                text.chars().for_each(|ch| output.push(ch));
                            }
                        }
                        auth::wipe(&mut bytes);
                        self.clear();
                        return;
                    }
                    3 => self.clear(),
                    _ => (),
                }
            }
            if let Some(ch) = char::from_u32(xkb_keysym_to_utf32(sym)) {
                output.push(ch)
            }
        }
    }
}
pub(super) fn dead(sym: u32) -> bool {
    matches!(sym, 0xfe50..=0xfe6f | 0xfe80..=0xfe8d | 0xfe90..=0xfe93)
}
pub(super) fn caption(sym: u32) -> Option<char> {
    // Spacing forms when available, combining forms on a dotted circle otherwise.
    match sym {
        0xfe50..=0xfe5f => "`´^~¯˘˙¨˚˝ˇ¸˛ͺ゛゜".chars().nth((sym - 0xfe50) as usize),
        0xfe60..=0xfe6f => Some(
            [
                '\u{323}', '\u{309}', '\u{31b}', '\u{335}', '\u{313}', '\u{314}', '\u{30f}',
                '\u{325}', '\u{331}', '\u{32d}', '\u{330}', '\u{32e}', '\u{324}', '\u{311}',
                '\u{326}', '¤',
            ][(sym - 0xfe60) as usize],
        ),
        0xfe80..=0xfe8d => "aAeEiIoOuUəƏαء".chars().nth((sym - 0xfe80) as usize),
        0xfe90..=0xfe93 => Some(['_', '\u{30d}', '\u{329}', '\u{338}'][(sym - 0xfe90) as usize]),
        _ => char::from_u32(unsafe { xkb_keysym_to_utf32(sym) }).filter(|c| !c.is_control()),
    }
}
pub(super) fn legend(sym: u32) -> String {
    match caption(sym) {
        None => String::new(),
        Some(' ') => "Space".into(),
        Some('\u{a0}') => "NBSP".into(),
        Some('\u{202f}') => "NNBSP".into(),
        Some('\u{200c}') => "ZWNJ".into(),
        Some('\u{200d}') => "ZWJ".into(),
        Some(ch @ '\u{300}'..='\u{36f}') => format!("◌{ch}"),
        Some(ch) => ch.to_string(),
    }
}
impl Keyboard {
    pub(super) fn code(&self, name: &str) -> Option<u8> {
        let name = std::ffi::CString::new(name).ok()?;
        u8::try_from(unsafe { xkb_keymap_key_by_name(self.keymap, name.as_ptr()) }).ok()
    }
    pub(super) fn keys(&mut self, down: u32, latched: u32, locked: u32, group: u32) -> layout::Keys {
        use layout::{Keys, POSITIONS, build};
        let mask = |name: &CStr| {
            let i = unsafe { xkb_keymap_mod_get_index(self.keymap, name.as_ptr()) };
            1u32.checked_shl(i).unwrap_or(0)
        };
        let mods = [mask(c"Shift"), mask(c"Mod5"), mask(c"Lock"), mask(c"Mod1")];
        let mut held = 0;
        for (bit, m) in mods.iter().enumerate() {
            if (down | latched | locked) & m != 0 {
                held |= 1 << bit;
            }
        }
        let base = (down | latched | locked) & !mods.iter().fold(0, |sum, m| sum | m);
        let cached = self.cache.get_or_insert_default();
        if cached.0 != (group, base) || cached.1.rows[0].is_empty() {
            // Resolve named positions once per keymap/group. Never change the
            // physical key state when the user selects an on-screen modifier.
            let codes = POSITIONS.map(|name| {
                let name = std::ffi::CString::new(name).unwrap();
                unsafe { xkb_keymap_key_by_name(self.keymap, name.as_ptr()) }
            });
            let mut chars = [[0; 16]; POSITIONS.len()];
            let mut level3 = false;
            unsafe {
                let temp = xkb_state_new(self.keymap);
                if temp.is_null() {
                    return Default::default();
                }
                let ralt = xkb_keymap_key_by_name(self.keymap, c"RALT".as_ptr());
                for layer in 0..16 {
                    let mut depressed = base;
                    for (bit, m) in mods.iter().enumerate() {
                        if layer & (1 << bit) != 0 {
                            depressed |= m;
                        }
                    }
                    xkb_state_update_mask(
                        temp,
                        depressed & !mods[2],
                        0,
                        depressed & mods[2],
                        0,
                        0,
                        group,
                    );
                    if layer == 0 {
                        level3 = matches!(xkb_state_key_get_one_sym(temp, ralt), 0xfe03 | 0xff7e);
                    }
                    for (levels, code) in chars.iter_mut().zip(codes) {
                        if code != u32::MAX {
                            levels[layer] = xkb_state_key_get_one_sym(temp, code);
                        }
                    }
                }
                xkb_state_unref(temp);
            }
            level3 |= chars.iter().any(|c| c[..2] != c[2..4]);
            *cached = (
                (group, base),
                Keys {
                    rows: build(&chars, level3).into(),
                    held: 0,
                },
            );
        }
        Keys {
            held,
            rows: cached.1.rows.clone(),
        }
    }
}

#[cfg(test)]
pub(super) fn fixture() -> io::Result<Keyboard> {
    named_fixture("us,br", "")
}
#[cfg(test)]
pub(super) fn named_fixture(layout: &str, variant: &str) -> io::Result<Keyboard> {
    let layout = std::ffi::CString::new(layout).unwrap();
    let variant = std::ffi::CString::new(variant).unwrap();
    #[repr(C)]
    struct Names {
        rules: *const c_char,
        model: *const c_char,
        layout: *const c_char,
        variant: *const c_char,
        options: *const c_char,
    }
    unsafe extern "C" {
        fn xkb_keymap_new_from_names(ctx: Ptr, names: *const Names, flags: u32) -> Ptr;
    }
    Keyboard::load(|_| unsafe {
        let ctx = xkb_context_new(2);
        if ctx.is_null() {
            return ctx;
        }
        let names = Names {
            rules: c"evdev".as_ptr(),
            model: c"abnt2".as_ptr(),
            layout: layout.as_ptr(),
            variant: variant.as_ptr(),
            options: std::ptr::null(),
        };
        let map = xkb_keymap_new_from_names(ctx, &names, 0);
        xkb_context_unref(ctx);
        map
    })
}
#[test]
fn regional_keys_and_composition() -> io::Result<()> {
    let mut keyboard = fixture()?;
    for (group, expected) in [(0, ';'), (1, 'ç')] {
        let Event::Modifiers(_, _, keys) = keyboard.modifiers(0, 0, 0, group) else {
            unreachable!()
        };
        let has = |keys: &layout::Keys, row: usize, ch: char| {
            keys.rows[row]
                .iter()
                .any(|key| key.face.symbol(keys.held).and_then(caption) == Some(ch))
        };
        assert!(has(&keys, 2, expected));
        assert!(matches!(keyboard.key(47),Event::Text(c) if c==expected));
        let Event::Modifiers(caps, _, locked) = keyboard.modifiers(0, 0, 2, group) else {
            unreachable!()
        };
        assert!(caps && has(&locked, 2, 'A'));
    }
    assert!(keyboard.select(0).is_some());
    keyboard.modifiers(0, 0, 0, 1);
    assert!(matches!(keyboard.key(47), Event::Text(';')));
    assert!(keyboard.select(4).is_none());
    keyboard.modifiers(0, 0, 0, 0);
    keyboard.modifiers(0, 0, 0, 1);
    assert!(matches!(keyboard.key(47), Event::Text('ç')));
    let mut compose = Compose::default();
    let mut output = auth::Secret::default();
    compose.feed(0xfe51, &mut output);
    assert!(compose.pending() && output.count() == 0);
    compose.character('e', &mut output);
    compose.feed(0xfe51, &mut output);
    compose.clear();
    compose.character('e', &mut output);
    compose.feed(0xfe51, &mut output);
    compose.character('j', &mut output);
    assert_eq!(output.visible_text(), "éej\u{301}");
    Ok(())
}

// Keyway's installed catalog is presentation data only. Only the current
// keymap determines what is selectable, even when the catalog is absent.
pub(super) fn keyway_labels() -> Option<BTreeMap<String, String>> {
    let data = std::fs::read("/usr/share/keyway/layout_labels.json").ok()?;
    let labels: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let rules = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.lst").ok()?;
    let mut section = "";
    let mut codes = BTreeMap::new();
    for line in rules.lines().map(str::trim) {
        if let Some(title) = line.strip_prefix("! ") {
            section = title;
            continue;
        }
        let Some((key, value)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let (id, name) = match section {
            "layout" => (key.to_owned(), value.trim()),
            "variant" => {
                let Some((layout, name)) = value.trim().split_once(':') else {
                    continue;
                };
                (format!("{layout}+{key}"), name.trim())
            }
            _ => continue,
        };
        if let Some(code) = labels["layouts"][&id]["code"].as_str() {
            codes
                .entry(name.to_owned())
                .or_insert_with(|| display_text(code));
        }
    }
    Some(codes)
}

#[test]
#[ignore = "walk the locally installed XKB catalog"]
fn installed_layouts() -> io::Result<()> {
    let mut failures = vec![];
    let mut checked = 0;
    let mut key_count = 0;
    let rules = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.lst")?;
    let mut section = "";
    for line in rules.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix("! ") {
            section = s;
            continue;
        }
        let Some((name, desc)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let (id, variant) = match section {
            "layout" => (name, ""),
            "variant" => (desc.split_once(':').unwrap().0.trim(), name),
            _ => continue,
        };
        // This entry invites a user definition. No keymap ships for it.
        if id == "custom" && !std::path::Path::new("/usr/share/X11/xkb/symbols/custom").exists() {
            continue;
        }
        let Ok(mut map) = named_fixture(id, variant) else {
            failures.push(format!("{id}({variant})"));
            continue;
        };
        let Event::Modifiers(_, _, keys) = map.modifiers(0, 0, 0, 0) else {
            unreachable!()
        };
        assert!(
            keys.rows
                .iter()
                .all(|row| row.iter().map(|key| key.width).sum::<u32>() == layout::ROW_WIDTH)
        );
        let mut previous = 0;
        for (i, mask) in [0, 1, 128, 129, 2, 3, 130, 131].into_iter().enumerate() {
            let Event::Modifiers(_, _, held) = map.modifiers(mask & !2, 0, mask & 2, 0) else {
                unreachable!()
            };
            assert_eq!(held.held, i);
            assert!(std::rc::Rc::ptr_eq(&keys.rows, &held.rows));
            let mut count = 0;
            for row in held.rows.iter() {
                for key in row {
                    if let layout::Face::Character(position, _) = &key.face {
                        count += 1;
                        let name = std::ffi::CString::new(layout::POSITIONS[*position]).unwrap();
                        let code = unsafe { xkb_keymap_key_by_name(map.keymap, name.as_ptr()) };
                        let expected = unsafe { xkb_state_key_get_one_sym(map.state, code) };
                        assert_eq!(
                            key.face.symbol(held.held),
                            Some(expected),
                            "{id}({variant}) {name:?} state {i}"
                        );
                    }
                }
            }
            if i != 0 {
                assert_eq!(previous, count);
            }
            previous = count;
            key_count += count;
        }
        checked += 1;
    }
    println!(
        "Checked {checked} XKB maps and {key_count} key positions across eight states. Unavailable maps {failures:?}"
    );
    assert!(checked > 0 && failures.is_empty());
    Ok(())
}

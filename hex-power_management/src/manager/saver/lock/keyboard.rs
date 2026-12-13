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
    fn xkb_keymap_layout_get_name(k: Ptr, index: u32) -> *const c_char;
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
            Ok(Self { keymap, state })
        }
    }
    pub fn from_wayland(data: &[u8]) -> io::Result<Self> {
        let map = CStr::from_bytes_with_nul(data).map_err(other)?;
        Self::load(|ctx| unsafe { xkb_keymap_new_from_string(ctx, map.as_ptr(), 1, 0) })
    }
    pub fn from_x() -> io::Result<Self> {
        use std::ptr::null_mut;
        Self::load(|ctx| unsafe {
            let conn = xcb_connect(std::ptr::null(), null_mut());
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
    pub fn modifiers(&mut self, down: u32, latched: u32, locked: u32, group: u32) -> Event {
        unsafe {
            xkb_state_update_mask(self.state, down, latched, locked, 0, 0, group);
            let caps = xkb_state_led_name_is_active(self.state, c"Caps Lock".as_ptr()) > 0;
            let name = xkb_keymap_layout_get_name(self.keymap, group);
            let layout = if name.is_null() {
                String::new()
            } else {
                CStr::from_ptr(name)
                    .to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(38)
                    .collect()
            };
            Event::Modifiers(caps, layout, self.keys(down, latched, locked, group))
        }
    }
    pub fn key(&self, key: u32) -> Event {
        let sym = unsafe { xkb_state_key_get_one_sym(self.state, key) };
        match sym {
            0xfe50..=0xfe6f | 0xff20 => Event::Symbol(sym),
            0xff0d | 0xff8d => Event::Submit,
            0xff08 => Event::Back,
            0xff1b => Event::Cancel,
            0xff09 | 0xfe20 => Event::Next,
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
    fn xkb_compose_state_get_one_sym(s: Ptr) -> u32;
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
    pub fn character(&mut self, c: char) -> Option<char> {
        self.feed(unsafe { xkb_utf32_to_keysym(c as u32) })
    }
    pub fn feed(&mut self, mut sym: u32) -> Option<char> {
        unsafe {
            if !self.0.is_null() {
                xkb_compose_state_feed(self.0, sym);
                match xkb_compose_state_get_status(self.0) {
                    1 => return None,
                    2 => {
                        sym = xkb_compose_state_get_one_sym(self.0);
                        self.clear()
                    }
                    3 => self.clear(),
                    _ => (),
                }
            }
            char::from_u32(xkb_keysym_to_utf32(sym)).filter(|c| !c.is_control())
        }
    }
}
pub(super) type Keys = Vec<(u32, u32, [u32; 4])>;
pub(super) fn caption(sym: u32) -> Option<char> {
    match sym {
        0xfe50 => Some('`'),
        0xfe51 => Some('´'),
        0xfe52 => Some('^'),
        0xfe53 => Some('~'),
        0xfe57 => Some('¨'),
        0xfe5b => Some('¸'),
        0xfe50..=0xfe6f => Some('◌'),
        _ => char::from_u32(unsafe { xkb_keysym_to_utf32(sym) }).filter(|c| !c.is_control()),
    }
}
impl Keyboard {
    fn keys(&self, down: u32, latched: u32, locked: u32, group: u32) -> Keys {
        // PC keyboard rows in XKB keycodes, including ISO and ABNT2.
        let mut result = Vec::new();
        for (row, codes) in [
            (0, vec![49, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21]),
            (1, (24..=35).collect()),
            (2, vec![38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 51]),
            (3, vec![94, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 97]),
        ] {
            for (col, code) in codes.into_iter().enumerate() {
                result.push((row, col as u32, [code; 4]))
            }
        }
        // Shift and Mod5 (ISO Level3) use core XKB modifier bits.
        unsafe {
            for (idx, mask) in [0, 1, 128, 129].into_iter().enumerate() {
                xkb_state_update_mask(self.state, down | mask, latched, locked, 0, 0, group);
                for (_, _, syms) in &mut result {
                    syms[idx] = xkb_state_key_get_one_sym(self.state, syms[idx])
                }
            }
            xkb_state_update_mask(self.state, down, latched, locked, 0, 0, group);
        }
        result
    }
}

#[test]
fn regional_keys_and_composition() -> io::Result<()> {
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
    let mut keyboard = Keyboard::load(|_| unsafe {
        let ctx = xkb_context_new(2);
        if ctx.is_null() {
            return ctx;
        }
        let names = Names {
            rules: c"evdev".as_ptr(),
            model: c"abnt2".as_ptr(),
            layout: c"us,br".as_ptr(),
            variant: std::ptr::null(),
            options: std::ptr::null(),
        };
        let map = xkb_keymap_new_from_names(ctx, &names, 0);
        xkb_context_unref(ctx);
        map
    })?;
    for (group, expected) in [(0, ';'), (1, 'ç')] {
        let Event::Modifiers(_, _, keys) = keyboard.modifiers(0, 0, 0, group) else {
            unreachable!()
        };
        let (_, _, syms) = keys
            .iter()
            .find(|(row, col, _)| (*row, *col) == (2, 9))
            .unwrap();
        assert_eq!(caption(syms[0]), Some(expected));
        assert!(matches!(keyboard.key(47),Event::Text(c) if c==expected));
        let (_, _, a) = keys
            .iter()
            .find(|(row, col, _)| (*row, *col) == (2, 0))
            .unwrap();
        assert_eq!(caption(a[1]), Some('A'));
        let Event::Modifiers(caps, _, locked) = keyboard.modifiers(0, 0, 2, group) else {
            unreachable!()
        };
        assert!(caps);
        assert_eq!(
            caption(
                locked
                    .iter()
                    .find(|(r, c, _)| (*r, *c) == (2, 0))
                    .unwrap()
                    .2[0]
            ),
            Some('A')
        );
    }
    let mut compose = Compose::default();
    assert_eq!(compose.feed(0xfe51), None);
    assert_eq!(compose.character('e'), Some('é'));
    compose.feed(0xfe51);
    compose.clear();
    assert_eq!(compose.character('e'), Some('e'));
    Ok(())
}

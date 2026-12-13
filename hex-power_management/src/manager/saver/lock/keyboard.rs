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
            Event::Modifiers(caps, layout)
        }
    }
    pub fn key(&self, key: u32) -> Event {
        let sym = unsafe { xkb_state_key_get_one_sym(self.state, key) };
        match sym {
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

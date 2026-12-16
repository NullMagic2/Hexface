//! Independent client for passive shortcut conflicts on the fixture's X server.
use hexface::x11::drag_grab::X11DragKey;
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::{
        ErrorKind,
        xproto::{ConnectionExt, GrabMode},
    },
    rust_connection::RustConnection,
};
pub struct Keys(RustConnection, u32);

impl Keys {
    pub fn new(display: &str) -> Self {
        let (client, screen) = x11rb::connect(Some(display)).unwrap();
        let root = client.setup().roots[screen].root;
        Self(client, root)
    }
    pub fn grab(&self, key: X11DragKey) -> bool {
        match self
            .0
            .grab_key(
                false,
                self.1,
                key.modifiers.into(),
                key.keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .unwrap()
            .check()
        {
            Ok(()) => true,
            Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Access => false,
            Err(error) => panic!("GrabKey failed {error}"),
        }
    }
    pub fn release(&self, key: X11DragKey) {
        self.0
            .ungrab_key(key.keycode, self.1, key.modifiers.into())
            .unwrap()
            .check()
            .unwrap();
    }
}

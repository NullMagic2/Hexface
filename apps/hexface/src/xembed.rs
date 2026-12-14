//! XEmbed sockets for the panel and plugs for settings. A dedicated client
//! owns the socket and the save set. Foreign icons survive socket teardown.
use hextk::{
    BoxOrientation, GdkNativeDisplay, WidgetBox, WidgetObject, Window, widget::WidgetState,
    window_group::WindowEnvironment,
};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};
use x11rb::{
    connection::Connection, protocol::xproto::*, rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Embedded {
    conn: RustConnection,
    host: u32,
    icon: u32,
}
impl Drop for Embedded {
    fn drop(&mut self) {
        // Closing the connection reparents the save-set members to their nearest
        // surviving ancestor before destroying this client's socket.
        let _ = self.conn.flush();
    }
}
#[derive(Clone)]
pub struct Socket(Rc<Slot>);
struct Slot {
    root: WidgetBox,
    native: RefCell<Option<Embedded>>,
    removed: RefCell<Option<Box<dyn Fn(u32) -> bool>>>,
}
impl WidgetObject for Socket {
    fn widget_state(&self) -> WidgetState {
        self.widget()
    }
}
impl Socket {
    pub fn new() -> Self {
        Self(Rc::new(Slot {
            root: WidgetBox::new(BoxOrientation::Horizontal, 0),
            native: Default::default(),
            removed: Default::default(),
        }))
    }
    pub fn widget(&self) -> WidgetState {
        self.0.root.widget()
    }
    pub fn connect_plug_removed(&self, _after: bool, f: impl Fn(u32) -> bool + 'static) {
        self.0.removed.replace(Some(Box::new(f)));
    }
    pub fn get_plug_window(&self) -> Option<u32> {
        let slot = self.0.native.borrow();
        let e = slot.as_ref()?;
        let child = e.icon;
        if e.conn
            .query_tree(child)
            .ok()
            .and_then(|v| v.reply().ok())
            .is_some_and(|t| t.parent == e.host)
        {
            return Some(child);
        }
        drop(slot);
        self.0.native.take();
        if let Some(f) = &*self.0.removed.borrow() {
            f(child);
        }
        None
    }
    pub fn get_id(&self) -> Result<u32> {
        Ok(self
            .0
            .native
            .borrow()
            .as_ref()
            .ok_or("Socket not mapped")?
            .host)
    }
    pub fn add_id(&self, icon: u32) -> Result<()> {
        let widget = self.widget();
        let top = widget.get_toplevel()?;
        let parent = top.get_window().ok_or("Tray host has no window")?;
        let (c, _) = x11rb::connect(Some(parent.get_display().name()))?;
        let xid = parent.native_window().id();
        if icon == 0 || icon == xid || icon == c.query_tree(icon)?.reply()?.root {
            return Err("Invalid tray window".into());
        }
        let host = c.generate_id()?;
        let (x, y) = widget
            .translate_coordinates(&top, 0, 0)?
            .ok_or("Tray detached")?;
        let a = widget.allocation();
        let scale = parent.get_scale_factor();
        let rect = scale.snap_rect(hextk::PixelRect::new(
            x.into(),
            y.into(),
            a.width.max(1) as u32,
            a.height.max(1) as u32,
        )?)?;
        c.create_window(
            0,
            host,
            xid,
            rect.x().try_into()?,
            rect.y().try_into()?,
            rect.width().try_into()?,
            rect.height().try_into()?,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &Default::default(),
        )?
        .check()?;
        c.change_save_set(SetMode::INSERT, icon)?.check()?;
        c.reparent_window(icon, host, 0, 0)?.check()?;
        c.configure_window(
            icon,
            &ConfigureWindowAux::new()
                .width(rect.width())
                .height(rect.height()),
        )?
        .check()?;
        let atom = c.intern_atom(false, b"_XEMBED")?.reply()?.atom;
        c.send_event(
            false,
            icon,
            EventMask::NO_EVENT,
            ClientMessageEvent::new(32, icon, atom, [0, 0, 0, host, 0]),
        )?
        .check()?;
        c.map_window(icon)?.check()?;
        c.map_window(host)?.check()?;
        c.flush()?;
        self.0.native.replace(Some(Embedded {
            conn: c,
            host,
            icon,
        }));
        let weak = Rc::downgrade(&self.0);
        widget.connect_size_allocate(move |_| {
            let Some(s) = weak.upgrade() else { return };
            let slot = s.native.borrow();
            let Some(e) = slot.as_ref().filter(|e| e.host == host) else {
                return;
            };
            let w = s.root.widget();
            let Ok(top) = w.get_toplevel() else { return };
            let Ok(Some((x, y))) = w.translate_coordinates(&top, 0, 0) else {
                return;
            };
            let a = w.allocation();
            let Ok(rect) = hextk::PixelRect::new(
                x.into(),
                y.into(),
                a.width.max(1) as u32,
                a.height.max(1) as u32,
            ) else {
                return;
            };
            let Ok(rect) = scale.snap_rect(rect) else {
                return;
            };
            let size = ConfigureWindowAux::new()
                .width(rect.width())
                .height(rect.height());
            let _ = e.conn.configure_window(e.icon, &size);
            let _ = e
                .conn
                .configure_window(e.host, &size.x(rect.x() as i32).y(rect.y() as i32));
            let _ = e.conn.flush();
        })?;
        Ok(())
    }
}
#[derive(Clone)]
pub struct Plug {
    window: Window,
    conn: Rc<RustConnection>,
    socket: u32,
    id: Rc<Cell<Option<u32>>>,
}
impl Plug {
    pub fn new_for_display(
        env: &WindowEnvironment,
        display: &GdkNativeDisplay,
        socket: u32,
    ) -> Result<Self> {
        let (c, _) = x11rb::connect(Some(display.get_name()))?;
        if c.query_tree(socket)?.reply()?.root == socket {
            return Err("Invalid settings socket".into());
        }
        let window = Window::with_environment(env)?;
        window
            .widget()
            .bind_native_screen(Some(&display.get_default_screen()))?;
        Ok(Self {
            window,
            conn: Rc::new(c),
            socket,
            id: Default::default(),
        })
    }
    pub fn widget(&self) -> WidgetState {
        self.window.widget()
    }
    pub fn window(&self) -> Window {
        self.window.clone()
    }
    pub fn get_embedded(&self) -> bool {
        self.conn
            .get_geometry(self.socket)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some()
    }
    pub fn get_id(&self) -> Result<u32> {
        if let Some(id) = self.id.get() {
            return Ok(id);
        }
        let id = self
            .widget()
            .get_window()
            .ok_or("Settings window unavailable")?
            .native_window()
            .id();
        let atom = self.conn.intern_atom(false, b"_XEMBED_INFO")?.reply()?.atom;
        self.conn
            .change_property32(PropMode::REPLACE, id, atom, atom, &[0, 1])?
            .check()?;
        self.conn.reparent_window(id, self.socket, 0, 0)?.check()?;
        self.conn.map_window(id)?.check()?;
        self.id.set(Some(id));
        Ok(id)
    }
    pub fn take_failure(&self) -> Option<io::Error> {
        self.id.get().and_then(|id| {
            (!self
                .conn
                .query_tree(id)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.parent == self.socket))
            .then(|| io::Error::other("Settings socket detached"))
        })
    }
}

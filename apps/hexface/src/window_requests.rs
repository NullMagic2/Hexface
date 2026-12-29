//! Module: hexface.window_requests
//! Purpose: Ask the Wayland session to change a window in a way Sway has no command for.
//! Created: 2026-12-22
//! Architecture: The session listens on a private datagram socket (wayland_windows.rs) named in
//! the environment of everything it starts. A request is a verb and the parts of a window's
//! name, separated by zero bytes. Outside that session nothing is sent.
use std::{io, os::unix::net::UnixDatagram, path::Path};

pub const SOCKET: &str = "HEXFACE_WINDOW_SOCKET";

pub fn request_text(fields: &[&str]) -> String {
    fields.join("\0")
}

/// Sends a request without waiting for it to be carried out.
pub fn send(socket: &Path, fields: &[&str]) -> io::Result<()> {
    let sender = UnixDatagram::unbound()?;
    sender.set_nonblocking(true)?;
    sender
        .send_to(request_text(fields).as_bytes(), socket)
        .map(drop)
}

/// The taskbar's request to maximize or restore one of Sway's windows.
pub fn toggle_maximized(window: u32) -> io::Result<()> {
    ask("toggle", window)
}

/// The taskbar's request to minimize one of Sway's windows.
pub fn minimize(window: u32) -> io::Result<()> {
    ask("minimize", window)
}

fn ask(verb: &str, window: u32) -> io::Result<()> {
    let socket = std::env::var_os(SOCKET).ok_or(io::ErrorKind::NotFound)?;
    send(Path::new(&socket), &[verb, "con", &window.to_string()])
}

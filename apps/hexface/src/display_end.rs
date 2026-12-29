//! Module: hexface.display_end
//! Purpose: End a program together with the desktop that shows its windows.
//! Created: 2026-12-23
//! Architecture: A graphics driver can wait without end for a compositor that is gone, and taking
//! windows apart on a lost display can crash or hang. So a thread of its own watches the display
//! over a connection of its own. Work that must be saved holds the end back.
#![allow(unsafe_code)]
use crate::{application::ApplicationRuntime, gdk_desktop::GdkNativeDisplay};
use std::{
    io::{ErrorKind, Read},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Once,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use x11rb::connection::Connection;

/// Enough to store settings, and hardly noticed when the user logs in again.
const GRACE: Duration = Duration::from_secs(1);
/// The longest time that unfinished work keeps a program without a display.
const LIMIT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(200);
const FAILURE: i32 = 1;

static HOLDS: AtomicUsize = AtomicUsize::new(0);
static ENDING: Once = Once::new();

unsafe extern "C" {
    fn _exit(status: i32) -> !;
}

/// Lets work finish after the display is lost, for as long as this value lives.
pub struct Hold(());

impl Hold {
    pub fn new() -> Self {
        HOLDS.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Default for Hold {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Ends this program once the display that it opened is lost.
pub fn follow_default(runtime: &ApplicationRuntime) {
    if let Some(display) = runtime.display_manager().get_default_display() {
        follow(&display);
    }
}

/// Ends this program once the display is lost.
pub fn follow(display: &GdkNativeDisplay) {
    display.connect_closed(|_| end_soon());
    let (name, wayland) = (display.get_name().to_owned(), display.is_wayland());
    thread::spawn(move || {
        let watched = if wayland {
            connect(&name).map(wait)
        } else {
            wait_x11(&name)
        };
        if watched.is_some() {
            end_soon();
        }
    });
}

/// Ends this program once its work is saved, without taking apart what the lost display showed.
pub fn leave() -> ! {
    let since = Instant::now();
    while HOLDS.load(Ordering::SeqCst) > 0 && since.elapsed() < LIMIT {
        thread::sleep(POLL);
    }
    // SAFETY: the function takes a plain number and does not return.
    unsafe { _exit(FAILURE) }
}

fn connect(name: &str) -> Option<UnixStream> {
    let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    UnixStream::connect(folder.join(name)).ok()
}

/// A compositor sends nothing to a client that asks for nothing, so reading ends with it.
fn wait(mut connection: UnixStream) {
    let mut byte = [0];
    loop {
        match connection.read(&mut byte) {
            Ok(1..) => (),
            Err(error) if error.kind() == ErrorKind::Interrupted => (),
            _ => return,
        }
    }
}

/// Nothing without a connection.
fn wait_x11(name: &str) -> Option<()> {
    let (connection, _) = x11rb::connect(Some(name)).ok()?;
    while connection.wait_for_event().is_ok() {}
    Some(())
}

fn end_soon() {
    ENDING.call_once(|| {
        thread::spawn(|| {
            thread::sleep(GRACE);
            leave()
        });
    });
}

//! Keep standalone POSIX shutdown outside the window and D-Bus callbacks.
#![allow(unsafe_code)]
use super::Result;
use std::sync::atomic::{AtomicBool, Ordering};
static QUIT: AtomicBool = AtomicBool::new(false);
unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
}
extern "C" fn record(_: i32) {
    QUIT.store(true, Ordering::Relaxed);
}
pub(crate) fn pending() -> bool {
    QUIT.load(Ordering::Relaxed)
}
pub(crate) struct Guard(Vec<(i32, usize)>);
impl Guard {
    pub(crate) fn install() -> Result<Self> {
        let mut guard = Self(Vec::new());
        QUIT.store(false, Ordering::Relaxed);
        for number in [2, 3, 15] {
            // SAFETY: Linux SIGINT, SIGQUIT and SIGTERM accept this static C handler.
            // Only the standalone main loop installs the guard.
            let old = unsafe { signal(number, record as *const () as usize) };
            if old == usize::MAX {
                return Err(std::io::Error::last_os_error().into());
            }
            guard.0.push((number, old));
        }
        Ok(guard)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        for (number, old) in self.0.drain(..).rev() {
            // SAFETY: restore the previous disposition from this signal's install.
            unsafe {
                signal(number, old);
            }
        }
    }
}

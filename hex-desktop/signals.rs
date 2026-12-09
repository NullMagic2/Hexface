//! Module: hexface.hex_desktop.signals
//! Purpose: Translate POSIX quit signals into caller-thread desktop shutdown.
//! Created: 2026-12-09
//! Architecture: The installed SDK has no POSIX signal adapter. This isolated system-runtime
//! boundary only installs/restores handlers; the handler performs one lock-free atomic update.
//! It never calls toolkit, allocation, locking, I/O or unwinding code from a signal context.
#![allow(unsafe_code)]
use super::Result;
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicI32, Ordering},
};
static PENDING: AtomicI32 = AtomicI32::new(0);
static OWNER: Mutex<()> = Mutex::new(());
unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
}
extern "C" fn record(number: i32) {
    let _ = PENDING.compare_exchange(0, number, Ordering::SeqCst, Ordering::SeqCst);
}
pub(super) fn pending() -> Option<i32> {
    match PENDING.load(Ordering::SeqCst) {
        0 => None,
        n => Some(n),
    }
}
pub(super) struct Guard {
    old: Vec<(i32, usize)>,
    _owner: MutexGuard<'static, ()>,
}
impl Guard {
    pub(super) fn install() -> Result<Self> {
        let owner = OWNER
            .try_lock()
            .map_err(|_| "Desktop signal handlers already have an owner")?;
        PENDING.store(0, Ordering::SeqCst);
        let mut guard = Self {
            old: vec![],
            _owner: owner,
        };
        for number in [1, 2, 15] {
            // SAFETY: Linux/POSIX signal accepts these fixed signals and a static C-ABI
            // handler. It stays installed only while this exclusive process guard lives.
            let old = unsafe { signal(number, record as *const () as usize) };
            if old == usize::MAX {
                return Err(std::io::Error::last_os_error().into());
            }
            guard.old.push((number, old));
        }
        Ok(guard)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        for (number, handler) in self.old.drain(..).rev() {
            // SAFETY: Restore only dispositions returned by signal for this same signal.
            unsafe {
                signal(number, handler);
            }
        }
    }
}

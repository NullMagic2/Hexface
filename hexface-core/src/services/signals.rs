//! Process-wide signal events coalesced until the next main loop iteration.
use hextk::{MainLoop, MainSourceId};
use std::{
    io,
    sync::atomic::{AtomicU32, Ordering},
};
static IN_USE: AtomicU32 = AtomicU32::new(0);
static PENDING: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
}
extern "C" fn receive(number: i32) {
    PENDING.fetch_or(1 << number, Ordering::Relaxed);
}
pub struct Guard {
    mask: u32,
    old: Vec<(i32, usize)>,
}
impl Guard {
    pub fn install(numbers: &[i32]) -> io::Result<Self> {
        let mut mask = 0;
        for &n in numbers {
            if !matches!(n, 1 | 2 | 3 | 10 | 12 | 15) || mask & (1 << n) != 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            mask |= 1 << n;
        }
        IN_USE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used & mask == 0).then_some(used | mask)
            })
            .map_err(|_| io::ErrorKind::AlreadyExists)?;
        let mut guard = Self {
            mask,
            old: Vec::with_capacity(numbers.len()),
        };
        for &n in numbers {
            // SAFETY: supported Linux dispositions with a static, lock-free handler.
            let old = unsafe { signal(n, receive as *const () as usize) };
            if old == usize::MAX {
                return Err(io::Error::last_os_error());
            }
            guard.old.push((n, old));
        }
        Ok(guard)
    }
    pub fn take(&self) -> Option<i32> {
        let bits = PENDING.load(Ordering::Acquire) & self.mask;
        if bits == 0 {
            return None;
        }
        let n = bits.trailing_zeros();
        PENDING.fetch_and(!(1 << n), Ordering::AcqRel);
        Some(n as i32)
    }
    pub fn watch(
        self,
        main: &MainLoop,
        mut callback: impl FnMut(i32) + 'static,
    ) -> io::Result<Watch> {
        let id = main
            .timeout_add(25, move || {
                for _ in 0..6 {
                    let Some(n) = self.take() else { break };
                    callback(n)
                }
                true
            })
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Watch(main.clone(), id))
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        for &(n, old) in self.old.iter().rev() {
            // SAFETY: restore only dispositions successfully acquired above.
            unsafe {
                signal(n, old);
            }
        }
        PENDING.fetch_and(!self.mask, Ordering::AcqRel);
        IN_USE.fetch_and(!self.mask, Ordering::Release);
    }
}
pub struct Watch(MainLoop, MainSourceId);
impl Drop for Watch {
    fn drop(&mut self) {
        self.0.source_remove(self.1);
    }
}

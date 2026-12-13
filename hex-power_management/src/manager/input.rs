//! Desktop key handling requires both a successful grab and, when logind
//! exists, a live low-level inhibitor. Never replay a press across a handoff.
use super::*;
use std::os::fd::OwnedFd;
pub const LOGIN: &str = "org.freedesktop.login1";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Power,
    Sleep,
    Hibernate,
    Battery,
    Up,
    Down,
    KeyboardUp,
    KeyboardDown,
    Cycle,
}
impl Key {
    pub fn from_symbol(symbol: u32) -> Option<Self> {
        Some(match symbol {
            0x1008ff2a => Self::Power,
            0x1008ff2f => Self::Sleep,
            0x1008ffa7 | 0x1008ffa8 => Self::Hibernate,
            0x1008ff93 => Self::Battery,
            0x1008ff02 => Self::Up,
            0x1008ff03 => Self::Down,
            0x1008ff04 => Self::Cycle,
            0x1008ff05 => Self::KeyboardUp,
            0x1008ff06 => Self::KeyboardDown,
            _ => return None,
        })
    }
    pub fn light(self) -> Option<&'static str> {
        Some(match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::KeyboardUp => "keyboard-up",
            Self::KeyboardDown => "keyboard-down",
            Self::Cycle => "keyboard-cycle",
            _ => return None,
        })
    }
}

#[derive(Default)]
pub struct Lease {
    held: Option<(String, [bool; 4], OwnedFd)>,
    retry: Option<Instant>,
}
impl Lease {
    pub fn update(&mut self, owner: Option<&str>, wanted: [bool; 4]) -> [bool; 4] {
        let Some(id) = owner else {
            *self = Self::default();
            return wanted;
        };
        if self
            .held
            .as_ref()
            .is_some_and(|(o, m, _)| o == id && *m == wanted)
        {
            return wanted;
        }
        if !wanted.contains(&true) {
            *self = Self::default();
            return wanted;
        }
        if self.held.is_none() && self.retry.is_some_and(|t| t > Instant::now()) {
            return [false; 4];
        }
        let what = [
            "handle-power-key",
            "handle-suspend-key",
            "handle-hibernate-key",
            "handle-lid-switch",
        ]
        .into_iter()
        .zip(wanted)
        .filter_map(|(name, w)| w.then_some(name))
        .collect::<Vec<_>>()
        .join(":");
        match inhibit(id, &what) {
            Ok(fd) => {
                self.held = Some((id.into(), wanted, fd));
                self.retry = None;
                wanted
            }
            Err(e) => {
                self.held = None;
                self.retry = Some(Instant::now() + RETRY);
                eprintln!("Input delegation: {e}");
                [false; 4]
            }
        }
    }
}
// HexTk desktop_bus does not transfer Unix file descriptors. Use sd-bus
// only for the 'h' result, on the same system bus and pinned unique owner.
pub(super) fn inhibit(owner: &str, what: &str) -> io::Result<OwnedFd> {
    use std::{
        ffi::{CString, c_char, c_void},
        os::fd::BorrowedFd,
        ptr::null_mut,
    };
    type Ptr = *mut c_void;
    type Str = *const c_char;
    #[link(name = "systemd")]
    unsafe extern "C" {
        fn sd_bus_open_system(bus: *mut Ptr) -> i32;
        fn sd_bus_set_method_call_timeout(bus: Ptr, usec: u64) -> i32;
        fn sd_bus_call_method(
            bus: Ptr,
            dest: Str,
            path: Str,
            iface: Str,
            member: Str,
            error: Ptr,
            reply: *mut Ptr,
            types: Str,
            ...
        ) -> i32;
        fn sd_bus_message_read(msg: Ptr, types: Str, ...) -> i32;
        fn sd_bus_message_unref(msg: Ptr) -> Ptr;
        fn sd_bus_unref(bus: Ptr) -> Ptr;
    }
    let delay = what == "sleep";
    let owner = CString::new(owner).map_err(other)?;
    let what = CString::new(what).map_err(other)?;
    let mut bus = null_mut();
    let mut reply = null_mut();
    let mut fd: i32 = -1;
    // SAFETY: all strings outlive the call. sd-bus owns the borrowed fd
    // until message_unref. Duplicate it first and release both references.
    unsafe {
        let mut rc = sd_bus_open_system(&mut bus);
        if rc >= 0 {
            rc = sd_bus_set_method_call_timeout(bus, 900000)
        }
        if rc >= 0 {
            rc = sd_bus_call_method(
                bus,
                owner.as_ptr(),
                c"/org/freedesktop/login1".as_ptr(),
                c"org.freedesktop.login1.Manager".as_ptr(),
                c"Inhibit".as_ptr(),
                null_mut(),
                &mut reply,
                c"ssss".as_ptr(),
                what.as_ptr(),
                c"Hexface".as_ptr(),
                if delay {
                    c"Confirm session lock"
                } else {
                    c"Desktop input policy"
                }
                .as_ptr(),
                if delay { c"delay" } else { c"block" }.as_ptr(),
            );
        }
        if rc >= 0 {
            rc = sd_bus_message_read(reply, c"h".as_ptr(), &mut fd as *mut i32)
        }
        let result = if rc > 0 && fd >= 0 {
            BorrowedFd::borrow_raw(fd).try_clone_to_owned()
        } else if rc < 0 {
            Err(io::Error::from_raw_os_error(-rc))
        } else {
            Err(invalid("missing inhibitor"))
        };
        sd_bus_message_unref(reply);
        sd_bus_unref(bus);
        result
    }
}

#[derive(Default)]
pub struct Lid {
    closed: Option<bool>,
    pending: bool,
    pub dark: bool,
}
impl Lid {
    pub fn update(&mut self, closed: Option<bool>, external: Option<bool>, owned: bool) -> bool {
        if !owned || closed.is_none() {
            *self = Self::default();
            return false;
        }
        if self.closed == Some(false) && closed == Some(true) {
            self.pending = true
        }
        self.closed = closed;
        if closed == Some(false) {
            self.pending = false;
            self.dark = false
        }
        if external == Some(true) {
            self.dark = false
        }
        if self.pending && external == Some(false) {
            self.pending = false;
            return true;
        }
        false
    }
}
impl Manager {
    pub(super) fn input_action(&mut self, action: u32, lid: bool) -> io::Result<()> {
        let bus = self.system.as_mut().ok_or_else(|| other("no system bus"))?;
        let expected = self.inventory.owner.clone();
        let battery = self.inventory.battery;
        let login = self.controls.login.clone();
        let policy = &self.policy;
        let address = &self.address;
        let display = &mut self.controls.display;
        let mut validate = |bus: &mut Bus| -> io::Result<()> {
            if owner(bus, LOGIN)? != login
                || login
                    .as_deref()
                    .is_some_and(|id| !controls::session_active(bus, id))
                || Profile::read(address)
                    .and_then(|p| Policy::read(&p))
                    .map_err(other)?
                    != *policy
            {
                return Err(other("input ownership or settings changed"));
            }
            if lid {
                let i = Inventory::read(bus)?;
                if i.closed != Some(true)
                    || i.owner != expected
                    || i.battery != battery
                    || display.layout() != Some(false)
                {
                    return Err(other("lid conditions changed"));
                }
            }
            Ok(())
        };
        let op = match action {
            0 if lid => {
                validate(bus)?;
                self.controls.lid.dark = true;
                return Ok(());
            }
            1 => Op::Suspend,
            2 => Op::Hibernate,
            3 if lid => {
                validate(bus)?;
                let (locker, _) = hexface_core::services::saver::Locker::active(&mut self.session)?;
                locker.lock(&mut self.session, Duration::from_secs(2))?;
                self.controls.lid.dark = true;
                return Ok(());
            }
            3 => {
                validate(bus)?;
                let id = require(&mut self.session, SESSION.service)?;
                call(
                    &mut self.session,
                    &id,
                    SESSION.path,
                    SESSION.interface,
                    "Logout",
                    vec![B::Bool(true), B::Bool(false)],
                )?;
                return Ok(());
            }
            4 if !lid => Op::Shutdown,
            5 => Op::HybridSleep,
            6 if lid => Op::Shutdown,
            _ => return Ok(()),
        };
        policy::dispatch(self, op, if lid { Cause::Lid } else { Cause::Button })
    }
}

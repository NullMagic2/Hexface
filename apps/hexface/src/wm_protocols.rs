//! Module: hexface.wm_protocols
//! Purpose: Fence pending WM ping and resize synchronization by client generation and deadline.
//! Created: 2026-12-08
//! Architecture: Pure state uses monotonic milliseconds. Native callers send messages/query counters;
//! only exact current generation/token matches complete work, and timeouts allow ordinary fallback.
use crate::xfconf::XfconfValue as V;
use std::collections::BTreeMap;
use std::io;
pub const PROTOCOL_STATUS: &[u8] = b"_HEXFACE_WM_PROTOCOL_STATUS";
pub const CLIENT_EPOCH: &[u8] = b"_HEXFACE_WM_CLIENT_EPOCH";
pub const HUNG_DIALOG: &[u8] = b"_HEXFACE_WM_HUNG_DIALOG";
pub const MAX_PENDING: usize = 1024;
pub const SYNC_INCREMENT: i64 = 240;
const DEFAULT_PING_TIMEOUT_MS: u64 = 5000;
const MIN_PING_TIMEOUT_MS: i32 = 100;
const MAX_PING_TIMEOUT_MS: i32 = 60000;
const DEFAULT_SYNC_TIMEOUT_MS: u64 = 1000;
const MIN_SYNC_TIMEOUT_MS: i32 = 50;
const MAX_SYNC_TIMEOUT_MS: i32 = 10000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolPreferences {
    pub ping_timeout: u64,
    pub sync_timeout: u64,
    pub sync: bool,
}

impl Default for ProtocolPreferences {
    fn default() -> Self {
        Self {
            ping_timeout: DEFAULT_PING_TIMEOUT_MS,
            sync_timeout: DEFAULT_SYNC_TIMEOUT_MS,
            sync: true,
        }
    }
}

impl ProtocolPreferences {
    pub fn from_values(v: &BTreeMap<String, V>) -> io::Result<Self> {
        let number = |name: &str, default, low, high| match v.get(&format!("/general/{name}")) {
            None => Ok(default),
            Some(V::I32(n)) if (low..=high).contains(n) => Ok(*n as u64),
            _ => Err(io::Error::other("Invalid WM protocol deadline")),
        };
        let sync = match v.get("/general/use_sync") {
            None => true,
            Some(V::Bool(v)) => *v,
            _ => return Err(io::Error::other("use_sync requires bool")),
        };
        Ok(Self {
            ping_timeout: number(
                "ping_timeout",
                DEFAULT_PING_TIMEOUT_MS,
                MIN_PING_TIMEOUT_MS,
                MAX_PING_TIMEOUT_MS,
            )?,
            sync_timeout: number(
                "sync_timeout",
                DEFAULT_SYNC_TIMEOUT_MS,
                MIN_SYNC_TIMEOUT_MS,
                MAX_SYNC_TIMEOUT_MS,
            )?,
            sync,
        })
    }
}

#[derive(Clone, Debug)]
pub struct PingFlight {
    pub epoch: u64,
    pub token: u32,
    pub deadline: u64,
    pub expired: bool,
    pub shown: bool,
}

#[derive(Default)]
pub struct PingFlights {
    pub entries: BTreeMap<u32, PingFlight>,
}

impl PingFlights {
    pub fn begin(&mut self, window: u32, epoch: u64, token: u32, now: u64, timeout: u64) -> bool {
        if window == 0
            || epoch == 0
            || token == 0
            || self.entries.len() >= MAX_PENDING && !self.entries.contains_key(&window)
        {
            return false;
        }
        if self
            .entries
            .get(&window)
            .is_some_and(|p| p.epoch == epoch && !p.expired)
        {
            return false;
        }
        self.entries.insert(
            window,
            PingFlight {
                epoch,
                token,
                deadline: now.saturating_add(timeout),
                expired: false,
                shown: false,
            },
        );
        true
    }
    pub fn reply(&mut self, window: u32, epoch: u64, token: u32) -> bool {
        if self
            .entries
            .get(&window)
            .is_some_and(|p| p.epoch == epoch && p.token == token)
        {
            self.entries.remove(&window);
            true
        } else {
            false
        }
    }
    pub fn expire(&mut self, now: u64) {
        for p in self.entries.values_mut() {
            if now >= p.deadline {
                p.expired = true;
            }
        }
    }
    pub fn remove(&mut self, window: u32) {
        self.entries.remove(&window);
    }
}

#[derive(Clone, Debug)]
pub struct ResizeFlight {
    pub epoch: u64,
    pub counter: u32,
    pub extended: bool,
    pub target: i64,
    pub deadline: Option<u64>,
    pub applied: Option<(u16, u16)>,
    pub queued: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResizeDecision {
    Apply,
    Wait,
    Request(i64),
}

impl ResizeFlight {
    pub fn new(epoch: u64, counter: u32, extended: bool, current: i64) -> Option<Self> {
        (epoch != 0 && counter != 0 && current >= 0).then_some(Self {
            epoch,
            counter,
            extended,
            target: current,
            deadline: None,
            applied: None,
            queued: false,
            disabled: false,
        })
    }
    pub fn resize(
        &mut self,
        size: (u16, u16),
        now: u64,
        timeout: u64,
        interactive: bool,
    ) -> ResizeDecision {
        if self.applied == Some(size) {
            return ResizeDecision::Apply;
        }
        if self.disabled {
            self.applied = Some(size);
            return ResizeDecision::Apply;
        }
        if self.deadline.is_some() {
            self.queued = true;
            return ResizeDecision::Wait;
        }
        if !interactive {
            self.applied = Some(size);
            return ResizeDecision::Apply;
        }
        let increment = if self.extended { SYNC_INCREMENT } else { 1 };
        let Some(mut target) = self.target.checked_add(increment) else {
            self.disabled = true;
            self.applied = Some(size);
            return ResizeDecision::Apply;
        };
        if self.extended && target % 2 != 0 {
            let Some(next) = target.checked_add(1) else {
                self.disabled = true;
                return ResizeDecision::Apply;
            };
            target = next;
        }
        self.target = target;
        self.deadline = Some(now.saturating_add(timeout));
        self.applied = Some(size);
        ResizeDecision::Request(target)
    }
    pub fn observe(&mut self, current: Option<i64>, now: u64) -> bool {
        let Some(deadline) = self.deadline else {
            return false;
        };
        let ready = current.is_some_and(|v| v >= self.target && (!self.extended || v % 2 == 0));
        if ready || current.is_none() || now >= deadline {
            if !ready {
                self.disabled = true;
            }
            self.deadline = None;
            return std::mem::take(&mut self.queued);
        }
        false
    }
}

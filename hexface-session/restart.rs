//! Module: hexface.session_manager.restart
//! Purpose: Decide session-client retention and bounded generation-qualified restart attempts.
//! Created: 2026-12-08
//! Architecture: Startup owns child handles and supplies monotonic events. This policy owns
//! retry/reset decisions; wire property admission and durable session serialization remain separate.
//! Reference: xfce4-session 4.20.4 xfsm-manager and xfsm-properties (GPL-2.0-or-later).
use super::*;
use std::time::Instant;

pub const MAX_RESTART_ATTEMPTS: u8 = 5;
pub const RESTART_RESET: Duration = Duration::from_secs(5 * 60);
const RETRY_BASE: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RestartStyle {
    IfRunning = 0,
    Anyway = 1,
    Immediately = 2,
    Never = 3,
}

impl RestartStyle {
    pub fn parse(value: u8) -> io::Result<Self> {
        match value {
            0 => Ok(Self::IfRunning),
            1 => Ok(Self::Anyway),
            2 => Ok(Self::Immediately),
            3 => Ok(Self::Never),
            _ => Err(invalid("Unknown session restart style")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestartDecision {
    Discard,
    Retain,
    RetryAt(Instant),
    Suppressed,
}

pub struct RestartPolicy {
    style: RestartStyle,
    attempts: u8,
    registered: Option<Instant>,
    retained: bool,
    terminated: bool,
    quiescing: bool,
    last: Instant,
}

impl RestartPolicy {
    pub fn new(style: RestartStyle, now: Instant) -> Self {
        Self {
            style,
            attempts: 0,
            registered: None,
            retained: false,
            terminated: false,
            quiescing: false,
            last: now,
        }
    }

    fn clock(&mut self, now: Instant) -> io::Result<()> {
        if now < self.last {
            return Err(invalid("Restart clock moved backwards"));
        }
        self.last = now;
        Ok(())
    }

    pub fn registered(&mut self, now: Instant) -> io::Result<()> {
        self.clock(now)?;
        self.registered = Some(now);
        Ok(())
    }

    pub fn update(&mut self, style: RestartStyle) {
        self.style = style;
        if style == RestartStyle::Never {
            self.retained = false;
        }
    }

    pub fn quiesce(&mut self, quiescing: bool) {
        self.quiescing = quiescing;
    }

    pub fn terminate(&mut self) {
        self.terminated = true;
        self.retained = false;
    }

    /// Only Immediate retries now. Anyway retains data for the next session; Never is never
    /// retained. A failed replacement spawn is retained instead of recursively retrying spawn.
    pub fn failed(
        &mut self,
        now: Instant,
        replacement_spawn_failed: bool,
    ) -> io::Result<RestartDecision> {
        self.clock(now)?;
        if self.quiescing || self.terminated {
            return Ok(RestartDecision::Suppressed);
        }
        if self
            .registered
            .is_some_and(|at| now.duration_since(at) >= RESTART_RESET)
        {
            self.attempts = 0;
        }
        self.registered = None;
        let decision = match self.style {
            RestartStyle::IfRunning | RestartStyle::Never => RestartDecision::Discard,
            RestartStyle::Anyway => RestartDecision::Retain,
            RestartStyle::Immediately => {
                if replacement_spawn_failed || self.attempts >= MAX_RESTART_ATTEMPTS {
                    RestartDecision::Retain
                } else {
                    self.attempts += 1;
                    let delay = RETRY_BASE
                        .saturating_mul(1u32 << (self.attempts - 1))
                        .min(RETRY_MAX);
                    RestartDecision::RetryAt(now + delay)
                }
            }
        };
        self.retained = decision == RestartDecision::Retain;
        Ok(decision)
    }

    pub fn save_eligible(&self, running: bool) -> bool {
        !self.terminated && self.style != RestartStyle::Never && (running || self.retained)
    }

    pub fn value(&self) -> Value {
        json!({"style":self.style as u8,"attempts":self.attempts,"retained_for_next_session":self.retained,"terminated":self.terminated,"quiescing":self.quiescing})
    }
}

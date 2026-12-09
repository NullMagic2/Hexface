//! Module: hexface.session_manager.shutdown
//! Purpose: Track bounded post-Stop/Die client draining without arbitrary PID authority.
//! Created: 2026-12-09
//! Architecture: Frozen generation/transport receipts decide protocol retirement; actual force
//! cleanup remains with StartupExecutor and SessionSupervisor owned Child handles.
use super::*;
use std::time::Instant;
pub const CLIENT_EXIT_TIMEOUT: Duration = Duration::from_secs(7);
pub const SLEEP_RESUME_TIMEOUT: Duration = Duration::from_secs(300);
#[derive(Clone, Debug)]
pub struct ShutdownProgress {
    pub generation: u64,
    pub action: EndSessionAction,
    pub deadline: Instant,
    pending: BTreeMap<String, ClientTransport>,
    pub cleanup_ready: bool,
    pub attempted: bool,
    pub result: Option<String>,
}
impl ShutdownProgress {
    pub fn new(
        generation: u64,
        action: EndSessionAction,
        tokens: Vec<SaveToken>,
        now: Instant,
    ) -> io::Result<Self> {
        if generation == 0
            || tokens.len() > MAX_CLIENTS
            || tokens.iter().any(|token| token.generation != generation)
        {
            return Err(invalid("Invalid shutdown membership generation"));
        }
        let count = tokens.len();
        let pending: BTreeMap<_, _> = tokens.into_iter().map(|t| (t.path, t.transport)).collect();
        if pending.len() != count {
            return Err(invalid("Duplicate shutdown membership"));
        }
        Ok(Self {
            generation,
            action,
            deadline: now + CLIENT_EXIT_TIMEOUT,
            pending,
            cleanup_ready: false,
            attempted: false,
            result: None,
        })
    }
    pub fn observe(
        &mut self,
        current: &[(String, ClientTransport)],
        owned_alive: bool,
        now: Instant,
    ) -> Vec<String> {
        self.pending
            .retain(|path, transport| current.iter().any(|(p, t)| p == path && t == transport));
        let expired = now >= self.deadline;
        let retired = if expired {
            self.pending.keys().cloned().collect()
        } else {
            Vec::new()
        };
        if expired || self.pending.is_empty() && !owned_alive {
            self.cleanup_ready = true;
        }
        retired
    }
    pub fn value(&self) -> Value {
        json!({"generation":self.generation,"action":format!("{:?}",self.action),"pending":self.pending.keys().collect::<Vec<_>>(),"cleanup_ready":self.cleanup_ready,"final_attempted":self.attempted,"result":self.result,"force_policy":"owned Child handles only; external peers lose protocol registrations"})
    }
}
#[derive(Clone, Debug)]
pub struct SleepProgress {
    pub generation: u64,
    pub observation: SystemObservation,
    pub deadline: Instant,
    pub entered: bool,
    pub result: Option<String>,
}
impl SleepProgress {
    pub fn signal(&mut self, sleeping: bool) {
        if sleeping {
            self.entered = true;
        } else if self.entered {
            self.result = Some("resumed".into());
        }
    }
    pub fn value(&self) -> Value {
        json!({"generation":self.generation,"action":format!("{:?}",self.observation.action),"owner":self.observation.owner,"entered":self.entered,"result":self.result})
    }
}

//! Module: hexface.session_manager.end_session
//! Purpose: Own caller-qualified inhibition leases and serialized end-session intent.
//! Created: 2026-12-09
//! Architecture: Native D-Bus dispatch supplies authenticated owners and fresh policy decisions.
//! This coordinator admits save/termination intent; client/process/manager/OS execution stays explicit.
use super::{MAX_NAME_BYTES, PolicyDecision, PolicyOperation, invalid};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::time::{Duration, Instant};

pub const INHIBIT_LOGOUT: u32 = 1 << 0;
pub const INHIBIT_SWITCH: u32 = 1 << 1;
pub const INHIBIT_SUSPEND: u32 = 1 << 2;
pub const INHIBIT_IDLE: u32 = 1 << 3;
pub const INHIBIT_FLAGS: u32 = INHIBIT_LOGOUT | INHIBIT_SWITCH | INHIBIT_SUSPEND | INHIBIT_IDLE;
pub const MAX_INHIBITORS: usize = 256;
pub const MAX_OWNER_INHIBITORS: usize = 64;
pub const MAX_INHIBITOR_REASON_BYTES: usize = 4096;
pub const END_SESSION_DIALOG_TIMEOUT: Duration = Duration::from_secs(300);
const COOKIE_START_MASK: u32 = u32::MAX >> 1;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Inhibition {
    owner: String,
    app_id: String,
    toplevel: u32,
    reason: String,
    flags: u32,
}

/// Cookies are never reused within this manager incarnation. A randomized starting point avoids
/// predictable reuse after a manager restart; owner isolation and caller-death cleanup are native
/// lifetime improvements over the source's global permissive cookie store.
pub struct InhibitorRegistry {
    next: u32,
    leases: BTreeMap<u32, Inhibition>,
}

fn owner_name(owner: &str) -> io::Result<()> {
    if !owner.starts_with(':')
        || owner.len() > MAX_NAME_BYTES
        || owner.chars().any(char::is_control)
    {
        return Err(invalid(
            "Inhibitor requires an authenticated unique bus owner",
        ));
    }
    Ok(())
}

fn valid_flags(flags: u32, allow_empty: bool) -> io::Result<()> {
    if flags & !INHIBIT_FLAGS != 0 || (!allow_empty && flags == 0) {
        return Err(invalid("Invalid session inhibition flags"));
    }
    Ok(())
}

impl InhibitorRegistry {
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0; std::mem::size_of::<u32>()];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(Self {
            next: u32::from_ne_bytes(bytes) & COOKIE_START_MASK,
            leases: BTreeMap::new(),
        })
    }

    pub fn inhibit(
        &mut self,
        owner: &str,
        app_id: &str,
        toplevel: u32,
        reason: &str,
        flags: u32,
    ) -> io::Result<u32> {
        owner_name(owner)?;
        valid_flags(flags, false)?;
        if app_id.len() > MAX_NAME_BYTES
            || reason.len() > MAX_INHIBITOR_REASON_BYTES
            || app_id.contains('\0')
            || reason.contains('\0')
        {
            return Err(invalid("Inhibitor metadata exceeds bounds or contains NUL"));
        }
        if self.leases.len() >= MAX_INHIBITORS
            || self
                .leases
                .values()
                .filter(|lease| lease.owner == owner)
                .count()
                >= MAX_OWNER_INHIBITORS
        {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "Session inhibitor quota exceeded",
            ));
        }
        let cookie = self
            .next
            .checked_add(1)
            .ok_or_else(|| invalid("Session inhibitor cookie space exhausted"))?;
        self.leases.insert(
            cookie,
            Inhibition {
                owner: owner.into(),
                app_id: app_id.into(),
                toplevel,
                reason: reason.into(),
                flags,
            },
        );
        self.next = cookie;
        Ok(cookie)
    }

    pub fn uninhibit(&mut self, owner: &str, cookie: u32) -> io::Result<()> {
        owner_name(owner)?;
        let lease = self.leases.get(&cookie).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Unknown session inhibitor cookie")
        })?;
        if lease.owner != owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session inhibitor belongs to another caller",
            ));
        }
        self.leases.remove(&cookie);
        Ok(())
    }

    pub fn owner_gone(&mut self, owner: &str) -> usize {
        let before = self.leases.len();
        self.leases.retain(|_, lease| lease.owner != owner);
        before - self.leases.len()
    }

    pub fn is_inhibited(&self, flags: u32) -> io::Result<bool> {
        valid_flags(flags, true)?;
        Ok(self.leases.values().any(|lease| lease.flags & flags != 0))
    }

    pub fn permits(&self, operation: PolicyOperation) -> bool {
        let flags = match operation {
            PolicyOperation::Logout | PolicyOperation::Restart | PolicyOperation::Shutdown => {
                INHIBIT_LOGOUT
            }
            PolicyOperation::SwitchUser => INHIBIT_SWITCH,
            PolicyOperation::Suspend
            | PolicyOperation::Hibernate
            | PolicyOperation::HybridSleep => INHIBIT_SUSPEND,
            PolicyOperation::Checkpoint | PolicyOperation::Lock => 0,
        };
        !self.leases.values().any(|lease| lease.flags & flags != 0)
    }

    pub fn value(&self) -> Value {
        json!({"count":self.leases.len(),"leases":self.leases.iter().map(|(cookie,lease)|json!({"cookie":cookie,"owner":lease.owner,"app_id":lease.app_id,"toplevel_xid":lease.toplevel,"reason":lease.reason,"flags":lease.flags})).collect::<Vec<_>>(),"known_flags":INHIBIT_FLAGS,"caller_owned":true,"caller_death_cleanup":true})
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndSessionAction {
    Logout,
    Restart,
    Shutdown,
}

impl EndSessionAction {
    pub fn operation(self) -> PolicyOperation {
        match self {
            Self::Logout => PolicyOperation::Logout,
            Self::Restart => PolicyOperation::Restart,
            Self::Shutdown => PolicyOperation::Shutdown,
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            Self::Logout => "Log out",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut down",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndSessionPhase {
    AwaitingDialog,
    Ready,
    Saving,
    Prepared,
    Committed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndSessionIntent {
    pub id: u64,
    pub action: EndSessionAction,
    pub caption: String,
    pub owner: String,
    pub requested_save: bool,
    pub save_session: bool,
    pub policy_revision: u64,
    pub session_name: String,
    pub phase: EndSessionPhase,
    pub save_generation: Option<u64>,
    dialog_deadline: Instant,
}

#[derive(Clone, Default)]
pub struct EndSessionCoordinator {
    next: u64,
    current: Option<EndSessionIntent>,
    last_result: Option<Value>,
}

impl EndSessionCoordinator {
    pub fn set_caption(&mut self, id: u64, caption: &str) -> io::Result<()> {
        if caption.is_empty()
            || caption.len() > MAX_NAME_BYTES
            || caption.chars().any(char::is_control)
        {
            return Err(invalid("Invalid end-session caption"));
        }
        let intent = self
            .current
            .as_mut()
            .filter(|i| {
                i.id == id
                    && matches!(
                        i.phase,
                        EndSessionPhase::Ready | EndSessionPhase::AwaitingDialog
                    )
            })
            .ok_or_else(|| invalid("Stale end-session caption"))?;
        intent.caption = caption.into();
        Ok(())
    }

    pub fn current(&self) -> Option<&EndSessionIntent> {
        self.current.as_ref()
    }

    pub fn request(
        &mut self,
        action: EndSessionAction,
        show_dialog: bool,
        allow_save: bool,
        owner: &str,
        decision: &PolicyDecision,
        inhibitors: &InhibitorRegistry,
        now: Instant,
    ) -> io::Result<u64> {
        owner_name(owner)?;
        if self.current.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "An end-session request is active",
            ));
        }
        if !inhibitors.permits(action.operation()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session action is inhibited",
            ));
        }
        let id = self
            .next
            .checked_add(1)
            .ok_or_else(|| invalid("End-session request space exhausted"))?;
        let deadline = now
            .checked_add(END_SESSION_DIALOG_TIMEOUT)
            .ok_or_else(|| invalid("End-session clock overflow"))?;
        self.current = Some(EndSessionIntent {
            id,
            action,
            caption: action.caption().into(),
            owner: owner.into(),
            requested_save: allow_save,
            save_session: allow_save && decision.save_session,
            policy_revision: decision.revision,
            session_name: decision.session_name.clone(),
            phase: if show_dialog {
                EndSessionPhase::AwaitingDialog
            } else {
                EndSessionPhase::Ready
            },
            save_generation: None,
            dialog_deadline: deadline,
        });
        self.next = id;
        Ok(id)
    }

    /// The UI returns intent only. Native dispatch obtains a new policy observation before
    /// confirmation, so a stale SaveOnExit setting or permission cannot authorize a save.
    pub fn resolve_dialog(
        &mut self,
        id: u64,
        confirmed: bool,
        allow_save: bool,
        decision: &PolicyDecision,
        inhibitors: &InhibitorRegistry,
        now: Instant,
    ) -> io::Result<()> {
        let current = self
            .current
            .as_ref()
            .filter(|intent| intent.id == id && intent.phase == EndSessionPhase::AwaitingDialog)
            .ok_or_else(|| invalid("Stale end-session dialog result"))?;
        if !confirmed {
            return self.cancel(id);
        }
        if now >= current.dialog_deadline {
            return Err(invalid("End-session confirmation expired"));
        }
        if !inhibitors.permits(current.action.operation()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session action became inhibited",
            ));
        }
        let current = self.current.as_mut().unwrap();
        current.requested_save &= allow_save;
        current.save_session = current.requested_save && decision.save_session;
        current.policy_revision = decision.revision;
        current.session_name = decision.session_name.clone();
        current.phase = EndSessionPhase::Ready;
        Ok(())
    }

    /// Call after shared-save generation allocation but before its callback actions publish;
    /// even an empty participant set can finish synchronously during that publication.
    pub fn start(
        &mut self,
        id: u64,
        generation: u64,
        decision: &PolicyDecision,
        inhibitors: &InhibitorRegistry,
    ) -> io::Result<()> {
        let current = self
            .current
            .as_ref()
            .filter(|intent| intent.id == id && intent.phase == EndSessionPhase::Ready)
            .ok_or_else(|| invalid("End-session request is not ready"))?;
        if generation == 0 || !inhibitors.permits(current.action.operation()) {
            return Err(invalid("End-session generation is invalid or inhibited"));
        }
        let current = self.current.as_mut().unwrap();
        current.save_session = current.requested_save && decision.save_session;
        current.policy_revision = decision.revision;
        current.session_name = decision.session_name.clone();
        current.save_generation = Some(generation);
        current.phase = EndSessionPhase::Saving;
        Ok(())
    }

    pub fn save_finished(&mut self, generation: u64, success: bool, prepared: bool) -> bool {
        let Some(current) = self.current.as_mut().filter(|intent| {
            intent.save_generation == Some(generation)
                && (intent.phase == EndSessionPhase::Saving
                    || (!success
                        && !prepared
                        && matches!(
                            intent.phase,
                            EndSessionPhase::Prepared | EndSessionPhase::Committed
                        )))
        }) else {
            return false;
        };
        if success && prepared {
            current.phase = EndSessionPhase::Prepared;
        } else {
            self.last_result = Some(
                json!({"id":current.id,"action":format!("{:?}",current.action),"save_generation":generation,"result":"save-cancelled-or-failed"}),
            );
            self.current = None;
        }
        true
    }

    /// Friendly client protocol commitment is distinct from completion of process termination,
    /// manager exit or an OS power action. A committed intent cannot be reused or cancelled.
    pub fn commit(
        &mut self,
        generation: u64,
        decision: &PolicyDecision,
        inhibitors: &InhibitorRegistry,
    ) -> io::Result<EndSessionIntent> {
        let current = self
            .current
            .as_ref()
            .filter(|intent| {
                intent.save_generation == Some(generation)
                    && intent.phase == EndSessionPhase::Prepared
            })
            .ok_or_else(|| invalid("End-session request is not prepared"))?;
        if !inhibitors.permits(current.action.operation()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session action became inhibited before commit",
            ));
        }
        let current = self.current.as_mut().unwrap();
        current.save_session &= decision.save_session;
        current.policy_revision = decision.revision;
        current.phase = EndSessionPhase::Committed;
        self.last_result = Some(
            json!({"id":current.id,"action":format!("{:?}",current.action),"save_generation":generation,"result":"client-protocol-committed","final_action_pending":true}),
        );
        Ok(current.clone())
    }

    pub fn complete(&mut self, generation: u64, result: &str) -> io::Result<()> {
        let intent = self
            .current
            .as_ref()
            .filter(|i| {
                i.phase == EndSessionPhase::Committed && i.save_generation == Some(generation)
            })
            .ok_or_else(|| invalid("Stale final end-session receipt"))?;
        self.last_result = Some(
            json!({"id":intent.id,"action":format!("{:?}",intent.action),"save_generation":generation,"result":result,"final_action_pending":false}),
        );
        self.current = None;
        Ok(())
    }

    pub fn cancel(&mut self, id: u64) -> io::Result<()> {
        let current = self
            .current
            .as_ref()
            .filter(|intent| intent.id == id && intent.phase != EndSessionPhase::Committed)
            .ok_or_else(|| invalid("End-session request is stale or already committed"))?;
        self.last_result = Some(
            json!({"id":id,"action":format!("{:?}",current.action),"save_generation":current.save_generation,"result":"cancelled"}),
        );
        self.current = None;
        Ok(())
    }

    pub fn expire(&mut self, now: Instant) -> Option<u64> {
        let current = self.current.as_ref().filter(|intent| {
            intent.phase == EndSessionPhase::AwaitingDialog && now >= intent.dialog_deadline
        })?;
        let id = current.id;
        let _ = self.cancel(id);
        Some(id)
    }

    pub fn value(&self) -> Value {
        json!({"last_id":self.next,"current":self.current.as_ref().map(|intent|json!({"id":intent.id,"action":format!("{:?}",intent.action),"caption":intent.caption,"owner":intent.owner,"requested_save":intent.requested_save,"save_session":intent.save_session,"policy_revision":intent.policy_revision,"session_name":intent.session_name,"phase":format!("{:?}",intent.phase),"save_generation":intent.save_generation,"final_action_pending":true})),"last_result":self.last_result,"os_action_completed":false})
    }
}

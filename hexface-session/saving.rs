//! Module: hexface.session_manager.saving
//! Purpose: Coordinate transport-independent save callbacks, interaction and phase-two barriers.
//! Created: 2026-12-08
//! Architecture: ICE and D-Bus adapters carry generation-qualified receipts into one coordinator.
//! Prepared shutdown does not imply durable storage, client termination or permission for OS actions.
use super::{ClientTransport, LegacyRecord, MAX_CLIENTS, MAX_NAME_BYTES, SmProperties, invalid};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::time::{Duration, Instant};

// XFCE uses 60-second client timers and suspends them for interaction/phase-two waits.
// Hexface uses 30-second response windows plus a five-minute absolute recovery ceiling.
pub const SAVE_TIMEOUT: Duration = Duration::from_secs(30);
pub const SAVE_RECOVERY_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointTarget {
    pub name: String,
    pub explicit: bool,
    pub policy_revision: u64,
}

impl CheckpointTarget {
    pub fn new(requested: &str, current: &str, policy_revision: u64) -> io::Result<Self> {
        let name = if requested.is_empty() {
            current
        } else {
            requested
        };
        if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
            return Err(invalid("Invalid checkpoint session name"));
        }
        Ok(Self {
            name: name.into(),
            explicit: !requested.is_empty(),
            policy_revision,
        })
    }
}

#[derive(Clone, Debug)]
pub struct CheckpointClient {
    pub id: String,
    pub path: String,
    pub properties: SmProperties,
}

/// An immutable handoff to the session store. Protocol completion and durable-write status
/// are reported separately; admitted restoration consumes only committed store observations.
#[derive(Clone, Debug)]
pub struct CheckpointResult {
    pub generation: u64,
    pub target: CheckpointTarget,
    pub success: bool,
    pub clients: Vec<CheckpointClient>,
    pub legacy: Vec<LegacyRecord>,
}

#[derive(Clone, Debug)]
struct SaveCompletion {
    generation: u64,
    successful: Vec<String>,
    completed: Vec<String>,
}
pub const MAX_RESPONSE_REASON_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SaveParameters {
    pub save_type: u8,
    pub shutdown: bool,
    pub interaction: u8,
    pub fast: bool,
}

impl SaveParameters {
    pub fn validate(self) -> io::Result<Self> {
        if self.save_type > 2 || self.interaction > 2 {
            return Err(invalid("Invalid save enumeration"));
        }
        Ok(self)
    }

    pub fn initial() -> Self {
        Self {
            save_type: 1,
            shutdown: false,
            interaction: 0,
            fast: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveToken {
    pub generation: u64,
    pub path: String,
    pub transport: ClientTransport,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveSignal {
    Save(SaveParameters),
    Interact,
    PhaseTwo,
    Complete,
    Cancelled,
    EndSession,
    Stop,
    Die,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveAction {
    Send {
        path: String,
        signal: SaveSignal,
    },
    State {
        path: String,
        old: u32,
        new: u32,
    },
    Retire(String),
    Finished {
        generation: u64,
        shutdown: bool,
        success: bool,
        prepared: bool,
        global: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Saving,
    WaitingInteraction,
    Interacting,
    WaitingPhaseTwo,
    PhaseTwo,
    Done,
    EndPending,
    EndDone,
    Stopped,
}

impl Phase {
    fn state(self, local: bool) -> u32 {
        match self {
            Self::Saving if local => 4,
            Self::Saving | Self::PhaseTwo => 3,
            Self::WaitingInteraction => 5,
            Self::Interacting => 1,
            Self::WaitingPhaseTwo => 6,
            Self::Done | Self::EndDone | Self::Stopped => 2,
            Self::EndPending => 3,
        }
    }
}

#[derive(Clone)]
struct Member {
    transport: ClientTransport,
    phase: Phase,
    success: bool,
    deadline: Option<Instant>,
}

#[derive(Clone)]
struct Operation {
    parameters: SaveParameters,
    global: bool,
    initial: bool,
    members: BTreeMap<String, Member>,
    deadline: Instant,
    prepared: bool,
    end_phase: EndPhase,
    external_pending: bool,
    external_success: bool,
    failed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndPhase {
    None,
    AwaitingReplies,
    StopSent,
}

#[derive(Clone, Default)]
pub struct SaveCoordinator {
    next: u64,
    operations: BTreeMap<u64, Operation>,
    interaction: Option<SaveToken>,
    queue: VecDeque<SaveToken>,
    draining: BTreeMap<String, (SaveToken, Instant)>,
    last_failure: Option<Value>,
    last_completion: Option<SaveCompletion>,
}

impl SaveCoordinator {
    pub fn begin(
        &mut self,
        parameters: SaveParameters,
        global: bool,
        initial: bool,
        clients: Vec<(String, ClientTransport)>,
        now: Instant,
    ) -> io::Result<(u64, Vec<SaveAction>)> {
        self.begin_with_external(parameters, global, initial, clients, now, false)
    }

    pub fn begin_with_external(
        &mut self,
        parameters: SaveParameters,
        global: bool,
        initial: bool,
        clients: Vec<(String, ClientTransport)>,
        now: Instant,
        external_pending: bool,
    ) -> io::Result<(u64, Vec<SaveAction>)> {
        let parameters = parameters.validate()?;
        if clients.len()
            + self.draining.len()
            + self
                .operations
                .values()
                .map(|operation| operation.members.len())
                .sum::<usize>()
            > MAX_CLIENTS
            || self.operations.len() >= MAX_CLIENTS
            || (global && (!self.operations.is_empty() || !self.draining.is_empty()))
            || self.operations.values().any(|o| o.global)
        {
            return Err(invalid("Save operation is busy or over budget"));
        }
        let mut names = BTreeSet::new();
        for (path, _) in &clients {
            if !names.insert(path) || self.token(path).is_some() {
                return Err(invalid("Client already has an outstanding save"));
            }
        }
        let generation = self
            .next
            .checked_add(1)
            .ok_or_else(|| invalid("Save generation exhausted"))?;
        let deadline = now
            .checked_add(SAVE_RECOVERY_TIMEOUT)
            .ok_or_else(|| invalid("Save clock overflow"))?;
        let mut members = BTreeMap::new();
        let mut actions = Vec::new();
        for (path, transport) in clients {
            // D-Bus has no checkpoint notification. Its existing property snapshot participates
            // immediately; shutdown query responses use the same receipts as XSMP callbacks.
            let snapshot =
                matches!(transport, ClientTransport::Dbus { .. }) && !parameters.shutdown;
            let phase = if snapshot { Phase::Done } else { Phase::Saving };
            actions.push(SaveAction::State {
                path: path.clone(),
                old: 0,
                new: phase.state(!global),
            });
            if !snapshot {
                actions.push(SaveAction::Send {
                    path: path.clone(),
                    signal: SaveSignal::Save(parameters),
                });
            }
            members.insert(
                path,
                Member {
                    transport,
                    phase,
                    success: true,
                    deadline: (!snapshot).then_some(now + SAVE_TIMEOUT),
                },
            );
        }
        self.next = generation;
        self.operations.insert(
            generation,
            Operation {
                parameters,
                global,
                initial,
                members,
                deadline,
                prepared: false,
                end_phase: EndPhase::None,
                external_pending,
                external_success: true,
                failed: false,
            },
        );
        actions.extend(self.advance(generation, now)?);
        Ok((generation, actions))
    }

    pub fn saved_successfully(&self, generation: u64, path: &str) -> bool {
        self.operations.get(&generation).is_some_and(|operation| {
            operation
                .members
                .get(path)
                .is_some_and(|member| member.phase == Phase::Done && member.success)
        }) || self.last_completion.as_ref().is_some_and(|result| {
            result.generation == generation && result.successful.iter().any(|saved| saved == path)
        })
    }

    pub fn busy(&self) -> bool {
        !self.operations.is_empty() || !self.draining.is_empty()
    }

    pub fn global_active(&self) -> bool {
        self.operations.values().any(|operation| operation.global)
    }

    pub fn token(&self, path: &str) -> Option<SaveToken> {
        if let Some((token, _)) = self.draining.get(path) {
            return Some(token.clone());
        }
        self.operations.iter().find_map(|(generation, operation)| {
            operation.members.get(path).map(|member| SaveToken {
                generation: *generation,
                path: path.into(),
                transport: member.transport.clone(),
            })
        })
    }

    fn member(&mut self, token: &SaveToken) -> io::Result<(&mut Operation, bool)> {
        let operation = self
            .operations
            .get_mut(&token.generation)
            .ok_or_else(|| invalid("Stale save generation"))?;
        if operation.prepared
            || operation
                .members
                .get(&token.path)
                .is_none_or(|member| member.transport != token.transport)
        {
            return Err(invalid("Stale save transport or completed operation"));
        }
        let local = !operation.global;
        Ok((operation, local))
    }

    fn phase(
        &mut self,
        token: &SaveToken,
        expected: &[Phase],
        new: Phase,
        now: Instant,
    ) -> io::Result<Vec<SaveAction>> {
        let (operation, local) = self.member(token)?;
        let member = operation.members.get_mut(&token.path).unwrap();
        if now >= operation.deadline || member.deadline.is_some_and(|deadline| now >= deadline) {
            return Err(invalid("Save response deadline expired"));
        }
        if !expected.contains(&member.phase) {
            return Err(invalid("Callback is not valid in this client state"));
        }
        let old = member.phase.state(local);
        member.phase = new;
        member.deadline = matches!(new, Phase::Saving | Phase::PhaseTwo | Phase::EndPending)
            .then_some(now + SAVE_TIMEOUT);
        Ok(vec![SaveAction::State {
            path: token.path.clone(),
            old,
            new: new.state(local),
        }])
    }

    pub fn interact(&mut self, token: &SaveToken, dialog: u8) -> io::Result<Vec<SaveAction>> {
        let (operation, _) = self.member(token)?;
        if dialog > 1
            || operation.parameters.fast
            || operation.parameters.interaction == 0
            || (dialog == 1 && operation.parameters.interaction != 2)
        {
            return Err(invalid("Interaction is not permitted by this save"));
        }
        let mut actions = self.phase(
            token,
            &[Phase::Saving],
            Phase::WaitingInteraction,
            Instant::now(),
        )?;
        self.queue.push_back(token.clone());
        actions.extend(self.grant_interaction()?);
        Ok(actions)
    }

    fn grant_interaction(&mut self) -> io::Result<Vec<SaveAction>> {
        if self.interaction.is_some() {
            return Ok(Vec::new());
        }
        while let Some(token) = self.queue.pop_front() {
            if self.token(&token.path).as_ref() != Some(&token) {
                continue;
            }
            let mut actions = self.phase(
                &token,
                &[Phase::WaitingInteraction],
                Phase::Interacting,
                Instant::now(),
            )?;
            actions.push(SaveAction::Send {
                path: token.path.clone(),
                signal: SaveSignal::Interact,
            });
            self.interaction = Some(token);
            return Ok(actions);
        }
        Ok(Vec::new())
    }

    pub fn interact_done(
        &mut self,
        token: &SaveToken,
        cancel: bool,
    ) -> io::Result<Vec<SaveAction>> {
        self.interact_done_at(token, cancel, Instant::now())
    }

    pub fn interact_done_at(
        &mut self,
        token: &SaveToken,
        cancel: bool,
        now: Instant,
    ) -> io::Result<Vec<SaveAction>> {
        let (operation, _) = self.member(token)?;
        if cancel && !operation.parameters.shutdown {
            return Err(invalid("Cannot cancel a non-shutdown interaction"));
        }
        if self.interaction.as_ref() != Some(token) {
            return Err(invalid("Client does not own interaction"));
        }
        let mut actions = self.phase(token, &[Phase::Interacting], Phase::Saving, now)?;
        self.interaction = None;
        if cancel {
            actions.extend(self.cancel_at(token.generation, now)?);
        } else {
            actions.extend(self.grant_interaction()?);
        }
        Ok(actions)
    }

    pub fn phase_two(&mut self, token: &SaveToken) -> io::Result<Vec<SaveAction>> {
        self.phase_two_at(token, Instant::now())
    }

    pub fn phase_two_at(&mut self, token: &SaveToken, now: Instant) -> io::Result<Vec<SaveAction>> {
        let mut actions = self.phase(token, &[Phase::Saving], Phase::WaitingPhaseTwo, now)?;
        actions.extend(self.advance(token.generation, now)?);
        Ok(actions)
    }

    pub fn done(&mut self, token: &SaveToken, success: bool) -> io::Result<Vec<SaveAction>> {
        self.done_at(token, success, Instant::now())
    }

    pub fn done_at(
        &mut self,
        token: &SaveToken,
        success: bool,
        now: Instant,
    ) -> io::Result<Vec<SaveAction>> {
        if let Some((receipt, deadline)) = self.draining.get(&token.path) {
            if receipt != token || now >= *deadline {
                return Err(invalid("Stale cancelled save receipt"));
            }
            self.draining.remove(&token.path);
            return Ok(vec![
                SaveAction::Send {
                    path: token.path.clone(),
                    signal: SaveSignal::Complete,
                },
                SaveAction::State {
                    path: token.path.clone(),
                    old: 3,
                    new: 0,
                },
            ]);
        }
        let mut actions = self.phase(token, &[Phase::Saving, Phase::PhaseTwo], Phase::Done, now)?;
        self.operations
            .get_mut(&token.generation)
            .unwrap()
            .members
            .get_mut(&token.path)
            .unwrap()
            .success = success;
        actions.extend(self.advance(token.generation, now)?);
        Ok(actions)
    }

    fn advance(&mut self, generation: u64, now: Instant) -> io::Result<Vec<SaveAction>> {
        let operation = self
            .operations
            .get_mut(&generation)
            .ok_or_else(|| invalid("Unknown save generation"))?;
        let mut actions = Vec::new();
        if operation
            .members
            .values()
            .all(|member| matches!(member.phase, Phase::Done | Phase::WaitingPhaseTwo))
        {
            for (path, member) in &mut operation.members {
                if member.phase == Phase::WaitingPhaseTwo {
                    actions.push(SaveAction::State {
                        path: path.clone(),
                        old: 6,
                        new: 3,
                    });
                    member.phase = Phase::PhaseTwo;
                    member.deadline = Some(now + SAVE_TIMEOUT);
                    actions.push(SaveAction::Send {
                        path: path.clone(),
                        signal: SaveSignal::PhaseTwo,
                    });
                }
            }
        }
        if operation.end_phase != EndPhase::None {
            return Ok(actions);
        }
        if !operation.external_pending
            && operation
                .members
                .values()
                .all(|member| member.phase == Phase::Done)
        {
            let success = !operation.failed
                && operation.external_success
                && operation.members.values().all(|member| member.success);
            let prepared = operation.parameters.shutdown && success;
            operation.prepared = prepared;
            if prepared {
                operation.deadline = now + SAVE_TIMEOUT;
            }
            self.last_completion = Some(SaveCompletion {
                generation,
                completed: operation.members.keys().cloned().collect(),
                successful: operation
                    .members
                    .iter()
                    .filter(|(_, m)| m.success)
                    .map(|(p, _)| p.clone())
                    .collect(),
            });
            actions.push(SaveAction::Finished {
                generation,
                shutdown: operation.parameters.shutdown,
                success,
                prepared,
                global: operation.global,
            });
            if !prepared {
                for path in operation.members.keys() {
                    if operation.parameters.shutdown {
                        actions.push(SaveAction::Send {
                            path: path.clone(),
                            signal: SaveSignal::Cancelled,
                        });
                    }
                    actions.push(SaveAction::Send {
                        path: path.clone(),
                        signal: SaveSignal::Complete,
                    });
                    actions.push(SaveAction::State {
                        path: path.clone(),
                        old: 2,
                        new: 0,
                    });
                }
                self.operations.remove(&generation);
            }
        }
        Ok(actions)
    }

    pub fn cancel(&mut self, generation: u64) -> io::Result<Vec<SaveAction>> {
        self.cancel_at(generation, Instant::now())
    }

    fn cancel_at(&mut self, generation: u64, now: Instant) -> io::Result<Vec<SaveAction>> {
        if self
            .operations
            .get(&generation)
            .is_some_and(|operation| operation.end_phase == EndPhase::StopSent)
        {
            return Err(invalid("Committed Stop cannot be cancelled"));
        }
        let operation = self
            .operations
            .remove(&generation)
            .ok_or_else(|| invalid("Unknown save generation"))?;
        self.queue.retain(|token| token.generation != generation);
        if self
            .interaction
            .as_ref()
            .is_some_and(|token| token.generation == generation)
        {
            self.interaction = None;
        }
        self.last_completion = Some(SaveCompletion {
            generation,
            completed: Vec::new(),
            successful: operation
                .members
                .iter()
                .filter(|(_, m)| m.phase == Phase::Done && m.success)
                .map(|(p, _)| p.clone())
                .collect(),
        });
        let mut actions = Vec::new();
        for (path, member) in operation.members {
            if operation.parameters.shutdown {
                actions.push(SaveAction::Send {
                    path: path.clone(),
                    signal: SaveSignal::Cancelled,
                });
            }
            let old = member.phase.state(!operation.global);
            let complete = matches!(member.phase, Phase::Done | Phase::EndDone | Phase::Stopped);
            actions.push(SaveAction::State {
                path: path.clone(),
                old,
                new: if complete { 0 } else { 3 },
            });
            // Cancelled, unacknowledged callbacks drain before another save can reuse this peer.
            // The original deadline still bounds a peer which never acknowledges cancellation.
            if !complete {
                self.draining.insert(
                    path.clone(),
                    (
                        SaveToken {
                            generation,
                            path,
                            transport: member.transport,
                        },
                        member
                            .deadline
                            .unwrap_or(now + SAVE_TIMEOUT)
                            .min(now + SAVE_TIMEOUT)
                            .min(operation.deadline),
                    ),
                );
            }
        }
        actions.push(SaveAction::Finished {
            generation,
            shutdown: operation.parameters.shutdown,
            success: false,
            prepared: false,
            global: operation.global,
        });
        actions.extend(self.grant_interaction()?);
        Ok(actions)
    }

    pub(super) fn admits_state(&self, path: &str, state: u32) -> bool {
        if state == 0 {
            return true;
        }
        if self.draining.contains_key(path) {
            return state == 3;
        }
        for operation in self.operations.values() {
            if let Some(member) = operation.members.get(path) {
                return member.phase.state(!operation.global) == state;
            }
        }
        state == 2
            && self
                .last_completion
                .as_ref()
                .is_some_and(|result| result.completed.iter().any(|completed| completed == path))
    }

    pub(super) fn admits_signal(&self, path: &str, signal: SaveSignal) -> bool {
        if matches!(signal, SaveSignal::Cancelled | SaveSignal::Complete) {
            return true;
        }
        self.operations.values().any(|operation| {
            operation
                .members
                .get(path)
                .is_some_and(|member| match signal {
                    SaveSignal::Save(_) => {
                        member.phase == Phase::Saving && operation.end_phase == EndPhase::None
                    }
                    SaveSignal::Interact => member.phase == Phase::Interacting,
                    SaveSignal::PhaseTwo => member.phase == Phase::PhaseTwo,
                    SaveSignal::EndSession => {
                        operation.end_phase == EndPhase::AwaitingReplies
                            && member.phase == Phase::EndPending
                    }
                    SaveSignal::Stop | SaveSignal::Die => {
                        operation.end_phase == EndPhase::StopSent && member.phase == Phase::Stopped
                    }
                    _ => false,
                })
        })
    }

    pub fn external_ready(
        &mut self,
        generation: u64,
        success: bool,
    ) -> io::Result<Vec<SaveAction>> {
        let operation = self
            .operations
            .get_mut(&generation)
            .filter(|operation| operation.external_pending && operation.end_phase == EndPhase::None)
            .ok_or_else(|| invalid("Stale external save barrier"))?;
        operation.external_pending = false;
        operation.external_success = success;
        self.advance(generation, Instant::now())
    }

    /// Only a current owner response can consume this receipt. A refusal cancels before Stop;
    /// reason text is bounded and retained for diagnostics rather than interpreted as authority.
    pub fn response(
        &mut self,
        token: &SaveToken,
        success: bool,
        reason: &str,
    ) -> io::Result<Vec<SaveAction>> {
        if !matches!(token.transport, ClientTransport::Dbus { .. })
            || reason.len() > MAX_RESPONSE_REASON_BYTES
            || reason.contains('\0')
        {
            return Err(invalid("Invalid D-Bus response owner or reason"));
        }
        if self.draining.contains_key(&token.path) {
            return self.done(token, success);
        }
        let operation = self
            .operations
            .get(&token.generation)
            .ok_or_else(|| invalid("Stale response generation"))?;
        let member = operation
            .members
            .get(&token.path)
            .filter(|member| member.transport == token.transport)
            .ok_or_else(|| invalid("Stale response transport"))?;
        if Instant::now() >= operation.deadline
            || member
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(invalid("End-session response deadline expired"));
        }
        if !matches!(member.phase, Phase::Saving | Phase::EndPending) {
            return Err(invalid("Duplicate or out-of-phase response"));
        }
        if !success {
            self.last_failure = Some(
                json!({"generation":token.generation,"path":token.path,"reason":reason,"phase":format!("{:?}",operation.end_phase)}),
            );
            let mut actions = self.cancel(token.generation)?;
            self.draining.remove(&token.path);
            actions.push(SaveAction::State {
                path: token.path.clone(),
                old: 3,
                new: 0,
            });
            return Ok(actions);
        }
        if operation.end_phase == EndPhase::AwaitingReplies {
            let operation = self.operations.get_mut(&token.generation).unwrap();
            let member = operation.members.get_mut(&token.path).unwrap();
            member.phase = Phase::EndDone;
            member.deadline = None;
            let mut actions = vec![SaveAction::State {
                path: token.path.clone(),
                old: 3,
                new: 2,
            }];
            actions.extend(self.advance_end(token.generation)?);
            Ok(actions)
        } else {
            self.done(token, true)
        }
    }

    /// Preparation is separate from the irreversible friendly protocol commit. This stage sends
    /// EndSession precedes Stop/Die; bounded final cleanup and OS actions remain separate.
    pub fn commit_end(&mut self, generation: u64, now: Instant) -> io::Result<Vec<SaveAction>> {
        let operation = self
            .operations
            .get_mut(&generation)
            .filter(|operation| {
                operation.prepared
                    && operation.parameters.shutdown
                    && operation.global
                    && operation.end_phase == EndPhase::None
            })
            .ok_or_else(|| invalid("End-session requires a prepared current operation"))?;
        let deadline = now
            .checked_add(SAVE_TIMEOUT)
            .ok_or_else(|| invalid("End-session deadline overflow"))?;
        if now >= operation.deadline {
            return Err(invalid("Prepared operation expired"));
        }
        operation.deadline = deadline;
        operation.end_phase = EndPhase::AwaitingReplies;
        let mut actions = Vec::new();
        for (path, member) in &mut operation.members {
            if matches!(member.transport, ClientTransport::Dbus { .. }) {
                member.phase = Phase::EndPending;
                member.deadline = Some(deadline);
                actions.push(SaveAction::State {
                    path: path.clone(),
                    old: 2,
                    new: 3,
                });
                actions.push(SaveAction::Send {
                    path: path.clone(),
                    signal: SaveSignal::EndSession,
                });
            }
        }
        actions.extend(self.advance_end(generation)?);
        Ok(actions)
    }

    fn advance_end(&mut self, generation: u64) -> io::Result<Vec<SaveAction>> {
        let operation = self
            .operations
            .get_mut(&generation)
            .ok_or_else(|| invalid("Unknown end-session generation"))?;
        if operation.end_phase != EndPhase::AwaitingReplies
            || operation.members.values().any(|member| {
                matches!(member.transport, ClientTransport::Dbus { .. })
                    && member.phase != Phase::EndDone
            })
        {
            return Ok(Vec::new());
        }
        operation.end_phase = EndPhase::StopSent;
        let mut actions = Vec::new();
        for (path, member) in &mut operation.members {
            member.phase = Phase::Stopped;
            member.deadline = None;
            actions.push(SaveAction::Send {
                path: path.clone(),
                signal: if matches!(member.transport, ClientTransport::Dbus { .. }) {
                    SaveSignal::Stop
                } else {
                    SaveSignal::Die
                },
            });
        }
        Ok(actions)
    }

    pub fn stop_tokens(&self, generation: u64) -> Option<Vec<SaveToken>> {
        let operation = self
            .operations
            .get(&generation)
            .filter(|o| o.end_phase == EndPhase::StopSent)?;
        Some(
            operation
                .members
                .iter()
                .map(|(path, member)| SaveToken {
                    generation,
                    path: path.clone(),
                    transport: member.transport.clone(),
                })
                .collect(),
        )
    }

    pub fn finish_end(&mut self, generation: u64) -> io::Result<()> {
        if self.stop_tokens(generation).is_none() {
            return Err(invalid("End-session has not committed Stop/Die"));
        }
        self.operations.remove(&generation);
        Ok(())
    }

    pub fn disconnected(&mut self, path: &str) -> io::Result<Vec<SaveAction>> {
        let Some(token) = self.token(path) else {
            return Ok(Vec::new());
        };
        if self.draining.remove(path).is_some() {
            return Ok(Vec::new());
        }
        if let Some(operation) = self.operations.get_mut(&token.generation) {
            if operation.end_phase != EndPhase::None
                && operation
                    .members
                    .get(path)
                    .is_some_and(|member| matches!(member.phase, Phase::EndDone | Phase::Stopped))
            {
                operation.members.remove(path);
                return self.advance_end(token.generation);
            }
        }
        if self.operations[&token.generation].parameters.shutdown {
            let actions = self.cancel(token.generation)?;
            self.draining.remove(path);
            return Ok(actions);
        }
        self.drop_checkpoint_member(&token, Instant::now())
    }

    fn drop_checkpoint_member(
        &mut self,
        token: &SaveToken,
        now: Instant,
    ) -> io::Result<Vec<SaveAction>> {
        let operation = self
            .operations
            .get_mut(&token.generation)
            .ok_or_else(|| invalid("Stale expired member"))?;
        operation.members.remove(&token.path);
        operation.failed = true;
        self.queue.retain(|entry| entry != token);
        if self.interaction.as_ref() == Some(token) {
            self.interaction = None;
        }
        let mut actions = self.advance(token.generation, now)?;
        actions.extend(self.grant_interaction()?);
        Ok(actions)
    }

    pub fn expire(&mut self, now: Instant) -> io::Result<Vec<SaveAction>> {
        let mut actions = Vec::new();
        let generations = self.operations.keys().copied().collect::<Vec<_>>();
        self.queue.retain(|token| {
            self.operations
                .get(&token.generation)
                .is_some_and(|operation| now < operation.deadline)
        });
        for generation in generations {
            let operation = &self.operations[&generation];
            if operation.end_phase == EndPhase::StopSent {
                continue;
            }
            let expired = operation
                .members
                .iter()
                .filter(|(_, member)| member.deadline.is_some_and(|deadline| now >= deadline))
                .map(|(path, member)| SaveToken {
                    generation,
                    path: path.clone(),
                    transport: member.transport.clone(),
                })
                .collect::<Vec<_>>();
            if now >= operation.deadline || (!expired.is_empty() && operation.parameters.shutdown) {
                self.last_failure =
                    Some(json!({"generation":generation,"reason":"Response deadline expired"}));
                actions.extend(self.cancel_at(generation, now)?);
            } else {
                // Remove all expired members before advancing the shared phase-two barrier.
                for token in &expired {
                    let operation = self.operations.get_mut(&generation).unwrap();
                    operation.members.remove(&token.path);
                    operation.failed = true;
                    actions.push(SaveAction::Retire(token.path.clone()));
                }
                if !expired.is_empty() {
                    self.last_failure = Some(
                        json!({"generation":generation,"reason":"Client response deadline expired","clients":expired.iter().map(|t| &t.path).collect::<Vec<_>>()}),
                    );
                    actions.extend(self.advance(generation, now)?);
                }
            }
        }
        let stale = self
            .draining
            .iter()
            .filter(|(_, (_, deadline))| now >= *deadline)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        for path in stale {
            self.draining.remove(&path);
            actions.push(SaveAction::Retire(path));
        }
        Ok(actions)
    }

    pub fn value(&self) -> Value {
        json!({"last_generation":self.next,"last_failure":self.last_failure,"response_timeout_ms":SAVE_TIMEOUT.as_millis(),"recovery_timeout_ms":SAVE_RECOVERY_TIMEOUT.as_millis(),"interaction_owner":self.interaction.as_ref().map(|t| &t.path),"interaction_queue":self.queue.iter().map(|t| &t.path).collect::<Vec<_>>(),"draining":self.draining.keys().collect::<Vec<_>>(),"operations":self.operations.iter().map(|(generation,operation)| json!({"generation":generation,"shutdown":operation.parameters.shutdown,"global":operation.global,"initial":operation.initial,"prepared":operation.prepared,"end_phase":format!("{:?}",operation.end_phase),"external_pending":operation.external_pending,"clients":operation.members.iter().map(|(path,member)| json!({"path":path,"state":member.phase.state(!operation.global),"success":member.success})).collect::<Vec<_>>()})).collect::<Vec<_>>()})
    }
}

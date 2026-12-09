//! Module: hexface.session_manager.lifecycle
//! Purpose: Admit literal cleanup commands once at committed session lifecycle boundaries.
//! Created: 2026-12-09
//! Architecture: Application policy supplies fresh environment and explicit event authority;
//! the private store durably claims attempts before spawning bounded, individually owned children.
use super::*;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

pub const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_JOBS: usize = 16;
const MAX_OBSERVATIONS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleKind {
    Discard,
    Resign,
    Shutdown,
}
impl LifecycleKind {
    pub fn property(self) -> &'static str {
        match self {
            Self::Discard => "DiscardCommand",
            Self::Resign => "ResignCommand",
            Self::Shutdown => "ShutdownCommand",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LifecycleCommand {
    pub kind: LifecycleKind,
    pub argv: Vec<String>,
    pub directory: Option<PathBuf>,
}
impl LifecycleCommand {
    pub fn from_properties(
        kind: LifecycleKind,
        properties: &SmProperties,
    ) -> io::Result<Option<Self>> {
        let Some(value) = properties.get(kind.property()) else {
            return Ok(None);
        };
        let SmValue::Strings(argv) = value else {
            return Err(invalid("Lifecycle command must be an argument vector"));
        };
        startup::validate_command(argv)?;
        let directory = match properties.get("CurrentDirectory") {
            Some(SmValue::String(s)) if !s.is_empty() => Some(PathBuf::from(s)),
            _ => None,
        };
        if directory
            .as_ref()
            .is_some_and(|p| !p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0))
        {
            return Err(invalid("Lifecycle working directory must be absolute"));
        }
        Ok(Some(Self {
            kind,
            argv: argv.clone(),
            directory,
        }))
    }
    /// Identical discard vectors/cwd represent the same resource, even after re-registration.
    /// A different named session retaining that resource delays discard rather than deleting it.
    pub fn resource(&self) -> String {
        json!({"kind":self.kind.property(),"argv":self.argv,"directory":self.directory}).to_string()
    }
}

struct Job {
    child: Child,
    deadline: Instant,
    key: String,
    kind: LifecycleKind,
}
#[derive(Default)]
pub struct LifecycleRunner {
    jobs: Vec<Job>,
    observations: Vec<Value>,
}
impl LifecycleRunner {
    fn record(&mut self, key: &str, kind: LifecycleKind, state: &str) {
        if self.observations.len() == MAX_OBSERVATIONS {
            self.observations.remove(0);
        }
        self.observations
            .push(json!({"receipt_bytes":key.len(),"kind":kind.property(),"state":state}));
    }
    pub fn admit(
        &mut self,
        store: &SessionStore,
        event: &str,
        command: LifecycleCommand,
        environment: &SessionEnvironment,
        now: Instant,
    ) -> io::Result<bool> {
        startup::validate_command(&command.argv)?;
        if command.directory.as_ref().is_some_and(|path| {
            !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0)
        }) {
            return Err(invalid("Lifecycle working directory must be absolute"));
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(invalid("Lifecycle command budget"));
        }
        let key = if command.kind == LifecycleKind::Discard {
            command.resource()
        } else {
            format!("{event}:{}", command.resource())
        };
        if !store.claim_effect(&key)? {
            return Ok(false);
        }
        let spawned = (|| -> io::Result<Child> {
            let program = startup::resolve_program(&command.argv[0], environment)
                .ok_or_else(|| invalid("Lifecycle executable unavailable"))?;
            let mut child = Command::new(program);
            environment.apply(&mut child);
            child.args(&command.argv[1..]);
            if let Some(directory) = &command.directory {
                child.current_dir(directory);
            }
            child
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        })();
        match spawned {
            Ok(child) => {
                self.record(&key, command.kind, "started");
                self.jobs.push(Job {
                    child,
                    deadline: now + LIFECYCLE_TIMEOUT,
                    key,
                    kind: command.kind,
                });
                Ok(true)
            }
            Err(error) => {
                self.record(&key, command.kind, "spawn-failed; receipt retained");
                Err(error)
            }
        }
    }
    pub fn poll(&mut self, now: Instant) -> io::Result<()> {
        let mut index = 0;
        while index < self.jobs.len() {
            let state = if let Some(status) = self.jobs[index].child.try_wait()? {
                Some(if status.success() {
                    "completed"
                } else {
                    "failed"
                })
            } else if now >= self.jobs[index].deadline {
                self.jobs[index].child.kill()?;
                self.jobs[index].child.wait()?;
                Some("timed-out")
            } else {
                None
            };
            if let Some(state) = state {
                let job = self.jobs.remove(index);
                self.record(&job.key, job.kind, state);
            } else {
                index += 1;
            }
        }
        Ok(())
    }
    pub fn active(&self) -> usize {
        self.jobs.len()
    }

    pub fn value(&self) -> Value {
        json!({"active":self.jobs.len(),"observations":self.observations,"timeout_ms":LIFECYCLE_TIMEOUT.as_millis(),"delivery":"durable at-most-once attempt; no automatic retry after uncertain completion"})
    }
}
impl Drop for LifecycleRunner {
    fn drop(&mut self) {
        for job in &mut self.jobs {
            if job.child.try_wait().ok().flatten().is_none() {
                let _ = job.child.kill();
                let _ = job.child.wait();
            }
        }
    }
}

//! One admitted transition per logind generation. Only the session may
//! submit the actual operation. A lost acknowledgement is never replayed.
use super::*;
use std::os::fd::OwnedFd;

pub(super) const COORDINATOR: &str = "org.hexface.ScreenSaver.Login";
pub(super) struct Delay {
    // Drop the inhibitor before releasing the session-wide lease.
    _fd: OwnedFd,
    _claim: Bus,
}
impl Delay {
    pub(super) fn acquire(address: &str, id: &str) -> io::Result<Self> {
        let mut claim = Bus::connect_address(address).map_err(other)?;
        if claim
            .request_name("org.hexface.SleepDelay", 4)
            .map_err(other)?
            != 1
        {
            return Err(other("sleep delay handoff pending"));
        }
        Ok(Self {
            _fd: input::inhibit(id, "sleep")?,
            _claim: claim,
        })
    }
}
const SAVER: Endpoint = SCREENSAVER.endpoints[0];
pub(super) const PATH: &str = "/org/freedesktop/login1";
pub(super) const INTERFACE: &str = "org.freedesktop.login1.Manager";
const TIMEOUT: Duration = Duration::from_secs(300);

/// Native coverage is separate from both visual activation and delegation.
pub fn verify_lock(bus: &mut Bus, id: &str) -> io::Result<()> {
    check(bus, SAVER.service, id)?;
    let result = call(
        bus,
        id,
        SAVER.path,
        "org.hexface.ScreenSaver.Status",
        "GetStatus",
        vec![],
    )?;
    let [status] = result.as_slice() else {
        return Err(invalid("invalid lock response"));
    };
    let values = dict(status)?;
    if values.get("Locked") != Some(&&B::Bool(true))
        || values.get("LockState") != Some(&&text("confirmed"))
    {
        return Err(other("locker did not confirm coverage"));
    }
    check(bus, SAVER.service, id)
}

/// Never call back into a power daemon that may be waiting for this session.
pub fn native_required(bus: &mut Bus) -> io::Result<bool> {
    Ok(owner(bus, SAVER.service)?.is_some())
}

pub fn confirm_lock(bus: &mut Bus) -> io::Result<String> {
    let id = require(bus, SAVER.service)?;
    if !call(bus, &id, SAVER.path, SAVER.interface, "Lock", vec![])?.is_empty() {
        return Err(invalid("unexpected lock reply"));
    }
    verify_lock(bus, &id)?;
    Ok(id)
}

#[derive(Clone, Copy)]
pub(super) enum Cause {
    Request,
    Button,
    Lid,
    Idle,
    Critical(bool),
}

#[derive(Default)]
pub(super) struct Sleep {
    pending: Option<(String, Instant)>,
    pub(super) entered: bool,
    delay: Option<(String, Delay)>,
    retry: Option<Instant>,
    resumes: u64,
}
impl Sleep {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn resumes(&self) -> u64 {
        self.resumes
    }
    pub fn accepted(&mut self, owner: String) {
        self.pending = Some((owner, Instant::now() + TIMEOUT));
    }
    pub fn lost(&mut self) {
        self.pending = None;
        self.entered = false;
        self.retry = None;
        self.delay = None;
    }
}

impl Manager {
    fn saver_coordinates(&mut self) -> bool {
        if let Some(value) = self.saver_coordinator {
            return value;
        }
        let Ok(id) = owner(&mut self.session, COORDINATOR) else {
            return false;
        };
        let result = id.is_some_and(|name| check(&mut self.session, SAVER.service, &name).is_ok());
        self.saver_coordinator = Some(result);
        result
    }
    pub(super) fn sleep_tick(&mut self) {
        if self
            .sleep
            .pending
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() >= *until)
        {
            eprintln!("Sleep observation timed out");
            self.resume();
        }
        if self.saver_coordinates() {
            self.sleep.delay = None;
            self.sleep.retry = None;
            return;
        }
        let lock = !self.valid || self.policy.lock.power || self.policy.lock.screensaver;
        let Some(id) = self
            .controls
            .login
            .as_deref()
            .filter(|_| lock && self.controls.active && !self.sleep.entered)
        else {
            self.sleep.delay = None;
            return;
        };
        if self
            .sleep
            .delay
            .as_ref()
            .is_some_and(|(name, _)| name == id)
            || self.sleep.retry.is_some_and(|t| t > Instant::now())
        {
            return;
        }
        self.sleep.retry = Some(Instant::now() + RETRY);
        match Delay::acquire(&self.address, id) {
            Ok(fd) => self.sleep.delay = Some((id.to_owned(), fd)),
            Err(e) => eprintln!("External sleep delay unavailable: {e}"),
        }
    }

    pub(super) fn prepare(&mut self, id: &str, entering: bool) {
        if entering {
            if self.sleep.entered {
                return;
            }
            self.sleep.accepted(id.to_owned());
            self.sleep.entered = true;
            // External requests have already been accepted by logind. A delay
            // inhibitor buys lock time but cannot veto another actor's sleep.
            self.saver_coordinator = None;
            if !self.saver_coordinates()
                && self.controls.active
                && (!self.valid || self.policy.lock.power || self.policy.lock.screensaver)
            {
                if let Err(e) = confirm_lock(&mut self.session) {
                    eprintln!("External sleep lock unconfirmed: {e}");
                }
            }
            self.sleep.delay = None;
        } else if self.sleep.entered
            && self
                .sleep
                .pending
                .as_ref()
                .is_some_and(|(owner, _)| owner == id)
        {
            self.sleep.resumes = self.sleep.resumes.saturating_add(1);
            self.resume();
        }
    }

    fn resume(&mut self) {
        self.sleep.lost();
        self.controls.resume(self.system.as_mut());
        self.devices_due = Instant::now();
        self.config_due = Instant::now();
        self.alerts.cancel_pending();
    }

    // D-Bus round trips queue incoming method calls. Don't dispatch an idle
    // action ahead of a waiting inhibitor or replay a competing sleep later.
    pub(super) fn check_queue(&mut self, idle: bool) -> io::Result<()> {
        for _ in 0..128 {
            if self.deferred.len() >= 512 {
                return Err(other("session queue full"));
            }
            let Some(msg) = self.session.receive(Duration::ZERO).map_err(other)? else {
                return Ok(());
            };
            if msg.kind == Kind::MethodCall
                && matches!(
                    msg.member.as_deref(),
                    Some("Suspend" | "Hibernate" | "HybridSleep")
                )
            {
                if msg.flags & 1 == 0 {
                    self.session
                        .reply_error(
                            &msg,
                            "org.freedesktop.DBus.Error.Failed",
                            vec![text("sleep already in progress")],
                        )
                        .map_err(other)?;
                }
                continue;
            }
            let cancel = idle
                && msg.kind == Kind::MethodCall
                && matches!(
                    msg.member.as_deref(),
                    Some("Inhibit" | "SetPresentation" | "Quit" | "Restart")
                );
            self.deferred.push_back(msg);
            if cancel {
                return Err(other("idle transition interrupted"));
            }
        }
        Err(other("session busy"))
    }

    pub(super) fn validate_cause(&mut self, op: Op, cause: Cause) -> io::Result<()> {
        let bus = self.system.as_mut().ok_or_else(|| other("no system bus"))?;
        let profile = Profile::read(&self.address).map_err(other)?;
        let policy = Policy::read(&profile).map_err(other)?;
        if !self.valid
            || policy != self.policy
            || Some(profile.owner()) != self.settings.as_ref().map(Profile::owner)
        {
            return Err(other("power settings changed"));
        }
        match cause {
            Cause::Request => (),
            Cause::Critical(automatic) => {
                let next = Inventory::read(bus)?;
                if (automatic && policy.action != Some(op))
                    || next.owner != self.inventory.owner
                    || next.level(policy.threshold) != Level::Critical
                {
                    return Err(other("critical conditions changed"));
                }
            }
            Cause::Idle | Cause::Lid | Cause::Button => {
                let login = owner(bus, input::LOGIN)?;
                if login != self.controls.login
                    || login
                        .as_deref()
                        .is_some_and(|id| !controls::session_active(bus, id))
                {
                    return Err(other("input ownership changed"));
                }
                if !matches!(cause, Cause::Button) {
                    let next = Inventory::read(bus)?;
                    if next.owner.is_none()
                        || next.owner != self.inventory.owner
                        || next.battery != self.inventory.battery
                    {
                        return Err(other("power source changed"));
                    }
                    if matches!(cause, Cause::Lid)
                        && (next.closed != Some(true)
                            || self.controls.display.layout() != Some(false))
                    {
                        return Err(other("lid conditions changed"));
                    }
                    if matches!(cause, Cause::Idle)
                        && (policy.presentation
                            || self.inhibitors.active()
                            || !self.controls.still_idle()?)
                    {
                        return Err(other("inactivity cancelled"));
                    }
                }
            }
        }
        Ok(())
    }
}

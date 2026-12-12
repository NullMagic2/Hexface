//! A worker owns one connection. Refresh after owner changes and at least
//! every 10 seconds while presenting (Cinnamon uses activity heartbeats).
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Locker {
    Xfce,
    Cinnamon,
    Mate,
    Freedesktop,
}
impl Locker {
    pub fn name(self) -> &'static str {
        match self {
            Self::Xfce => "org.xfce.ScreenSaver",
            Self::Cinnamon => "org.cinnamon.ScreenSaver",
            Self::Mate => "org.mate.ScreenSaver",
            Self::Freedesktop => "org.freedesktop.ScreenSaver",
        }
    }
    fn call(self, bus: &mut Bus, id: &str, member: &str, args: Vec<B>) -> io::Result<Vec<B>> {
        pinned(
            bus,
            id,
            &format!("/{}", self.name().replace('.', "/")),
            self.name(),
            member,
            args,
        )
    }
    pub fn active(bus: &mut Bus) -> io::Result<(Self, String)> {
        for provider in [Self::Xfce, Self::Cinnamon, Self::Mate, Self::Freedesktop] {
            if let Some(id) = owner(bus, provider.name())? {
                return Ok((provider, id));
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }
    pub fn lock(self, bus: &mut Bus, timeout: Duration) -> io::Result<String> {
        let id = owner(bus, self.name())?.ok_or(io::ErrorKind::NotFound)?;
        let args = if self == Self::Cinnamon {
            vec![B::String("Hexface".into())]
        } else {
            vec![]
        };
        if !self.call(bus, &id, "Lock", args)?.is_empty() {
            return Err(invalid("Locker Lock reply signature"));
        }
        let start = Instant::now();
        loop {
            check(bus, self.name(), &id)?;
            let state = self.call(bus, &id, "GetActive", vec![])?;
            check(bus, self.name(), &id)?;
            match state.as_slice() {
                [B::Bool(true)] => return Ok(id),
                [B::Bool(false)] => (),
                _ => return Err(invalid("Locker active reply signature")),
            }
            if start.elapsed() >= timeout {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(20))
        }
    }
}
struct Lease {
    locker: Locker,
    id: String,
    cookie: Option<u32>,
    last: Instant,
}
pub struct Inhibitors {
    bus: Bus,
    app: String,
    reason: String,
    nesting: usize,
    lease: Option<Lease>,
}
impl Inhibitors {
    pub fn new(bus: Bus, app: String, reason: String) -> Self {
        Self {
            bus,
            app,
            reason,
            nesting: 0,
            lease: None,
        }
    }
    pub fn acquire(&mut self) -> io::Result<()> {
        let count = self
            .nesting
            .checked_add(1)
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.ensure()?;
        self.nesting = count;
        Ok(())
    }
    pub fn refresh(&mut self) -> io::Result<()> {
        if self.nesting > 0 {
            self.ensure()?
        }
        Ok(())
    }
    fn ensure(&mut self) -> io::Result<()> {
        let (locker, id) = Locker::active(&mut self.bus)?;
        if let Some(old) = &mut self.lease {
            if old.locker == locker && old.id == id {
                if old.cookie.is_none() && old.last.elapsed() >= Duration::from_secs(15) {
                    locker.call(&mut self.bus, &id, "SimulateUserActivity", vec![])?;
                    old.last = Instant::now();
                }
                return check(&mut self.bus, locker.name(), &id);
            }
            self.clear()?;
        }
        let cookie = if locker == Locker::Cinnamon {
            locker.call(&mut self.bus, &id, "SimulateUserActivity", vec![])?;
            None
        } else {
            let reply = locker.call(
                &mut self.bus,
                &id,
                "Inhibit",
                vec![B::String(self.app.clone()), B::String(self.reason.clone())],
            )?;
            let [B::U32(cookie)] = reply.as_slice() else {
                return Err(invalid("missing inhibition cookie"));
            };
            Some(*cookie)
        };
        self.lease = Some(Lease {
            locker,
            id: id.clone(),
            cookie,
            last: Instant::now(),
        });
        if let Err(err) = check(&mut self.bus, locker.name(), &id) {
            let _ = self.clear();
            return Err(err);
        }
        Ok(())
    }
    fn clear(&mut self) -> io::Result<()> {
        if let Some(old) = &self.lease {
            if let Some(cookie) = old.cookie {
                // Send only to the original connection, even if it lost its name.
                if owner(&mut self.bus, &old.id)?.is_some() {
                    let reply = old.locker.call(
                        &mut self.bus,
                        &old.id,
                        "UnInhibit",
                        vec![B::U32(cookie)],
                    )?;
                    if !reply.is_empty() {
                        return Err(invalid("invalid UnInhibit reply"));
                    }
                }
            }
        }
        self.lease = None;
        Ok(())
    }
    pub fn release(&mut self) -> io::Result<()> {
        if self.nesting == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.nesting == 1 {
            self.clear()?
        }
        self.nesting -= 1;
        Ok(())
    }
}
impl Drop for Inhibitors {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

//! The saver can observe the lock worker, but cannot tell it to unlock.
use super::*;
use std::{
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{fs::FileTypeExt, net::UnixStream, process::CommandExt},
    },
    process::{Child, Command, Stdio},
};
mod auth;
mod keyboard;
mod policy;
mod prompt;
mod wayland;
mod wire;
mod x;
pub use auth::{helper, installed};
use prompt::{Action, Prompt};

enum Event {
    Wake,
    Submit,
    Back,
    Cancel,
    Next,
    Keyboard,
    Switch,
    Logout,
    Text(char),
    Click(u32, u32),
    Modifiers(bool, String),
    Reset,
}
struct Controller {
    prompt: Prompt,
    secret: auth::Secret,
    attempt: Option<auth::Attempt>,
    retry: Instant,
    last: Instant,
    started: Instant,
}
impl Controller {
    fn new(name: String) -> Self {
        let now = Instant::now();
        Self {
            prompt: Prompt {
                name,
                ..Default::default()
            },
            secret: Default::default(),
            attempt: None,
            last: now,
            retry: now,
            started: now,
        }
    }
    fn cancel(&mut self) {
        self.attempt = None;
        self.secret.clear();
        let p = &mut self.prompt;
        p.count = 0;
        p.visible = false;
        p.index = 0;
        p.busy = false;
        p.confirm = false;
        p.shift = false;
        p.message = "";
        p.buttons.clear();
    }
    fn denied(&mut self) {
        self.cancel();
        self.prompt.visible = true;
        self.prompt.message = "Unlock failed. Please try again.";
        self.retry = Instant::now() + Duration::from_secs(1);
    }
    fn event(&mut self, event: Event) -> bool {
        use Event as E;
        if matches!(event, E::Cancel | E::Reset) {
            let keep_visible = matches!(event, E::Reset) && self.prompt.visible;
            self.cancel();
            self.prompt.visible = keep_visible;
            return true;
        }
        let p = &mut self.prompt;
        if let E::Modifiers(caps, layout) = event {
            let changed = (caps != p.caps || layout != p.layout) && p.visible;
            p.caps = caps;
            p.layout = layout;
            return changed;
        }
        if p.busy {
            return false;
        }
        self.last = Instant::now();
        let wake = !p.visible;
        p.visible = true;
        let action = match event {
            E::Click(x, y) if !wake => p.hit(x, y),
            E::Submit => Some(p.buttons.get(p.index).map_or(Action::Submit, |x| x.1)),
            E::Back => Some(Action::Back),
            E::Keyboard => Some(Action::Keyboard),
            E::Switch => Some(Action::Switch),
            E::Logout => Some(Action::Logout),
            E::Text(c) => Some(Action::Type(c)),
            E::Next => {
                p.index = (p.index + 1) % p.buttons.len().max(1);
                return true;
            }
            _ => None,
        };
        let Some(action) = action else { return wake };
        if action != Action::Logout {
            p.confirm = false
        }
        p.index = 0;
        p.message = "";
        match action {
            Action::Space => self.secret.push(' '),
            Action::Type(c) => {
                self.secret.push(c);
                p.shift = false;
            }
            Action::Back => self.secret.pop(),
            Action::Shift => p.shift = !p.shift,
            Action::Keyboard if p.keyboard_allowed => p.keyboard = !p.keyboard,
            Action::Submit if self.secret.count() > 0 && self.last >= self.retry => {
                if let Ok(a) = auth::Attempt::start(&mut self.secret) {
                    self.attempt = Some(a);
                    p.busy = true
                } else {
                    self.denied();
                    return true;
                }
            }
            Action::Submit => p.message = "Enter a password and try again.",
            Action::Logout if p.logout && !p.confirm => {
                p.confirm = true;
                p.message = "Confirm to end this session."
            }
            Action::Switch if p.switch => return self.request(false),
            Action::Logout if p.logout => return self.request(true),
            _ => p.message = "Unavailable",
        }
        p.count = self.secret.count();
        true
    }
    fn request(&mut self, logout: bool) -> bool {
        self.cancel();
        if policy::perform(logout, self.started.elapsed()).is_err() {
            self.prompt.visible = true;
            self.prompt.message = "Session action unavailable.";
        }
        true
    }
    fn tick(&mut self, dirty: &mut bool) -> bool {
        if self.prompt.visible && self.last.elapsed() >= Duration::from_secs(60) {
            self.cancel();
            *dirty = true;
        }
        if let Some(verified) = self.attempt.as_mut().and_then(auth::Attempt::result) {
            if verified {
                return true;
            }
            self.denied();
            *dirty = true;
        }
        false
    }
}
enum Backend {
    X(x::XLock),
    Wayland(wayland::Lock),
}
impl Backend {
    fn ready(&self) -> bool {
        match self {
            Self::X(_) => true,
            Self::Wayland(w) => w.ready(),
        }
    }
    fn poll(&mut self, e: &mut Vec<Event>) -> io::Result<bool> {
        match self {
            Self::X(x) => x.poll(e),
            Self::Wayland(w) => w.poll(e),
        }
    }
    fn draw(&mut self, p: &mut Prompt) -> io::Result<()> {
        match self {
            Self::X(x) => x.draw(p),
            Self::Wayland(w) => w.draw(p),
        }
    }
}
pub fn run() -> io::Result<()> {
    if !std::fs::metadata("/proc/self/fd/1")?
        .file_type()
        .is_socket()
        || !installed()
    {
        return Err(other(
            "locker requires a private channel and an installed PAM policy",
        ));
    }
    auth::protect()?;
    let _guard = hexface_core::services::signals::Guard::install(&[1, 2, 3, 15])?;
    let mut c = Controller::new(auth::username()?.to_string_lossy().into_owned());
    c.prompt.render(800, 600, 120)?;
    c.cancel();
    let mut backend = if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
    {
        Backend::Wayland(wayland::Lock::open()?)
    } else {
        Backend::X(x::XLock::open()?)
    };
    let mut dirty = true;
    let mut confirmed = false;
    let mut next = Instant::now();
    let mut report = io::stdout().lock();
    loop {
        let mut events = vec![];
        match backend.poll(&mut events) {
            Ok(changed) => dirty |= changed,
            Err(e) => {
                let Backend::X(x) = &mut backend else {
                    return Err(e);
                };
                c.cancel();
                let _ = report.write_all(b"P");
                let _ = report.flush();
                confirmed = false;
                // Do not drop a live X cover because a grab was displaced.
                loop {
                    if x.recover().is_ok() {
                        break;
                    }
                    if let Ok(replacement) = x::XLock::open() {
                        *x = replacement;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250))
                }
                dirty = true;
                continue;
            }
        }
        if !confirmed || !backend.ready() {
            for e in events.drain(..) {
                if matches!(e, Event::Modifiers(..) | Event::Reset | Event::Cancel) {
                    dirty |= c.event(e);
                }
            }
        }
        if confirmed && backend.ready() {
            for e in events {
                dirty |= c.event(e)
            }
            if c.tick(&mut dirty) {
                if let Backend::Wayland(w) = &mut backend {
                    w.unlock()?
                }
                drop(backend);
                let _ = report.write_all(b"U");
                let _ = report.flush();
                return Ok(());
            }
        } else if c.prompt.visible && c.last.elapsed() >= Duration::from_secs(60) {
            c.cancel();
            dirty = true;
        } else if confirmed {
            // Keep the prompt on the surviving output. A pending
            // authentication cannot straddle a coverage change.
            if c.attempt.is_some() {
                c.event(Event::Reset);
            }
            dirty = true
        }
        if dirty {
            if let Err(e) = backend.draw(&mut c.prompt) {
                if !confirmed {
                    return Err(e);
                }
                c.cancel();
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            dirty = false;
        }
        if confirmed != backend.ready() {
            confirmed = !confirmed;
            let _ = report.write_all(if confirmed { b"C" } else { b"P" });
            let _ = report.flush();
        }
        if confirmed && Instant::now() >= next {
            dirty |= policy::refresh(&mut c.prompt, c.started.elapsed());
            next = Instant::now() + Duration::from_secs(3);
        }
        std::thread::sleep(Duration::from_millis(24))
    }
}
pub(super) struct Worker {
    child: Child,
    channel: UnixStream,
    pub confirmed: bool,
    unlocked: bool,
}
impl Worker {
    pub fn start() -> io::Result<Self> {
        let (channel, child_channel) = UnixStream::pair()?;
        channel.set_nonblocking(true)?;
        let child = Command::new("/proc/self/exe")
            .arg("--lock-worker")
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(child_channel)))
            .process_group(0)
            .spawn()?;
        Ok(Self {
            child,
            channel,
            confirmed: false,
            unlocked: false,
        })
    }
    pub fn poll(&mut self) -> io::Result<bool> {
        let status = self.child.try_wait()?;
        let mut buf = [0; 64];
        loop {
            match self.channel.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for b in &buf[..n] {
                        match b {
                            b'C' => self.confirmed = true,
                            b'P' => self.confirmed = false,
                            b'U' => {
                                self.unlocked = true;
                                self.confirmed = false
                            }
                            _ => return Err(invalid("lock worker response")),
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        match status {
            Some(r) if r.success() && self.unlocked => Ok(true),
            Some(_) => Err(other("lock worker exited without authentication")),
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_receipts() -> io::Result<()> {
        for (receipt, success) in [(b"U", true), (b"P", false)] {
            let (channel, mut peer) = UnixStream::pair()?;
            channel.set_nonblocking(true)?;
            let child = Command::new("cat").stdin(Stdio::piped()).spawn()?;
            let mut w = Worker {
                child,
                channel,
                confirmed: false,
                unlocked: false,
            };
            for (code, locked) in [(b"C", true), (b"P", false), (b"C", true)] {
                peer.write_all(code)?;
                assert!(!w.poll()?);
                assert_eq!(w.confirmed, locked);
            }
            peer.write_all(receipt)?;
            drop(w.child.stdin.take());
            w.child.wait()?;
            if success {
                assert!(w.poll()?)
            } else {
                assert!(w.poll().is_err())
            }
        }
        Ok(())
    }
    #[test]
    fn prompt_feedback_and_timeout() -> io::Result<()> {
        let mut c = Controller::new("Fixture".into());
        c.event(Event::Modifiers(true, "English".into()));
        c.event(Event::Text('é'));
        c.event(Event::Text('λ'));
        c.event(Event::Back);
        assert_eq!(c.secret.count(), 1);
        assert!(c.prompt.caps);
        c.event(Event::Reset);
        assert!(c.prompt.visible && c.secret.count() == 0);
        c.event(Event::Modifiers(false, "Portuguese".into()));
        assert_eq!(c.prompt.layout, "Portuguese");
        c.event(Event::Switch);
        c.event(Event::Keyboard);
        assert!(!c.prompt.keyboard && !c.prompt.switch);
        c.prompt.keyboard_allowed = true;
        c.event(Event::Keyboard);
        for scale in [120, 150, 240] {
            let canvas = c.prompt.render(1920, 1080, scale)?;
            assert_eq!(canvas.w, 416 * scale / 120);
            assert!(canvas.data.iter().all(|p| p >> 24 == 255));
            assert!(canvas.data.iter().any(|p| p & 0xffffff == 0xffffff));
            assert_eq!(
                c.prompt.hit(50 * scale / 120, 180 * scale / 120),
                Some(Action::Submit)
            );
            assert!(!c.prompt.buttons.iter().any(|(_, a)| *a == Action::Switch));
        }
        c.last -= Duration::from_secs(61);
        assert!(!c.tick(&mut false));
        assert!(!c.prompt.visible && c.secret.count() == 0);
        Ok(())
    }
    #[test]
    fn cancel_deny_retry() -> io::Result<()> {
        let mut c = Controller::new("Fixture".into());
        c.attempt = Some(auth::Attempt::launch(
            Command::new("sleep").arg("5"),
            &c.secret,
        )?);
        c.event(Event::Cancel);
        assert!(c.attempt.is_none() && !c.tick(&mut false));
        for (script, want) in [
            ("cat >/dev/null; exit 1", false),
            ("cat >/dev/null; printf 'verified\\n'", true),
        ] {
            c.attempt = Some(auth::Attempt::launch(
                Command::new("sh").args(["-c", script]),
                &c.secret,
            )?);
            loop {
                let verified = c.tick(&mut false);
                if verified || c.attempt.is_none() {
                    assert_eq!(verified, want);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5))
            }
        }
        Ok(())
    }
}

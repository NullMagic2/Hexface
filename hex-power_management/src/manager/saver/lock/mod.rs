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
mod backdrop;
mod keyboard;
mod layout;
pub mod keycaps;
pub mod virtual_keyboard;
mod policy;
mod prompt;
mod wayland;
mod wire;
mod x;
pub use auth::{helper, installed};
use prompt::{Action, Prompt};

fn display_text(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(160)
        .collect()
}
enum Event {
    Wake,
    Submit,
    Back,
    Cancel,
    Next,
    Previous,
    Move(i32, i32),
    Nudge(i32, i32),
    Motion(i32, i32),
    Release,
    Layouts,
    Keyboard,
    Switch,
    Logout,
    Text(char),
    Click(u32, u32),
    Modifiers(bool, String, layout::Keys),
    Symbol(u32),
    Reset,
}
struct Controller {
    prompt: Prompt,
    compose: keyboard::Compose,
    secret: auth::Secret,
    attempt: Option<auth::Attempt>,
    submitted: bool,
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
            compose: Default::default(),
            secret: Default::default(),
            submitted: false,
            attempt: None,
            last: now,
            retry: now,
            started: now,
        }
    }
    fn cancel(&mut self) {
        self.attempt = None;
        self.submitted = false;
        self.compose.clear();
        self.secret.clear();
        let p = &mut self.prompt;
        p.count = 0;
        p.question.clear();
        p.notice.clear();
        p.echo = false;
        p.plain.clear();
        p.visible = false;
        p.index = 0;
        p.busy = false;
        p.confirm = false;
        p.modifiers = 0;
        p.ctrl = false;
        p.message = "";
        p.buttons.clear();
        p.placement.end();
        p.menu = None;
        p.selection = None;
    }
    fn denied(&mut self) {
        self.cancel();
        self.prompt.visible = true;
        self.prompt.message = "Unlock failed. Please try again.";
        self.retry = Instant::now() + Duration::from_secs(1);
    }
    fn event(&mut self, event: Event) -> bool {
        use Event as E;
        if matches!(event, E::Cancel) && self.prompt.menu.take().is_some() {
            self.prompt.buttons.clear();
            return true;
        }
        if matches!(event, E::Cancel | E::Reset) {
            let keep_visible = matches!(event, E::Reset) && self.prompt.visible;
            self.cancel();
            self.prompt.visible = keep_visible;
            return true;
        }
        let p = &mut self.prompt;
        if let E::Modifiers(caps, layout, keys) = event {
            let changed = caps != p.caps || layout != p.layout || keys != p.keys;
            if layout != p.layout || keys.rows != p.keys.rows {
                p.index = 0;
                p.buttons.clear();
                p.modifiers = 0;
                p.ctrl = false;
                self.compose.clear();
            }
            p.keys = keys;
            p.caps = caps;
            p.layout = layout;
            return changed;
        }
        match event {
            E::Release => {
                p.placement.end();
                return false;
            }
            E::Motion(x, y) => return p.keyboard && p.placement.motion(x, y),
            E::Nudge(x, y) if p.keyboard && p.menu.is_none() => return p.placement.nudge(x, y),
            E::Click(x, y) if p.keyboard && p.menu.is_none() && p.placement.start(x, y) => {
                return false;
            }
            _ => (),
        }
        if p.busy {
            return false;
        }
        self.last = Instant::now();
        let wake = !p.visible;
        p.visible = true;
        if let Some(cursor) = p.menu {
            let n = p.layouts.len().max(1);
            let new = match event {
                E::Next | E::Move(0, 1) | E::Move(1, 0) => Some((cursor + 1) % n),
                E::Previous | E::Move(0, -1) | E::Move(-1, 0) => Some((cursor + n - 1) % n),
                E::Click(x, y) => {
                    if let Some(Action::Select(i)) = p.hit(x, y) {
                        p.selection = Some(i)
                    }
                    None
                }
                E::Submit => {
                    p.selection = Some(cursor);
                    None
                }
                E::Layouts => None,
                _ => return false,
            };
            p.menu = new;
            if new.is_none() {
                p.buttons.clear();
                p.index = 0;
            }
            return true;
        }
        let action = match event {
            E::Click(x, y) => p.hit(x, y),
            E::Submit => Some(p.buttons.get(p.index).map_or(Action::Submit, |x| x.1)),
            E::Back => Some(Action::Back),
            E::Keyboard => Some(Action::Keyboard),
            E::Switch => Some(Action::Switch),
            E::Logout => Some(Action::Logout),
            E::Text(c) => Some(Action::Type(c)),
            E::Symbol(s) => Some(Action::Symbol(s)),
            E::Layouts => Some(Action::Layouts),
            E::Move(x, y) => {
                p.move_focus(x, y);
                return true;
            }
            E::Next | E::Previous => {
                let n = p.buttons.len().max(1);
                p.index = (p.index + if matches!(event, E::Next) { 1 } else { n - 1 }) % n;
                return true;
            }
            _ => None,
        };
        let Some(action) = action else { return wake };
        if action != Action::Logout {
            p.confirm = false
        }
        if !matches!(event, E::Submit)
            || matches!(
                action,
                Action::Submit
                    | Action::Keyboard
                    | Action::Layouts
                    | Action::Logout
                    | Action::Switch
            )
        {
            p.index = 0;
        }
        p.message = "";
        let action = if let Action::Key(row, col) = action {
            let Some(sym) = p
                .keys
                .rows
                .get(row)
                .and_then(|r| r.get(col))
                .and_then(|key| key.face.symbol(p.layer()))
            else {
                return wake;
            };
            let Some(ch) = keyboard::caption(sym) else {
                return wake;
            };
            if p.ctrl {
                // Editing commands stay inside the prompt. Do not emit desktop shortcuts.
                p.release_modifiers();
                match ch {
                    'u' | 'U' => Action::Clear,
                    'h' | 'H' => Action::Back,
                    _ => return true,
                }
            } else {
                Action::Symbol(sym)
            }
        } else {
            action
        };
        match action {
            Action::Type(ch) => {
                self.compose.character(ch, &mut self.secret);
                p.release_modifiers();
            }
            Action::Symbol(sym) => {
                self.compose.feed(sym, &mut self.secret);
                p.release_modifiers();
            }
            Action::Clear => {
                self.compose.clear();
                self.secret.clear();
            }
            Action::Back => {
                if self.compose.pending() {
                    self.compose.clear();
                } else if p.ctrl {
                    self.secret.clear();
                } else {
                    self.secret.pop();
                }
                p.release_modifiers();
            }
            Action::AltGr => p.modifiers ^= layout::LEVEL3,
            Action::Alt => p.modifiers ^= layout::ALT,
            Action::Shift => p.modifiers ^= layout::SHIFT,
            Action::Caps => p.modifiers ^= layout::CAPS,
            Action::Ctrl => p.ctrl = !p.ctrl,
            Action::Tab => {
                let n = p.buttons.len().max(1);
                p.index = (p.index
                    + if p.layer() & layout::SHIFT != 0 {
                        n - 1
                    } else {
                        1
                    })
                    % n;
                p.release_modifiers();
            }
            Action::Keyboard if p.keyboard_allowed => {
                p.placement.end();
                p.modifiers = 0;
                p.ctrl = false;
                p.keyboard = !p.keyboard;
                p.buttons.clear();
            }
            Action::Layouts if p.layouts.len() > 1 => {
                p.menu = Some(p.layouts.iter().position(|s| s == &p.layout).unwrap_or(0));
                p.buttons.clear();
            }
            Action::Submit if self.secret.count() > 0 && self.last >= self.retry => {
                self.compose.clear();
                let answered = self
                    .attempt
                    .as_mut()
                    .is_some_and(|a| a.answer(&self.secret).is_ok());
                self.secret.clear();
                p.plain.clear();
                p.echo = false;
                p.question.clear();
                p.notice.clear();
                if answered {
                    self.submitted = true;
                    p.busy = true
                } else {
                    self.denied();
                    return true;
                }
            }
            Action::Submit => p.message = "Enter a response and try again.",
            Action::Logout if p.logout && !p.confirm => {
                p.confirm = true;
                p.message = "Confirm to end this session."
            }
            Action::Switch if p.switch => return self.request(false),
            Action::Logout if p.logout => return self.request(true),
            _ => p.message = "Unavailable",
        }
        if p.echo {
            p.plain = self.secret.visible_text().to_owned()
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
            if verified && self.submitted {
                return true;
            }
            let notice = self
                .attempt
                .as_mut()
                .map(|a| std::mem::take(&mut a.notice))
                .unwrap_or_default();
            self.denied();
            self.prompt.notice = notice;
            if !self.prompt.notice.is_empty() {
                self.prompt.message = ""
            }
            *dirty = true;
        }
        if let Some(attempt) = &mut self.attempt {
            if let Some((echo, question)) = attempt.question.take() {
                // Never reveal type-ahead intended for a masked prompt.
                if echo || self.submitted {
                    self.secret.clear();
                    self.prompt.count = 0;
                }
                self.prompt.message = "";
                self.prompt.echo = echo;
                self.prompt.question = question;
                self.prompt.busy = false;
                self.last = Instant::now();
                *dirty = true;
            }
            if attempt.notice != self.prompt.notice {
                self.prompt.notice.clone_from(&attempt.notice);
                *dirty = true
            }
        }
        false
    }
}
enum Backend {
    X(x::XLock),
    Wayland(wayland::Lock),
}
impl Backend {
    fn keyboard(&mut self) -> Option<&mut keyboard::Keyboard> {
        match self {
            Self::X(x) => Some(&mut x.keyboard),
            Self::Wayland(w) => w.keyboard(),
        }
    }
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
#[cfg(test)]
fn clock(
    now: i64,
    zone: &hexface_core::local_time::LocalTimeZone,
    locale: &hexface_core::local_time::LocaleTime,
) -> String {
    let local = now.saturating_add(i64::from(zone.offset_at(now)));
    let date = hexface_core::local_time::CivilDate::from_days_since_epoch(local.div_euclid(86400));
    let minutes = local.rem_euclid(86400) / 60;
    format!(
        "{}   {:02}:{:02}",
        locale.format_date("%x", date),
        minutes / 60,
        minutes % 60
    )
}
fn clock_display(
    now: i64,
    zone: &hexface_core::local_time::LocalTimeZone,
    locale: &hexface_core::local_time::LocaleTime,
) -> (String, String) {
    let local = now.saturating_add(i64::from(zone.offset_at(now)));
    let date = hexface_core::local_time::CivilDate::from_days_since_epoch(local.div_euclid(86400));
    let minutes = local.rem_euclid(86400) / 60;
    let time = format!("{:02}:{:02}", minutes / 60, minutes % 60);
    let long = format!(
        "{}   {time}",
        locale.format_date("%A, %B %e", date).replace("  ", " ")
    );
    let short = format!("{}   {time}", locale.format_date("%e %b", date).trim());
    (long, short)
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
    let (login, name) = auth::account()?;
    let mut c = Controller::new(name);
    let (send, artwork) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("lock-artwork".into())
        .spawn(move || {
            let _ = send.send(backdrop::Artwork::load(&login.to_string_lossy()));
        });
    c.prompt.render(800, 600, 120)?;
    c.cancel();
    c.prompt.visible = true;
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
    use hexface_core::local_time::{LocalTimeZone, LocaleTime, unix_now};
    use std::os::fd::AsFd;
    let status = std::os::unix::net::UnixDatagram::from(io::stdin().as_fd().try_clone_to_owned()?);
    status.set_nonblocking(true)?;
    let mut expiry = Instant::now();
    let locale = LocaleTime::from_environment();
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
        if let Ok(art) = artwork.try_recv() {
            c.prompt.artwork = art;
            c.prompt.background = None;
            dirty = true;
        }
        let layouts = backend
            .keyboard()
            .map(|k| k.layouts.as_slice())
            .unwrap_or_default();
        if c.prompt.layouts != layouts {
            c.prompt.layouts = layouts.to_vec();
            c.prompt.menu = None;
            dirty = true;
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
                dirty |= c.event(e);
                if let Some(index) = c.prompt.selection.take() {
                    if let Some(change) = backend.keyboard().and_then(|k| k.select(index)) {
                        c.compose.clear();
                        c.event(change);
                    }
                    // Further input in this batch was decoded with the old layout.
                    break;
                }
            }
            if c.prompt.visible
                && c.last >= c.retry
                && c.attempt.is_none()
                && Instant::now() >= c.retry
            {
                match auth::Attempt::start() {
                    Ok(a) => {
                        c.attempt = Some(a);
                        c.prompt.busy = true;
                        dirty = true;
                    }
                    Err(_) => {
                        c.denied();
                        dirty = true;
                    }
                }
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
        if confirmed && Instant::now() >= next {
            dirty |= policy::refresh(&mut c.prompt, c.started.elapsed());
            let (long, short) = clock_display(unix_now(), &LocalTimeZone::local(), &locale);
            if c.prompt.clock != long || c.prompt.clock_short != short {
                c.prompt.clock = long;
                c.prompt.clock_short = short;
                dirty = true
            }
            next = Instant::now() + Duration::from_secs(3);
        }
        let mut packet = [0; 768];
        for _ in 0..8 {
            let Ok(n) = status.recv(&mut packet) else {
                break;
            };
            if c.prompt.allow_status {
                c.prompt.status = display_text(&String::from_utf8_lossy(&packet[..n]));
                expiry = Instant::now() + Duration::from_secs(20);
                dirty = true;
            }
        }
        if Instant::now() >= expiry && !c.prompt.status.is_empty() {
            c.prompt.status.clear();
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
        std::thread::sleep(Duration::from_millis(24))
    }
}
pub(super) struct Worker {
    child: Child,
    channel: UnixStream,
    status: Option<std::os::unix::net::UnixDatagram>,
    pub confirmed: bool,
    unlocked: bool,
}
impl Worker {
    pub fn start() -> io::Result<Self> {
        let (channel, child_channel) = UnixStream::pair()?;
        let (status, receiver) = std::os::unix::net::UnixDatagram::pair()?;
        status.set_nonblocking(true)?;
        channel.set_nonblocking(true)?;
        let child = Command::new("/proc/self/exe")
            .arg("--lock-worker")
            .stdin(Stdio::from(OwnedFd::from(receiver)))
            .stdout(Stdio::from(OwnedFd::from(child_channel)))
            .process_group(0)
            .spawn()?;
        Ok(Self {
            child,
            channel,
            status: Some(status),
            confirmed: false,
            unlocked: false,
        })
    }
    // Display-only datagrams have no route to the authentication stream.
    pub fn show_status(&self, summary: &str) {
        if let Some(socket) = &self.status {
            let _ = socket.send(display_text(summary).as_bytes());
        }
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
    #[ignore = "private recording login1 and synthetic worker receipts only"]
    fn private_login_receipts() -> io::Result<()> {
        let root = std::env::var("HEXFACE_PRIVATE_LOGIN").unwrap();
        for kind in ["SESSION", "SYSTEM"] {
            assert_eq!(
                std::env::var(format!("DBUS_{kind}_BUS_ADDRESS")).unwrap(),
                format!("unix:path={root}/{}.sock", kind.to_ascii_lowercase())
            );
        }
        let mut saver = super::super::Saver::open()?;
        let (channel, peer) = UnixStream::pair()?;
        channel.set_nonblocking(true)?;
        let child = Command::new("/usr/bin/cat")
            .stdin(Stdio::inherit())
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .spawn()?;
        saver.native = Some(Worker {
            channel,
            child,
            status: None,
            confirmed: false,
            unlocked: false,
        });
        let deadline = Instant::now() + Duration::from_secs(18);
        while saver.native.is_some() {
            if Instant::now() >= deadline {
                return Err(other("fixture timed out"));
            }
            saver.tick()?;
            if let Some(msg) = saver
                .bus
                .receive(Duration::from_millis(20))
                .map_err(other)?
            {
                match msg.kind {
                    Kind::MethodCall => saver.handle(&msg)?,
                    Kind::Signal => saver.signal(&msg),
                    _ => (),
                }
            }
        }
        saver.login_tick();
        assert!(!saver.failed);
        Ok(())
    }
    #[test]
    fn worker_receipts() -> io::Result<()> {
        for (receipt, success) in [(b"U", true), (b"P", false)] {
            let (channel, mut peer) = UnixStream::pair()?;
            channel.set_nonblocking(true)?;
            let child = Command::new("cat").stdin(Stdio::piped()).spawn()?;
            let mut w = Worker {
                status: None,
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
        c.event(Event::Modifiers(true, "English".into(), Default::default()));
        c.event(Event::Text('é'));
        c.event(Event::Text('λ'));
        c.event(Event::Back);
        assert_eq!(c.secret.count(), 1);
        assert!(c.prompt.caps);
        c.event(Event::Reset);
        assert!(c.prompt.visible && c.secret.count() == 0);
        c.event(Event::Modifiers(
            false,
            "Portuguese".into(),
            Default::default(),
        ));
        assert_eq!(c.prompt.layout, "Portuguese");
        c.event(Event::Switch);
        c.event(Event::Keyboard);
        assert!(!c.prompt.keyboard && !c.prompt.switch);
        c.prompt.keyboard_allowed = true;
        c.event(Event::Keyboard);
        for scale in [120, 150, 240] {
            let canvas = c.prompt.render(1920, 1080, scale)?;
            assert_eq!((canvas.w, canvas.h), (1920, 1080));
            assert!(canvas.data.iter().all(|p| p >> 24 == 255));
            assert!(canvas.data.iter().any(|p| p & 0xffffff == 0xffffff));
            assert_eq!(
                {
                    let ([x, y, w, h], _) = c.prompt.buttons[0];
                    c.prompt.hit(x + w / 2, y + h / 2)
                },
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
        c.attempt = Some(auth::Attempt::launch(Command::new("sleep").arg("5"))?);
        c.event(Event::Cancel);
        assert!(c.attempt.is_none() && !c.tick(&mut false));
        for (script, want) in [("exit 1", false), ("printf 'verified\\n'", true)] {
            c.attempt = Some(auth::Attempt::launch(
                Command::new("sh").args(["-c", script]),
            )?);
            c.submitted = true;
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

#[test]
fn sequential_prompts_and_cancellation() -> io::Result<()> {
    const PEER: &str = r#"
import struct,sys
for style,label,expected in [(4,b'Information',None),(1,b'First',b'abc'),(2,b'Second',b'xyz')]:
    sys.stdout.buffer.write(struct.pack('<BH',style,len(label))+label)
    sys.stdout.buffer.flush()
    if expected is not None:
        length=struct.unpack('<H',sys.stdin.buffer.read(2))[0]
        assert sys.stdin.buffer.read(length)==expected
sys.stdout.buffer.write(b'verified\n')
"#;
    for cancel in [1, 2, 0] {
        let mut c = Controller::new("Fixture".into());
        c.attempt = Some(auth::Attempt::launch(
            Command::new("/usr/bin/python3").args(["-I", "-c", PEER]),
        )?);
        c.prompt.visible = true;
        c.prompt.busy = true;
        let began = Instant::now();
        for (i, title, value) in [(1, "First", "abc"), (2, "Second", "xyz")] {
            while c.prompt.question != title {
                assert!(
                    !c.tick(&mut false)
                        && c.attempt.is_some()
                        && began.elapsed() < Duration::from_secs(3)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(c.secret.count(), 0);
            if i == 1 {
                assert_eq!(c.prompt.notice, "Information")
            }
            for ch in value.chars() {
                c.event(Event::Text(ch));
            }
            assert_eq!(c.prompt.plain, if i == 1 { "" } else { value });
            if cancel == i {
                c.event(Event::Cancel);
                assert!(c.attempt.is_none() && !c.tick(&mut false) && c.secret.count() == 0);
                break;
            }
            c.event(Event::Submit);
            assert!(c.secret.count() == 0 && c.prompt.busy && c.prompt.plain.is_empty());
        }
        if cancel == 0 {
            while !c.tick(&mut false) {
                assert!(c.attempt.is_some() && began.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5))
            }
        }
    }
    Ok(())
}

#[test]
fn local_clock_and_private_status() -> io::Result<()> {
    use hexface_core::local_time::{LocalTimeZone, LocaleTime};
    let mut locale = LocaleTime::c_locale();
    let utc = LocalTimeZone::utc();
    assert!(clock(86399, &utc, &locale).ends_with("23:59"));
    let next = clock(86400, &utc, &locale);
    assert!(next.ends_with("00:00"));
    locale.date_format = "%d/%m/%Y".into();
    assert_ne!(next, clock(86400, &utc, &locale));
    assert!(clock(86400, &utc, &locale).starts_with("02/01/1970"));
    let mut p = Prompt {
        clock: next,
        ..Default::default()
    };
    let base = p.render(630, 480, 180)?.data;
    p.status = display_text(&"A\n\u{202e}B".repeat(300));
    assert_eq!(p.status.chars().count(), 160);
    assert_eq!(base, p.render(630, 480, 180)?.data);
    p.allow_status = true;
    assert_ne!(base, p.render(630, 480, 180)?.data);
    Ok(())
}

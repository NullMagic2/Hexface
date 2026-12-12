//! One watcher owns each child. Startup feedback has a separate deadline
//! and can end long before the child exits.
use hextk::wayland::{Client, input::InputReceipt};
use std::{
    io,
    path::Path,
    process::{Child, Command, ExitStatus},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub enum Startup {
    #[default]
    None,
    X11 {
        display: String,
        id: Option<String>,
    },
    Wayland {
        token: Option<String>,
    },
}
impl Startup {
    pub fn wayland(client: &mut Client, receipt: Option<&InputReceipt>) -> io::Result<Self> {
        let token = receipt
            .map(|r| client.launch_token(r))
            .transpose()?
            .flatten();
        Ok(Self::Wayland { token })
    }
    fn apply(self, cmd: &mut Command) {
        cmd.env_remove("DESKTOP_STARTUP_ID")
            .env_remove("XDG_ACTIVATION_TOKEN");
        match self {
            Self::None => (),
            Self::X11 { display, id } => {
                cmd.env("DISPLAY", display);
                if let Some(id) = id.filter(|s| !s.is_empty()) {
                    cmd.env("DESKTOP_STARTUP_ID", id);
                }
            }
            Self::Wayland { token } => {
                cmd.env_remove("DISPLAY").env_remove("XAUTHORITY");
                if let Some(token) = token.filter(|s| !s.is_empty()) {
                    cmd.env("XDG_ACTIVATION_TOKEN", token);
                }
            }
        }
    }
}

/// Build from an argument vector without a shell. An absent or invalid
/// working directory leaves the current directory in effect.
pub fn command(argv: &[String], cwd: Option<&Path>) -> io::Result<Command> {
    let Some((program, args)) = argv.split_first().filter(|(p, _)| !p.is_empty()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty launch program",
        ));
    };
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd.filter(|p| p.is_dir()) {
        cmd.current_dir(dir);
    }
    Ok(cmd)
}

pub struct Feedback {
    timeout: Duration,
    finish: Option<Box<dyn FnOnce() + Send>>,
}
impl Feedback {
    pub fn new(finish: impl FnOnce() + Send + 'static) -> Self {
        Self {
            timeout: Duration::from_secs(30),
            finish: Some(Box::new(finish)),
        }
    }
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}
impl Drop for Feedback {
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            // A failed UI cleanup must never abandon a live child.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(finish));
        }
    }
}
pub struct Watch {
    pub pid: u32,
    pub completion: Receiver<io::Result<ExitStatus>>,
}
fn supervise(mut child: Child, feedback: Option<Feedback>) -> io::Result<ExitStatus> {
    if let Some(feedback) = feedback {
        let start = Instant::now();
        while let Some(remaining) = feedback.timeout.checked_sub(start.elapsed()) {
            if remaining.is_zero() {
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => thread::sleep(remaining.min(Duration::from_millis(50))),
                Err(_) => break,
            }
        }
        drop(feedback);
    }
    child.wait()
}
/// Reserve a watcher before spawning. A spawn failure closes feedback
/// immediately. Dropping Watch only discards delivery, never reaping.
pub fn spawn(cmd: &mut Command, startup: Startup, feedback: Option<Feedback>) -> io::Result<Watch> {
    startup.apply(cmd);
    let (send, receive) = mpsc::channel();
    let (done, completion) = mpsc::channel();
    thread::Builder::new()
        .name("hexface-child".into())
        .spawn(move || {
            if let Ok((child, feedback)) = receive.recv() {
                let _ = done.send(supervise(child, feedback));
            }
        })?;
    let child = cmd.spawn()?;
    let pid = child.id();
    // The sole receiver waits for this handoff. If it vanishes unexpectedly
    // we still own the child and must not report a retryable spawn failure.
    if let Err(mpsc::SendError((child, feedback))) = send.send((child, feedback)) {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(supervise(child, feedback));
        return Ok(Watch {
            pid,
            completion: rx,
        });
    }
    Ok(Watch { pid, completion })
}

//! Module: hex_toolkit.apps.xfce_session.notifications
//! Purpose: Run the notification service beside the windows of a session.
//! Created: 2026-11-26
//! Architecture: A private thread owns the Notifications D-Bus name. Notices go to the list that
//! the bell of the panel opens, and no window appears for them. Only a gauge, such as the
//! brightness level, comes to this side. The thread puts it in a shared slot, which the main
//! loop shows on X11 and the wayland module shows on Wayland.

use super::*;
use hex_toolkit::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hex_toolkit::geometry::PixelDimensions;

use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver, Sender},
};
use std::task::{Poll, Waker};
use std::time::Instant;

#[path = "../../hexface-notifications/access.rs"]
mod access;
#[path = "../../hexface-notifications/content.rs"]
pub(super) mod content;
#[path = "../../hexface-notifications/gauge.rs"]
mod gauge;
#[path = "../../hexface-notifications/live.rs"]
mod live;
#[path = "../../hexface-notifications/notice.rs"]
mod notice;
#[path = "../../hexface-notifications/policy.rs"]
mod policy;
#[path = "../../hexface-notifications/service.rs"]
mod service;
#[path = "../../hexface-notifications/sound.rs"]
mod sound;
#[cfg(hextk_wayland_overlay)]
#[path = "../../hexface-notifications/wayland.rs"]
pub(super) mod wayland;
use notice::Notice;

/// The number of a notice and the generation that tells its replacements apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket(u32, u64);

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
const BUS_POLL: Duration = Duration::from_millis(20);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
/// The main loop may be waiting for a drawing. A gauge then tries again after this time.
const RETRY_MS: u64 = 25;

/// Orders for the service.
enum Command {
    Dismiss(Ticket),
    Action(Ticket, String),
    Stop,
}

#[derive(Clone, PartialEq)]
struct Gauge {
    id: u32,
    name: String,
    icon: String,
    value: i32,
}

/// The gauge that belongs on the screen now. The service changes it and wakes the main loop.
#[derive(Default)]
struct Display {
    gauge: Mutex<Option<Gauge>>,
    waker: Mutex<Option<Waker>>,
}

impl Display {
    fn show(&self, gauge: Option<Gauge>) {
        *self.gauge.lock().unwrap() = gauge;
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }

    fn gauge(&self) -> Option<Gauge> {
        self.gauge.lock().unwrap().clone()
    }
}

pub(super) struct NotificationHost {
    display: Arc<Display>,
    sender: Sender<Command>,
    thread: Option<std::thread::JoinHandle<()>>,
    shown: RefCell<Option<gauge::Shown>>,
}

impl Drop for NotificationHost {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Stop);
        self.shown.get_mut().take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl NotificationHost {
    pub(super) fn new(role: &str, activation: bool) -> Result<Self> {
        let (sender, commands) = mpsc::channel();
        let display = Arc::new(Display::default());
        let embedded = role == "session";
        let serves = embedded || matches!(role, "notifications" | "wayland-notifications");
        let thread = if serves {
            let (orders, slot) = (sender.clone(), display.clone());
            let (ready, startup) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("hextk-native-notifications".into())
                .spawn(move || match service::acquire(embedded, activation) {
                    Ok(Some(mut bus)) => {
                        if ready.send(Ok::<_, String>(())).is_ok()
                            && let Err(error) = service::serve(&mut bus, commands, &orders, &slot)
                        {
                            eprintln!("Hexface notification service ended: {error}");
                        }
                        slot.show(None);
                    }
                    Ok(None) => {
                        let _ = ready.send(Ok(()));
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.to_string()));
                    }
                })?;
            startup.recv_timeout(STARTUP_TIMEOUT)??;
            Some(thread)
        } else {
            None
        };
        Ok(Self {
            display,
            sender,
            thread,
            shown: Default::default(),
        })
    }

    pub(super) fn finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
    }

    /// Follow the gauge of the service on the main loop.
    pub(super) fn listen(app: &Rc<App>) {
        let weak = Rc::downgrade(app);
        app.runtime
            .context()
            .spawn_local(std::future::poll_fn(move |context| {
                let Some(app) = weak.upgrade() else {
                    return Poll::Ready(());
                };
                // Register before looking, so that a change in between is not lost.
                *app.notifications.display.waker.lock().unwrap() = Some(context.waker().clone());
                let weak = weak.clone();
                let looked = app
                    .session_application
                    .main_loop()
                    .timeout_add(RETRY_MS, move || {
                        let Some(app) = weak.upgrade() else {
                            return false;
                        };
                        if app.busy.replace(true) {
                            return true;
                        }
                        let result = app.notifications.update(&app);
                        app.busy.set(false);
                        app.report(result);
                        false
                    });
                if let Err(error) = looked {
                    app.report(Err(error.into()));
                }
                Poll::Pending
            }));
    }

    fn update(&self, app: &App) -> Result<()> {
        let mut shown = self.shown.borrow_mut();
        let Some(gauge) = self.display.gauge() else {
            shown.take();
            return Ok(());
        };
        if let Some(shown) = shown.as_mut()
            && shown.change(&gauge)?
        {
            return Ok(());
        }
        shown.take();
        *shown = Some(gauge::Shown::new(app, gauge)?);
        Ok(())
    }
}

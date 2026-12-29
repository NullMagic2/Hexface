//! Module: hexface.snappy.studio
//! Purpose: Lead a capture from the Print key to a saved file, one at a time.
//! Created: 2026-12-22
//! Architecture: One process per desktop owns the bus name; a second start only passes its wish
//! on. Windows live on the main loop and report back here. Slow work runs on threads whose
//! results the loop collects. The process ends once nothing is open, recorded or copied.
use super::{
    export_window,
    files::{self, Result as Attempt},
    i18n::{self, tr},
    image_export::{Format, encode},
    monitor::Shot,
    notice,
    overlay::{Choice, Selector},
    pill::Pill,
    preferences::Preferences,
    preset,
    recorder::{Recording, Request, Saved},
    settings_window,
};
use crate::{
    capture::Area,
    desktop_bus::{BusMessageKind, DesktopBusConnection},
    desktop_shell, display_end,
    panel_navigation::verano,
    session_host::window_kit::Host,
};
use hextk::{
    Clipboard, GdkBackgroundPattern, GdkRgba, OwnedWidget, Window,
    clipboard::ClipboardGet,
    context::MainLoop,
    gpu::{GpuPreference, gpu_preference, set_gpu_preference},
    header_bar::HeaderBar,
    selection_data::{SelectionData, SelectionFormat, SelectionTarget},
    widget::WidgetChange,
};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    future::poll_fn,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Poll, Waker},
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
/// The background of a window that shows only what it draws.
const CLEAR: GdkRgba = GdkRgba {
    red: 0.,
    green: 0.,
    blue: 0.,
    alpha: 0.,
};

pub const BUS_NAME: &str = "org.hexface.Snappy";
/// Names the windows for the display. Their class is the bus name.
pub const NAME: &str = "hexface-snappy";
/// The names under which programs ask the clipboard for text.
pub const TEXT: [&str; 3] = ["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"];
const BUS_PATH: &str = "/org/hexface/Snappy";
use hexface_core::dbus::{DO_NOT_QUEUE, PRIMARY_OWNER};
const CAPTURE: &str = "Capture";
const SETTINGS: &str = "Settings";
const TICK_MS: u64 = 100;
const RESULT_MS: u64 = 15;
const OWNER_MS: u64 = 1000;
const BUS_WAIT: Duration = Duration::from_secs(60);
const CLAIM_TRIES: u32 = 3;
const CALL_WAIT: Duration = Duration::from_secs(3);
/// Until the selector is off the screen, so a recording does not begin with it.
const UNMAP_MS: u64 = 350;
/// When an application may have answered that its window is fullscreen again.
const REFIT_MS: [u64; 2] = [60, 350];

/// The desktop's accent colour as red, green and blue from zero to one.
pub(super) fn accent() -> [f64; 3] {
    let color = verano::current().highlight();
    [color.red, color.green, color.blue].map(|part| f64::from(part) / 255.)
}

/// Why the program runs.
pub enum Purpose {
    /// The user pressed Print or opened Snappy.
    Desk,
    /// The portal wants one picture in this file. Nothing in it means the user refused.
    Picture(PathBuf),
}

type Kept = (OwnedWidget, Box<dyn Any>);

/// A monitor as the toolkit numbers it, in the pixels windows are placed with.
struct Monitor {
    number: usize,
    scale: f64,
    bounds: Area,
}

pub struct Studio {
    pub host: Host,
    pub main_loop: MainLoop,
    pub preferences: RefCell<Preferences>,
    purpose: Purpose,
    selector: RefCell<Option<Rc<Selector>>>,
    settings: RefCell<Option<Window>>,
    video: Cell<bool>,
    recording: RefCell<Option<Recording>>,
    pill: RefCell<Option<Pill>>,
    /// Windows that are open, with what must live as long as they do.
    windows: RefCell<Vec<Kept>>,
    jobs: Cell<usize>,
    copied: Rc<Cell<bool>>,
    /// The window that was fullscreen before the selector covered it, on Wayland.
    covered: Cell<Option<desktop_shell::Covered>>,
}

/// What later starts ask of the running one: the settings, or else a capture.
#[derive(Default)]
struct Wishes {
    asked: Mutex<(Vec<bool>, Option<Waker>)>,
    /// Nothing is left but pictures taken before, shown in a window or copied.
    resting: AtomicBool,
}

impl Wishes {
    fn add(&self, settings: bool) {
        let mut state = self.asked.lock().unwrap();
        state.0.push(settings);
        if let Some(waker) = state.1.take() {
            waker.wake();
        }
    }

    /// The last wish, as soon as there is one.
    async fn next(&self) -> bool {
        poll_fn(|context| {
            let mut state = self.asked.lock().unwrap();
            state.1 = Some(context.waker().clone());
            match state.0.drain(..).last() {
                Some(settings) => Poll::Ready(settings),
                None => Poll::Pending,
            }
        })
        .await
    }
}

/// The bus outlives a login and serves all displays of a user, so the name tells which one.
fn bus_name() -> String {
    let display = ["WAYLAND_DISPLAY", "DISPLAY"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    let display = display.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    format!("{BUS_NAME}.on_{display}")
}

/// Claims the desktop's one instance, or hands this start to the one that already runs.
fn claim(settings: bool) -> Option<Arc<Wishes>> {
    let wishes = Arc::new(Wishes::default());
    let mut bus = match DesktopBusConnection::connect_session() {
        Ok(bus) => bus,
        Err(error) => {
            eprintln!("Snappy: {error}");
            return Some(wishes);
        }
    };
    let wish = if settings { SETTINGS } else { CAPTURE };
    let name = bus_name();
    let mut tries = 0;
    while bus.request_name(&name, DO_NOT_QUEUE).ok()? != PRIMARY_OWNER {
        let reply = bus.call_timeout(&name, BUS_PATH, BUS_NAME, wish, vec![], CALL_WAIT);
        tries += 1;
        match reply {
            // The one that ran ended instead of answering, so the name is free again.
            Ok(reply) if reply.kind == BusMessageKind::Error && tries < CLAIM_TRIES => {}
            Ok(_) => return None,
            Err(error) => {
                eprintln!("Snappy: {error}");
                return None;
            }
        }
    }
    let heard = wishes.clone();
    std::thread::spawn(move || {
        while let Ok(message) = bus.receive(BUS_WAIT) {
            let Some(message) = message else { continue };
            if message.kind != BusMessageKind::MethodCall {
                continue;
            }
            let wish = match message.member.as_deref() {
                Some(CAPTURE) => Some(false),
                Some(SETTINGS) => Some(true),
                _ => None,
            };
            // A new start is ready sooner than this one. Leaving the bus frees the name for it.
            if wish.is_some() && heard.resting.load(Ordering::Relaxed) {
                return;
            }
            let answered = if wish.is_some() {
                bus.reply(&message, vec![])
            } else {
                let error = "org.freedesktop.DBus.Error.UnknownMethod";
                bus.reply_error(&message, error, vec![])
            };
            if let Some(wish) = wish {
                heard.add(wish);
            }
            if answered.is_err() {
                return;
            }
        }
    });
    Some(wishes)
}

pub fn run(purpose: Purpose, settings: bool) -> Result<()> {
    let desk = matches!(purpose, Purpose::Desk);
    let wishes = match desk.then(|| claim(settings)) {
        Some(None) => return Ok(()),
        Some(wishes) => wishes,
        None => None,
    };
    // Starting the graphics drivers takes longer than drawing these few still pictures.
    if gpu_preference() == GpuPreference::Auto {
        set_gpu_preference(GpuPreference::Cpu);
    }
    // The picture is taken before any window of ours exists. The fonts load in the meantime.
    let shot = (!settings).then(|| std::thread::spawn(Shot::take));
    let preferences = Preferences::load(&Preferences::path());
    i18n::set_language(preferences.language);
    let host = Host::open()?;
    host.load_fonts()?;
    let shot = shot
        .map(|shot| shot.join().unwrap_or_else(|_| Err("Capture failed".into())))
        .transpose()?;
    let studio = Rc::new(Studio {
        main_loop: host.runtime.main_loop(),
        host,
        preferences: RefCell::new(preferences),
        purpose,
        selector: RefCell::default(),
        settings: RefCell::default(),
        video: Cell::new(false),
        recording: RefCell::default(),
        pill: RefCell::default(),
        windows: RefCell::default(),
        jobs: Cell::new(0),
        copied: Rc::default(),
        covered: Cell::new(None),
    });
    match shot {
        Some(shot) => studio.select(shot),
        None => studio.settings(),
    }
    let noticed = wishes.clone();
    if let Some(wishes) = wishes {
        let studio = studio.clone();
        let context = studio.host.runtime.context();
        context.spawn_local(async move {
            loop {
                // A window cannot be opened inside this task, since opening waits for others.
                let settings = wishes.next().await;
                studio.later(0, move |studio| match settings {
                    true => studio.settings(),
                    false => studio.pressed(),
                });
            }
        });
    }
    let ticking = studio.clone();
    studio.main_loop.timeout_add(TICK_MS, move || {
        ticking.tick();
        if let Some(wishes) = &noticed {
            wishes.resting.store(ticking.resting(), Ordering::Relaxed);
        }
        true
    })?;
    let ended = studio.main_loop.main();
    if studio.host.closed() {
        // The user logged out, which does not cut off a recording.
        if let Some(Err(error)) = studio.recording.take().map(Recording::finish) {
            eprintln!("Snappy: {error}");
        }
        display_end::leave();
    }
    Ok(ended?)
}

impl Studio {
    pub fn only_picture(&self) -> bool {
        matches!(self.purpose, Purpose::Picture(_))
    }

    /// Shows the problem of a window or a job that did not work.
    pub fn attempt<T>(self: &Rc<Self>, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.problem(&error.to_string());
                None
            }
        }
    }

    pub fn problem(self: &Rc<Self>, message: &str) {
        eprintln!("Snappy: {message}");
        if self.only_picture() {
            return;
        }
        if let Err(error) = notice::problem(self, &i18n::error(message)) {
            eprintln!("Snappy: {error}");
        }
    }

    /// A window of this program with a title bar.
    pub fn window(&self, title: &str, style: &str) -> Result<Window> {
        let window = self.host.window(NAME, BUS_NAME, style)?;
        let header = HeaderBar::new()?;
        header.set_title(Some(title))?;
        header.set_show_close_button(true);
        window.set_title(Some(title))?;
        window.set_titlebar(Some(&OwnedWidget::new(header)))?;
        Ok(window)
    }

    /// Keeps a window and its helpers until the window is destroyed.
    pub fn keep(&self, window: OwnedWidget, helper: Box<dyn Any>) {
        self.windows.borrow_mut().push((window, helper));
    }

    /// Shows a window that belongs to this program until it is closed.
    pub fn show(self: &Rc<Self>, window: &Window, helper: Box<dyn Any>) -> Result<()> {
        self.keep(OwnedWidget::new(window.clone()), helper);
        window.widget().show_all()?;
        match window.take_native_error() {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }

    /// Runs work on a thread and gives its result to the main loop.
    pub fn background<T: Send + 'static>(
        self: &Rc<Self>,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
    ) {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        self.jobs.set(self.jobs.get() + 1);
        let (studio, mut done) = (self.clone(), Some(done));
        let waiting = self.main_loop.timeout_add(RESULT_MS, move || {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            studio.jobs.set(studio.jobs.get() - 1);
            match (result, done.take()) {
                (Some(result), Some(done)) => done(&studio, result),
                _ => studio.problem("Capture failed"),
            }
            false
        });
        if let Err(error) = waiting {
            self.problem(&error.to_string());
        }
    }

    /// Runs an action once the current event is over, or a little later.
    pub fn later(self: &Rc<Self>, wait_ms: u64, act: impl FnOnce(&Rc<Self>) + 'static) {
        let (studio, mut act) = (self.clone(), Some(act));
        self.jobs.set(self.jobs.get() + 1);
        let queued = self.main_loop.timeout_add(wait_ms, move || {
            studio.jobs.set(studio.jobs.get() - 1);
            if let Some(act) = act.take() {
                act(&studio);
            }
            false
        });
        if let Err(error) = queued {
            self.problem(&error.to_string());
        }
    }

    fn tick(self: &Rc<Self>) {
        if self.host.closed() {
            self.main_loop.main_quit();
            return;
        }
        self.windows.borrow_mut().retain(|(window, _)| {
            let widget = window.widget_state();
            !widget.is_destroyed()
        });
        let ended = self
            .recording
            .borrow_mut()
            .as_mut()
            .is_some_and(Recording::ended);
        if ended {
            self.stop();
        }
        if let (Some(recording), Some(pill)) = (&*self.recording.borrow(), &*self.pill.borrow()) {
            pill.show_time(recording.elapsed());
        }
        let busy = self.jobs.get() > 0
            || self.copied.get()
            || self.recording.borrow().is_some()
            || !self.windows.borrow().is_empty();
        if !busy {
            self.main_loop.main_quit();
        }
    }

    /// Whether another start may take over the next wish.
    fn resting(&self) -> bool {
        let settings = self.settings.borrow();
        let settings = settings.as_ref();
        self.jobs.get() == 0
            && self.recording.borrow().is_none()
            && self.selector.borrow().is_none()
            && settings.is_none_or(|window| window.widget().is_destroyed())
    }

    /// Print was pressed again.
    fn pressed(self: &Rc<Self>) {
        if self.recording.borrow().is_some() {
            self.stop();
        } else if self.selector.borrow().is_none() {
            self.background(Shot::take, |studio, shot| match shot {
                Ok(shot) => studio.select(shot),
                Err(error) => studio.problem(&error),
            });
        }
    }

    /// Opens the settings, or brings them to the front when they are open.
    fn settings(self: &Rc<Self>) {
        let open = self.settings.borrow().clone();
        let native = open
            .filter(|window| !window.widget().is_destroyed())
            .and_then(|window| window.native_adapter());
        if let Some(native) = native {
            let context = self.host.runtime.context();
            let shown = context.wait_future(native.present(), CALL_WAIT);
            self.attempt(shown.map_err(Into::into).and_then(|shown| Ok(shown?)));
            return;
        }
        let window = self.attempt(settings_window::open(self));
        self.settings.replace(window);
    }

    fn select(self: &Rc<Self>, shot: Shot) {
        if self.selector.borrow().is_some() {
            return;
        }
        let shot = Rc::new(shot);
        let weak = Rc::downgrade(self);
        let done = move |selector: &Selector, choice: Choice| {
            if let Some(studio) = weak.upgrade() {
                studio.chosen(selector, choice);
            }
        };
        let logical = match self.monitors().get(shot.index) {
            Some(Monitor { bounds, scale, .. }) => {
                [bounds.width, bounds.height].map(|edge| (f64::from(edge) / scale).round() as i32)
            }
            None => [shot.output.logical.width, shot.output.logical.height],
        };
        let opened = Selector::open(self, shot.clone(), logical, self.video.get(), done);
        let Some(selector) = self.attempt(opened) else {
            return;
        };
        self.covered.set(desktop_shell::fullscreen_window());
        self.selector.replace(Some(selector.clone()));
        let shown = self.fullscreen(&selector.window, shot.index);
        let shown = shown.and_then(|()| selector.fill());
        if self.attempt(shown).is_none() {
            selector.finish(Choice::Cancel);
        }
    }

    /// The monitors from left to right, then top to bottom.
    fn monitors(&self) -> Vec<Monitor> {
        let manager = self.host.runtime.display_manager();
        let Some(display) = manager.get_default_display() else {
            return Vec::new();
        };
        let screen = display.get_default_screen();
        let mut monitors: Vec<_> = (0..screen.get_n_monitors())
            .filter_map(|number| {
                let monitor = screen.get_monitor(number)?;
                let place = monitor.get_geometry();
                let scale = monitor.get_scale_factor();
                let [x, y, width, height] =
                    [place.x, place.y, place.width, place.height].map(|v| v.round() as i32);
                Some(Monitor {
                    number,
                    scale: f64::from(scale.numerator()) / f64::from(scale.denominator()),
                    bounds: Area {
                        x,
                        y,
                        width,
                        height,
                    },
                })
            })
            .collect();
        monitors.sort_by_key(|monitor| (monitor.bounds.x, monitor.bounds.y));
        monitors
    }

    fn fullscreen(self: &Rc<Self>, window: &Window, index: usize) -> Result<()> {
        let screen = self
            .host
            .runtime
            .display_manager()
            .get_default_display()
            .ok_or("No display")?
            .get_default_screen();
        let monitor = self.monitors().get(index).map_or(0, |m| m.number);
        window.widget().realize()?;
        let native = window.native_adapter().ok_or("No window")?;
        let context = self.host.runtime.context();
        context.wait_future(native.set_skip_taskbar_hint(true), CALL_WAIT)??;
        context.wait_future(native.set_keep_above(true), CALL_WAIT)??;
        context.wait_future(native.fullscreen_on_monitor(&screen, monitor), CALL_WAIT)??;
        // An X server fills a new window with its background before the first picture arrives.
        // Without one the screen stays as it is.
        let none = GdkBackgroundPattern::rgba(CLEAR)?;
        native.native_window().set_background_pattern(Some(&none))?;
        window.widget().show_all()?;
        context.wait_future(native.present(), CALL_WAIT)??;
        match window.take_native_error() {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }

    fn chosen(self: &Rc<Self>, selector: &Selector, choice: Choice) {
        self.selector.replace(None);
        if let Some(window) = self.covered.take() {
            let restored = window.restore();
            for wait in REFIT_MS {
                self.later(wait, move |_| restored.refit());
            }
        }
        let shot = selector.shot().clone();
        let accepted = matches!(choice, Choice::Picture(_) | Choice::Video(_));
        if accepted {
            let mut preferences = self.preferences.borrow_mut();
            selector.remember(&mut preferences);
            self.video.set(matches!(choice, Choice::Video(_)));
        }
        if accepted && !self.only_picture() {
            self.save_preferences();
        }
        // The window is still handling the event that closed it.
        let window = selector.window.clone();
        self.later(0, move |_| {
            window.widget().destroy();
        });
        match choice {
            Choice::Cancel => {}
            Choice::Settings => self.later(0, Self::settings),
            Choice::Picture(area) => self.picture(&shot, area),
            Choice::Video(area) => self.later(UNMAP_MS, move |studio| studio.record(&shot, area)),
        }
    }

    pub fn save_preferences(self: &Rc<Self>) {
        let saved = self.preferences.borrow().save(&Preferences::path());
        if let Err(error) = saved {
            self.problem(&error);
        }
    }

    fn picture(self: &Rc<Self>, shot: &Shot, area: Area) {
        let source = if self.preferences.borrow().pointer {
            &shot.with_pointer
        } else {
            &shot.picture
        };
        let Some(picture) = source.crop(area) else {
            return self.problem("Capture failed");
        };
        if let Purpose::Picture(file) = &self.purpose {
            let file = file.clone();
            let save = move || files::write_private(&file, &encode(&picture, Format::Png)?);
            self.background(save, |studio, saved: Attempt<()>| {
                if let Err(error) = saved {
                    studio.problem(&error);
                }
            });
            return;
        }
        let picture = Arc::new(picture);
        self.later(0, move |studio| {
            studio.attempt(export_window::open(studio, picture));
        });
    }

    fn record(self: &Rc<Self>, shot: &Shot, area: Area) {
        let request = {
            let preferences = self.preferences.borrow();
            Request {
                output: shot.output.clone(),
                area,
                sound: preferences.sound,
                pointer: preferences.pointer,
                quality: preferences.quality,
                folder: preferences.videos.clone(),
                rate: shot.rate(),
            }
        };
        let mut screens: Vec<Area> = self.monitors().into_iter().map(|m| m.bounds).collect();
        if shot.index < screens.len() {
            screens[..=shot.index].rotate_right(1);
        }
        let (wayland, size) = (shot.wayland, shot.size());
        let start = move || Recording::start(request, wayland, &files::stamp());
        self.background(start, move |studio, started| match started {
            Ok(recording) => {
                studio.recording.replace(Some(recording));
                let pill = Pill::open(studio, area, size, &screens);
                if let Some(pill) = studio.attempt(pill) {
                    studio.pill.replace(pill);
                }
            }
            Err(error) => studio.problem(&error),
        });
    }

    pub fn stop(self: &Rc<Self>) {
        let Some(recording) = self.recording.take() else {
            return;
        };
        if let Some(pill) = self.pill.borrow().as_ref() {
            pill.saving();
        }
        self.background(
            move || recording.finish(),
            |studio, saved| {
                if let Some(pill) = studio.pill.take() {
                    pill.close();
                }
                match saved {
                    Ok(Saved { path, frames }) => {
                        let bytes = path.metadata().map(|data| data.len()).unwrap_or(0);
                        let mut about = preset::size(bytes as f64);
                        if frames.dropped > 0 {
                            about += &format!(
                                " · {}: {} {} {}",
                                tr("Dropped frames"),
                                frames.dropped,
                                tr("of"),
                                frames.expected
                            );
                        }
                        studio.saved(tr("Recording saved"), &path, &about);
                    }
                    Err(error) => studio.problem(&error),
                }
            },
        );
    }

    /// Says where a capture went, as a notification that needs no answer.
    pub fn saved(self: &Rc<Self>, title: &str, path: &std::path::Path, about: &str) {
        let body = format!("{}\n{about}", path.display());
        let title = title.to_owned();
        self.background(
            move || notice::notify(&title, &body),
            |_, sent| {
                if let Err(error) = sent {
                    eprintln!("Snappy: {error}");
                }
            },
        );
    }

    /// Offers bytes on the clipboard. The process stays until another program replaces them.
    pub fn copy(
        self: &Rc<Self>,
        window: &Window,
        targets: &[&str],
        bytes: Arc<Vec<u8>>,
    ) -> Result<()> {
        let clipboard = window
            .widget()
            .get_clipboard(SelectionTarget::new("CLIPBOARD")?)?;
        let selection = clipboard.get_selection();
        let get: ClipboardGet = Rc::new(move |_, target, _| {
            let mut data = SelectionData::new(selection.clone(), target.clone());
            data.set(target.clone(), SelectionFormat::Bits8, &bytes);
            Ok(data)
        });
        let targets = targets
            .iter()
            .map(|name| SelectionTarget::new(name))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let copied = self.copied.clone();
        // Our own earlier contents are retired before the offer below completes.
        let lost = {
            let copied = copied.clone();
            Rc::new(move |_: &Clipboard| copied.set(false))
        };
        let studio = self.clone();
        let offered = clipboard.set_with_data(targets, get, Some(lost));
        self.host.runtime.context().spawn_local(async move {
            match offered.await {
                Ok(true) => {
                    if !copied.replace(true) {
                        studio.watch_copy(clipboard);
                    }
                }
                Ok(false) => studio.problem("Cannot copy"),
                Err(error) => studio.problem(&format!("Cannot copy: {error}")),
            }
        });
        Ok(())
    }

    /// Wayland's clipboard reports that its contents were replaced only when it is asked.
    fn watch_copy(self: &Rc<Self>, clipboard: Clipboard) {
        let (studio, copied) = (self.clone(), self.copied.clone());
        let watched = self.main_loop.timeout_add(OWNER_MS, move || {
            let asked = clipboard.request_owner();
            studio.host.runtime.context().spawn_local(async move {
                let _ = asked.await;
            });
            copied.get()
        });
        if let Err(error) = watched {
            self.problem(&error.to_string());
        }
    }
}

/// Destroys a window when its own handler has returned.
pub fn close(studio: &Rc<Studio>, window: &Window) {
    let window = window.clone();
    let _ = window.widget().hide();
    studio.later(0, move |_| {
        window.widget().destroy();
    });
}

/// Runs an action when a window is closed, however that happens.
pub fn on_closed(window: &Window, act: impl Fn() + 'static) -> Result<()> {
    window.widget().connect_changed(move |change| {
        if matches!(change, WidgetChange::Destroyed) {
            act();
        }
    })?;
    Ok(())
}

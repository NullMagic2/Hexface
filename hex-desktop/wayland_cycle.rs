//! Module: desktop.wayland.cycle
//! Purpose: Show the window switcher in the Wayland session.
//! Created: 2026-12-22
//! Architecture: One thread owns the switcher. The window manager thread passes on the shortcut,
//! the state of Alt, the switcher's keys and changes to windows. The keys are a mode of Sway,
//! so the windows keep the keyboard. The card is a surface over the free part of the focused monitor, on a connection
//! that lasts as long as it is visible. Pictures of windows are cut out of the monitor's, for
//! windows that nothing covers. Sway keeps the order in which windows had the keyboard.
use super::{Result, Value, switcher, windows};
use crate::{
    capture::{Picture, wayland::Display},
    surface::{CpuSurface, RgbaPixel},
    wayland::{Client, Configure, Event, input::InputEvent},
    window_cycle::CycleEntry,
    window_pictures::Request,
    window_switcher::{DELAY, Entry, KEPT, Key, Outcome, SETTLE, Switcher, centred},
};
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread,
    time::{Duration, Instant},
};

/// Sway's shortcuts while the switcher is in use, and at any other time.
const MODE: &str = "hexface-windows";
const USUAL_MODE: &str = "default";
/// The keys of the switcher besides Tab.
const KEYS: [&str; 9] = [
    "Left", "Right", "Up", "Down", "Home", "End", "Return", "space", "Escape",
];
const NAMESPACE: &str = "hexface-window-switcher";
const TIMEOUT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(4);
/// How long minimizing a window may wait for its picture.
const PICTURE_WAIT: Duration = Duration::from_millis(150);
/// The unit of the scale in Wayland geometry.
const SCALE_UNIT: f64 = 120.;
/// The output where Sway keeps the minimized windows.
const SCRATCHPAD: &str = "__i3";
/// The visible workspaces count as one, so that every monitor takes part.
const VISIBLE: u32 = 0;
const LEFT_BUTTON: u32 = 0x110;
const OPAQUE: u32 = 0xff;

pub(super) enum Message {
    /// Whether Alt is down.
    Alt(bool),
    /// The shortcut, backward or not.
    Step(bool),
    /// A key while the switcher is in use, by its symbol name.
    Key(String),
    /// Another window may have the keyboard.
    Focus,
    Close,
    /// Takes the picture of a window that is about to disappear.
    Keep(u64, Sender<()>),
    /// The taskbar wants the pictures of some windows.
    Pictures(Request),
}

/// The part of Sway's configuration with the shortcuts of the switcher.
pub(super) fn shortcuts() -> String {
    let keys = KEYS.map(|key| (format!("Mod1+{key}"), format!("{} {key}", switcher::CYCLE)));
    let steps = [("Tab", switcher::NEXT), ("Shift+Tab", switcher::PREVIOUS)]
        .map(|(key, command)| (format!("Mod1+{key}"), command.to_owned()));
    let line = |(keys, command)| format!("mode {MODE} bindsym {keys} {command}\n");
    steps.into_iter().chain(keys).map(line).collect()
}

pub(super) struct Cycle {
    messages: Option<Sender<Message>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Cycle {
    /// `ipc` is Sway's own socket and `display` the one of its Wayland display. `x11` names the
    /// display of X11 programs.
    pub(super) fn start(ipc: &Path, display: &Path, x11: Option<String>) -> Result<Self> {
        let (messages, input) = channel();
        let (ipc, display) = (ipc.to_owned(), display.to_owned());
        let thread = thread::Builder::new()
            .name("window-cycle".into())
            .spawn(move || Session::new(ipc, display, x11).run(&input))?;
        Ok(Self {
            messages: Some(messages),
            thread: Some(thread),
        })
    }

    pub(super) fn send(&self, message: Message) {
        if let Some(messages) = &self.messages {
            let _ = messages.send(message);
        }
    }

    /// Waits until the window's picture is taken, but not for long.
    pub(super) fn keep(&self, window: u64) {
        let (done, wait) = channel();
        self.send(Message::Keep(window, done));
        let _ = wait.recv_timeout(PICTURE_WAIT);
    }
}

impl Drop for Cycle {
    fn drop(&mut self) {
        self.messages = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The card on a monitor.
struct Shown {
    client: Client,
    surface: u32,
    ticket: Configure,
    pointer: [i64; 2],
}

struct Session {
    ipc: PathBuf,
    display: PathBuf,
    screen: Option<Display>,
    switcher: Switcher,
    alt: bool,
    shown: Option<Shown>,
    /// When the card appears.
    show: Option<Instant>,
    /// When a window that has no picture yet gets one.
    settle: Option<Instant>,
    /// Fonts and icons were read once, so that the first card is not late.
    ready: bool,
}

impl Session {
    fn new(ipc: PathBuf, display: PathBuf, x11: Option<String>) -> Self {
        let mut switcher = Switcher::default();
        switcher.x11 = x11;
        Self {
            ipc,
            display,
            screen: None,
            switcher,
            alt: false,
            shown: None,
            show: None,
            settle: Some(Instant::now() + SETTLE),
            ready: false,
        }
    }

    fn run(&mut self, input: &Receiver<Message>) {
        loop {
            let due = self.show.or(self.settle);
            let wait = match (&self.shown, due) {
                (Some(_), _) => POLL,
                (None, Some(due)) => due.saturating_duration_since(Instant::now()),
                (None, None) => Duration::MAX,
            };
            let result = match input.recv_timeout(wait) {
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => self.elapse(),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if let Err(error) = result.and_then(|()| self.poll()) {
                eprintln!("Window switcher: {error}");
                self.close();
            }
        }
    }

    fn handle(&mut self, message: Message) -> Result<()> {
        match message {
            Message::Alt(down) => {
                self.alt = down;
                if !down && self.switcher.active() {
                    return self.commit();
                }
            }
            Message::Step(backward) => return self.step(backward),
            Message::Key(name) => {
                let key = Key::named(&name, false);
                let outcome = key.map_or(Outcome::Same, |key| self.switcher.key(key));
                return self.apply(outcome);
            }
            Message::Focus => self.settle = Some(Instant::now() + SETTLE),
            Message::Close => {
                let tree = self.tree()?;
                let entries = entries(&tree);
                let exists = |id| entries.iter().any(|entry| entry.policy.id == id);
                let outcome = self.switcher.retain(exists);
                if outcome == Outcome::Changed && self.shown.is_some() {
                    self.prepare()?;
                }
                return self.apply(outcome);
            }
            Message::Keep(window, done) => {
                let tree = self.tree()?;
                self.photograph(&tree, Some(window))?;
                let _ = done.send(());
            }
            Message::Pictures(request) => {
                let tree = self.tree()?;
                let taken = self.photograph(&tree, None);
                request.answer(|id| self.switcher.kept(id).cloned());
                taken?;
            }
        }
        Ok(())
    }

    fn elapse(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.show.is_some_and(|due| due <= now) {
            self.show = None;
            return self.open();
        }
        if !self.switcher.active() && self.settle.is_some_and(|due| due <= now) {
            self.settle = None;
            let tree = self.tree()?;
            if !self.ready {
                self.ready = true;
                self.rehearse(&tree)?;
            }
            // Sway only shows what is on the screen, and another window may cover this one.
            // A fullscreen program is not disturbed: Alt+Tab takes its picture before it leaves.
            if let Some(node) = focused_node(&tree)
                && node["fullscreen_mode"].as_u64().unwrap_or(0) == 0
                && let Some(window) = node["id"].as_u64()
                && self.switcher.kept(u32::try_from(window)?).is_none()
            {
                self.photograph(&tree, Some(window))?;
            }
        }
        Ok(())
    }

    fn tree(&self) -> Result<Value> {
        let mut commands = switcher::connect(&self.ipc)?;
        switcher::request(&mut commands, switcher::TREE, "")
    }

    /// Prepares a card without showing it.
    fn rehearse(&mut self, tree: &Value) -> Result<()> {
        if self.switcher.start(entries(tree), VISIBLE, None, false)? {
            self.switcher.show([1920, 1080], 1., true)?;
            self.switcher.paint(|_| None)?;
        }
        self.switcher.end();
        Ok(())
    }

    fn step(&mut self, backward: bool) -> Result<()> {
        if self.switcher.active() {
            let outcome = self.switcher.key(Key::Again(backward));
            return self.apply(outcome);
        }
        let tree = self.tree()?;
        let active = focused(&tree).and_then(|id| u32::try_from(id).ok());
        let started = self
            .switcher
            .start(entries(&tree), VISIBLE, active, backward)?;
        if started && !self.alt {
            return self.commit();
        }
        if started {
            self.show = Some(Instant::now() + DELAY);
            self.mode(MODE)?;
        }
        Ok(())
    }

    fn apply(&mut self, outcome: Outcome) -> Result<()> {
        match outcome {
            Outcome::Changed if self.shown.is_some() => self.paint(),
            Outcome::Same | Outcome::Changed => Ok(()),
            Outcome::Cancel => {
                self.close();
                Ok(())
            }
            Outcome::Commit => self.commit(),
        }
    }

    fn commit(&mut self) -> Result<()> {
        let selected = self.close();
        let Some(id) = selected else {
            return Ok(());
        };
        let entries = entries(&self.tree()?);
        let entry = entries.iter().find(|entry| entry.policy.id == id);
        let entry = entry.ok_or("The window is gone")?;
        let mut commands = switcher::connect(&self.ipc)?;
        // A minimized window waits in the scratchpad, which keeps its place and size.
        if entry.policy.hidden {
            windows::run(&mut commands, id.into(), "scratchpad show")?;
        }
        windows::run(&mut commands, id.into(), "focus")
    }

    /// Uses Sway's shortcuts of a mode. The windows keep the keyboard meanwhile.
    fn mode(&self, name: &str) -> Result<()> {
        let mut commands = switcher::connect(&self.ipc)?;
        let command = format!("mode {name}");
        let reply = switcher::request(&mut commands, switcher::COMMAND, &command)?;
        if reply[0]["success"] != true {
            return Err("The compositor has no shortcuts for the window switcher".into());
        }
        Ok(())
    }

    /// Takes the card away and tells which window it selected.
    fn close(&mut self) -> Option<u32> {
        self.show = None;
        if self.switcher.active()
            && let Err(error) = self.mode(USUAL_MODE)
        {
            eprintln!("Window switcher: {error}");
        }
        if let Some(mut shown) = self.shown.take() {
            let _ = shown.client.retire_surface(shown.surface);
            shown.client.shutdown();
        }
        self.switcher.end()
    }

    fn open(&mut self) -> Result<()> {
        let tree = self.tree()?;
        // Without pictures the card shows icons.
        if let Err(error) = self.photograph(&tree, None) {
            eprintln!("Window pictures unavailable: {error}");
        }
        let output = output(&tree).ok_or("No monitor")?;
        let runtime = self.display.parent().ok_or("Invalid display")?;
        let stream = UnixStream::connect(&self.display)?;
        let mut client = Client::from_stream(stream, runtime.to_owned(), TIMEOUT)?;
        let outputs = client.outputs();
        let found = outputs.iter().find(|known| known.name == output);
        let surface = client.create_overlay(found.ok_or("Unknown monitor")?.global, NAMESPACE)?;
        let until = Instant::now() + TIMEOUT;
        let ticket = loop {
            client.poll()?;
            if let Some(ticket) = client.configured(surface) {
                break ticket;
            }
            if Instant::now() >= until {
                return Err("The compositor did not size the window switcher".into());
            }
            thread::sleep(POLL);
        };
        self.shown = Some(Shown {
            client,
            surface,
            ticket,
            pointer: [-1; 2],
        });
        self.prepare()?;
        self.paint()
    }

    /// Lays the card out for the size of its surface.
    fn prepare(&mut self) -> Result<()> {
        let shown = self.shown.as_ref().ok_or("The card is closed")?;
        let scale = f64::from(shown.ticket.geometry.scale_120) / SCALE_UNIT;
        self.switcher.show(upright(&shown.ticket), scale, true)
    }

    fn place(&self) -> Option<[i64; 2]> {
        let [width, height] = upright(&self.shown.as_ref()?.ticket);
        let area = crate::geometry::PixelRect::new(0, 0, width, height).ok()?;
        Some(centred(area, self.switcher.card()?.size()))
    }

    fn paint(&mut self) -> Result<()> {
        let painted = self.switcher.paint(|_| None)?;
        let [left, top] = self.place().ok_or("The card is closed")?;
        let shown = self.shown.as_mut().ok_or("The card is closed")?;
        let geometry = &shown.ticket.geometry;
        let [width, height] = upright(&shown.ticket);
        let row = geometry.pixels[0] as usize;
        let mut pixels = vec![0; row * geometry.pixels[1] as usize];
        let across = painted.dimensions().width() as usize;
        for (y, line) in (top..).zip(painted.pixels().chunks_exact(across)) {
            if !(0..i64::from(height)).contains(&y) {
                continue;
            }
            // On a turned monitor a line of the card is a column of the buffer.
            let place = |x: i64| -> Result<i64> {
                let x = x.clamp(0, i64::from(width) - 1) as u32;
                let [x, y] = geometry.buffer_point(x, y as u32)?;
                Ok(i64::from(y) * row as i64 + i64::from(x))
            };
            let [first, second] = [place(0)?, place(1)?];
            for (x, pixel) in (left..).zip(line) {
                if (0..i64::from(width)).contains(&x) {
                    pixels[(first + x * (second - first)) as usize] = premultiplied(*pixel);
                }
            }
        }
        let [width, height] = geometry.logical;
        let ticket = shown.ticket.clone();
        shown
            .client
            .set_overlay_input(&ticket, &[[0, 0, width, height]])?;
        shown.client.present(&ticket, &pixels)?;
        Ok(())
    }

    /// Follows the keyboard and the pointer while the card is visible.
    fn poll(&mut self) -> Result<()> {
        let Some(shown) = &mut self.shown else {
            return Ok(());
        };
        for event in shown.client.poll()? {
            let outcome = match event {
                Event::Closed(_) => Outcome::Cancel,
                Event::Configure(_) => {
                    // Several sizes may have arrived; only the last one counts.
                    if let Some(shown) = &mut self.shown
                        && let Some(ticket) = shown.client.configured(shown.surface)
                    {
                        shown.ticket = ticket;
                    }
                    self.prepare()?;
                    Outcome::Changed
                }
                Event::Input(event) => self.input(event),
                _ => Outcome::Same,
            };
            self.apply(outcome)?;
        }
        Ok(())
    }

    fn input(&mut self, event: InputEvent) -> Outcome {
        let (place, Some(shown)) = (self.place(), &mut self.shown) else {
            return Outcome::Same;
        };
        match event {
            InputEvent::Enter { position, .. } | InputEvent::Motion { position, .. } => {
                let scale = f64::from(shown.ticket.geometry.scale_120) / SCALE_UNIT;
                let position = InputEvent::logical(position);
                shown.pointer = position.map(|at| (at * scale).floor() as i64);
                Outcome::Same
            }
            InputEvent::Button {
                button: LEFT_BUTTON,
                pressed: true,
                ..
            } => {
                let ([x, y], [left, top]) = (shown.pointer, place.unwrap_or_default());
                self.switcher.press(x - left, y - top)
            }
            InputEvent::Axis { axis: 0, value, .. } if value != 0 => {
                self.switcher.key(Key::Window(value < 0))
            }
            _ => Outcome::Same,
        }
    }

    /// Keeps pictures of the windows that are completely visible, or of `only` one.
    fn photograph(&mut self, tree: &Value, only: Option<u64>) -> Result<()> {
        let uncovered = windows::uncovered(tree);
        let wanted: Vec<_> = uncovered
            .iter()
            .filter(|(id, ..)| only.is_none_or(|only| only == *id))
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let mut screen = match self.screen.take() {
            Some(screen) => screen,
            None => Display::open(&self.display)?,
        };
        for output in screen.outputs()? {
            let mut windows = wanted
                .iter()
                .filter(|(_, on, _)| *on == output.name)
                .peekable();
            if windows.peek().is_none() {
                continue;
            }
            let picture = screen.picture(&output.name, false)?;
            let area = &output.logical;
            let scale = f64::from(picture.width) / f64::from(area.width.max(1));
            for (id, _, [left, top, width, height]) in windows {
                let origin = [left - i64::from(area.x), top - i64::from(area.y)];
                let [left, top, right, bottom] =
                    [origin[0], origin[1], origin[0] + width, origin[1] + height]
                        .map(|edge| (edge as f64 * scale).round().max(0.) as u32);
                let right = right.min(picture.width);
                let bottom = bottom.min(picture.height);
                if left < right && top < bottom {
                    let part = reduced(&picture, [left, top, right, bottom])?;
                    self.switcher.keep(u32::try_from(*id)?, part);
                }
            }
        }
        self.screen = Some(screen);
        Ok(())
    }
}

/// The pixels of a surface as the user sees it, on a turned monitor too.
fn upright(ticket: &Configure) -> [u32; 2] {
    let [width, height] = ticket.geometry.pixels;
    match ticket.geometry.transform % 2 {
        0 => [width, height],
        _ => [height, width],
    }
}

fn premultiplied(pixel: RgbaPixel) -> u32 {
    let alpha = u32::from(pixel.alpha);
    let channels = [pixel.red, pixel.green, pixel.blue];
    let channels = channels.map(|channel| (u32::from(channel) * alpha + OPAQUE / 2) / OPAQUE);
    channels.into_iter().fold(alpha, |all, one| all << 8 | one)
}

/// A part of a picture, reduced by whole steps while it stays large enough to keep.
fn reduced(picture: &Picture, [left, top, right, bottom]: [u32; 4]) -> Result<CpuSurface> {
    let [width, height] = [right - left, bottom - top];
    let step = (width / KEPT[0]).max(height / KEPT[1]).max(1);
    let size = [width.div_ceil(step), height.div_ceil(step)];
    let size = crate::geometry::PixelDimensions::new(size[0], size[1])?;
    let mut part = CpuSurface::new(size, RgbaPixel::TRANSPARENT)?;
    for y in 0..size.height() {
        for x in 0..size.width() {
            let mut sums = [0u32; 3];
            let mut count = 0;
            for row in top + y * step..(top + (y + 1) * step).min(bottom) {
                for column in left + x * step..(left + (x + 1) * step).min(right) {
                    let at = (row as usize * picture.width as usize + column as usize) * 4;
                    let color = &picture.rgba[at..at + 3];
                    sums = [0, 1, 2].map(|channel| sums[channel] + u32::from(color[channel]));
                    count += 1;
                }
            }
            let [red, green, blue] = sums.map(|sum| (sum / count) as u8);
            part.set_pixel(x, y, RgbaPixel::new(red, green, blue, u8::MAX))?;
        }
    }
    Ok(part)
}

/// Sway's children of a node, the ones that had the keyboard last first.
fn recent(node: &Value) -> Vec<&Value> {
    let order = node["focus"].as_array();
    let place = |child: &Value| {
        let place = order.and_then(|order| order.iter().position(|id| *id == child["id"]));
        place.unwrap_or(usize::MAX)
    };
    let mut children: Vec<_> = switcher::children(node).collect();
    children.sort_by_key(|child| place(child));
    children
}

fn focused(tree: &Value) -> Option<u64> {
    focused_node(tree)?["id"].as_u64()
}

fn focused_node(node: &Value) -> Option<&Value> {
    if node["focused"] == true {
        return Some(node).filter(|node| node["pid"].is_number());
    }
    switcher::children(node).find_map(focused_node)
}

/// The monitor that has the keyboard.
fn output(tree: &Value) -> Option<&str> {
    let outputs = recent(tree).into_iter();
    let mut names = outputs.filter_map(|output| output["name"].as_str());
    names.find(|name| *name != SCRATCHPAD)
}

/// The windows by last use.
fn entries(tree: &Value) -> Vec<Entry> {
    fn visit(node: &Value, workspace: u32, hidden: bool, entries: &mut Vec<Entry>) {
        if node["pid"].is_number()
            && let Some(id) = node["id"].as_u64().and_then(|id| u32::try_from(id).ok())
        {
            let class = node["app_id"].as_str().filter(|id| !id.is_empty());
            let class = class.or_else(|| node["window_properties"]["class"].as_str());
            let class = class.unwrap_or_default().to_owned();
            let place = entries.len();
            entries.push(Entry {
                policy: CycleEntry {
                    id,
                    application: if class.is_empty() {
                        id.to_string()
                    } else {
                        class.clone()
                    },
                    workspace,
                    hidden,
                    skip: false,
                    modal: false,
                    focusable: true,
                    regular: true,
                    transient: false,
                    recent: place,
                    stacking: place,
                    creation: id as usize,
                },
                class,
                title: node["name"].as_str().unwrap_or_default().to_owned(),
                x11: node["window"]
                    .as_u64()
                    .and_then(|id| u32::try_from(id).ok()),
            });
        }
        for child in recent(node) {
            visit(child, workspace, hidden, entries);
        }
    }
    let mut entries = Vec::new();
    for output in recent(tree) {
        let hidden = output["name"] == SCRATCHPAD;
        for workspace in recent(output) {
            let visible = hidden || workspace["name"] == output["current_workspace"];
            let number = workspace["id"].as_u64().unwrap_or_default() as u32;
            let number = if visible { VISIBLE } else { number };
            visit(workspace, number, hidden, &mut entries);
        }
    }
    entries
}

#[cfg(test)]
#[test]
fn the_last_used_window_comes_first_and_minimized_ones_take_part() {
    let window = |id: u32, app: &str| serde_json::json!({"id": id, "pid": 1, "app_id": app, "name": format!("Window {id}")});
    let mut focus = window(5, "b");
    focus["focused"] = true.into();
    let mut x11 = window(6, "");
    x11["app_id"] = Value::Null;
    x11["window_properties"] = serde_json::json!({"class": "Steam"});
    let tree = serde_json::json!({"focus": [2, 1], "nodes": [
        {"id": 1, "name": "__i3", "focus": [10], "nodes": [
            {"id": 10, "name": "__i3_scratch", "focus": [7], "floating_nodes": [window(7, "c")]}]},
        {"id": 2, "name": "HDMI-1", "current_workspace": "1", "focus": [11, 12], "nodes": [
            {"id": 12, "name": "2", "focus": [8], "floating_nodes": [window(8, "a")]},
            {"id": 11, "name": "1", "focus": [5, 6, 4],
             "floating_nodes": [window(4, "a"), focus, x11]}]}]});
    let found: Vec<_> = entries(&tree)
        .iter()
        .map(|entry| (entry.policy.id, entry.policy.workspace, entry.policy.hidden))
        .collect();
    let expected = [
        (5, 0, false),
        (6, 0, false),
        (4, 0, false),
        (8, 12, false),
        (7, 0, true),
    ];
    assert_eq!(found, expected);
    assert_eq!(entries(&tree)[1].class, "Steam");
    assert_eq!((focused(&tree), output(&tree)), (Some(5), Some("HDMI-1")));

    let mut switcher = Switcher::default();
    let start = |switcher: &mut Switcher, backward| {
        let started = switcher.start(entries(&tree), VISIBLE, Some(5), backward);
        started.unwrap().then(|| switcher.end()).flatten()
    };
    assert_eq!(start(&mut switcher, false), Some(6));
}

#[cfg(test)]
#[test]
fn a_large_picture_is_reduced_by_whole_steps() {
    let mut picture = Picture::black(KEPT[0] * 2 + 10, KEPT[1] * 2);
    let at = (20 * picture.width as usize + 10) * 4;
    picture.rgba[at..at + 3].copy_from_slice(&[200, 100, 40]);
    let part = reduced(&picture, [10, 20, picture.width, picture.height]).unwrap();
    assert_eq!(part.dimensions().width(), KEPT[0]);
    assert_eq!(part.pixel(0, 0).unwrap(), RgbaPixel::new(50, 25, 10, 255));
    let small = reduced(&picture, [10, 20, 110, 70]).unwrap();
    assert_eq!(
        small.pixel(0, 0).unwrap(),
        RgbaPixel::new(200, 100, 40, 255)
    );
}

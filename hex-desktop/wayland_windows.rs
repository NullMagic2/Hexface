//! Module: desktop.wayland.windows
//! Purpose: Minimize, maximize, snap, restore and drag windows in the Wayland session.
//! Created: 2026-12-22
//! Architecture: Sway has no maximized windows and ignores what applications ask. A small
//! library loaded into it (window_hook.rs) passes their requests to one thread here, which also
//! hears about windows and shortcuts from the switcher and about the taskbar's menu. A snapped
//! or maximized window is a floating one that fills its part of the workspace; its former place
//! is kept until it is restored. The parts are those of the X11 window manager. A fullscreen
//! window keeps its place, and what it asks for meanwhile is done once it leaves that state. Sway
//! ends it when another window is used; set_aside.rs keeps that from the program.
use super::{
    Result, Value,
    cycle::{Cycle, Message},
    preview::Preview,
    switcher,
};
use crate::{
    desktop_snap::{
        DesktopSnapLayout as Layout, DesktopSnapPoint, SNAP_DRAG_ACTIVATION_LOGICAL, SNAP_KEYS,
    },
    geometry::PixelRect,
    scaling::ScaleFactor,
    settings_publication::{SettingsPublisher, application_settings, physical_cursor},
    window_pictures,
    window_requests::{SOCKET, request_text},
    x11::xsettings::X11SettingValue,
    xfconf::XfconfChannel,
};
use std::{
    collections::BTreeMap,
    fs,
    net::Shutdown,
    os::unix::net::{UnixDatagram, UnixStream},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use title_bars::Bar;

#[path = "title_bars.rs"]
mod title_bars;

const HOOK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/window_hook.so"));
/// The same suffix as in the library.
const STATES: &str = ".state";
const MAX_REQUEST: usize = 16 * 1024;
const MAX_WAITING: usize = 16;
/// Part of the workspace, in percent, for a window that never had another size.
const USUAL: [i64; 2] = [70, 80];
/// Keeps the pointer inside a window that shrinks while it is dragged.
const GRIP: i64 = 48;
/// How far a new window moves aside for the title bar of one below it.
const STEP: i64 = 32;
/// Before the name of a key that is pressed with Shift.
pub(super) const SHIFT: &str = "Shift+";
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How long an application may take to answer that its window is no longer fullscreen.
const ANSWER: Duration = Duration::from_millis(100);
/// How often to look for a title bar, with that time in between.
const TITLE_TRIES: usize = 3;
/// How often to repeat an order that Sway did not carry out.
const ORDERS: usize = 3;
const SETTINGS_POLL: Duration = Duration::from_secs(2);
/// The window that has the keyboard, which is also the one in a drag.
const FOCUSED: [&str; 1] = ["focused"];

/// Where Sway's side sends the requests. It exists before Sway starts.
pub(super) struct Requests {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Requests {
    /// Prepares `sway` to report to this session, whose private directory is `runtime`.
    pub(super) fn prepare(sway: &mut Command, runtime: &Path) -> Result<Self> {
        let library = runtime.join("windows.so");
        let name = library.to_str().ok_or("Invalid runtime directory")?;
        // The loader splits its list at these.
        if name.contains([' ', ':']) {
            return Err("Unsupported runtime directory name".into());
        }
        let path = runtime.join("windows");
        let socket = UnixDatagram::bind(&path)?;
        fs::write(&library, HOOK)?;
        let previous = std::env::var("LD_PRELOAD").unwrap_or_default();
        sway.env(SOCKET, &path)
            .env(
                "LD_PRELOAD",
                [name, &previous].join(":").trim_end_matches(':'),
            )
            .env("HEXFACE_KEEP_PRELOAD", previous);
        Ok(Self { socket, path })
    }

    /// Where the rest of the session reports to the same thread.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// `ipc` is Sway's own socket and `display` the one of its Wayland display. `x11` names the
    /// display of X11 programs.
    pub(super) fn serve(self, ipc: &Path, display: &Path, x11: Option<String>) -> Result<Service> {
        let input = self.socket.try_clone()?;
        let mut states = self.path.into_os_string();
        states.push(STATES);
        let mut manager = Manager {
            ipc: ipc.to_owned(),
            display: display.to_owned(),
            states: states.into(),
            placed: BTreeMap::new(),
            later: BTreeMap::new(),
            wanted: BTreeMap::new(),
            filled: BTreeMap::new(),
            aside: BTreeMap::new(),
            waiting: Vec::new(),
            drag: None,
            click: None,
            bars: BTreeMap::new(),
            cycle: Cycle::start(ipc, display, x11)
                .map_err(|e| eprintln!("Window switcher unavailable: {e}"))
                .ok(),
        };
        let reader = thread::Builder::new()
            .name("window-requests".into())
            .spawn(move || {
                let mut bytes = vec![0; MAX_REQUEST];
                while let Ok(length @ 1..) = input.recv(&mut bytes) {
                    let request = String::from_utf8_lossy(&bytes[..length]);
                    if let Err(error) = manager.handle(&request) {
                        eprintln!("Window request failed: {error}");
                    }
                }
            })?;
        Ok(Service {
            socket: self.socket,
            reader: Some(reader),
        })
    }
}

pub(super) struct Service {
    socket: UnixDatagram,
    reader: Option<thread::JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// A place in the layout: left, top, width and height with any title bar of Sway's.
type Place = [i64; 4];

/// A window that fills a part of its workspace.
#[derive(Clone, Copy)]
struct Placed {
    /// None when the window started maximized.
    normal: Option<Place>,
    workspace: Place,
    layout: Layout,
}

/// A fullscreen window while another one is in front of it.
#[derive(Clone, Copy)]
struct Aside {
    /// Where it goes when it leaves that state.
    normal: Place,
    /// Whether Sway draws a title bar there.
    title: bool,
}

/// A monitor and the part of it that the panel leaves free.
struct Area {
    output: String,
    bounds: Place,
    workspace: Place,
}

/// A window that Sway moves with the pointer.
struct Drag {
    id: u64,
    start: [i64; 2],
    /// Where the window goes when it is dropped as it was before.
    normal: Option<Place>,
    /// The distance of the pointer from the left edge of the window.
    grip: i64,
    moved: bool,
    double: bool,
    areas: Vec<Area>,
    target: Option<(usize, Layout)>,
    preview: Option<Preview>,
}

struct Window<'a> {
    node: &'a Value,
    monitor: Place,
    workspace: Place,
}

impl Window<'_> {
    fn id(&self) -> u64 {
        self.node["id"].as_u64().unwrap_or_default()
    }

    fn fullscreen(&self) -> bool {
        self.node["fullscreen_mode"].as_u64().unwrap_or(0) > 0
    }

    /// Whether an X11 program shows a window on the whole monitor.
    fn covers(&self) -> bool {
        let ([.., width, height], [.., most, tallest]) = (self.place(), self.monitor);
        let known = self.node["shell"] == "xwayland" && self.node["type"] == "floating_con";
        known && width >= most && height >= tallest
    }

    /// Whether it does so without a title bar, as games that do not ask for the fullscreen state.
    fn fills(&self) -> bool {
        self.covers() && self.node["border"] == "csd"
    }

    fn place(&self) -> Place {
        let [left, top, width, height] = place(self.node);
        let title = self.node["deco_rect"]["height"]
            .as_i64()
            .unwrap_or_default();
        [left, top - title, width, height + title]
    }

    /// Whether this is the window a request is about.
    fn is(&self, name: &[&str]) -> bool {
        let number = |key: &str, text: &str| {
            let value = self.node[key].as_u64();
            value.is_some_and(|value| value.to_string() == text)
        };
        match *name {
            ["con", id] => number("id", id),
            ["focused"] => self.node["focused"] == true,
            ["x11", id] => number("window", id),
            ["wayland", pid, app, title] => {
                number("pid", pid)
                    && self.node["app_id"].as_str().unwrap_or_default() == app
                    && self.node["name"].as_str().unwrap_or_default() == title
            }
            _ => false,
        }
    }

    /// How the library names this window.
    fn name(&self) -> Vec<String> {
        let text = |key: &str| self.node[key].as_str().unwrap_or_default().to_owned();
        match self.node["window"].as_u64() {
            Some(id) => vec!["x11".into(), id.to_string()],
            None => {
                let pid = self.node["pid"].as_u64().unwrap_or_default().to_string();
                vec!["wayland".into(), pid, text("app_id"), text("name")]
            }
        }
    }
}

fn place(node: &Value) -> Place {
    ["x", "y", "width", "height"].map(|key| node["rect"][key].as_i64().unwrap_or_default())
}

/// `space` is the monitor and the workspace around the node.
fn collect<'a>(node: &'a Value, space: [Place; 2], windows: &mut Vec<Window<'a>>) {
    let [monitor, workspace] = match node["type"].as_str() {
        Some("output") => [place(node); 2],
        Some("workspace") => [space[0], place(node)],
        _ => space,
    };
    if node["pid"].is_number() {
        windows.push(Window {
            node,
            monitor,
            workspace,
        });
    }
    for child in switcher::children(node) {
        collect(child, [monitor, workspace], windows);
    }
}

/// The windows that nothing covers, with their monitor and place.
pub(super) fn uncovered(tree: &Value) -> Vec<(u64, String, Place)> {
    let mut windows = Vec::new();
    collect(tree, Default::default(), &mut windows);
    windows.retain(|window| window.node["visible"] == true);
    let areas = areas(tree);
    let over = |one: Place, other: Place| {
        (0..2).all(|axis| {
            one[axis] < other[axis] + other[axis + 2] && other[axis] < one[axis] + one[axis + 2]
        })
    };
    let mut found = Vec::new();
    for (index, window) in windows.iter().enumerate() {
        // Sway lists windows from the lowest to the highest.
        let mut above = windows[index + 1..].iter();
        let place = window.place();
        let covered = above.any(|other| over(place, other.place()))
            || windows
                .iter()
                .any(|w| w.fullscreen() && w.id() != window.id() && over(place, w.place()));
        let middle = [place[0] + place[2] / 2, place[1] + place[3] / 2, 1, 1];
        if let Some(area) = areas.iter().find(|area| over(middle, area.bounds))
            && !covered
        {
            found.push((window.id(), area.output.clone(), place));
        }
    }
    found
}

/// The monitors with the workspace that each one shows.
fn areas(tree: &Value) -> Vec<Area> {
    let shown = |output: &Value| {
        let current = &output["current_workspace"];
        let mut workspaces = switcher::children(output);
        let workspace = workspaces.find(|w| w["type"] == "workspace" && w["name"] == *current)?;
        Some(Area {
            output: output["name"].as_str()?.to_owned(),
            bounds: place(output),
            workspace: place(workspace),
        })
    };
    switcher::children(tree).filter_map(shown).collect()
}

fn rectangle([left, top, width, height]: Place) -> Result<PixelRect> {
    Ok(PixelRect::new(
        left,
        top,
        width.try_into()?,
        height.try_into()?,
    )?)
}

/// The part of a workspace that a layout fills.
fn part(layout: Layout, workspace: Place) -> Result<Place> {
    let part = layout.region(rectangle(workspace)?)?;
    let [width, height] = [part.width(), part.height()].map(i64::from);
    Ok([part.x(), part.y(), width, height])
}

/// The monitor and layout for a pointer at the edge of a monitor.
fn snap_target(areas: &[Area], [x, y]: [i64; 2]) -> Result<Option<(usize, Layout)>> {
    let scale = ScaleFactor::new(1, 1)?;
    for (index, area) in areas.iter().enumerate() {
        let bounds = rectangle(area.bounds)?;
        if let Some(layout) = Layout::at_pointer(bounds, scale, DesktopSnapPoint { x, y }) {
            return Ok(Some((index, layout)));
        }
    }
    Ok(None)
}

/// The visible window a request is about. One client may have several with the same name; the
/// focused one is then the one whose button was pressed.
fn target<'a>(windows: &'a [Window<'a>], name: &[&str]) -> Option<&'a Window<'a>> {
    let found = windows
        .iter()
        .filter(|w| w.is(name) && w.node["visible"] == true);
    found.max_by_key(|window| window.node["focused"] == true)
}

/// The windows, once it is known whether a new one on the whole monitor has a title bar. Sway
/// tells that only after it has shown the window.
fn settled(commands: &mut UnixStream, name: &[&str], covers: bool) -> Result<Value> {
    let mut tree = switcher::request(commands, switcher::TREE, "")?;
    for _ in 0..TITLE_TRIES {
        let mut windows = Vec::new();
        collect(&tree, Default::default(), &mut windows);
        if !target(&windows, name)
            .is_some_and(|w| (covers || w.covers()) && w.node["border"] != "csd")
        {
            break;
        }
        thread::sleep(ANSWER);
        tree = switcher::request(commands, switcher::TREE, "")?;
    }
    Ok(tree)
}

/// How far to move a window so that its corner is not on another one's, while there is room.
fn free_step(window: &Window, windows: &[Window]) -> i64 {
    let ([left, top, width, height], space) = (window.place(), window.workspace);
    let room = (space[0] + space[2] - left - width).min(space[1] + space[3] - top - height);
    let taken = |step: i64| {
        let mut others = windows.iter().filter(|w| w.id() != window.id());
        others.any(|other| {
            let place = other.place();
            other.node["visible"] == true && place[..2] == [left + step, top + step]
        })
    };
    let mut steps = (0..=room.max(0)).step_by(STEP as usize);
    steps.find(|&step| !taken(step)).unwrap_or(0)
}

struct Manager {
    ipc: PathBuf,
    display: PathBuf,
    states: PathBuf,
    placed: BTreeMap<u64, Placed>,
    /// Whether a fullscreen window will be maximized once it leaves that state.
    later: BTreeMap<u64, bool>,
    /// The size that a fullscreen window asked to have after that.
    wanted: BTreeMap<u64, [i64; 2]>,
    /// Windows that are fullscreen because they covered the monitor, and whether they only are
    /// maximized when they ask for that too.
    filled: BTreeMap<u64, bool>,
    /// Fullscreen windows that another one covers, or that are minimized.
    aside: BTreeMap<u64, Aside>,
    /// Processes whose next window asked to be maximized before it existed, and the numbers of
    /// X11 windows that did.
    waiting: Vec<[String; 2]>,
    drag: Option<Drag>,
    /// The last click on a title bar, to recognise the second one.
    click: Option<(u64, Instant)>,
    cycle: Option<Cycle>,
    /// The title bars drawn for Sway, by the library's name for the frame.
    bars: BTreeMap<String, Bar>,
}

impl Manager {
    fn handle(&mut self, request: &str) -> Result<()> {
        let fields: Vec<&str> = request.split('\0').collect();
        let (&request, name) = fields.split_first().ok_or("Empty window request")?;
        let tell = |message| {
            if let Some(cycle) = &self.cycle {
                cycle.send(message);
            }
        };
        match (request, name) {
            ("alt", [state]) => {
                tell(Message::Alt(*state == "down"));
                return Ok(());
            }
            ("switch", [way]) => {
                self.tell_sway(&["switch"]);
                tell(Message::Step(*way == "previous"));
                return Ok(());
            }
            ("key", [key]) => {
                tell(Message::Key((*key).to_owned()));
                return Ok(());
            }
            ("close", ["con", id]) => {
                tell(Message::Close);
                let id = id.parse()?;
                self.placed.remove(&id);
                self.later.remove(&id);
                self.wanted.remove(&id);
                self.filled.remove(&id);
                self.aside.remove(&id);
                return Ok(());
            }
            (window_pictures::REQUEST, fields) => {
                if let Some(request) = window_pictures::Request::parse(fields) {
                    tell(Message::Pictures(request));
                }
                return Ok(());
            }
            ("layout", _) => tell(Message::Focus),
            ("drag", [x, y]) => return self.drag([x.parse()?, y.parse()?]),
            ("x11", [display, scale, pointer]) => {
                return publish(display, scale.parse()?, pointer.parse()?);
            }
            _ => (),
        }
        let mut commands = switcher::connect(&self.ipc)?;
        let tree = match request {
            "new" | "sized" | "covers" => settled(&mut commands, name, request == "covers")?,
            _ => switcher::request(&mut commands, switcher::TREE, "")?,
        };
        let mut windows = Vec::new();
        collect(&tree, Default::default(), &mut windows);
        match (request, name) {
            ("layout", _) => {
                self.draw_bars(&tree, &windows, None);
                return self.follow(&mut commands, &windows);
            }
            ("title", _) => {
                self.draw_bars(&tree, &windows, None);
                return Ok(());
            }
            ("frame", [id, width, active, hovered, window @ ..]) => {
                let bar = Bar::asked(window, width.parse()?, active, hovered);
                self.bars.insert((*id).to_owned(), bar);
                self.draw_bars(&tree, &windows, Some(id));
                return Ok(());
            }
            ("hold", [x, y]) => {
                if let Some(window) = target(&windows, &FOCUSED) {
                    self.hold(window, areas(&tree), [x.parse()?, y.parse()?]);
                }
                return Ok(());
            }
            ("drop", [x, y]) => {
                return self.finish(&mut commands, &windows, [x.parse()?, y.parse()?]);
            }
            ("shrink", [id, width, height]) => {
                let Some(window) = target(&windows, &["x11", id]) else {
                    return Ok(());
                };
                return self.shrink(&mut commands, window, [width.parse()?, height.parse()?]);
            }
            ("aside", name) => {
                return match windows.iter().find(|window| window.is(name)) {
                    Some(window) => self.set_aside(&mut commands, window),
                    None => Ok(()),
                };
            }
            ("left", name) => {
                let window = windows.iter().find(|window| window.is(name));
                let known = window.and_then(|window| self.aside.remove(&window.id()));
                return match window.zip(known) {
                    Some((window, aside)) => run(&mut commands, window.id(), &aside.command()),
                    None => Ok(()),
                };
            }
            ("snap", [key]) => {
                return match target(&windows, &FOCUSED) {
                    Some(window) => self.snap_key(&mut commands, window, key),
                    None => Ok(()),
                };
            }
            _ => (),
        }
        if let ("covers", [kind, number, ..]) = (request, name) {
            // It is no longer meant to be only maximized.
            self.waiting.retain(|other| *other != [*kind, *number]);
        }
        let Some(window) = target(&windows, name) else {
            // A window on another workspace has no picture to take.
            if let ("minimize", ["con", id]) = (request, name) {
                return run(&mut commands, id.parse()?, "move scratchpad");
            }
            self.wait(request, name);
            return Ok(());
        };
        match request {
            "minimize" => self.minimize(&mut commands, window),
            "sized" if window.fills() && !self.whole(window) => self.fill(&mut commands, window),
            "covers" if !self.whole(window) => self.cover(&mut commands, window),
            "new" => self.arrange(&mut commands, window, &windows),
            "click" => {
                let [left, top, ..] = window.place();
                self.hold(window, Vec::new(), [left, top]);
                self.finish(&mut commands, &windows, [left, top])
            }
            "maximize" => {
                self.maximize(&mut commands, window)?;
                self.insist(&mut commands, window)
            }
            "toggle" => self.toggle(&mut commands, window),
            "restore" => self.restore(&mut commands, window),
            "kill" => run(&mut commands, window.id(), "kill"),
            _ => Ok(()),
        }
    }

    fn hold(&mut self, window: &Window, areas: Vec<Area>, start: [i64; 2]) {
        let id = window.id();
        let double = self
            .click
            .take()
            .is_some_and(|(last, time)| last == id && time.elapsed() < DOUBLE_CLICK);
        let now = window.place();
        self.drag = Some(Drag {
            id,
            start,
            normal: self
                .placed
                .get(&id)
                .map_or(Some(now), |placed| placed.normal),
            grip: start[0] - now[0],
            moved: false,
            double,
            areas,
            target: None,
            preview: None,
        });
    }

    /// Sway moves the window itself. Here it gets its former size back as soon as it leaves its
    /// part of the workspace, and an edge of the monitor shows where it would go.
    fn drag(&mut self, pointer: [i64; 2]) -> Result<()> {
        let Some(mut drag) = self.drag.take() else {
            return Ok(());
        };
        let far = |axis: usize| (pointer[axis] - drag.start[axis]).abs();
        if !drag.moved && far(0).max(far(1)) < SNAP_DRAG_ACTIVATION_LOGICAL {
            self.drag = Some(drag);
            return Ok(());
        }
        let pulled = if std::mem::replace(&mut drag.moved, true) {
            Ok(())
        } else {
            self.pull(&drag)
        };
        let shown = drag.aim(pointer, &self.display);
        self.drag = Some(drag);
        pulled.and(shown)
    }

    /// The button is up: a click, a second click, or a window dropped somewhere.
    fn finish(
        &mut self,
        commands: &mut UnixStream,
        windows: &[Window],
        pointer: [i64; 2],
    ) -> Result<()> {
        let Some(drag) = self.drag.take() else {
            return Ok(());
        };
        let id = drag.id.to_string();
        let Some(window) = target(windows, &["con", &id]) else {
            return Ok(());
        };
        if self.whole(window) {
            return Ok(());
        }
        if drag.moved {
            return match snap_target(&drag.areas, pointer)? {
                Some((area, layout)) => {
                    let workspace = drag.areas[area].workspace;
                    self.put(commands, window, workspace, layout, drag.normal)
                }
                None => Ok(()),
            };
        }
        if drag.double {
            return self.toggle(commands, window);
        }
        self.click = Some((drag.id, Instant::now()));
        // The pointer may have moved it a little under the click.
        match self.placed.get(&drag.id).copied() {
            Some(known) => self.put(
                commands,
                window,
                known.workspace,
                known.layout,
                known.normal,
            ),
            None => Ok(()),
        }
    }

    /// Super with an arrow or another navigation key, as in the X11 session.
    fn snap_key(&mut self, commands: &mut UnixStream, window: &Window, key: &str) -> Result<()> {
        if self.whole(window) {
            return Ok(());
        }
        let (shift, name) = match key.strip_prefix(SHIFT) {
            Some(name) => (true, name),
            None => (false, key),
        };
        let known = SNAP_KEYS.iter().find(|(known, _)| *known == name);
        let (_, symbol) = known.ok_or("Unknown snap key")?;
        let current = self.placed.get(&window.id()).map(|placed| placed.layout);
        match Layout::for_key(*symbol, shift, current) {
            Some(layout) => self.place(commands, window, layout),
            None if current.is_some() => self.restore(commands, window),
            None => self.minimize(commands, window),
        }
    }

    fn minimize(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        // The window switcher shows the last picture of a minimized window.
        if let Some(cycle) = &self.cycle {
            cycle.keep(window.id());
        }
        run(commands, window.id(), "move scratchpad")
    }

    /// Whether the program has the fullscreen state.
    fn whole(&self, window: &Window) -> bool {
        window.fullscreen() || self.aside.contains_key(&window.id())
    }

    /// Sway ended the fullscreen state of a window, and its program does not know. One that still
    /// has the keyboard lost it to a shortcut. Another one stays where it is, and waits.
    fn set_aside(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        if window.fullscreen() {
            return Ok(());
        }
        if window.node["focused"] == true {
            self.release(window);
            return Ok(());
        }
        let aside = Aside {
            normal: window.place(),
            title: window.node["border"] == "normal",
        };
        self.aside.insert(window.id(), aside);
        if window.node["visible"] != true {
            return Ok(());
        }
        let [left, top, width, height] = window.monitor;
        let title = if aside.title { "border none, " } else { "" };
        let command = format!(
            "{title}{}, move absolute position {left} {top}",
            resize([width, height])
        );
        run(commands, window.id(), &command)
    }

    /// The program may know that its window leaves the fullscreen state.
    fn release(&self, window: &Window) {
        self.announce("release", window);
    }

    fn wait(&mut self, request: &str, name: &[&str]) {
        // The names of the application and the window may follow only after the request.
        let (&[kind, number, ..], "maximize" | "restore") = (name, request) else {
            return;
        };
        let key = [kind, number].map(str::to_owned);
        self.waiting.retain(|other| *other != key);
        if request == "maximize" && self.waiting.len() < MAX_WAITING {
            self.waiting.push(key);
        }
    }

    /// A new window keeps its own size, unless it asked for all the space or needs it.
    fn arrange(
        &mut self,
        commands: &mut UnixStream,
        window: &Window,
        windows: &[Window],
    ) -> Result<()> {
        let name = window.name();
        let asked = self.waiting.iter().position(|key| name[..2] == *key);
        if let Some(index) = asked {
            self.waiting.swap_remove(index);
        }
        let ([.., width, height], [.., most, tallest]) = (window.place(), window.workspace);
        if window.node["type"] != "floating_con" {
            return Ok(());
        }
        if self.whole(window) {
            if asked.is_some() {
                self.later.insert(window.id(), true);
            }
            return Ok(());
        }
        if window.fills() && asked.is_none() {
            return self.fill(commands, window);
        }
        if asked.is_some() || (width >= most && height >= tallest) {
            self.maximize(commands, window)?;
            return self.insist(commands, window);
        }
        if width > most || height > tallest {
            let size = [width.min(most), height.min(tallest)];
            let command = format!("{}, move position center", resize(size));
            return run(commands, window.id(), &command);
        }
        // Sway centers every window. A step aside keeps one from hiding another.
        let step = free_step(window, windows);
        if step == 0 {
            return Ok(());
        }
        let [left, top, ..] = window.place();
        let command = format!("move absolute position {} {}", left + step, top + step);
        run(commands, window.id(), &command)
    }

    /// Shows a window that covers the monitor above the panel too, unless it only is maximized.
    /// Some programs take the whole monitor for that.
    fn fill(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        let layout = self.placed.get(&window.id()).map(|placed| placed.layout);
        let opens = self
            .waiting
            .iter()
            .any(|key| window.name().starts_with(key));
        if opens || layout == Some(Layout::Maximize) {
            return self.maximize(commands, window);
        }
        self.filled.insert(window.id(), true);
        run(commands, window.id(), "fullscreen enable")
    }

    /// Shows a window that wants the whole monitor, as games do, even if it was maximized.
    fn cover(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        let id = window.id();
        let layout = self.placed.get(&id).map(|placed| placed.layout);
        let maximized = layout == Some(Layout::Maximize);
        // It may have become maximized after it asked.
        if window.node["border"] != "csd" || !maximized && !window.covers() {
            self.release(window);
            return Ok(());
        }
        if layout.is_some() {
            self.later.insert(id, maximized);
        }
        self.filled.insert(id, false);
        run(commands, id, "fullscreen enable")
    }

    /// A window on the whole monitor wants to be smaller. One that asked for the fullscreen state
    /// also says when it leaves it.
    fn shrink(&mut self, commands: &mut UnixStream, window: &Window, size: [i64; 2]) -> Result<()> {
        if self.filled.remove(&window.id()).is_none() {
            self.wanted.insert(window.id(), size);
            return Ok(());
        }
        self.aside.remove(&window.id());
        self.release(window);
        let command = format!("fullscreen disable, {}, move position center", resize(size));
        run(commands, window.id(), &command)
    }

    fn toggle(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        let id = window.id();
        let placed = self.placed.get(&id).map(|placed| placed.layout);
        let maximized = placed == Some(Layout::Maximize);
        if self.later.get(&id).copied().unwrap_or(maximized) {
            self.restore(commands, window)
        } else {
            self.maximize(commands, window)
        }
    }

    fn maximize(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        if self.filled.get(&window.id()) == Some(&true) {
            self.filled.remove(&window.id());
            // It covered the monitor, but never asked to be fullscreen.
            self.aside.remove(&window.id());
            self.release(window);
            run(commands, window.id(), "fullscreen disable")?;
        } else if self.whole(window) {
            self.later.insert(window.id(), true);
            return Ok(());
        }
        self.place(commands, window, Layout::Maximize)
    }

    /// Sway keeps the old size of an X11 window that draws itself just after it got a new one, as
    /// windows do when they open. So this looks whether the window became maximized.
    fn insist(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        if window.node["shell"] != "xwayland" {
            return Ok(());
        }
        let id = window.id().to_string();
        for _ in 0..ORDERS {
            thread::sleep(ANSWER);
            let tree = switcher::request(commands, switcher::TREE, "")?;
            let mut windows = Vec::new();
            collect(&tree, Default::default(), &mut windows);
            let Some(now) = target(&windows, &["con", &id]) else {
                break;
            };
            if self.whole(now) || now.place() == part(Layout::Maximize, now.workspace)? {
                break;
            }
            self.maximize(commands, now)?;
        }
        Ok(())
    }

    /// Fills a part of the workspace the window is on.
    fn place(&mut self, commands: &mut UnixStream, window: &Window, layout: Layout) -> Result<()> {
        let (now, workspace) = (window.place(), window.workspace);
        let whole = now[2] >= workspace[2] && now[3] >= workspace[3];
        let normal = match self.placed.get(&window.id()) {
            Some(known) => known.normal,
            None => (!whole).then_some(now),
        };
        self.put(commands, window, workspace, layout, normal)
    }

    fn put(
        &mut self,
        commands: &mut UnixStream,
        window: &Window,
        workspace: Place,
        layout: Layout,
        normal: Option<Place>,
    ) -> Result<()> {
        let [left, top, width, height] = part(layout, workspace)?;
        let placed = Placed {
            normal,
            workspace,
            layout,
        };
        self.placed.insert(window.id(), placed);
        let maximized = layout == Layout::Maximize;
        self.announce(if maximized { "maximized" } else { "normal" }, window);
        let command = format!(
            "floating enable, {}{}, move absolute position {left} {top}",
            edge(window, false),
            resize([width, height])
        );
        run(commands, window.id(), &command)
    }

    fn restore(&mut self, commands: &mut UnixStream, window: &Window) -> Result<()> {
        if self.whole(window) {
            self.later.insert(window.id(), false);
            return Ok(());
        }
        let Some(known) = self.placed.remove(&window.id()) else {
            return Ok(());
        };
        self.announce("normal", window);
        let edge = edge(window, true);
        let command = match known.normal {
            Some([left, top, width, height]) => {
                format!(
                    "{edge}{}, move absolute position {left} {top}",
                    resize([width, height])
                )
            }
            None => {
                let [width, height] = USUAL;
                format!(
                    "{edge}resize set width {width} ppt height {height} ppt, move position center"
                )
            }
        };
        run(commands, window.id(), &command)
    }

    /// Gives a placed window its former size. Sway keeps the grabbed point at the same distance
    /// from the left edge, so the window stays wide enough to reach it.
    fn pull(&mut self, drag: &Drag) -> Result<()> {
        let Some(placed) = self.placed.remove(&drag.id) else {
            return Ok(());
        };
        let mut commands = switcher::connect(&self.ipc)?;
        let tree = switcher::request(&mut commands, switcher::TREE, "")?;
        let mut windows = Vec::new();
        collect(&tree, Default::default(), &mut windows);
        let id = drag.id.to_string();
        let Some(window) = target(&windows, &["con", &id]) else {
            return Ok(());
        };
        let [.., most, tallest] = placed.workspace;
        let usual = [most * USUAL[0] / 100, tallest * USUAL[1] / 100];
        let [width, height] = placed
            .normal
            .map_or(usual, |[.., width, height]| [width, height]);
        self.announce("normal", window);
        let width = width.max((drag.grip + GRIP).min(most));
        let command = format!("{}{}", edge(window, true), resize([width, height]));
        run(&mut commands, drag.id, &command)
    }

    /// Placed windows follow a changed monitor, scale or panel, and those that were fullscreen
    /// get their next state.
    fn follow(&mut self, commands: &mut UnixStream, windows: &[Window]) -> Result<()> {
        for window in windows.iter().filter(|window| window.fullscreen()) {
            self.aside.remove(&window.id());
        }
        for window in windows
            .iter()
            .filter(|window| window.node["visible"] == true && !window.fullscreen())
        {
            let id = window.id();
            if let Some(aside) = self.aside.get(&id).copied() {
                if window.node["focused"] == true {
                    self.aside.remove(&id);
                    let command = format!("{}, fullscreen enable", aside.command());
                    run(commands, id, &command)?;
                }
                continue;
            }
            self.filled.remove(&id);
            let wanted = self.wanted.remove(&id);
            if let Some(maximized) = self.later.remove(&id) {
                // Sway would shrink it to the size that the application still draws.
                thread::sleep(ANSWER);
                match maximized {
                    true => self.maximize(commands, window)?,
                    false => self.restore(commands, window)?,
                }
                continue;
            }
            let known = self.placed.get(&id).copied();
            if let Some(known) = known {
                if known.workspace != window.workspace {
                    self.place(commands, window, known.layout)?;
                }
            } else if let Some([width, height]) = wanted {
                let [.., most, tallest] = window.workspace;
                let size = [width.min(most), height.min(tallest)];
                let command = format!("{}, move position center", resize(size));
                run(commands, id, &command)?;
            }
        }
        Ok(())
    }

    /// Names the state that the window's next size brings.
    fn announce(&self, state: &str, window: &Window) {
        let name = window.name();
        let fields: Vec<&str> = [state]
            .into_iter()
            .chain(name.iter().map(String::as_str))
            .collect();
        self.tell_sway(&fields);
    }

    /// Sends to the library in Sway, which listens when it has a use for it.
    fn tell_sway(&self, fields: &[&str]) {
        let sent = UnixDatagram::unbound().and_then(|socket| {
            socket.set_nonblocking(true)?;
            socket.send_to(request_text(fields).as_bytes(), &self.states)
        });
        if let Err(error) = sent {
            eprintln!("Window state not delivered: {error}");
        }
    }
}

impl Aside {
    /// Gives the window back the place it had.
    fn command(self) -> String {
        let [left, top, width, height] = self.normal;
        let title = if self.title { "border normal 1, " } else { "" };
        let size = resize([width, height]);
        format!("{title}{size}, move absolute position {left} {top}")
    }
}

impl Drag {
    /// Shows the part of the workspace that a drop here would fill.
    fn aim(&mut self, pointer: [i64; 2], display: &Path) -> Result<()> {
        let target = snap_target(&self.areas, pointer)?;
        if target == self.target {
            return Ok(());
        }
        self.target = target;
        let Some((area, layout)) = target else {
            return self.preview.as_mut().map_or(Ok(()), Preview::hide);
        };
        let mut preview = match self.preview.take() {
            Some(preview) => preview,
            None => Preview::open(display, display.parent().ok_or("Invalid display")?)?,
        };
        preview.show(&self.areas[area].output, layout)?;
        self.preview = Some(preview);
        Ok(())
    }
}

/// Tells the programs of a new X server how large to draw, as the X11 session does.
fn publish(display: &str, scale: u32, pointer: i32) -> Result<()> {
    let display = format!("{display}.0");
    let scale = ScaleFactor::new(scale, 1)?;
    let service = move || -> Result<()> {
        let mut settings = XfconfChannel::connect_session("xsettings")?;
        let mut publisher = SettingsPublisher::connect(&display)?;
        let mut last = None;
        // Publishing fails when this X server ends, which ends the service.
        loop {
            settings.update()?;
            let values = settings.cached_properties();
            if last.as_ref() != Some(values) {
                let mut settings = application_settings(values, scale)?;
                // The size that Sway gives the pointer, not one chosen for another session.
                let size = X11SettingValue::Integer(pointer);
                settings.insert("Gtk/CursorThemeSize".into(), size);
                physical_cursor(&mut settings);
                publisher.publish(&settings)?;
                last = Some(values.clone());
            }
            publisher.check()?;
            thread::sleep(SETTINGS_POLL);
        }
    };
    thread::Builder::new()
        .name("x11-settings".into())
        .spawn(move || {
            if let Err(error) = service() {
                eprintln!("X11 settings ended: {error}");
            }
        })?;
    Ok(())
}

/// Before a command for a new size: whether Sway's own frame has the edge with which the mouse
/// changes that. The shadow of the window shows a line there.
fn edge(window: &Window, shown: bool) -> String {
    if window.node["border"] == "normal" {
        format!("border normal {}, ", i32::from(shown))
    } else {
        String::new()
    }
}

fn resize([width, height]: [i64; 2]) -> String {
    format!("resize set width {width} px height {height} px")
}

pub(super) fn run(commands: &mut UnixStream, id: u64, command: &str) -> Result<()> {
    let body = format!("[con_id={id}] {command}");
    let reply = switcher::request(commands, switcher::COMMAND, &body)?;
    let mut parts = reply.as_array().into_iter().flatten();
    if parts.any(|part| part["success"] != true) {
        return Err(format!("Compositor could not run {command}").into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn a_request_finds_its_own_window() {
    let window = |id: u64, pid: u64, title: &str, focused: bool, visible: bool| {
        serde_json::json!({"id": id, "pid": pid, "app_id": "app", "name": title,
            "focused": focused, "visible": visible})
    };
    let mut x11 = window(9, 40, "Old", false, true);
    x11["app_id"] = Value::Null;
    x11["window"] = 77.into();
    let tree = serde_json::json!({"nodes": [{"type": "workspace",
        "rect": {"x": 0, "y": 0, "width": 1920, "height": 1016}, "nodes": [
        window(1, 20, "Same", false, true), window(2, 20, "Same", true, true),
        window(3, 20, "Other", false, true), window(4, 30, "Same", false, true),
        window(5, 20, "Hidden", false, false),
    ], "floating_nodes": [x11]}]});
    let mut windows = Vec::new();
    collect(&tree, Default::default(), &mut windows);
    assert!(
        windows
            .iter()
            .all(|window| window.workspace == [0, 0, 1920, 1016])
    );
    let find = |name: &[&str]| target(&windows, name).map(Window::id);
    assert_eq!(find(&["wayland", "20", "app", "Same"]), Some(2));
    assert_eq!(find(&["wayland", "20", "app", "Other"]), Some(3));
    assert_eq!(find(&["wayland", "30", "app", "Same"]), Some(4));
    assert_eq!(find(&["wayland", "20", "app", "Hidden"]), None);
    assert_eq!(find(&["x11", "77"]), Some(9));
    assert_eq!(find(&["con", "3"]), Some(3));
    assert_eq!(find(&["wayland", "20"]), None);
    assert_eq!(find(&[]), None);
}

#[cfg(test)]
#[test]
fn a_drag_aims_at_the_shown_workspace_of_its_monitor() {
    let output = |name: &str, x: i64, current: &str| {
        let workspace = |name: &str, height: i64| {
            serde_json::json!({"type": "workspace", "name": name,
                "rect": {"x": x, "y": 0, "width": 1920, "height": height}})
        };
        serde_json::json!({"type": "output", "name": name, "current_workspace": current,
            "rect": {"x": x, "y": 0, "width": 1920, "height": 1080},
            "nodes": [workspace("1", 1080), workspace("2", 1032)]})
    };
    let hidden = serde_json::json!({"type": "output", "name": "__i3", "nodes": []});
    let tree = serde_json::json!({"nodes": [
        hidden, output("Left", 0, "2"), output("Right", 1920, "1")]});
    let areas = areas(&tree);
    let names: Vec<_> = areas.iter().map(|area| area.output.as_str()).collect();
    assert_eq!(names, ["Left", "Right"]);
    let at = |x, y| {
        let (area, layout) = snap_target(&areas, [x, y]).unwrap()?;
        Some(part(layout, areas[area].workspace).unwrap())
    };
    assert_eq!(at(2, 500), Some([0, 0, 960, 1032]));
    assert_eq!(at(900, 0), Some([0, 0, 1920, 1032]));
    assert_eq!(at(3839, 1079), Some([2880, 540, 960, 540]));
    // The border between two monitors belongs to the one below the pointer.
    assert_eq!(at(1921, 500), Some([1920, 0, 960, 1080]));
    assert_eq!(at(900, 500), None);
    assert_eq!(at(-5, 500), None);
}

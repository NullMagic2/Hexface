//! Module: hexface.x11_switcher
//! Purpose: Show the window switcher in the X11 session.
//! Created: 2026-12-22
//! Architecture: The window manager owns the shortcut and hands each first press to this
//! service, which has a thread and a connection of its own, so the manager never waits for it.
//! The service holds keyboard and pointer until the switch ends and then asks the manager to
//! activate the window. The server reduces the pictures before they are read, which needs the
//! compositor; without it the card shows icons.
use crate::{
    geometry::{PixelDimensions, PixelRect},
    surface::{CpuSurface, RgbaPixel},
    window_cycle::CycleEntry,
    window_pictures,
    window_switcher::{DELAY, Entry, KEPT, Key, Outcome, PICTURE_WAIT, SETTLE, Switcher, centred},
    x11::{X11Connection, X11Display, outputs::X11OutputOptions},
};
use hexface_wm::{Switch, SwitchWindows};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event,
        render::{self, ConnectionExt as _},
        xproto::*,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
/// Windows that are about to disappear, and whom to tell when their pictures are taken.
type Leaving = (Vec<Window>, Sender<()>);

/// Requests to the service, in the first word of a message to its window.
const STEP: u32 = 0;
const STEP_BACK: u32 = 1;
const QUIT: u32 = 2;
const KEEP: u32 = 3;
const POLL: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_secs(3);
const HOLD: KeyButMask = KeyButMask::MOD1;
/// Where the keys of Mod1 are in the modifier map.
const HOLD_ROW: usize = 3;
const ALPHA_DEPTH: u8 = 32;
const COLOR_MASKS: [u32; 3] = [0xff0000, 0xff00, 0xff];
/// Rows of a picture sent in one request stay below the server's limit.
const MAX_IMAGE_BYTES: usize = 128 * 1024;
const MAX_PROPERTY_WORDS: u32 = 1 << 20;
const FIXED: f64 = 65536.0;
const EVERY_WORKSPACE: u32 = u32::MAX;
/// The source of an activation that the user asked for.
const PAGER: u32 = 2;

x11rb::atom_manager! {Atoms: AtomCookies {
    UTF8_STRING, _HEXFACE_SWITCH, _HEXFACE_SWITCHER, _COMPTON_SHADOW, _GTK_FRAME_EXTENTS,
    _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST, _NET_CURRENT_DESKTOP, _NET_WM_DESKTOP,
    _NET_WM_NAME, _NET_WM_STATE, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_MODAL,
    _NET_WM_STATE_SKIP_TASKBAR, _HEXTK_OUTPUT_WORKAREAS, _HEXFACE_PICTURES,
}}

pub struct Service {
    connection: Arc<RustConnection>,
    window: Window,
    request: Atom,
    leaving: Sender<Leaving>,
    serving: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Service {
    pub fn start(display: &str) -> Result<Self> {
        let (connection, screen) = x11rb::connect(Some(display))?;
        let connection = Arc::new(connection);
        let atoms = Atoms::new(&*connection)?.reply()?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection.create_window(
            0,
            window,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        // The taskbar finds the service by this window.
        let (replace, pictures) = (PropMode::REPLACE, atoms._HEXFACE_PICTURES);
        connection.change_property32(replace, root, pictures, AtomEnum::WINDOW, &[window])?;
        connection.flush()?;
        let serving = Arc::new(AtomicBool::new(true));
        let (shared, name) = (connection.clone(), display.to_owned());
        let served = serving.clone();
        let (leaving, windows) = channel();
        let thread = thread::Builder::new()
            .name("window-switcher".into())
            .spawn(move || {
                let session = Session::new(shared, screen, atoms, &name, windows);
                if let Err(error) = session.and_then(|mut session| session.run()) {
                    eprintln!("Window switcher ended: {error}");
                }
                served.store(false, Ordering::Release);
            })?;
        Ok(Self {
            connection,
            window,
            request: atoms._HEXFACE_SWITCH,
            leaving,
            serving,
            thread: Some(thread),
        })
    }

    /// What the window manager calls for its requests. False when the service has ended.
    pub fn trigger(&self) -> SwitchWindows {
        let connection = self.connection.clone();
        let (window, request) = (self.window, self.request);
        let (serving, leaving) = (self.serving.clone(), self.leaving.clone());
        Box::new(move |wish| {
            let ask = |what| ask(&connection, window, request, what).is_ok();
            if !serving.load(Ordering::Acquire) {
                return false;
            }
            match wish {
                Switch::Step(true) => ask(STEP_BACK),
                Switch::Step(false) => ask(STEP),
                Switch::Keep(windows) => {
                    let (done, wait) = channel();
                    leaving.send((windows.to_vec(), done)).is_ok()
                        && ask(KEEP)
                        && wait.recv_timeout(PICTURE_WAIT).is_ok()
                }
            }
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = ask(&self.connection, self.window, self.request, QUIT);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn ask(connection: &RustConnection, window: Window, request: Atom, what: u32) -> Result<()> {
    let message = ClientMessageEvent::new(32, window, request, [what, 0, 0, 0, 0]);
    connection.send_event(false, window, EventMask::NO_EVENT, message)?;
    connection.flush()?;
    Ok(())
}

/// The card on the screen.
struct Shown {
    window: Window,
    gc: Gcontext,
    depth: u8,
    place: [i64; 2],
}

struct Session {
    connection: Arc<RustConnection>,
    /// Knows the monitors and their scale.
    monitors: Option<X11Connection>,
    atoms: Atoms,
    root: Window,
    screen: usize,
    /// The selection that a running compositor owns.
    compositor: Atom,
    formats: BTreeMap<Visualid, render::Pictformat>,
    alpha: Option<(Visualid, Colormap, render::Pictformat)>,
    switcher: Switcher,
    /// Windows by last use, the active one first.
    recent: Vec<Window>,
    keys: Vec<Keysym>,
    hold: Vec<Keycode>,
    shown: Option<Shown>,
    leaving: Receiver<Leaving>,
    /// When the card appears.
    show: Option<Instant>,
    /// When fonts and icons are read once, so that the first card is not late.
    settle: Option<Instant>,
}

impl Session {
    fn new(
        connection: Arc<RustConnection>,
        screen: usize,
        atoms: Atoms,
        display: &str,
        leaving: Receiver<Leaving>,
    ) -> Result<Self> {
        let setup = &connection.setup().roots[screen];
        let root = setup.root;
        let compositor = format!("_NET_WM_CM_S{screen}");
        let compositor = connection.intern_atom(false, compositor.as_bytes())?;
        let compositor = compositor.reply()?.atom;
        let known = connection.render_query_pict_formats()?.reply()?;
        let depths = known.screens.get(screen).ok_or("Missing screen formats")?;
        let formats: BTreeMap<_, _> = depths
            .depths
            .iter()
            .flat_map(|depth| &depth.visuals)
            .map(|visual| (visual.visual, visual.format))
            .collect();
        let depth = setup.allowed_depths.iter().find(|d| d.depth == ALPHA_DEPTH);
        let visual = depth.and_then(|depth| {
            depth.visuals.iter().find(|visual| {
                visual.class == VisualClass::TRUE_COLOR
                    && [visual.red_mask, visual.green_mask, visual.blue_mask] == COLOR_MASKS
            })
        });
        let alpha = match visual.map(|visual| visual.visual_id) {
            Some(visual) => {
                let colormap = connection.generate_id()?;
                connection.create_colormap(ColormapAlloc::NONE, colormap, root, visual)?;
                formats
                    .get(&visual)
                    .map(|format| (visual, colormap, *format))
            }
            None => None,
        };
        connection.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let cookie = crate::toolkit_init::xauthority_cookie(display);
        let address = X11Display::parse(display)?;
        Ok(Self {
            connection,
            monitors: X11Connection::connect(address, cookie.as_ref(), TIMEOUT).ok(),
            atoms,
            root,
            screen,
            compositor,
            formats,
            alpha,
            switcher: Switcher::default(),
            recent: Vec::new(),
            keys: Vec::new(),
            hold: Vec::new(),
            shown: None,
            leaving,
            show: None,
            settle: Some(Instant::now() + SETTLE),
        })
    }

    fn run(&mut self) -> Result<()> {
        loop {
            self.connection.flush()?;
            let event = match self.show.or(self.settle) {
                None => self.connection.wait_for_event()?,
                Some(_) => match self.connection.poll_for_event()? {
                    Some(event) => event,
                    None => {
                        self.elapse();
                        thread::sleep(POLL);
                        continue;
                    }
                },
            };
            if let Event::ClientMessage(message) = &event
                && message.type_ == self.atoms._HEXFACE_SWITCH
                && message.data.as_data32()[0] == QUIT
            {
                self.close();
                return Ok(());
            }
            if let Err(error) = self.event(event) {
                eprintln!("Window switcher: {error}");
                self.close();
            }
        }
    }

    /// Does what was waiting for its time. Nothing else happens in between.
    fn elapse(&mut self) {
        let now = Instant::now();
        if self.show.is_some_and(|due| due <= now) {
            self.show = None;
            if let Err(error) = self.open() {
                eprintln!("Window switcher: {error}");
                self.close();
            }
        }
        if !self.switcher.active() && self.settle.is_some_and(|due| due <= now) {
            self.settle = None;
            if let Err(error) = self.rehearse() {
                eprintln!("Window switcher: {error}");
            }
        }
    }

    fn keep_leaving(&mut self) {
        while let Ok((windows, done)) = self.leaving.try_recv() {
            for id in windows {
                // A window may close before it is read.
                if let Ok(Some(picture)) = self.picture(id) {
                    self.switcher.keep(id, picture);
                }
            }
            let _ = done.send(());
        }
    }

    /// Prepares a card without showing it.
    fn rehearse(&mut self) -> Result<()> {
        let entries = self.entries()?;
        if self.switcher.start(entries, 0, None, false)? {
            let (area, scale) = self.monitor()?;
            let screen = [area.width(), area.height()];
            self.switcher.show(screen, scale, true)?;
            self.switcher.paint(|_| None)?;
        }
        self.switcher.end();
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::ClientMessage(message) if message.type_ == self.atoms._HEXFACE_SWITCH => {
                match message.data.as_data32()[0] {
                    KEEP => {
                        self.keep_leaving();
                        Ok(())
                    }
                    step => self.step(step == STEP_BACK),
                }
            }
            Event::PropertyNotify(change) if change.window == self.root => {
                if change.atom == self.atoms._NET_ACTIVE_WINDOW {
                    self.remember();
                } else if change.atom == self.atoms._NET_CLIENT_LIST {
                    let windows = self.words(self.root, self.atoms._NET_CLIENT_LIST)?;
                    self.recent.retain(|id| windows.contains(id));
                    let outcome = self.switcher.retain(|id| windows.contains(&id));
                    if outcome == Outcome::Changed && self.shown.is_some() {
                        self.hide();
                        return self.open();
                    }
                    return self.apply(outcome);
                }
                Ok(())
            }
            Event::PropertyNotify(change)
                if change.atom == self.atoms._HEXFACE_PICTURES
                    && change.state == Property::NEW_VALUE =>
            {
                self.send_pictures(change.window)
            }
            Event::KeyPress(key) if self.switcher.active() => {
                let back = key.state.contains(KeyButMask::SHIFT);
                let symbol = self.keys.get(usize::from(key.detail)).copied();
                let name = symbol.and_then(crate::keysym::keyval_name);
                let Some(key) = name.and_then(|name| Key::named(&name, back)) else {
                    return Ok(());
                };
                let outcome = self.switcher.key(key);
                self.apply(outcome)
            }
            Event::KeyRelease(key) if self.hold.contains(&key.detail) => self.check_hold(),
            Event::ButtonPress(press) if self.switcher.active() => {
                let outcome = match (press.detail, &self.shown) {
                    (4 | 5, _) => self.switcher.key(Key::Window(press.detail == 4)),
                    (1, Some(shown)) => {
                        let [x, y] = shown.place;
                        let [px, py] = [press.root_x, press.root_y].map(i64::from);
                        self.switcher.press(px - x, py - y)
                    }
                    _ => Outcome::Same,
                };
                self.apply(outcome)
            }
            Event::Expose(area) if self.shown.as_ref().is_some_and(|s| s.window == area.window) => {
                self.paint()
            }
            _ => Ok(()),
        }
    }

    fn apply(&mut self, outcome: Outcome) -> Result<()> {
        match outcome {
            Outcome::Same => Ok(()),
            Outcome::Changed if self.shown.is_some() => self.paint(),
            Outcome::Changed => Ok(()),
            Outcome::Cancel => {
                self.close();
                Ok(())
            }
            Outcome::Commit => self.commit(),
        }
    }

    fn step(&mut self, backward: bool) -> Result<()> {
        if self.switcher.active() {
            let outcome = self.switcher.key(Key::Again(backward));
            return self.apply(outcome);
        }
        self.remember();
        let entries = self.entries()?;
        let workspace = self.words(self.root, self.atoms._NET_CURRENT_DESKTOP)?;
        let workspace = workspace.first().copied().unwrap_or(0);
        let active = self.active();
        if !self.switcher.start(entries, workspace, active, backward)? {
            return Ok(());
        }
        self.read_keyboard()?;
        let keyboard = self.connection.grab_keyboard(
            false,
            self.root,
            CURRENT_TIME,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )?;
        let held = keyboard.reply()?.status == GrabStatus::SUCCESS;
        let buttons = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
        self.connection.grab_pointer(
            false,
            self.root,
            buttons,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            NONE,
            NONE,
            CURRENT_TIME,
        )?;
        self.show = held.then(|| Instant::now() + DELAY);
        if held {
            self.check_hold()
        } else {
            self.commit()
        }
    }

    /// Switches when the key that holds the switcher open is up.
    fn check_hold(&mut self) -> Result<()> {
        let state = self.connection.query_pointer(self.root)?.reply()?.mask;
        if self.switcher.active() && !state.contains(HOLD) {
            return self.commit();
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<()> {
        self.hide();
        let Some(id) = self.switcher.end() else {
            return Ok(());
        };
        let message = ClientMessageEvent::new(
            32,
            id,
            self.atoms._NET_ACTIVE_WINDOW,
            [PAGER, CURRENT_TIME, 0, 0, 0],
        );
        let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.connection.send_event(false, self.root, to, message)?;
        Ok(())
    }

    fn close(&mut self) {
        self.hide();
        self.switcher.end();
    }

    /// Takes the card away and gives back the keyboard and the pointer.
    fn hide(&mut self) {
        self.show = None;
        if let Some(shown) = self.shown.take() {
            let _ = self.connection.free_gc(shown.gc);
            let _ = self.connection.destroy_window(shown.window);
        }
        let _ = self.connection.ungrab_pointer(CURRENT_TIME);
        let _ = self.connection.ungrab_keyboard(CURRENT_TIME);
        let _ = self.connection.flush();
    }

    fn read_keyboard(&mut self) -> Result<()> {
        let setup = self.connection.setup();
        let first = setup.min_keycode;
        let count = setup.max_keycode - first + 1;
        let map = self
            .connection
            .get_keyboard_mapping(first, count)?
            .reply()?;
        let symbols = map.keysyms.chunks(usize::from(map.keysyms_per_keycode));
        self.keys = vec![NONE; usize::from(first)];
        self.keys.extend(symbols.map(|symbols| symbols[0]));
        let held = self.connection.get_modifier_mapping()?.reply()?;
        let width = usize::from(held.keycodes_per_modifier());
        self.hold = held.keycodes[HOLD_ROW * width..][..width].to_vec();
        self.hold.retain(|code| *code != 0);
        Ok(())
    }

    fn property(&self, window: Window, name: Atom, kind: impl Into<Atom>) -> Result<Vec<u8>> {
        let read = self.connection.get_property(
            false,
            window,
            name,
            kind.into(),
            0,
            MAX_PROPERTY_WORDS,
        )?;
        Ok(read.reply()?.value)
    }

    fn words(&self, window: Window, name: Atom) -> Result<Vec<u32>> {
        let bytes = self.property(window, name, AtomEnum::ANY)?;
        let words = bytes.chunks_exact(4);
        Ok(words
            .map(|word| u32::from_ne_bytes(word.try_into().unwrap()))
            .collect())
    }

    fn active(&self) -> Option<Window> {
        let words = self.words(self.root, self.atoms._NET_ACTIVE_WINDOW).ok()?;
        words.first().copied().filter(|id| *id != NONE)
    }

    fn remember(&mut self) {
        if let Some(id) = self.active() {
            self.recent.retain(|known| *known != id);
            self.recent.insert(0, id);
        }
    }

    fn entries(&self) -> Result<Vec<Entry>> {
        let windows = self.words(self.root, self.atoms._NET_CLIENT_LIST)?;
        let count = windows.len();
        let mut entries = Vec::new();
        for (place, id) in windows.into_iter().enumerate() {
            // A window that closed meanwhile is left out.
            if let Ok(entry) = self.entry(id, place, count) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn entry(&self, id: Window, place: usize, count: usize) -> Result<Entry> {
        let states = self.words(id, self.atoms._NET_WM_STATE)?;
        let state = |name: Atom| states.contains(&name);
        let class = self.property(id, AtomEnum::WM_CLASS.into(), AtomEnum::STRING)?;
        // Without a class the name of the program stands for it.
        let mut names = class.split(|byte| *byte == 0);
        let program = names.next().unwrap_or_default();
        let class = names.next().filter(|class| !class.is_empty());
        let class = class.unwrap_or(program);
        let class = String::from_utf8_lossy(class).into_owned();
        let mut title = self.property(id, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)?;
        if title.is_empty() {
            title = self.property(id, AtomEnum::WM_NAME.into(), AtomEnum::ANY)?;
        }
        let workspace = self.words(id, self.atoms._NET_WM_DESKTOP)?;
        let recent = self.recent.iter().position(|known| *known == id);
        let parent = self.words(id, AtomEnum::WM_TRANSIENT_FOR.into())?;
        Ok(Entry {
            policy: CycleEntry {
                id,
                application: if class.is_empty() {
                    id.to_string()
                } else {
                    class.clone()
                },
                workspace: workspace.first().copied().unwrap_or(EVERY_WORKSPACE),
                hidden: state(self.atoms._NET_WM_STATE_HIDDEN),
                skip: state(self.atoms._NET_WM_STATE_SKIP_TASKBAR),
                modal: state(self.atoms._NET_WM_STATE_MODAL),
                focusable: true,
                regular: true,
                transient: parent.first().is_some_and(|id| *id != NONE),
                recent: recent.unwrap_or(count + place),
                stacking: place,
                creation: place,
            },
            class,
            title: String::from_utf8_lossy(&title).into_owned(),
            x11: Some(id),
        })
    }

    /// The free part and the scale of the monitor with the active window.
    fn monitor(&mut self) -> Result<(PixelRect, f64)> {
        let screen = &self.connection.setup().roots[self.screen];
        let [width, height] = [screen.width_in_pixels, screen.height_in_pixels].map(u32::from);
        let mut found = (PixelRect::new(0, 0, width, height)?, 1.);
        let [x, y] = self.middle()?;
        let options = X11OutputOptions::default();
        let Some(Ok(snapshot)) = self.monitors.as_mut().map(|m| m.discover_outputs(&options))
        else {
            return Ok(found);
        };
        let inside = |bounds: &PixelRect| {
            (bounds.x()..bounds.right()).contains(&x) && (bounds.y()..bounds.bottom()).contains(&y)
        };
        let monitors = &snapshot.outputs;
        let monitor = monitors.iter().find(|output| inside(&output.bounds));
        if let Some(output) = monitor.or(monitors.first()) {
            let words = self.words(self.root, self.atoms._HEXTK_OUTPUT_WORKAREAS)?;
            let free = crate::desktop_wm::published_workarea(&words, output.bounds);
            let scale = output.scale;
            let scale = f64::from(scale.numerator()) / f64::from(scale.denominator());
            found = (free.unwrap_or(output.bounds), scale);
        }
        Ok(found)
    }

    /// The middle of the active window, or the pointer without one.
    fn middle(&self) -> Result<[i64; 2]> {
        if let Some(id) = self.active() {
            let size = self.connection.get_geometry(id)?;
            let place = self.connection.translate_coordinates(id, self.root, 0, 0)?;
            if let (Ok(size), Ok(place)) = (size.reply(), place.reply()) {
                return Ok([
                    i64::from(place.dst_x) + i64::from(size.width / 2),
                    i64::from(place.dst_y) + i64::from(size.height / 2),
                ]);
            }
        }
        let pointer = self.connection.query_pointer(self.root)?.reply()?;
        Ok([pointer.root_x.into(), pointer.root_y.into()])
    }

    fn composited(&self) -> bool {
        let owner = self.connection.get_selection_owner(self.compositor);
        owner.is_ok_and(|owner| owner.reply().is_ok_and(|reply| reply.owner != NONE))
    }

    fn open(&mut self) -> Result<()> {
        let (area, scale) = self.monitor()?;
        let alpha = self.alpha.filter(|_| self.composited());
        let screen = [area.width(), area.height()];
        self.switcher.show(screen, scale, alpha.is_some())?;
        let size = self.switcher.card().ok_or("Missing card")?.size();
        let place = centred(area, size);
        let setup = &self.connection.setup().roots[self.screen];
        let (depth, visual, colormap) = match alpha {
            Some((visual, colormap, _)) => (ALPHA_DEPTH, visual, colormap),
            None => (setup.root_depth, setup.root_visual, setup.default_colormap),
        };
        let [window, gc] = [
            self.connection.generate_id()?,
            self.connection.generate_id()?,
        ];
        let look = CreateWindowAux::new()
            .override_redirect(1)
            .border_pixel(0)
            .colormap(colormap)
            .event_mask(EventMask::EXPOSURE);
        self.connection.create_window(
            depth,
            window,
            self.root,
            place[0] as i16,
            place[1] as i16,
            size.width() as u16,
            size.height() as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &look,
        )?;
        self.connection.create_gc(gc, window, &CreateGCAux::new())?;
        // The card has a shadow of its own.
        let name = self.atoms._COMPTON_SHADOW;
        let replace = PropMode::REPLACE;
        self.connection
            .change_property32(replace, window, name, AtomEnum::CARDINAL, &[0])?;
        let name = self.atoms._HEXFACE_SWITCHER;
        self.connection
            .change_property32(replace, self.root, name, AtomEnum::WINDOW, &[window])?;
        self.shown = Some(Shown {
            window,
            gc,
            depth,
            place,
        });
        // Painted first, it never shows an empty window.
        self.connection.map_window(window)?;
        self.paint()
    }

    fn paint(&mut self) -> Result<()> {
        let mut switcher = std::mem::take(&mut self.switcher);
        let painted = switcher.paint(|id| self.picture(id).ok().flatten());
        self.switcher = switcher;
        let (painted, Some(shown)) = (painted?, &self.shown) else {
            return Ok(());
        };
        let mut data = Vec::with_capacity(painted.pixels().len() * 4);
        for pixel in painted.pixels() {
            let alpha = u32::from(pixel.alpha);
            let channel = |value: u8| ((u32::from(value) * alpha + 127) / 255) as u8;
            let color = [pixel.blue, pixel.green, pixel.red].map(channel);
            data.extend([color[0], color[1], color[2], pixel.alpha]);
        }
        let row = painted.dimensions().width() as usize * 4;
        let rows = (MAX_IMAGE_BYTES / row).max(1);
        for (index, chunk) in data.chunks(rows * row).enumerate() {
            self.connection.put_image(
                ImageFormat::Z_PIXMAP,
                shown.window,
                shown.gc,
                painted.dimensions().width() as u16,
                (chunk.len() / row) as u16,
                0,
                (index * rows) as i16,
                0,
                shown.depth,
                chunk,
            )?;
        }
        Ok(())
    }

    /// The frame of a window, or the window itself without one.
    fn frame(&self, id: Window) -> Result<Window> {
        let mut frame = id;
        loop {
            let tree = self.connection.query_tree(frame)?.reply()?;
            if [NONE, self.root].contains(&tree.parent) {
                return Ok(frame);
            }
            frame = tree.parent;
        }
    }

    /// A reduced picture of a window with its title bar, if it is on the screen.
    fn picture(&self, id: Window) -> Result<Option<CpuSurface>> {
        let Some((_, _, format)) = self.alpha.filter(|_| self.composited()) else {
            return Ok(None);
        };
        let seen = self.connection.get_window_attributes(id)?.reply()?;
        if seen.map_state != MapState::VIEWABLE {
            return Ok(None);
        }
        let frame = self.frame(id)?;
        let size = self.connection.get_geometry(frame)?.reply()?;
        let margins = self.words(id, self.atoms._GTK_FRAME_EXTENTS)?;
        let [left, right, top, bottom] = <[u32; 4]>::try_from(margins).unwrap_or_default();
        let [width, height] = [
            u32::from(size.width).saturating_sub(left + right).max(1),
            u32::from(size.height).saturating_sub(top + bottom).max(1),
        ];
        let ratio = (f64::from(KEPT[0]) / f64::from(width))
            .min(f64::from(KEPT[1]) / f64::from(height))
            .min(1.);
        let small = [width, height].map(|side| (f64::from(side) * ratio).ceil().max(1.) as u16);
        let pixmap = self.connection.generate_id()?;
        self.connection
            .create_pixmap(ALPHA_DEPTH, pixmap, self.root, small[0], small[1])?;
        let target = self.connection.generate_id()?;
        let plain = render::CreatePictureAux::new();
        self.connection
            .render_create_picture(target, pixmap, format, &plain)?;
        let read = || -> Result<Vec<u8>> {
            let origin = [left as i16, top as i16];
            self.reduce(frame, target, origin, ratio, small, render::PictOp::SRC)?;
            // The compositor keeps a transparent client apart from its frame.
            if frame != id {
                let at = self.connection.translate_coordinates(frame, id, 0, 0)?;
                let at = at.reply()?;
                let origin = [origin[0] + at.dst_x, origin[1] + at.dst_y];
                self.reduce(id, target, origin, ratio, small, render::PictOp::OVER)?;
            }
            let kind = ImageFormat::Z_PIXMAP;
            let [width, height] = small;
            let image = self
                .connection
                .get_image(kind, pixmap, 0, 0, width, height, u32::MAX)?;
            Ok(image.reply()?.data)
        };
        let data = read();
        self.connection.render_free_picture(target)?;
        self.connection.free_pixmap(pixmap)?;
        let size = PixelDimensions::new(small[0].into(), small[1].into())?;
        let mut picture = CpuSurface::new(size, RgbaPixel::TRANSPARENT)?;
        let row = usize::from(small[0]);
        for (index, pixel) in data?
            .chunks_exact(4)
            .take(size.pixel_count() as usize)
            .enumerate()
        {
            let alpha = u32::from(pixel[3]);
            if alpha > 0 {
                let channel = |value: u8| (u32::from(value) * 255 / alpha).min(255) as u8;
                let [blue, green, red] = [pixel[0], pixel[1], pixel[2]].map(channel);
                let color = RgbaPixel::new(red, green, blue, pixel[3]);
                picture.set_pixel((index % row) as u32, (index / row) as u32, color)?;
            }
        }
        Ok(Some(picture))
    }

    /// Answers the taskbar's request in the property of this window.
    fn send_pictures(&self, window: Window) -> Result<()> {
        let name = self.atoms._HEXFACE_PICTURES;
        let property = self.connection.get_property(
            true,
            window,
            name,
            AtomEnum::STRING,
            0,
            MAX_PROPERTY_WORDS,
        )?;
        let text = String::from_utf8(property.reply()?.value)?;
        let fields: Vec<_> = text.split('\0').collect();
        if let Some(request) = window_pictures::Request::parse(&fields) {
            request.answer(|id| {
                let now = self.picture(id).ok().flatten();
                now.or_else(|| self.switcher.kept(id).cloned())
            });
        }
        Ok(())
    }

    /// Lets the server draw a window smaller, starting at `origin` inside it.
    fn reduce(
        &self,
        window: Window,
        target: render::Picture,
        origin: [i16; 2],
        ratio: f64,
        [width, height]: [u16; 2],
        operation: render::PictOp,
    ) -> Result<()> {
        let visual = self
            .connection
            .get_window_attributes(window)?
            .reply()?
            .visual;
        let Some(format) = self.formats.get(&visual) else {
            return Ok(());
        };
        let source = self.connection.generate_id()?;
        let whole = render::CreatePictureAux::new().subwindowmode(SubwindowMode::INCLUDE_INFERIORS);
        self.connection
            .render_create_picture(source, window, *format, &whole)?;
        let fixed = |value: f64| (value * FIXED).round() as i32;
        let [left, top] = origin.map(|at| fixed(at.into()));
        let transform = render::Transform {
            matrix11: fixed(1. / ratio),
            matrix22: fixed(1. / ratio),
            matrix13: left,
            matrix23: top,
            matrix33: fixed(1.),
            ..Default::default()
        };
        self.connection
            .render_set_picture_transform(source, transform)?;
        self.connection
            .render_set_picture_filter(source, b"bilinear", &[])?;
        self.connection.render_composite(
            operation, source, NONE, target, 0, 0, 0, 0, 0, 0, width, height,
        )?;
        self.connection.render_free_picture(source)?;
        Ok(())
    }
}

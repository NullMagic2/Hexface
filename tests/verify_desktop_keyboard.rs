//! Module: hex_toolkit.tests.verify_desktop_keyboard
//! Purpose: Verify native snap shortcuts, modifier-map changes and passive-grab ownership.
//! Created: 2026-11-28
//! Architecture: Independent Rust connections test grant isolation. Private Xorg servers run
//! the real WM and keyboard input; observed geometry/state verify the complete shortcut path.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

use hex_toolkit::desktop_snap::*;
use hex_toolkit::desktop_wm::{
    DesktopWindowManager, OUTPUT_WORKAREAS_PROPERTY, PANEL_RESERVATION_PROPERTY, published_workarea,
};
use hex_toolkit::x11::drag_grab::X11DragKey;
use hex_toolkit::x11::*;
use hex_toolkit::x11_keyboard::X11CoreModifierSlot;
use hex_toolkit::{PixelRect, ScaleFactor};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const TIMEOUT: Duration = Duration::from_secs(15);
const STEP: Duration = Duration::from_millis(20);
const KEYS: &[u8] = b"_HEXTK_WM_SNAP_KEYS";
const LEFT: u32 = 0xff51;
const SUPER: u32 = 0xffeb;

fn rect(x: i64, y: i64, width: u32, height: u32) -> PixelRect {
    PixelRect::new(x, y, width, height).unwrap()
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hextk-s05-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "WM log: {}",
                std::fs::read_to_string(self.0.join("wm.log")).unwrap_or_default()
            );
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn atom(c: &mut X11Connection, name: &[u8]) -> X11Atom {
    c.intern_atom(&X11AtomName::new(name.to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}

fn words(c: &mut X11Connection, window: X11PeerWindow, name: &[u8]) -> Vec<u32> {
    let property = atom(c, name);
    c.get_property(window, property, None, 0, 4096, false)
        .unwrap()
        .data
        .map(|data| {
            data.encoded()
                .chunks_exact(4)
                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

fn set_words(c: &mut X11Connection, window: X11Window, name: &[u8], kind: &[u8], words: &[u32]) {
    let property = atom(c, name);
    let kind = atom(c, kind);
    c.change_property(
        window,
        property,
        kind,
        &X11PropertyData::from_words(words.to_vec()).unwrap(),
    )
    .unwrap();
}

fn message(c: &mut X11Connection, window: X11PeerWindow, name: &[u8], payload: [u32; 5]) {
    let destination = c.peer_window(c.screen().root).unwrap();
    let message_type = atom(c, name);
    c.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination,
        window,
        message_type,
        payload,
        event_mask: X11EventMask::from_bits(
            X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
        )
        .unwrap(),
    })
    .unwrap();
    c.synchronize().unwrap();
}

fn until(
    c: &mut X11Connection,
    description: &str,
    mut condition: impl FnMut(&mut X11Connection) -> bool,
) {
    let start = Instant::now();
    while !condition(c) {
        assert!(start.elapsed() < TIMEOUT, "{description}");
        std::thread::sleep(STEP);
    }
}

fn bounds(c: &mut X11Connection, window: X11PeerWindow) -> PixelRect {
    let geometry = c.query_window_geometry(window).unwrap().geometry;
    let root = c.peer_window(c.screen().root).unwrap();
    let location = c.translate_window_coordinates(window, root, 0, 0).unwrap();
    rect(
        i64::from(location.x),
        i64::from(location.y),
        u32::from(geometry.width),
        u32::from(geometry.height),
    )
}

fn super_left(c: &mut X11Connection) -> X11DragKey {
    let keys = c.keyboard_mapping().unwrap();
    let modifiers = c.modifier_mapping().unwrap();
    let code = (keys.query().range().minimum()..=keys.query().range().maximum())
        .find(|code| keys.row(*code).unwrap().first() == Some(&LEFT))
        .unwrap();
    let mask = [
        X11CoreModifierSlot::Mod1,
        X11CoreModifierSlot::Mod2,
        X11CoreModifierSlot::Mod3,
        X11CoreModifierSlot::Mod4,
        X11CoreModifierSlot::Mod5,
    ]
    .into_iter()
    .find(|slot| {
        modifiers
            .slot(*slot)
            .iter()
            .any(|code| *code != 0 && keys.row(*code).unwrap().contains(&SUPER))
    })
    .unwrap()
    .mask();
    X11DragKey {
        keycode: code,
        modifiers: mask,
    }
}

#[test]
fn exact_passive_grabs_cannot_replace_or_release_another_connections_binding() {
    let server = fakes::FakeX::start(fakes::FakeXOptions::default());
    let display = X11Display::parse(&server.name()).unwrap();
    let mut first = X11Connection::connect(display.clone(), None, TIMEOUT).unwrap();
    let mut second = X11Connection::connect(display.clone(), None, TIMEOUT).unwrap();
    let mut third = X11Connection::connect(display, None, TIMEOUT).unwrap();
    let key = super_left(&mut first);
    let first_root = first.peer_window(first.screen().root).unwrap();
    let second_root = second.peer_window(second.screen().root).unwrap();
    let third_root = third.peer_window(third.screen().root).unwrap();
    assert!(first.wm_grab_key(first_root, key).unwrap());
    assert!(!second.wm_grab_key(second_root, key).unwrap());
    second.wm_ungrab_key(second_root, key).unwrap();
    assert!(!third.wm_grab_key(third_root, key).unwrap());
    first.wm_ungrab_key(first_root, key).unwrap();
    assert!(second.wm_grab_key(second_root, key).unwrap());
    drop(second);
    assert!(third.wm_grab_key(third_root, key).unwrap());
    third.wm_ungrab_key(third_root, key).unwrap();
    assert!(
        third
            .wm_grab_key(
                third_root,
                X11DragKey {
                    keycode: 0,
                    modifiers: key.modifiers
                }
            )
            .is_err()
    );
    assert!(
        third
            .wm_grab_key(
                third_root,
                X11DragKey {
                    keycode: key.keycode,
                    modifiers: u16::MAX
                }
            )
            .is_err()
    );
}

#[test]
fn graceful_manager_shutdown_retires_passive_bindings_before_its_connection_closes() {
    let server = fakes::FakeX::start(fakes::FakeXOptions::default());
    let display = X11Display::parse(&server.name()).unwrap();
    let connection = X11Connection::connect(display.clone(), None, TIMEOUT).unwrap();
    let mut manager = DesktopWindowManager::new(connection).unwrap();
    let mut observer = X11Connection::connect(display, None, TIMEOUT).unwrap();
    let key = super_left(&mut observer);
    let root = observer.peer_window(observer.screen().root).unwrap();
    assert!(!observer.wm_grab_key(root, key).unwrap());
    manager.run(Some(Duration::ZERO)).unwrap();
    assert!(observer.wm_grab_key(root, key).unwrap());
    observer.wm_ungrab_key(root, key).unwrap();
    assert!(words(&mut observer, root, KEYS).is_empty());
    drop(manager);
}

struct ForeignKey {
    connection: X11Connection,
    key: X11DragKey,
}

// The WM is retired before its clients/server and the final directory owner.
struct Session {
    _wm: Process,
    c: X11Connection,
    server: fakes::FakeXorg,
    window: X11Window,
    peer: X11PeerWindow,
    probe: X11Window,
    root: X11PeerWindow,
    foreign: Option<ForeignKey>,
    _directory: Directory,
}

impl Session {
    fn new(conflict: bool) -> Self {
        let directory = Directory::new();
        let server = fakes::FakeXorg::start_with_root(
            &[
                fakes::FakeXorgDevice::Keyboard,
                fakes::FakeXorgDevice::Mouse,
            ],
            &directory.0.join("server"),
        );
        server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
        server.tool_ok(
            "xrandr",
            &[
                "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
                "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
            ],
        );
        let display = X11Display::parse(&server.name()).unwrap();
        let mut c = X11Connection::connect(display.clone(), None, TIMEOUT).unwrap();
        for output in c.discover_outputs(&Default::default()).unwrap().outputs {
            c.set_output_scale(
                output.id,
                if output.name == "DUMMY0" {
                    ScaleFactor::new(5, 4).unwrap()
                } else {
                    ScaleFactor::new(2, 1).unwrap()
                },
            )
            .unwrap();
        }
        let foreign = conflict.then(|| {
            let mut connection = X11Connection::connect(display, None, TIMEOUT).unwrap();
            let key = super_left(&mut connection);
            let root = connection.peer_window(connection.screen().root).unwrap();
            assert!(connection.wm_grab_key(root, key).unwrap());
            ForeignKey { connection, key }
        });
        let root = c.peer_window(c.screen().root).unwrap();
        let log = std::fs::File::create(directory.0.join("wm.log")).unwrap();
        let wm = Process(
            Command::new(PROGRAM)
                .args([
                    "--window-manager",
                    "--display",
                    &server.name(),
                    "--duration",
                    "90",
                    "--config",
                    directory.0.join("scales.json").to_str().unwrap(),
                ])
                .env("XAUTHORITY", directory.0.join("absent"))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        until(&mut c, "keyboard bindings not installed", |c| {
            words(c, root, KEYS).get(1).is_some_and(|count| *count > 0)
        });
        for (x, height) in [(0, 45), (640, 72)] {
            let (panel, _) = c
                .create_window(
                    X11WindowGeometry {
                        x,
                        y: 0,
                        width: 640,
                        height,
                    },
                    X11EventMask::DEFAULT,
                )
                .unwrap();
            let dock = atom(&mut c, b"_NET_WM_WINDOW_TYPE_DOCK").id();
            set_words(&mut c, panel, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[dock]);
            set_words(
                &mut c,
                panel,
                PANEL_RESERVATION_PROPERTY,
                b"CARDINAL",
                &[x as u32, 0, 640, u32::from(height)],
            );
            c.map_window(panel).unwrap();
        }
        until(&mut c, "keyboard panel workareas", |c| {
            let areas = words(c, root, OUTPUT_WORKAREAS_PROPERTY);
            published_workarea(&areas, rect(0, 0, 640, 480)) == Some(rect(0, 45, 640, 435))
                && published_workarea(&areas, rect(640, 0, 640, 480))
                    == Some(rect(640, 72, 640, 408))
        });
        let (probe, _) = c
            .create_window(
                X11WindowGeometry {
                    x: 400,
                    y: 350,
                    width: 100,
                    height: 60,
                },
                X11EventMask::DEFAULT,
            )
            .unwrap();
        c.map_window(probe).unwrap();
        let (window, _) = c
            .create_window(
                X11WindowGeometry {
                    x: 80,
                    y: 120,
                    width: 240,
                    height: 160,
                },
                X11EventMask::DEFAULT,
            )
            .unwrap();
        c.map_window(window).unwrap();
        let peer = c.peer_window(window.id()).unwrap();
        until(&mut c, "keyboard subject admission", |c| {
            !words(c, peer, SNAP_STATE_PROPERTY).is_empty()
        });
        message(&mut c, peer, b"_NET_ACTIVE_WINDOW", [1, 0, 0, 0, 0]);
        until(&mut c, "keyboard subject activation", |c| {
            words(c, root, b"_NET_ACTIVE_WINDOW") == [window.id()]
        });
        Self {
            _wm: wm,
            c,
            server,
            window,
            peer,
            probe,
            root,
            foreign,
            _directory: directory,
        }
    }

    fn key(&self, chord: &str) {
        self.server.tool_ok("xdotool", &["key", chord]);
    }

    fn expect(&mut self, frame: PixelRect) {
        let peer = self.peer;
        until(&mut self.c, "keyboard layout did not converge", |c| {
            words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Placed(frame).words()
        });
        let parent = self.c.query_window_tree(peer).unwrap().parent.unwrap();
        assert_eq!(bounds(&mut self.c, parent), frame);
        assert!(words(&mut self.c, self.root, b"_HEXTK_WM_SNAP_PREVIEW").is_empty());
    }

    fn barrier(&mut self) {
        set_words(
            &mut self.c,
            self.probe,
            SNAP_STATE_PROPERTY,
            b"CARDINAL",
            &[],
        );
        let probe = self.c.peer_window(self.probe.id()).unwrap();
        message(
            &mut self.c,
            probe,
            SNAP_REQUEST_PROPERTY,
            DesktopSnapRequest::Clear.words().unwrap(),
        );
        until(
            &mut self.c,
            "WM did not complete keyboard event queue",
            |c| words(c, probe, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words(),
        );
    }
}

#[test]
fn native_shortcuts_cover_baseline_layouts_and_ignore_lock_modifiers_but_not_control_or_alt() {
    let mut session = Session::new(false);
    for (key, frame) in [
        ("Super_L+Left", rect(0, 45, 320, 435)),
        ("Super_L+Up", rect(0, 45, 320, 217)),
        ("Super_L+Right", rect(320, 45, 320, 217)),
        ("Super_L+Down", rect(320, 262, 320, 218)),
        ("Super_L+Left", rect(0, 262, 320, 218)),
        ("Super_L+Up", rect(0, 45, 320, 217)),
        ("Super_L+Up", rect(0, 45, 640, 435)),
        ("Super_L+Right", rect(320, 45, 320, 435)),
        ("Super_L+Down", rect(320, 262, 320, 218)),
        ("Super_L+Down", rect(0, 262, 640, 218)),
        ("Super_L+Up", rect(0, 45, 640, 217)),
    ] {
        session.key(key);
        session.expect(frame);
    }
    session.key("Caps_Lock");
    session.key("Super_L+Left");
    session.expect(rect(0, 45, 320, 217));
    session.key("Num_Lock");
    session.key("Super_L+Right");
    session.expect(rect(320, 45, 320, 217));
    session.key("Caps_Lock");
    session.key("Super_L+Down");
    session.expect(rect(320, 262, 320, 218));
    let before = words(&mut session.c, session.peer, SNAP_STATE_PROPERTY);
    session.key("Control_L+Super_L+Left");
    session.barrier();
    assert_eq!(
        words(&mut session.c, session.peer, SNAP_STATE_PROPERTY),
        before
    );
    session.key("Alt_L+Super_L+Left");
    session.barrier();
    assert_eq!(
        words(&mut session.c, session.peer, SNAP_STATE_PROPERTY),
        before
    );
}

#[test]
fn shifted_shortcuts_move_layouts_between_mixed_density_outputs_and_reject_ineligible_clients() {
    let mut session = Session::new(false);
    session.key("Super_L+Left");
    session.expect(rect(0, 45, 320, 435));
    session.key("Super_L+Shift_L+Right");
    session.expect(rect(640, 72, 320, 408));
    assert_eq!(
        words(&mut session.c, session.peer, b"_NET_FRAME_EXTENTS"),
        [8, 8, 64, 8]
    );
    session.key("Super_L+Shift_L+Left");
    session.expect(rect(0, 45, 320, 435));
    assert_eq!(
        words(&mut session.c, session.peer, b"_NET_FRAME_EXTENTS"),
        [5, 5, 40, 5]
    );
    session.key("Super_L+Shift_L+Left");
    session.barrier();
    session.expect(rect(0, 45, 320, 435));
    session
        .c
        .request_window_control(
            session.window,
            X11WindowControl::State {
                state: X11WmStateHint::Fullscreen,
                enabled: true,
            },
        )
        .unwrap();
    let fullscreen = atom(&mut session.c, b"_NET_WM_STATE_FULLSCREEN").id();
    let peer = session.peer;
    until(&mut session.c, "fullscreen state", |c| {
        words(c, peer, b"_NET_WM_STATE").contains(&fullscreen)
    });
    let before = bounds(&mut session.c, peer);
    session.key("Super_L+Right");
    session.barrier();
    assert_eq!(bounds(&mut session.c, peer), before);
    assert!(words(&mut session.c, peer, b"_NET_WM_STATE").contains(&fullscreen));
    session
        .c
        .request_window_control(
            session.window,
            X11WindowControl::State {
                state: X11WmStateHint::Fullscreen,
                enabled: false,
            },
        )
        .unwrap();
    until(&mut session.c, "fullscreen exit", |c| {
        !words(c, peer, b"_NET_WM_STATE").contains(&fullscreen)
    });
    message(&mut session.c, peer, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    until(&mut session.c, "minimize state", |c| {
        words(c, peer, b"WM_STATE").first() == Some(&3)
    });
    let before = bounds(&mut session.c, peer);
    session.key("Super_L+Right");
    session.barrier();
    assert_eq!(bounds(&mut session.c, peer), before);
    assert_eq!(words(&mut session.c, peer, b"WM_STATE").first(), Some(&3));
}

#[test]
fn mapping_refresh_retries_conflicts_without_stealing_foreign_shortcuts() {
    let mut session = Session::new(true);
    assert_eq!(words(&mut session.c, session.root, KEYS).get(2), Some(&1));
    for _ in 0..2 {
        let key = session.foreign.as_ref().unwrap().key;
        session.server.tool_ok(
            "xmodmap",
            &["-e", &format!("keycode {} = Left", key.keycode)],
        );
        session.barrier();
        assert_eq!(words(&mut session.c, session.root, KEYS).get(2), Some(&1));
        session.key("Super_L+Left");
        session.barrier();
        assert_eq!(
            words(&mut session.c, session.peer, SNAP_STATE_PROPERTY),
            DesktopSnapState::Free.words()
        );
    }
    let foreign = session.foreign.as_mut().unwrap();
    let root = foreign
        .connection
        .peer_window(foreign.connection.screen().root)
        .unwrap();
    foreign.connection.wm_ungrab_key(root, foreign.key).unwrap();
    let old_code = foreign.key.keycode;
    session
        .server
        .tool_ok("xmodmap", &["-e", &format!("keycode {old_code} = Left")]);
    let root = session.root;
    until(&mut session.c, "released binding not reacquired", |c| {
        words(c, root, KEYS).get(2) == Some(&0)
    });
    session.key("Super_L+Left");
    session.expect(rect(0, 45, 320, 435));
    // The mapping update moves Left to a different physical keycode; cached old grabs retire.
    let keys = session.c.keyboard_mapping().unwrap();
    let modifiers = session.c.modifier_mapping().unwrap();
    let spare = (keys.query().range().minimum()..=keys.query().range().maximum())
        .find(|code| {
            *code != old_code
                && !modifiers.keycodes().contains(code)
                && keys.row(*code).unwrap().iter().all(|symbol| *symbol == 0)
        })
        .unwrap();
    session.server.tool_ok(
        "xmodmap",
        &[
            "-e",
            &format!("keycode {old_code} = F13"),
            "-e",
            &format!("keycode {spare} = Left"),
        ],
    );
    session.barrier();
    session.key("Super_L+Right");
    session.expect(rect(320, 45, 320, 435));
    session.key("Super_L+Left");
    session.expect(rect(0, 45, 320, 435));
    let foreign = session.foreign.as_mut().unwrap();
    let foreign_root = foreign
        .connection
        .peer_window(foreign.connection.screen().root)
        .unwrap();
    assert!(
        foreign
            .connection
            .wm_grab_key(
                foreign_root,
                X11DragKey {
                    keycode: old_code,
                    modifiers: foreign.key.modifiers
                }
            )
            .unwrap()
    );
    foreign
        .connection
        .wm_ungrab_key(
            foreign_root,
            X11DragKey {
                keycode: old_code,
                modifiers: foreign.key.modifiers,
            },
        )
        .unwrap();
}

#[test]
fn ambiguous_super_alt_mapping_disables_shortcuts_instead_of_claiming_alt_arrows() {
    let mut session = Session::new(false);
    let original = super_left(&mut session.c);
    session.server.tool_ok(
        "xmodmap",
        &[
            "-e",
            "remove mod4 = Super_L Super_R",
            "-e",
            "add mod1 = Super_L Super_R",
        ],
    );
    let root = session.root;
    until(
        &mut session.c,
        "ambiguous modifier did not retire Super bindings",
        |c| words(c, root, KEYS).get(1) == Some(&0),
    );
    session.key("Alt_L+Left");
    session.barrier();
    assert_eq!(
        words(&mut session.c, session.peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    session.key("Super_L+Left");
    session.barrier();
    assert_eq!(
        words(&mut session.c, session.peer, SNAP_STATE_PROPERTY),
        DesktopSnapState::Free.words()
    );
    // A third-party client can acquire the retired old mask, proving no stale grant remains.
    let mut observer = X11Connection::connect(
        X11Display::parse(&session.server.name()).unwrap(),
        None,
        TIMEOUT,
    )
    .unwrap();
    let root = observer.peer_window(observer.screen().root).unwrap();
    assert!(observer.wm_grab_key(root, original).unwrap());
    observer.wm_ungrab_key(root, original).unwrap();
}

#[test]
fn repeated_down_unsnaps_and_shifted_layout_retains_exact_restore_size() {
    let mut session = Session::new(false);
    let home = bounds(&mut session.c, session.peer);
    session.key("Super_L+Down");
    session.expect(rect(0, 262, 640, 218));
    session.key("Super_L+Down");
    let peer = session.peer;
    until(&mut session.c, "keyboard unsnap", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
            && bounds(c, peer) == home
    });
    session.key("Super_L+Left");
    session.expect(rect(0, 45, 320, 435));
    session.key("Super_L+Shift_L+Right");
    session.expect(rect(640, 72, 320, 408));
    message(
        &mut session.c,
        peer,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Restore.words().unwrap(),
    );
    until(&mut session.c, "shifted layout restore", |c| {
        words(c, peer, SNAP_STATE_PROPERTY) == DesktopSnapState::Free.words()
            && bounds(c, peer) == rect(768, 192, 384, 256)
    });
}

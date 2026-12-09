//! Module: hexface.tests.wm_session_protocols_native
//! Purpose: Observe durable native session restore and real ping/sync deadline behavior.
//! Created: 2026-12-08
//! Architecture: Private Xorg/bus fixtures run Hexface; independent clients own windows/counters,
//! so forced application disconnects cannot kill the observer or mutate the host session.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::ScaleFactor;
use hexface::wm_protocols::{HUNG_DIALOG, PROTOCOL_STATUS};
use hexface::wm_session::{SESSION_RECEIPT, SESSION_REQUEST, SessionBook};
use hexface::x11::*;
use hexface::xfconf::XfconfValue as V;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use wm_contracts_support::*;

fn string(f: &mut Fixture, w: X11Window, name: &[u8], bytes: &[u8]) {
    let property = atom(&mut f.x, name);
    let kind = atom(&mut f.x, b"STRING");
    f.x.change_peer_property(
        f.peer(w),
        property,
        kind,
        &X11PropertyData::from_bytes(bytes.to_vec()).unwrap(),
    )
    .unwrap();
}
fn identity(f: &mut Fixture, w: X11Window, role: &str) {
    string(f, w, b"WM_CLASS", b"editor\0Editor\0");
    string(f, w, b"SM_CLIENT_ID", b"native-session-application");
    string(f, w, b"WM_WINDOW_ROLE", role.as_bytes());
    string(f, w, b"WM_COMMAND", b"editor\0literal $HOME; operand\0");
}
fn start(f: &mut Fixture, seconds: u32) {
    f.start(seconds);
    let nonce = f.time().wrapping_add(12345).max(1);
    f.until("new WM session ready", |f| {
        let root = f.root();
        let request = atom(&mut f.x, SESSION_REQUEST);
        f.x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
            destination: root,
            window: root,
            message_type: request,
            payload: [1, 0, nonce, 0, 0],
            event_mask: X11EventMask::SUBSTRUCTURE,
        })
        .unwrap();
        let receipt = f.root_words(SESSION_RECEIPT);
        receipt.len() == 5 && receipt[1] == nonce
    });
}

fn session_path(f: &Fixture) -> std::path::PathBuf {
    hexface::wm_session::path_for(&f.directory.join("scales.json"), &f.server.name()).unwrap()
}
fn save(f: &mut Fixture) -> SessionBook {
    let root = f.root();
    let a = atom(&mut f.x, SESSION_REQUEST);
    f.x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: root,
        message_type: a,
        payload: [1, 1, 777, 0, 0],
        event_mask: X11EventMask::SUBSTRUCTURE,
    })
    .unwrap();
    f.until("session receipt", |f| {
        let v = f.root_words(SESSION_RECEIPT);
        v.len() == 5 && v[..3] == [1, 777, 0]
    });
    SessionBook::load(&session_path(f)).unwrap()
}
fn state(f: &mut Fixture, w: X11Window, name: &[u8], enable: bool) {
    let a = atom(&mut f.x, name).id();
    f.message(w, b"_NET_WM_STATE", [u32::from(enable), a, 0, 2, 0]);
}
fn actual(f: &mut Fixture, w: X11Window) -> (i16, i16, u16, u16) {
    let p = f.peer(w);
    let g = f.x.query_window_geometry(p).unwrap().geometry;
    let root = f.root();
    let o = f.x.translate_window_coordinates(p, root, 0, 0).unwrap();
    (o.x, o.y, g.width, g.height)
}
fn restart(f: &mut Fixture) {
    drop(f.manager.take());
    f.until("WM owner released", |f| {
        let atom = atom(&mut f.x, b"WM_S0");
        f.x.get_selection_owner(atom).unwrap().window.is_none()
    });
}
fn status(f: &mut Fixture, id: u32) -> Vec<u32> {
    let v = f.root_words(PROTOCOL_STATUS);
    v.get(2..)
        .unwrap_or_default()
        .chunks_exact(8)
        .find(|r| r[0] == id)
        .map(<[u32]>::to_vec)
        .unwrap_or_default()
}
fn owned_client(f: &Fixture, title: &str) -> (X11Connection, X11Window) {
    let mut c = X11Connection::connect(
        X11Display::parse(&f.server.name()).unwrap(),
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let root = c.peer_window(c.screen().root).unwrap();
    let (w, _, _) = c
        .create_output_window(
            root,
            X11WindowGeometry {
                x: 100,
                y: 120,
                width: 280,
                height: 160,
            },
            X11EventMask::DEFAULT,
            false,
        )
        .unwrap();
    c.set_title(w, &X11WindowTitle::new(title.into()).unwrap())
        .unwrap();
    (c, w)
}
fn map_owned(f: &mut Fixture, c: &mut X11Connection, w: X11Window, protocols: &[&[u8]]) {
    let ids = protocols
        .iter()
        .map(|n| atom(c, n).id())
        .collect::<Vec<_>>();
    let property = atom(c, b"WM_PROTOCOLS");
    let kind = atom(c, b"ATOM");
    c.change_property(
        w,
        property,
        kind,
        &X11PropertyData::from_words(ids).unwrap(),
    )
    .unwrap();
    c.map_window(w).unwrap();
    c.synchronize().unwrap();
    f.until("independent client managed", |f| {
        f.root_words(b"_NET_CLIENT_LIST").contains(&w.id())
    });
}
#[track_caller]
fn protocol(c: &mut X11Connection, expected: &[u8]) -> [u32; 5] {
    let wanted = atom(c, expected).id();
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(X11ServerMessage::Event(e)) = c.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                format: 32, data, ..
            } = e.kind
            {
                let values = data
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                    .collect::<Vec<_>>();
                if values[0] == wanted {
                    return values.try_into().unwrap();
                }
            }
        }
        assert!(
            Instant::now() < end,
            "missing protocol {:?}",
            String::from_utf8_lossy(expected)
        );
    }
}
fn pong(c: &mut X11Connection, values: [u32; 5]) {
    let root = c.peer_window(c.screen().root).unwrap();
    let p = atom(c, b"WM_PROTOCOLS");
    c.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: root,
        message_type: p,
        payload: values,
        event_mask: X11EventMask::SUBSTRUCTURE,
    })
    .unwrap();
    c.synchronize().unwrap();
}
fn drain(c: &mut X11Connection) {
    while c.poll_message(Duration::ZERO).unwrap().is_some() {}
}
fn released(f: &mut Fixture) {
    let w = f.window(0, 0, true);
    f.x.map_window(w).unwrap();
    f.x.synchronize().unwrap();
    let root = f.root();
    f.until("hung popup input lease released", |f| {
        if let Some(lease) = f.x.acquire_drag_grab(w, root, vec![], None).unwrap().lease {
            f.x.retire_drag_grab(lease).unwrap();
            true
        } else {
            false
        }
    });
    f.x.destroy_window(w).unwrap();
}

#[test]
fn session_save_restores_roles_in_reordered_launches_with_state_and_floating_history() {
    let mut f = Fixture::new();
    start(&mut f, 90);
    let a = f.window(80, 140, false);
    let b = f.window(700, 240, false);
    identity(&mut f, a, "document-a");
    identity(&mut f, b, "document-b");
    f.map(a);
    f.map(b);
    let original_a = actual(&mut f, a);
    let original_b = actual(&mut f, b);
    state(&mut f, a, b"_NET_WM_STATE_MAXIMIZED_VERT", true);
    f.message(b, b"_NET_WM_DESKTOP", [2, 2, 0, 0, 0]);
    f.message(b, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    f.until("saved states ready", |f| {
        f.words(b, b"WM_STATE").first() == Some(&3)
    });
    f.message(a, b"_NET_CURRENT_DESKTOP", [3, 0, 0, 0, 0]);
    f.until("selected workspace saved", |f| {
        f.root_words(b"_NET_CURRENT_DESKTOP") == [3]
    });
    let saved = save(&mut f);
    assert_eq!(saved.windows.len(), 2);
    restart(&mut f);
    f.x.destroy_window(a).unwrap();
    f.x.destroy_window(b).unwrap();
    f.x.synchronize().unwrap();
    start(&mut f, 90);
    assert_eq!(f.root_words(b"_NET_CURRENT_DESKTOP"), [3]);
    let new_b = f.window(20, 70, false);
    identity(&mut f, new_b, "document-b");
    f.map(new_b);
    let new_a = f.window(30, 80, false);
    identity(&mut f, new_a, "document-a");
    f.map(new_a);
    f.until("restored workspace and minimized", |f| {
        f.words(new_b, b"_NET_WM_DESKTOP") == [2] && f.words(new_b, b"WM_STATE").first() == Some(&3)
    });
    state(&mut f, new_a, b"_NET_WM_STATE_MAXIMIZED_VERT", false);
    f.activate(new_a);
    f.until("restored floating geometry", |f| {
        actual(f, new_a) == original_a
    });
    f.message(new_b, b"_NET_WM_DESKTOP", [0, 2, 0, 0, 0]);
    f.activate(new_b);
    f.until("other role restored independent geometry", |f| {
        actual(f, new_b) == original_b
    });
    assert_ne!(new_a.id(), a.id());
}

#[test]
fn session_changed_outputs_and_density_keep_saved_logical_geometry_reachable() {
    let mut f = Fixture::new();
    f.server.tool_ok(
        "xrandr",
        &[
            "--newmode",
            "session640x480",
            "25.175",
            "640",
            "656",
            "752",
            "800",
            "480",
            "490",
            "492",
            "525",
            "-hsync",
            "-vsync",
        ],
    );
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "session640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY1",
            "--mode",
            "session640x480",
            "--pos",
            "1280x0",
            "--fb",
            "1920x800",
        ],
    );
    let outputs =
        f.x.discover_outputs(&hexface::x11::outputs::X11OutputOptions::default())
            .unwrap();
    let right = outputs.outputs.iter().find(|o| o.name == "DUMMY1").unwrap();
    f.x.set_output_scale(right.id, ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    start(&mut f, 90);
    let w = f.window(1400, 150, false);
    identity(&mut f, w, "right-document");
    f.map(w);
    let before = actual(&mut f, w);
    let saved = save(&mut f);
    assert_eq!(saved.windows[0].scale, ScaleFactor::new(2, 1).unwrap());
    restart(&mut f);
    f.x.destroy_window(w).unwrap();
    f.x.synchronize().unwrap();
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "1280x800"],
    );
    start(&mut f, 90);
    let new = f.window(30, 70, false);
    identity(&mut f, new, "right-document");
    f.map(new);
    f.until("logical geometry reflow", |f| {
        let b = actual(f, new);
        b.2 == before.2 / 2
            && b.3 == before.3 / 2
            && b.0 >= 0
            && b.1 >= 0
            && i32::from(b.0) + i32::from(b.2) <= 1280
    });
}

#[test]
fn duplicate_roles_invalid_checkpoints_and_explicit_cli_save_do_not_restore_unrelated_windows() {
    let mut f = Fixture::new();
    start(&mut f, 90);
    let a = f.window(90, 140, false);
    let b = f.window(600, 240, false);
    for w in [a, b] {
        identity(&mut f, w, "duplicate");
        f.map(w);
    }
    let status = f.command().arg("--wm-save-session").status().unwrap();
    assert!(status.success());
    let saved = SessionBook::load(&session_path(&f)).unwrap();
    assert_eq!(saved.windows.len(), 2);
    restart(&mut f);
    for w in [a, b] {
        f.x.destroy_window(w).unwrap();
    }
    f.x.synchronize().unwrap();
    start(&mut f, 90);
    let new = f.window(30, 90, false);
    identity(&mut f, new, "duplicate");
    f.map(new);
    f.until("ambiguous state skipped", |f| actual(f, new).0 == 30);
    restart(&mut f);
    f.x.destroy_window(new).unwrap();
    f.x.synchronize().unwrap();
    std::fs::write(session_path(&f), b"{\"version\":999,\"unknown\":true}").unwrap();
    start(&mut f, 1);
    f.manager.as_mut().unwrap().0.wait().unwrap();
    f.manager = None;
    assert_eq!(
        std::fs::read(session_path(&f)).unwrap(),
        b"{\"version\":999,\"unknown\":true}"
    );
}

#[test]
fn session_late_identity_and_existing_adoption_preserve_current_windows() {
    let mut f = Fixture::new();
    start(&mut f, 90);
    let a = f.window(100, 150, false);
    identity(&mut f, a, "late");
    f.map(a);
    let expected = actual(&mut f, a);
    save(&mut f);
    restart(&mut f);
    start(&mut f, 90);
    assert_eq!(actual(&mut f, a), expected);
    restart(&mut f);
    f.x.destroy_window(a).unwrap();
    f.x.synchronize().unwrap();
    start(&mut f, 90);
    let b = f.window(20, 60, false);
    string(&mut f, b, b"WM_CLASS", b"editor\0Editor\0");
    f.map(b);
    string(&mut f, b, b"SM_CLIENT_ID", b"native-session-application");
    string(&mut f, b, b"WM_WINDOW_ROLE", b"late");
    string(
        &mut f,
        b,
        b"WM_COMMAND",
        b"editor\0literal $HOME; operand\0",
    );
    f.until("late identity applies within startup settlement", |f| {
        actual(f, b) == expected
    });
}

#[test]
fn ping_matches_only_root_echo_current_tokens_and_keeps_ordinary_close_fallback() {
    let mut f = Fixture::new();
    f.set("ping_timeout", V::I32(1500));
    start(&mut f, 90);
    let (mut client, w) = owned_client(&f, "Responsive");
    map_owned(
        &mut f,
        &mut client,
        w,
        &[b"WM_DELETE_WINDOW", b"_NET_WM_PING"],
    );
    drain(&mut client);
    f.message(w, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    let p = protocol(&mut client, b"_NET_WM_PING");
    assert_ne!(p[1], 0);
    assert_eq!(p[2], w.id());
    let mut wrong = p;
    wrong[1] = wrong[1].wrapping_add(1);
    pong(&mut client, wrong);
    f.until("wrong pong retained", |f| {
        status(f, w.id()).get(3) == Some(&1)
    });
    pong(&mut client, p);
    f.until("right pong completed", |f| {
        status(f, w.id()).get(3) == Some(&0)
    });
    assert!(f.root_words(HUNG_DIALOG).is_empty());
    let (mut other, plain) = owned_client(&f, "No delete protocol");
    map_owned(&mut f, &mut other, plain, &[]);
    f.message(plain, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    f.until("legacy ordinary close", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&plain.id())
    });
    assert!(f.root_words(b"_NET_CLIENT_LIST").contains(&w.id()));
}

#[test]
fn ping_timeout_wait_late_reply_and_owner_destruction_release_the_native_prompt() {
    let mut f = Fixture::new();
    f.set("ping_timeout", V::I32(250));
    let outputs =
        f.x.discover_outputs(&hexface::x11::outputs::X11OutputOptions::default())
            .unwrap();
    let output = outputs
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    f.x.set_output_scale(output, ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    start(&mut f, 90);
    f.tool(&["key", "Shift_L"]);
    let (mut client, w) = owned_client(&f, "Waiting application");
    map_owned(
        &mut f,
        &mut client,
        w,
        &[b"WM_DELETE_WINDOW", b"_NET_WM_PING"],
    );
    drain(&mut client);
    f.message(w, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    let old = protocol(&mut client, b"_NET_WM_PING");
    f.until("hung choice visible", |f| {
        f.root_words(HUNG_DIALOG).get(2) == Some(&w.id())
    });
    assert_eq!(f.root_words(HUNG_DIALOG)[4], 0);
    let popup = f.root_words(HUNG_DIALOG)[1];
    let native = f.x.peer_window(popup).unwrap();
    let bounds = f.x.query_window_geometry(native).unwrap().geometry;
    assert!(bounds.width <= 1280 && bounds.height <= 800);
    f.x.set_output_scale(output, ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    f.until("timeout UI rebinds density and retires old window", |f| {
        f.root_words(HUNG_DIALOG)
            .get(1)
            .is_some_and(|id| *id != popup)
    });
    assert!(f.x.query_window_attributes(native).is_err());
    f.tool(&["key", "Return"]);
    let next = protocol(&mut client, b"_NET_WM_PING");
    assert_ne!(next[1], old[1]);
    pong(&mut client, old);
    f.until("old response does not complete new flight", |f| {
        status(f, w.id()).get(2) == Some(&next[1])
    });
    pong(&mut client, next);
    f.until("late current response dismisses timeout", |f| {
        status(f, w.id()).get(3) == Some(&0) && f.root_words(HUNG_DIALOG).is_empty()
    });
    released(&mut f);
    f.message(w, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    f.until("second prompt", |f| !f.root_words(HUNG_DIALOG).is_empty());
    client.destroy_window(w).unwrap();
    client.synchronize().unwrap();
    f.until("owner destruction retires prompt", |f| {
        f.root_words(HUNG_DIALOG).is_empty()
    });
    released(&mut f);
}

#[test]
fn force_close_needs_explicit_current_choice_and_disconnects_only_that_application() {
    let mut f = Fixture::new();
    f.set("ping_timeout", V::I32(150));
    start(&mut f, 90);
    f.tool(&["key", "Shift_L"]);
    let (mut client, w) = owned_client(&f, "Unresponsive");
    map_owned(
        &mut f,
        &mut client,
        w,
        &[b"WM_DELETE_WINDOW", b"_NET_WM_PING"],
    );
    let survivor = f.window(500, 100, false);
    f.map(survivor);
    f.message(w, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    f.until("force choice prompt", |f| {
        f.root_words(HUNG_DIALOG).get(2) == Some(&w.id())
    });
    f.tool(&["key", "Right"]);
    f.until("explicit force selection", |f| {
        f.root_words(HUNG_DIALOG).get(4) == Some(&1)
    });
    assert!(f.root_words(b"_NET_CLIENT_LIST").contains(&w.id()));
    let marker = f.words(w, hexface::wm_protocols::CLIENT_EPOCH);
    let mut wrong = marker.clone();
    wrong[1] = wrong[1].wrapping_add(1);
    f.put(w, hexface::wm_protocols::CLIENT_EPOCH, b"CARDINAL", &wrong);
    f.tool(&["key", "Return"]);
    f.until("replaced identity is not disconnected", |f| {
        f.root_words(HUNG_DIALOG).is_empty()
    });
    assert!(f.root_words(b"_NET_CLIENT_LIST").contains(&w.id()));
    f.put(w, hexface::wm_protocols::CLIENT_EPOCH, b"CARDINAL", &marker);
    f.message(w, b"_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0]);
    f.until("current identity gets a new prompt", |f| {
        f.root_words(HUNG_DIALOG).get(2) == Some(&w.id())
    });
    f.tool(&["key", "Right"]);
    f.until("current force selected", |f| {
        f.root_words(HUNG_DIALOG).get(4) == Some(&1)
    });
    f.tool(&["key", "Return"]);
    f.until("forced client disconnected", |f| {
        !f.root_words(b"_NET_CLIENT_LIST").contains(&w.id()) && f.root_words(HUNG_DIALOG).is_empty()
    });
    assert!(f.root_words(b"_NET_CLIENT_LIST").contains(&survivor.id()));
    released(&mut f);
}

struct Counter {
    stream: UnixStream,
    sequence: u16,
    opcode: u8,
    id: u32,
}
impl Counter {
    fn new(display: &str) -> Self {
        let d = X11Display::parse(display).unwrap();
        let stream = UnixStream::connect(d.socket_path()).unwrap();
        let sdk = X11Connection::from_stream(
            stream.try_clone().unwrap(),
            d.screen,
            None,
            Duration::from_secs(2),
        )
        .unwrap();
        let sequence = sdk.request_serial_snapshot().unwrap().next_sequence() as u16 - 1;
        let id = sdk.setup().resource_id_base | 0x100;
        drop(sdk);
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut c = Self {
            stream,
            sequence,
            opcode: 0,
            id,
        };
        let mut body = vec![4, 0, 0, 0];
        body.extend(b"SYNC");
        let r = c.request(98, 0, body);
        assert_eq!(r[8], 1);
        c.opcode = r[9];
        c.request(c.opcode, 0, vec![3, 1, 0, 0]);
        let mut b = id.to_le_bytes().to_vec();
        b.extend([0; 8]);
        c.send(c.opcode, 2, b);
        c.request(43, 0, vec![]);
        c
    }
    fn send(&mut self, major: u8, minor: u8, mut body: Vec<u8>) {
        while body.len() % 4 != 0 {
            body.push(0);
        }
        let mut b = vec![major, minor];
        b.extend(((body.len() + 4) as u16 / 4).to_le_bytes());
        b.extend(body);
        self.sequence = self.sequence.wrapping_add(1);
        self.stream.write_all(&b).unwrap();
    }
    fn request(&mut self, major: u8, minor: u8, b: Vec<u8>) -> Vec<u8> {
        self.send(major, minor, b);
        loop {
            let mut h = [0; 32];
            self.stream.read_exact(&mut h).unwrap();
            assert_ne!(h[0], 0, "counter request error {h:?}");
            if h[0] == 1 {
                assert_eq!(u16::from_le_bytes([h[2], h[3]]), self.sequence);
                let n = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize * 4;
                let mut bytes = h.to_vec();
                bytes.resize(32 + n, 0);
                self.stream.read_exact(&mut bytes[32..]).unwrap();
                return bytes;
            }
        }
    }
    fn set(&mut self, value: i64) {
        let mut b = self.id.to_le_bytes().to_vec();
        b.extend(((value >> 32) as i32).to_le_bytes());
        b.extend((value as u32).to_le_bytes());
        self.send(self.opcode, 3, b);
        self.request(43, 0, vec![]);
    }
    fn destroy(&mut self) {
        self.send(self.opcode, 6, self.id.to_le_bytes().to_vec());
        self.request(43, 0, vec![]);
    }
}
fn target(values: [u32; 5]) -> i64 {
    ((values[3] as i32 as i64) << 32) | i64::from(values[2])
}
fn start_sync(f: &mut Fixture, extended: bool) -> (X11Connection, X11Window, Counter) {
    f.set("sync_timeout", V::I32(1000));
    start(f, 90);
    f.tool(&["key", "Shift_L"]);
    let (mut c, w) = owned_client(f, "Synchronized resize");
    let counter = Counter::new(&f.server.name());
    let values = if extended {
        vec![counter.id, counter.id]
    } else {
        vec![counter.id]
    };
    let property = atom(&mut c, b"_NET_WM_SYNC_REQUEST_COUNTER");
    let kind = atom(&mut c, b"CARDINAL");
    c.change_property(
        w,
        property,
        kind,
        &X11PropertyData::from_words(values).unwrap(),
    )
    .unwrap();
    map_owned(
        f,
        &mut c,
        w,
        &[b"WM_DELETE_WINDOW", b"_NET_WM_SYNC_REQUEST"],
    );
    drain(&mut c);
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tool(&["key", "Right"]);
    (c, w, counter)
}

#[test]
fn real_sync_counter_paces_one_resize_coalesces_later_geometry_and_cancel_ignores_old_ack() {
    let mut f = Fixture::new();
    let (mut c, w, mut counter) = start_sync(&mut f, false);
    let first = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    assert_eq!(first[4], 0);
    let initial = actual(&mut f, w);
    f.tool(&["key", "Right", "Right", "Right"]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(actual(&mut f, w).2, initial.2);
    counter.set(target(first));
    let second = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    assert!(target(second) > target(first));
    f.until("queued latest size configured", |f| {
        actual(f, w).2 > initial.2
    });
    f.tool(&["key", "Escape"]);
    f.until("cancel restores geometry without waiting", |f| {
        actual(f, w).2 == 280
    });
    counter.set(target(second));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(actual(&mut f, w).2, 280);
    assert!(status(&mut f, w.id()).get(4).is_some_and(|v| *v == 0));
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tool(&["key", "Right"]);
    let _ = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    let before = actual(&mut f, w).2;
    f.tool(&["key", "Right"]);
    f.set("use_sync", V::Bool(false));
    f.until("disabling sync flushes queued geometry immediately", |f| {
        status(f, w.id()).get(4) == Some(&0) && actual(f, w).2 > before
    });
    f.tool(&["key", "Return"]);
}

#[test]
fn sync_timeout_and_counter_loss_flush_latest_geometry_without_false_hung_prompts() {
    let mut f = Fixture::new();
    let (mut c, w, mut counter) = start_sync(&mut f, false);
    f.set("sync_timeout", V::I32(100));
    let first = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    let size = actual(&mut f, w).2;
    f.tool(&["key", "Right", "Right"]);
    f.until("timeout falls back without blocking input", |f| {
        status(f, w.id()).get(7) == Some(&2) && actual(f, w).2 > size
    });
    assert!(f.root_words(HUNG_DIALOG).is_empty());
    f.tool(&["key", "Escape"]);
    counter.set(target(first));
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tool(&["key", "Right"]);
    let _ = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    let before = actual(&mut f, w).2;
    f.tool(&["key", "Right"]);
    counter.destroy();
    f.until("missing counter disables pacing", |f| {
        status(f, w.id()).get(7) == Some(&2) && actual(f, w).2 > before
    });
    f.tool(&["key", "Return"]);
    assert!(f.root_words(HUNG_DIALOG).is_empty());
}

#[test]
fn extended_counter_rejects_odd_completion_and_fresh_manager_serials_exceed_old_requests() {
    let mut f = Fixture::new();
    let (mut c, w, mut counter) = start_sync(&mut f, true);
    let first = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    assert_eq!(first[4], 1);
    assert_eq!(target(first) % 2, 0);
    let size = actual(&mut f, w).2;
    f.tool(&["key", "Right"]);
    counter.set(target(first) + 1);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(actual(&mut f, w).2, size);
    counter.set(target(first) + 2);
    let second = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    assert!(target(second) > target(first));
    f.tool(&["key", "Escape"]);
    restart(&mut f);
    start(&mut f, 90);
    drain(&mut c);
    f.message(w, b"_NET_WM_MOVERESIZE", [0, 0, 9, 0, 1]);
    f.tool(&["key", "Right"]);
    let third = protocol(&mut c, b"_NET_WM_SYNC_REQUEST");
    assert!(target(third) > target(second));
    counter.set(target(second));
    f.tool(&["key", "Right"]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(status(&mut f, w.id())[7], 1);
    counter.set(target(third));
    f.tool(&["key", "Escape"]);
}

#[test]
fn session_fullscreen_snap_sticky_shade_and_layers_restore_with_valid_normal_geometry() {
    use hexface::desktop_snap::{DesktopSnapLayout, DesktopSnapRequest, SNAP_REQUEST_PROPERTY};
    let mut f = Fixture::new();
    start(&mut f, 90);
    let a = f.window(120, 160, false);
    let b = f.window(700, 200, false);
    identity(&mut f, a, "tiled");
    identity(&mut f, b, "sticky-shaded");
    f.map(a);
    f.map(b);
    let normal = actual(&mut f, a);
    f.message(
        a,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Layout {
            layout: DesktopSnapLayout::LeftHalf,
            root_x: 20,
            root_y: 100,
        }
        .words()
        .unwrap(),
    );
    f.until("saved tile", |f| f.frame_bounds(a).width() == 640);
    state(&mut f, a, b"_NET_WM_STATE_FULLSCREEN", true);
    for name in [
        b"_NET_WM_STATE_STICKY".as_slice(),
        b"_NET_WM_STATE_SHADED",
        b"_NET_WM_STATE_ABOVE",
    ] {
        state(&mut f, b, name, true);
    }
    f.until("saved shade", |f| f.frame_bounds(b).height() < 100);
    save(&mut f);
    restart(&mut f);
    f.x.destroy_window(a).unwrap();
    f.x.destroy_window(b).unwrap();
    f.x.synchronize().unwrap();
    start(&mut f, 90);
    let restored_b = f.window(20, 70, false);
    identity(&mut f, restored_b, "sticky-shaded");
    f.map(restored_b);
    let restored_a = f.window(30, 90, false);
    identity(&mut f, restored_a, "tiled");
    f.map(restored_a);
    f.until("sticky shade restored", |f| {
        f.words(restored_b, b"_NET_WM_DESKTOP") == [u32::MAX]
            && f.frame_bounds(restored_b).height() < 100
    });
    let above = atom(&mut f.x, b"_NET_WM_STATE_ABOVE").id();
    assert!(f.words(restored_b, b"_NET_WM_STATE").contains(&above));
    f.until("fullscreen restored", |f| {
        f.frame_bounds(restored_a).width() == 1280 && f.frame_bounds(restored_a).height() == 800
    });
    state(&mut f, restored_a, b"_NET_WM_STATE_FULLSCREEN", false);
    f.until("prior tile restored after fullscreen", |f| {
        f.frame_bounds(restored_a).width() == 640
    });
    f.message(
        restored_a,
        SNAP_REQUEST_PROPERTY,
        DesktopSnapRequest::Restore.words().unwrap(),
    );
    f.until("original floating geometry restored", |f| {
        actual(f, restored_a) == normal
    });
}

struct SessionServiceThread {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}
impl SessionServiceThread {
    fn start(mut service: hexface::session_manager::ManagerService) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let join = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                service.poll().unwrap();
            }
        });
        Self {
            stop,
            join: Some(join),
        }
    }
}
impl Drop for SessionServiceThread {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            join.join().unwrap();
        }
    }
}

fn layout_application_peer(which: &str) {
    use hexface::desktop_bus::{BusValue as B, DesktopBusConnection};
    use hexface::session_manager::*;
    let root = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let record = root.join(format!("layout-{which}.json"));
    let old = std::fs::read(&record)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let previous = old.as_ref().and_then(|v| v["id"].as_str()).unwrap_or("");
    let mut bus =
        DesktopBusConnection::connect_address(&std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap())
            .unwrap();
    let reply = bus
        .call_timeout(
            SERVICE,
            PATH,
            INTERFACE,
            "RegisterClient",
            vec![
                B::String(format!("layout.{which}")),
                B::String(previous.into()),
            ],
            WAIT,
        )
        .unwrap();
    let [B::ObjectPath(path)] = reply.body.as_slice() else {
        panic!("registration failed {reply:?}")
    };
    let id_reply = bus
        .call_timeout(SERVICE, path, CLIENT_INTERFACE, "GetID", vec![], WAIT)
        .unwrap();
    let [B::String(id)] = id_reply.body.as_slice() else {
        panic!("missing id")
    };
    let mut properties = SmProperties::default();
    properties
        .set(vec![
            ("Program".into(), SmValue::String("layout-fixture".into())),
            (
                "RestartCommand".into(),
                SmValue::Strings(vec![
                    std::env::current_exe().unwrap().to_str().unwrap().into(),
                    "--exact".into(),
                    format!("layout_peer_{which}"),
                    "--ignored".into(),
                    "--nocapture".into(),
                ]),
            ),
            (
                "CurrentDirectory".into(),
                SmValue::String(root.to_str().unwrap().into()),
            ),
        ])
        .unwrap();
    let reply = bus
        .call_timeout(
            SERVICE,
            path,
            CLIENT_INTERFACE,
            "SetSmProperties",
            vec![properties.to_bus(None)],
            WAIT,
        )
        .unwrap();
    assert_eq!(
        reply.kind,
        hexface::desktop_bus::BusMessageKind::MethodReturn
    );
    let display = std::env::var("DISPLAY").unwrap();
    let mut x = X11Connection::connect(X11Display::parse(&display).unwrap(), None, WAIT).unwrap();
    let root_window = x.peer_window(x.screen().root).unwrap();
    let (window, _, _) = x
        .create_output_window(
            root_window,
            X11WindowGeometry {
                x: 60,
                y: 70,
                width: 240,
                height: 120,
            },
            X11EventMask::DEFAULT,
            false,
        )
        .unwrap();
    for (name, bytes) in [
        (
            b"WM_CLASS".as_slice(),
            b"layout\0LayoutFixture\0".as_slice(),
        ),
        (b"SM_CLIENT_ID", id.as_bytes()),
        (b"WM_WINDOW_ROLE", which.as_bytes()),
    ] {
        let property = atom(&mut x, name);
        let kind = atom(&mut x, b"STRING");
        x.change_property(
            window,
            property,
            kind,
            &X11PropertyData::from_bytes(bytes.to_vec()).unwrap(),
        )
        .unwrap();
    }
    x.set_title(
        window,
        &X11WindowTitle::new(format!("Layout {which}")).unwrap(),
    )
    .unwrap();
    x.map_window(window).unwrap();
    x.synchronize().unwrap();
    let count = old
        .as_ref()
        .and_then(|v| v["launches"].as_u64())
        .unwrap_or(0)
        + 1;
    std::fs::write(&record,serde_json::to_vec(&serde_json::json!({"id":id,"window":window.id(),"pid":std::process::id(),"launches":count})).unwrap()).unwrap();
    loop {
        let _ = x.poll_message(Duration::from_millis(10)).unwrap();
        let _ = bus.receive(Duration::ZERO).unwrap();
    }
}
#[test]
#[ignore = "subprocess-only layout application"]
fn layout_peer_first() {
    layout_application_peer("first")
}
#[test]
#[ignore = "subprocess-only layout application"]
fn layout_peer_second() {
    layout_application_peer("second")
}

#[test]
fn manager_checkpoint_bundles_two_real_applications_and_arms_named_layout_before_relaunch_at_new_density()
 {
    use hexface::desktop_bus::BusValue as B;
    use hexface::session_manager::*;
    let mut f = Fixture::new();
    start(&mut f, 120);
    let template = f.application("--window-manager");
    let values = template
        .get_envs()
        .filter_map(|(k, v)| v.map(|v| (k.to_os_string(), v.to_os_string())))
        .collect::<std::collections::BTreeMap<_, _>>();
    let address = values[std::ffi::OsStr::new("DBUS_SESSION_BUS_ADDRESS")]
        .to_str()
        .unwrap()
        .to_owned();
    let configuration = f.directory.join("session-manager.json");
    std::fs::write(
        &configuration,
        serde_json::to_vec(&SessionConfig::default().value()).unwrap(),
    )
    .unwrap();
    let mut service = ManagerService::acquire(
        SessionAdmission::load(&configuration, &f.server.name(), &address).unwrap(),
        f.bus(),
        None,
    )
    .unwrap();
    service.transition(ManagerState::Idle).unwrap();
    let manager = SessionServiceThread::start(service);
    let mut peers = Vec::new();
    for which in ["first", "second"] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .envs(&values)
            .args([
                "--exact",
                &format!("layout_peer_{which}"),
                "--ignored",
                "--nocapture",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit());
        peers.push(Process(command.spawn().unwrap()));
    }
    let records = |f: &Fixture| -> Option<Vec<serde_json::Value>> {
        ["first", "second"]
            .iter()
            .map(|which| {
                std::fs::read(f.directory.join(format!("layout-{which}.json")))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            })
            .collect()
    };
    f.until("both application windows", |f| {
        records(f).is_some_and(|r| {
            r.iter().all(|v| {
                f.root_words(b"_NET_CLIENT_LIST")
                    .contains(&(v["window"].as_u64().unwrap() as u32))
            })
        })
    });
    let mut bus = f.bus();
    let reply = bus
        .call_timeout(
            SERVICE,
            PATH,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Two applications".into())],
            WAIT,
        )
        .unwrap();
    assert_eq!(
        reply.kind,
        hexface::desktop_bus::BusMessageKind::MethodReturn
    );
    let store = SessionStore::open(&SessionStore::for_configuration(&configuration)).unwrap();
    let observed = store.catalog().unwrap().sessions.remove(0);
    assert_eq!(observed.clients.len(), 2);
    if observed.wm_layout.is_none() {
        let diagnostic = bus
            .call_timeout(SERVICE, PATH, NATIVE_INTERFACE, "GetStatus", vec![], WAIT)
            .unwrap();
        panic!(
            "missing WM checkpoint: {diagnostic:?}; wm log {}",
            std::fs::read_to_string(f.directory.join("wm.log")).unwrap_or_default()
        );
    }
    let layout = SessionBook::from_value(observed.wm_layout.clone().unwrap()).unwrap();
    assert_eq!(layout.windows.len(), 2);
    drop(manager);
    drop(peers);
    f.until("old applications closed", |f| {
        f.root_words(b"_NET_CLIENT_LIST").is_empty()
    });
    restart(&mut f);
    let outputs =
        f.x.discover_outputs(&hexface::x11::outputs::X11OutputOptions::default())
            .unwrap();
    let output = outputs.outputs.iter().find(|o| o.name == "DUMMY0").unwrap();
    f.x.set_output_scale(output.id, ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    start(&mut f, 120);
    let mut config = SessionConfig::default();
    config.features.restore = true;
    config.startup.enabled = true;
    config.startup.timeout = Duration::from_secs(5);
    std::fs::write(&configuration, serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let environment = SessionEnvironment::new(values.clone(), &f.server.name()).unwrap();
    let mut service = ManagerService::acquire(
        SessionAdmission::load(&configuration, &f.server.name(), &address).unwrap(),
        f.bus(),
        None,
    )
    .unwrap();
    service.select_saved_session(observed).unwrap();
    service
        .begin_startup(environment, &f.directory.join("scales.json"))
        .unwrap();
    let _manager = SessionServiceThread::start(service);
    let diagnostic_start = Instant::now();
    f.until("two re-registered applications and restored density", |f| {
        let Some(records) = records(f) else {
            return false;
        };
        if !records.iter().all(|v| v["launches"] == 2) {
            return false;
        }
        records.iter().all(|v| {
            let id = v["window"].as_u64().unwrap() as u32;
            if !f.root_words(b"_NET_CLIENT_LIST").contains(&id) {
                return false;
            }
            let saved = layout
                .windows
                .iter()
                .find(|w| w.identity.client_id.as_deref() == v["id"].as_str())
                .unwrap();
            let peer = f.x.peer_window(id).unwrap();
            let g = f.x.query_window_geometry(peer).unwrap().geometry;
            if diagnostic_start.elapsed() > Duration::from_secs(10) {
                eprintln!(
                    "layout diagnostic record={v} geometry={g:?} saved={:?}",
                    saved.normal
                );
            }
            u32::from(g.width) == saved.normal.width() * 2
                && u32::from(g.height) == saved.normal.height() * 2
        })
    });
    let reply = bus
        .call_timeout(SERVICE, PATH, NATIVE_INTERFACE, "GetStatus", vec![], WAIT)
        .unwrap();
    let [B::String(value)] = reply.body.as_slice() else {
        panic!("no status")
    };
    let value: serde_json::Value = serde_json::from_str(value).unwrap();
    assert_eq!(value["wm_bridge"]["state"], "armed-before-launch");
    assert_eq!(
        value["startup"]["scheduler"]["progress"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["phase"] == "Registered")
            .count(),
        2
    );
}

#[test]
fn layout_bridge_has_no_capability_fallback_and_rejects_invalid_or_foreign_layout_data() {
    let mut f = Fixture::new();
    assert!(
        hexface::wm_session::transfer_layout(
            &f.server.name(),
            1,
            hexface::wm_session::SNAPSHOT,
            None
        )
        .unwrap()
        .is_none()
    );
    let fake = f.window(0, 0, true);
    let root = f.root();
    let check = atom(&mut f.x, b"_NET_SUPPORTING_WM_CHECK");
    let window_type = atom(&mut f.x, b"WINDOW");
    let supported = atom(&mut f.x, b"_NET_SUPPORTED");
    let atoms = atom(&mut f.x, b"ATOM");
    let capability = atom(&mut f.x, hexface::wm_session::SESSION_BRIDGE);
    let name = atom(&mut f.x, b"_NET_WM_NAME");
    let utf8 = atom(&mut f.x, b"UTF8_STRING");
    for peer in [root, f.peer(fake)] {
        f.x.change_peer_property(
            peer,
            check,
            window_type,
            &X11PropertyData::from_words(vec![fake.id()]).unwrap(),
        )
        .unwrap();
    }
    f.x.change_peer_property(
        root,
        supported,
        atoms,
        &X11PropertyData::from_words(vec![capability.id()]).unwrap(),
    )
    .unwrap();
    f.x.change_property(
        fake,
        name,
        utf8,
        &X11PropertyData::from_bytes(b"Hexface Window Manager".to_vec()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        hexface::wm_session::transfer_layout(
            &f.server.name(),
            2,
            hexface::wm_session::SNAPSHOT,
            None
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::TimedOut
    );
    f.x.destroy_window(fake).unwrap();
    start(&mut f, 40);
    let captured = hexface::wm_session::transfer_layout(
        &f.server.name(),
        7,
        hexface::wm_session::SNAPSHOT,
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(captured.generation, 7);
    assert!(captured.book.unwrap().windows.is_empty());
    let w = f.window(30, 40, false);
    identity(&mut f, w, "chunked");
    f.map(w);
    let single = hexface::wm_session::transfer_layout(
        &f.server.name(),
        8,
        hexface::wm_session::SNAPSHOT,
        None,
    )
    .unwrap()
    .unwrap()
    .book
    .unwrap();
    let mut windows = Vec::new();
    for index in 0..64 {
        let mut window = single.windows[0].clone();
        window.identity.role = format!("chunk-{index}");
        windows.push(window);
    }
    let large = SessionBook::new(windows).unwrap();
    assert!(serde_json::to_vec(&large.value()).unwrap().len() > MAX_X11_PROPERTY_BYTES);
    let accepted = hexface::wm_session::transfer_layout(
        &f.server.name(),
        9,
        hexface::wm_session::RESTORE,
        Some(large),
    )
    .unwrap()
    .unwrap();
    assert_eq!(accepted.book.unwrap().windows.len(), 64);
    let bytes = hexface::wm_session::WmTransfer {
        generation: 7,
        nonce: 1,
        book: None,
    }
    .bytes()
    .unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["nonce"] = serde_json::json!(0);
    assert!(hexface::wm_session::WmTransfer::parse(&serde_json::to_vec(&value).unwrap()).is_err());
}

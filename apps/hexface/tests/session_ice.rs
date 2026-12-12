//! Module: hexface.tests.session_ice
//! Purpose: Exercise real Rust ICE sockets using an independent byte-oriented peer.
//! Created: 2026-12-08
//! Architecture: Private temporary Unix listeners and authority files cover both byte orders,
//! authentication layers, malformed peers, deadlines and conditional resource cleanup.
use hexface::session_manager::*;
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    server: Option<IceServer>,
}
impl Fixture {
    fn new(limit: usize) -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-ice-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let mut values = BTreeMap::new();
        values.insert("HOME".into(), root.clone().into_os_string());
        values.insert("XDG_RUNTIME_DIR".into(), root.clone().into_os_string());
        let mut environment = SessionEnvironment::new(values, ":999").unwrap();
        let server = IceServer::start(&mut environment, limit, 16).unwrap();
        Self {
            root,
            server: Some(server),
        }
    }
    fn socket(&self) -> PathBuf {
        self.server
            .as_ref()
            .unwrap()
            .endpoint()
            .split_once(':')
            .unwrap()
            .1
            .into()
    }
    fn cookies(&self) -> Vec<Vec<u8>> {
        let bytes = fs::read(self.server.as_ref().unwrap().authority()).unwrap();
        let mut at = 0;
        let mut cookies = Vec::new();
        for _ in 0..2 {
            for field in 0..5 {
                let count = u16::from_be_bytes([bytes[at], bytes[at + 1]]) as usize;
                at += 2;
                if field == 4 {
                    cookies.push(bytes[at..at + count].to_vec());
                }
                at += count;
            }
        }
        assert_eq!(at, bytes.len());
        cookies
    }
    fn run<T: Send + 'static>(
        &mut self,
        peer: impl FnOnce(PathBuf, Vec<Vec<u8>>) -> T + Send + 'static,
        mut handler: impl FnMut(&mut IceServer, IceEvent),
    ) -> T {
        let path = self.socket();
        let cookies = self.cookies();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let result = peer(path, cookies);
            tx.send(result).unwrap();
        });
        let end = Instant::now() + Duration::from_secs(5);
        let result = loop {
            for event in self.server.as_mut().unwrap().poll(Instant::now()) {
                handler(self.server.as_mut().unwrap(), event);
            }
            if let Ok(result) = rx.try_recv() {
                break result;
            }
            assert!(!thread.is_finished(), "independent peer failed");
            assert!(Instant::now() < end, "ICE fixture deadline");
            std::thread::sleep(Duration::from_millis(1));
        };
        thread.join().unwrap();
        result
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.take();
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn u16_bytes(v: u16, big: bool) -> [u8; 2] {
    if big {
        v.to_be_bytes()
    } else {
        v.to_le_bytes()
    }
}
fn u32_bytes(v: u32, big: bool) -> [u8; 4] {
    if big {
        v.to_be_bytes()
    } else {
        v.to_le_bytes()
    }
}
fn pad(v: &mut Vec<u8>, n: usize) {
    v.resize(v.len().div_ceil(n) * n, 0);
}
fn string(v: &mut Vec<u8>, s: &[u8], big: bool) {
    v.extend(u16_bytes(s.len() as u16, big));
    v.extend(s);
    pad(v, 4);
}
fn array(v: &mut Vec<u8>, s: &[u8], big: bool) {
    v.extend(u32_bytes(s.len() as u32, big));
    v.extend(s);
    pad(v, 8);
}
fn frame(major: u8, minor: u8, data: [u8; 2], mut body: Vec<u8>, big: bool) -> Vec<u8> {
    pad(&mut body, 8);
    let mut v = vec![major, minor, data[0], data[1]];
    v.extend(u32_bytes((body.len() / 8) as u32, big));
    v.extend(body);
    v
}
fn receive(s: &mut UnixStream) -> Vec<u8> {
    let mut h = vec![0; 8];
    s.read_exact(&mut h).unwrap();
    let n = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize * 8;
    let mut b = vec![0; n];
    s.read_exact(&mut b).unwrap();
    h.extend(b);
    h
}
fn connection(s: &mut UnixStream, big: bool, cookie: &[u8]) {
    assert_eq!(receive(s), vec![0, 1, 0, 0, 0, 0, 0, 0]);
    s.write_all(&frame(0, 1, [u8::from(big), 0], vec![], big))
        .unwrap();
    let mut body = vec![0; 8];
    for value in [b"independent".as_slice(), b"1", b"MIT-MAGIC-COOKIE-1"] {
        string(&mut body, value, big);
    }
    body.extend(u16_bytes(1, big));
    body.extend(u16_bytes(0, big));
    s.write_all(&frame(0, 2, [1, 1], body, big)).unwrap();
    assert_eq!(receive(s)[1], 3);
    let mut body = Vec::from(u16_bytes(cookie.len() as u16, big));
    body.resize(8, 0);
    body.extend(cookie);
    s.write_all(&frame(0, 4, [0, 0], body, big)).unwrap();
}
fn protocol(s: &mut UnixStream, big: bool, cookie: &[u8]) {
    assert_eq!(receive(s)[1], 6);
    let mut body = vec![1, 1, 0, 0, 0, 0, 0, 0];
    for value in [
        b"XSMP".as_slice(),
        b"independent",
        b"1",
        b"MIT-MAGIC-COOKIE-1",
    ] {
        string(&mut body, value, big);
    }
    body.extend(u16_bytes(1, big));
    body.extend(u16_bytes(0, big));
    s.write_all(&frame(0, 7, [42, 0], body, big)).unwrap();
    assert_eq!(receive(s)[1], 3);
    let mut body = Vec::from(u16_bytes(cookie.len() as u16, big));
    body.resize(8, 0);
    body.extend(cookie);
    s.write_all(&frame(0, 4, [0, 0], body, big)).unwrap();
}
fn connect(path: PathBuf) -> UnixStream {
    let s = UnixStream::connect(path).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    s
}
#[test]
fn both_byte_orders_and_dynamic_major_opcode_decode_typed_properties_and_lists() {
    for big in [false, true] {
        let mut f = Fixture::new(2);
        let mut requests = Vec::new();
        f.run(
            move |path, cookies| {
                let mut s = connect(path);
                connection(&mut s, big, &cookies[0]);
                protocol(&mut s, big, &cookies[1]);
                let reply = receive(&mut s);
                assert_eq!(&reply[..4], &[0, 8, 0, 1]);
                let mut body = Vec::new();
                array(&mut body, b"", big);
                s.write_all(&frame(42, 1, [0, 0], body, big)).unwrap();
                assert_eq!(receive(&mut s)[1], 2);
                let mut body = Vec::from(u32_bytes(3, big));
                body.extend([0; 4]);
                for (name, kind, values) in [
                    (
                        b"Program".as_slice(),
                        b"ARRAY8".as_slice(),
                        vec![b"app".as_slice()],
                    ),
                    (b"RestartCommand", b"LISTofARRAY8", vec![b"app", b"; $()"]),
                    (b"RestartStyleHint", b"CARD8", vec![b"\x02".as_slice()]),
                ] {
                    array(&mut body, name, big);
                    array(&mut body, kind, big);
                    body.extend(u32_bytes(values.len() as u32, big));
                    body.extend([0; 4]);
                    for value in values {
                        array(&mut body, value, big);
                    }
                }
                s.write_all(&frame(42, 12, [0, 0], body, big)).unwrap();
                s.write_all(&frame(42, 14, [0, 0], vec![], big)).unwrap();
                assert_eq!(receive(&mut s)[1], 15);
            },
            |server, event| {
                if let IceEvent::Request {
                    connection,
                    request,
                    ..
                } = event
                {
                    requests.push(request.clone());
                    match request {
                        XsmpRequest::Register(_) => {
                            let mut b = Vec::new();
                            array(&mut b, b"fixture", false);
                            server.send(connection, 2, [0, 0], b).unwrap();
                        }
                        XsmpRequest::Get => {
                            server.send(connection, 15, [0, 0], vec![0; 8]).unwrap();
                        }
                        _ => (),
                    }
                }
            },
        );
        assert_eq!(requests.len(), 3);
        assert!(matches!(&requests[1],XsmpRequest::Set(values)if values[2].1==SmValue::Byte(2)));
    }
}
#[test]
fn wrong_connection_and_subprotocol_cookies_never_deliver_xsmp_requests() {
    for layer in 0..2 {
        let mut f = Fixture::new(2);
        let mut count = 0;
        f.run(
            move |path, cookies| {
                let mut s = connect(path);
                connection(
                    &mut s,
                    false,
                    if layer == 0 {
                        b"wrong-cookie"
                    } else {
                        &cookies[0]
                    },
                );
                if layer == 1 {
                    protocol(&mut s, false, b"wrong-cookie");
                }
                let error = receive(&mut s);
                assert_eq!(error[1], 0);
                assert_eq!(error[9], 2);
            },
            |_, event| {
                if matches!(event, IceEvent::Request { .. }) {
                    count += 1;
                }
            },
        );
        assert_eq!(count, 0);
    }
}
#[test]
fn malformed_peer_is_closed_while_a_healthy_authenticated_peer_continues() {
    let mut f = Fixture::new(3);
    f.run(
        |path, cookies| {
            let mut bad = connect(path.clone());
            receive(&mut bad);
            bad.write_all(&[0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            bad.write_all(&[0, 2, 1, 1, 255, 255, 255, 255]).unwrap();
            let mut s = connect(path);
            connection(&mut s, true, &cookies[0]);
            protocol(&mut s, true, &cookies[1]);
            assert_eq!(receive(&mut s)[1], 8);
            s.write_all(&frame(42, 14, [0, 0], vec![], true)).unwrap();
            assert_eq!(receive(&mut s)[1], 15);
            let mut byte = [0];
            assert!(bad.read(&mut byte).is_err() || byte[0] == 0);
        },
        |server, event| {
            if let IceEvent::Request {
                connection,
                request: XsmpRequest::Get,
                ..
            } = event
            {
                server.send(connection, 15, [0, 0], vec![0; 8]).unwrap();
            }
        },
    );
}
#[test]
fn setup_deadline_closes_incomplete_peer_without_waiting_on_the_socket() {
    let mut f = Fixture::new(1);
    let mut s = connect(f.socket());
    let now = Instant::now();
    f.server.as_mut().unwrap().poll(now);
    receive(&mut s);
    let events = f
        .server
        .as_mut()
        .unwrap()
        .poll(now + Duration::from_secs(6));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, IceEvent::Disconnected(_)))
    );
    let mut byte = [0];
    assert_eq!(s.read(&mut byte).unwrap(), 0);
}
#[test]
fn private_authority_cleanup_preserves_successor_file_and_uses_restricted_modes() {
    let mut f = Fixture::new(1);
    let authority = f.server.as_ref().unwrap().authority().to_path_buf();
    let socket = f.socket();
    assert_eq!(
        fs::metadata(&authority).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(authority.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    fs::rename(&authority, authority.with_extension("old")).unwrap();
    fs::write(&authority, b"successor").unwrap();
    f.server.take();
    assert_eq!(fs::read(&authority).unwrap(), b"successor");
    assert!(!socket.exists());
}
#[test]
fn connection_capacity_counts_unauthenticated_peers_and_releases_closed_slots() {
    let mut f = Fixture::new(1);
    let mut first = connect(f.socket());
    f.server.as_mut().unwrap().poll(Instant::now());
    receive(&mut first);
    let mut denied = connect(f.socket());
    f.server.as_mut().unwrap().poll(Instant::now());
    let mut byte = [0];
    assert!(denied.read(&mut byte).is_err() || byte[0] == 0);
    assert_eq!(f.server.as_ref().unwrap().value()["connections"], 1);
    drop(first);
    f.server.as_mut().unwrap().poll(Instant::now());
    assert_eq!(f.server.as_ref().unwrap().value()["connections"], 0);
}

#[test]
fn unsupported_minor_and_malformed_card8_are_rejected_before_reaching_registry() {
    for malformed in [false, true] {
        let mut f = Fixture::new(2);
        let mut requests = 0;
        f.run(
            move |path, cookies| {
                let mut s = connect(path);
                connection(&mut s, false, &cookies[0]);
                protocol(&mut s, false, &cookies[1]);
                receive(&mut s);
                let mut body = Vec::new();
                let minor = if malformed {
                    body.extend(1u32.to_le_bytes());
                    body.extend([0; 4]);
                    array(&mut body, b"RestartStyleHint", false);
                    array(&mut body, b"CARD8", false);
                    body.extend(1u32.to_le_bytes());
                    body.extend([0; 4]);
                    array(&mut body, &[1, 2], false);
                    12
                } else {
                    255
                };
                s.write_all(&frame(42, minor, [0, 0], body, false)).unwrap();
                let error = receive(&mut s);
                assert_eq!(error[1], 0);
                let class = u16::from_le_bytes([error[2], error[3]]);
                assert_eq!(class, if malformed { 0x8003 } else { 0x8000 });
            },
            |_, event| {
                if matches!(event, IceEvent::Request { .. }) {
                    requests += 1;
                }
            },
        );
        assert_eq!(requests, 0);
    }
}

#[test]
fn failed_endpoint_creation_removes_private_partial_directory_without_editing_environment() {
    let f = Fixture::new(1);
    let base = f
        .root
        .join("long-runtime-directory-for-bounded-unix-socket-path-validation".repeat(2));
    fs::create_dir(&base).unwrap();
    let mut values = BTreeMap::new();
    values.insert("HOME".into(), f.root.clone().into_os_string());
    values.insert("XDG_RUNTIME_DIR".into(), base.clone().into_os_string());
    let mut environment = SessionEnvironment::new(values, ":999").unwrap();
    assert!(IceServer::start(&mut environment, 1, 1).is_err());
    assert!(environment.get("SESSION_MANAGER").is_none());
    assert!(environment.get("ICEAUTHORITY").is_none());
    assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
}

#[test]
fn core_client_retries_stale_id_and_drives_save_callbacks() {
    use hexface_core::services::session::{Endpoint, Event};
    let mut f = Fixture::new(1);
    let server = f.server.as_ref().unwrap();
    let ep = Endpoint::local(server.endpoint(), server.authority().into()).unwrap();
    let cache = f.root.clone();
    let mut published = false;
    let mut saved = false;
    let mut stale = false;
    let mut registered = false;
    f.run(
        move |_, _| {
            let mut c = ep.connect_async("old".into()).join().unwrap().unwrap();
            assert_eq!(c.id(), "fixture");
            c.publish(
                &["demo".into(), "--sm-client-id=fixture".into()],
                &["demo".into()],
                2,
                45,
            )
            .unwrap();
            let mut events = vec![];
            c.run(|c, event| {
                events.push(event);
                match event {
                    Event::Save {
                        shutdown: false, ..
                    } => c.phase_two()?,
                    Event::PhaseTwo => {
                        let file = c.save_state(&cache, "demo", "saved")?;
                        assert_eq!(fs::read_to_string(file)?, "saved");
                        c.done(true)?
                    }
                    Event::Save { shutdown: true, .. } => c.interact(false)?,
                    Event::Interact => c.interaction_done(true)?,
                    Event::Cancelled => {
                        assert!(c.done(true).is_err());
                        c.publish(&["demo".into()], &["demo".into()], 0, 45)?
                    }
                    _ => (),
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(events.len(), 7);
            assert_eq!(events[2], Event::Complete);
            assert_eq!(events.last(), Some(&Event::Disconnected));
        },
        |server, event| {
            if let IceEvent::Request {
                connection,
                sequence,
                minor,
                request,
            } = event
            {
                match request {
                    XsmpRequest::Register(previous) if !previous.is_empty() => {
                        assert_eq!(previous, "old");
                        stale = true;
                        server.error(connection, minor, sequence, false).unwrap()
                    }
                    XsmpRequest::Register(_) => {
                        registered = true;
                        let mut b = vec![];
                        array(&mut b, b"fixture", false);
                        server.send(connection, 2, [0; 2], b).unwrap()
                    }
                    XsmpRequest::Set(_) if saved => server.close(connection),
                    XsmpRequest::Set(values) => {
                        assert!(values.iter().any(|(name, _)| name == "RestartCommand"));
                        published = true;
                        server
                            .send(connection, 3, [0; 2], vec![1, 0, 0, 0, 0, 0, 0, 0])
                            .unwrap()
                    }
                    XsmpRequest::PhaseTwo => server.send(connection, 17, [0; 2], vec![]).unwrap(),
                    XsmpRequest::Done(true) => {
                        saved = true;
                        server.send(connection, 18, [0; 2], vec![]).unwrap();
                        server
                            .send(connection, 3, [0; 2], vec![2, 1, 2, 0, 0, 0, 0, 0])
                            .unwrap()
                    }
                    XsmpRequest::Interact(1) => server.send(connection, 6, [0; 2], vec![]).unwrap(),
                    XsmpRequest::InteractDone(true) => {
                        server.send(connection, 10, [0; 2], vec![]).unwrap()
                    }
                    _ => panic!("unexpected client request {request:?}"),
                }
            }
        },
    );
    assert!(published && saved && stale && registered);
    assert!(Endpoint::local("tcp/host:42", f.root.clone()).is_err());
}

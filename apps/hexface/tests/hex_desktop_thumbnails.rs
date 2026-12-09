//! Module: hexface.tests.hex_desktop_thumbnails
//! Purpose: Observe exact Thumbnailer1/Cache1 signatures, generations and cache fallback.
//! Created: 2026-12-09
use hexface::{
    desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection},
    hex_desktop::{
        icon_metadata::{self as metadata, Stamp},
        thumbnails::{Client, Input, PATH, SERVICE, cache_paths, md5},
    },
};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
struct Bus {
    root: PathBuf,
    address: String,
    process: Child,
}
impl Bus {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-desktop-thumbs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let conf = root.join("bus.conf");
        std::fs::write(&conf,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",root.display())).unwrap();
        let mut process = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", conf.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            root,
            address: address.trim().into(),
            process,
        }
    }
    fn client(&self) -> Client {
        Client::with_address(
            self.root.clone(),
            self.root.join("cache"),
            self.address.clone(),
        )
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn strings(v: &B) -> Vec<String> {
    match v {
        B::Array {
            element_signature,
            values,
        } => {
            assert_eq!(element_signature, "s");
            values
                .iter()
                .map(|v| match v {
                    B::String(s) => s.clone(),
                    _ => panic!("wrong string type"),
                })
                .collect()
        }
        _ => panic!("wrong array"),
    }
}
fn array(v: Vec<String>) -> B {
    B::Array {
        element_signature: "s".into(),
        values: v.into_iter().map(B::String).collect(),
    }
}
struct Peer {
    state: Arc<Mutex<serde_json::Value>>,
    signals: mpsc::Sender<(String, u32, Vec<String>, bool)>,
    stop: Arc<AtomicBool>,
    reuse: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Peer {
    fn new(bus: &Bus) -> Self {
        let mut connection = DesktopBusConnection::connect_address(&bus.address).unwrap();
        assert_eq!(connection.request_name(SERVICE, 4).unwrap(), 1);
        assert_eq!(
            connection
                .request_name("org.freedesktop.thumbnails.Cache1", 4)
                .unwrap(),
            1
        );
        let state = Arc::new(Mutex::new(
            serde_json::json!({"queues":[],"dequeued":[],"deleted":[],"negotiated":[],"owner":connection.unique_name()}),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let reuse = Arc::new(AtomicBool::new(false));
        let (signals, rx) = mpsc::channel::<(String, u32, Vec<String>, bool)>();
        let (s, ending, reuse_handles) = (state.clone(), stop.clone(), reuse.clone());
        let thread = std::thread::spawn(move || {
            let mut next = 0;
            while !ending.load(Ordering::SeqCst) {
                while let Ok((kind, handle, uris, wrong)) = rx.try_recv() {
                    let body = match kind.as_str() {
                        "Finished" => vec![B::U32(handle)],
                        "Error" => vec![
                            B::U32(handle),
                            array(uris),
                            B::I32(1),
                            B::String("fixture decode error".into()),
                        ],
                        _ => vec![B::U32(handle), array(uris)],
                    };
                    connection
                        .signal(
                            if wrong { "/wrong/path" } else { PATH },
                            SERVICE,
                            &kind,
                            body,
                        )
                        .unwrap();
                }
                let Some(m) = connection.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                let member = m.member.as_deref().unwrap();
                let result = match (member, m.path.as_deref(), m.interface.as_deref()) {
                    ("GetSupported", Some(PATH), Some(SERVICE)) => {
                        assert!(m.body.is_empty());
                        vec![array(vec!["file".into()]), array(vec!["image/png".into()])]
                    }
                    ("GetFlavors", Some(PATH), Some(SERVICE)) => {
                        vec![array(vec!["normal".into(), "large".into()])]
                    }
                    ("GetSchedulers", Some(PATH), Some(SERVICE)) => {
                        vec![array(vec!["default".into()])]
                    }
                    ("Queue", Some(PATH), Some(SERVICE)) => {
                        let [
                            uris,
                            mimes,
                            B::String(flavor),
                            B::String(scheduler),
                            B::U32(old),
                        ] = m.body.as_slice()
                        else {
                            panic!("Queue signature")
                        };
                        let uris = strings(uris);
                        let mimes = strings(mimes);
                        assert_eq!(uris.len(), mimes.len());
                        assert!(uris.len() <= 32);
                        assert!(mimes.iter().all(|m| m == "image/png"));
                        assert_eq!(flavor, "large");
                        assert_eq!(scheduler, "default");
                        assert_eq!(*old, 0);
                        next += 1;
                        let handle = if reuse_handles.load(Ordering::SeqCst) {
                            1
                        } else {
                            next
                        };
                        s.lock().unwrap()["queues"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!({"handle":handle,"uris":uris}));
                        vec![B::U32(handle)]
                    }
                    ("Dequeue", Some(PATH), Some(SERVICE)) => {
                        let [B::U32(h)] = m.body.as_slice() else {
                            panic!("Dequeue signature")
                        };
                        s.lock().unwrap()["dequeued"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!(h));
                        vec![]
                    }
                    (
                        "Delete",
                        Some("/org/freedesktop/thumbnails/Cache1"),
                        Some("org.freedesktop.thumbnails.Cache1"),
                    ) => {
                        let [uris] = m.body.as_slice() else {
                            panic!("Delete signature")
                        };
                        for u in strings(uris) {
                            s.lock().unwrap()["deleted"]
                                .as_array_mut()
                                .unwrap()
                                .push(serde_json::json!(u));
                        }
                        vec![]
                    }
                    _ => panic!("Unexpected thumbnail call {member}"),
                };
                if member.starts_with("Get") {
                    s.lock().unwrap()["negotiated"]
                        .as_array_mut()
                        .unwrap()
                        .push(serde_json::json!(member));
                }
                connection.reply(&m, result).unwrap();
            }
        });
        Self {
            state,
            signals,
            stop,
            reuse,
            thread: Some(thread),
        }
    }
    fn emit(&self, kind: &str, h: u32, uris: Vec<String>, wrong: bool) {
        self.signals.send((kind.into(), h, uris, wrong)).unwrap();
    }
    fn handles(&self) -> Vec<u32> {
        self.state.lock().unwrap()["queues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|q| q["handle"].as_u64().unwrap() as u32)
            .collect()
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
fn png(path: &Path, color: [u8; 3]) {
    use hexface::{
        color::RgbProfile,
        geometry::PixelDimensions,
        png::{PngEncodeOptions, encode_png_rgba},
        surface::RgbaPixel,
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        encode_png_rgba(
            PixelDimensions::new(2, 2).unwrap(),
            &[RgbaPixel::new(color[0], color[1], color[2], 255); 4],
            RgbProfile::Srgb,
            PngEncodeOptions::default(),
        )
        .unwrap()
        .into_bytes(),
    )
    .unwrap();
}
fn input(bus: &Bus, name: &str) -> Input {
    let p = bus.root.join(name);
    png(&p, [80, 90, 100]);
    Input {
        uri: hexface::hex_desktop::policy::file_uri(&p).unwrap(),
        path: p.clone(),
        mime: "image/png".into(),
        stamp: Stamp::at(&p).unwrap(),
        target: std::fs::metadata(&p).ok().map(|m| Stamp::of(&m)),
    }
}
fn item(bus: &Bus, i: &Input) -> metadata::Item {
    metadata::observe(
        &i.path,
        &hexface::uri_launcher::DesktopDirectories {
            config: vec![],
            data: vec![],
            desktops: vec![],
        },
        &[],
        &BTreeSet::new(),
        false,
    )
    .unwrap_or_else(|e| panic!("{}: {e}", bus.root.display()))
}
fn pump(client: &mut Client, inputs: &[Input], mut ready: impl FnMut(&Client) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(7);
    loop {
        client.update(inputs.to_vec(), || true).unwrap();
        if ready(client) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "thumbnail state: {}",
            client.status()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}
#[test]
fn thumbnail_md5_and_current_legacy_paths_match_fixed_standard_vectors() {
    assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    let paths = cache_paths(Path::new("/home/u"), Path::new("/cache"), "large", "abc").unwrap();
    assert_eq!(
        paths[0],
        Path::new("/cache/thumbnails/large/900150983cd24fb0d6963f7d28e17f72.png")
    );
    assert_eq!(
        paths[1],
        Path::new("/home/u/.thumbnails/large/900150983cd24fb0d6963f7d28e17f72.png")
    );
    assert!(cache_paths(Path::new("/home/u"), Path::new("/cache"), "../bad", "x").is_err());
}
#[test]
fn negotiated_batches_reject_wrong_handles_paths_and_uris_decode_legacy_and_delete_removed_work() {
    let bus = Bus::new();
    let peer = Peer::new(&bus);
    let mut client = bus.client();
    let inputs = (0..35)
        .map(|n| input(&bus, &format!("image{n}.png")))
        .collect::<Vec<_>>();
    pump(&mut client, &inputs, |_| peer.handles().len() == 2);
    assert_eq!(
        peer.state.lock().unwrap()["negotiated"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let h = peer.handles()[0];
    let first_uri = peer.state.lock().unwrap()["queues"][0]["uris"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let i = inputs.iter().find(|i| i.uri == first_uri).unwrap();
    let paths = cache_paths(&bus.root, &bus.root.join("cache"), "large", &i.uri).unwrap();
    png(&paths[1], [160, 30, 40]);
    peer.emit("Ready", h + 100, vec![i.uri.clone()], false);
    peer.emit("Ready", h, vec!["file:///foreign".into()], false);
    peer.emit("Ready", h, vec![i.uri.clone()], true);
    client.update(inputs.clone(), || true).unwrap();
    assert_eq!(client.status()["ready"], 0);
    peer.emit("Ready", h, vec![i.uri.clone()], false);
    pump(&mut client, &inputs, |c| c.status()["ready"] == 1);
    let mut record = item(&bus, i);
    client.apply(&mut record);
    assert_eq!(
        record.custom.unwrap().surface().pixel(0, 0).unwrap().red,
        160
    );
    std::fs::write(&paths[1], b"bad PNG").unwrap();
    client.update(inputs.clone(), || true).unwrap();
    let mut record = item(&bus, i);
    client.apply(&mut record);
    assert!(record.custom.is_none());
    let remaining = inputs
        .iter()
        .filter(|p| p.uri != i.uri)
        .cloned()
        .collect::<Vec<_>>();
    std::fs::remove_file(&i.path).unwrap();
    pump(&mut client, &remaining, |_| {
        peer.state.lock().unwrap()["deleted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u == &i.uri)
    });
    assert!(
        !peer.state.lock().unwrap()["dequeued"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(client);
    drop(peer);
}
#[test]
fn replaced_owners_and_source_revisions_cannot_reuse_retired_thumbnail_receipts() {
    let bus = Bus::new();
    let old = Peer::new(&bus);
    let mut client = bus.client();
    let mut i = input(&bus, "file.png");
    pump(&mut client, &[i.clone()], |_| !old.handles().is_empty());
    let retired = old.handles()[0];
    png(&i.path, [20, 30, 180]);
    i.stamp = Stamp::at(&i.path).unwrap();
    i.target = std::fs::metadata(&i.path).ok().map(|m| Stamp::of(&m));
    client.update(vec![i.clone()], || true).unwrap();
    old.emit("Ready", retired, vec![i.uri.clone()], false);
    pump(&mut client, &[i.clone()], |_| old.handles().len() == 2);
    assert_eq!(client.status()["ready"], 0);
    drop(old);
    client.update(vec![i.clone()], || true).unwrap();
    let replacement = Peer::new(&bus);
    pump(&mut client, &[i.clone()], |_| {
        !replacement.handles().is_empty()
    });
    let h = replacement.handles()[0];
    let path = cache_paths(&bus.root, &bus.root.join("cache"), "large", &i.uri).unwrap()[0].clone();
    png(&path, [20, 40, 180]);
    replacement.emit("Ready", h, vec![i.uri.clone()], false);
    pump(&mut client, &[i.clone()], |c| c.status()["ready"] == 1);
    replacement.reuse.store(true, Ordering::SeqCst);
    png(&i.path, [20, 180, 30]);
    i.stamp = Stamp::at(&i.path).unwrap();
    i.target = std::fs::metadata(&i.path).ok().map(|m| Stamp::of(&m));
    pump(&mut client, &[i.clone()], |c| {
        c.status()["error"]
            .as_str()
            .is_some_and(|s| s.contains("reused"))
    });
    assert_eq!(client.status()["ready"], 0);
    drop(client);
    drop(replacement);
}
#[test]
fn missing_service_and_cancelled_work_keep_the_ordinary_icon_fallback() {
    let bus = Bus::new();
    let mut client = bus.client();
    let i = input(&bus, "file.png");
    client.update(vec![i.clone()], || true).unwrap();
    assert!(client.status()["error"].is_string());
    let mut record = item(&bus, &i);
    client.apply(&mut record);
    assert!(record.custom.is_none());
    let peer = Peer::new(&bus);
    pump(&mut client, &[i.clone()], |_| !peer.handles().is_empty());
    client.update(vec![i], || false).unwrap();
    assert_eq!(client.status()["pending_handles"], 0);
    assert!(
        !peer.state.lock().unwrap()["dequeued"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(client);
    drop(peer);
}

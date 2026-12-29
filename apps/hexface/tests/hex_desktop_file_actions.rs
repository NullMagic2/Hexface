//! Independent frozen service clients, MIME/launcher receipts and no-execution fixtures.
use hexface::{
    desktop_bus::{BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection},
    hex_desktop::{
        file_actions::{
            self as actions, Operation, Request, Target,
            policy::{self, Classification as C},
        },
        icon_metadata::Stamp,
        policy::file_uri,
    },
    uri_launcher::DesktopDirectories,
};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-actions-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn target(&self, name: &str, bytes: &[u8]) -> Target {
        let p = self.0.join(name);
        fs::write(&p, bytes).unwrap();
        target(&p)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn target(p: &Path) -> Target {
    let m = fs::metadata(p).unwrap();
    Target {
        id: 1,
        uri: file_uri(p).unwrap(),
        path: Some(p.into()),
        stamp: Stamp::at(p),
        target: Some(Stamp::of(&m)),
        directory: m.is_dir(),
    }
}
fn mime_dirs(f: &Fixture) -> DesktopDirectories {
    let data = f.0.join("mime-data");
    fs::create_dir_all(data.join("mime")).unwrap();
    fs::write(data.join("mime/globs2"),"100:application/x-desktop:*.desktop\n100:application/x-desktop:*.directory\n100:application/x-shellscript:*.sh\n100:text/plain:*.txt\n100:application/x-special-script:*.special\n").unwrap();
    fs::write(
        data.join("mime/subclasses"),
        "application/x-special-script application/x-shellscript\n",
    )
    .unwrap();
    DesktopDirectories {
        config: vec![],
        data: vec![data],
        desktops: vec![],
    }
}
#[test]
fn classification_uses_effective_execute_and_mime_authority_with_literal_launcher_paths() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let dirs = mime_dirs(&f);
    let desktop = f.0.join("Desktop");
    let t=f.target("untrusted.desktop",format!("[Desktop Entry]\nType=Application\nName=Not executed\nExec=/usr/bin/touch /tmp/never\nPath={}\\sworking\n",f.0.display()).as_bytes());
    assert_eq!(
        policy::classify(&t, &dirs, &desktop).unwrap(),
        C::Desktop {
            working_directory: format!("{} working", f.0.display())
        }
    );
    let script = f.target("script.sh", b"#!/bin/sh\nexit 0\n");
    assert!(matches!(
        policy::classify(&script, &dirs, &desktop).unwrap(),
        C::Mime(_)
    ));
    fs::set_permissions(
        script.path.as_ref().unwrap(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let script = target(script.path.as_ref().unwrap());
    assert_eq!(
        policy::classify(&script, &dirs, &desktop).unwrap(),
        C::Executable
    );
    let plain = f.target("literal.txt", b"ordinary text");
    fs::set_permissions(
        plain.path.as_ref().unwrap(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let plain = target(plain.path.as_ref().unwrap());
    assert_eq!(
        policy::classify(&plain, &dirs, &desktop).unwrap(),
        C::Mime("text/plain".into())
    );
    let special = f.target("alias.special", b"script");
    fs::set_permissions(
        special.path.as_ref().unwrap(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert_eq!(
        policy::classify(&target(special.path.as_ref().unwrap()), &dirs, &desktop).unwrap(),
        C::Executable
    );
    let directory = f.target("menu.directory", b"[Desktop Entry]\nType=Directory\n");
    assert!(matches!(
        policy::classify(&directory, &dirs, &desktop).unwrap(),
        C::Mime(_)
    ));
    fs::write(t.path.as_ref().unwrap(), b"changed").unwrap();
    assert!(policy::classify(&t, &dirs, &desktop).is_err());
}
#[test]
fn desktop_path_decoding_refuses_ambiguous_or_malformed_working_directories() {
    let desktop = Path::new("/literal Desktop");
    assert_eq!(
        policy::desktop_working_directory(
            b"[Desktop Entry]\nType=Link\nURL=https://example.invalid/\n",
            desktop
        )
        .unwrap(),
        "/literal Desktop"
    );
    assert_eq!(
        policy::desktop_working_directory(b"[Desktop Entry]\nPath=\n", desktop).unwrap(),
        "/literal Desktop"
    );
    for bytes in [
        b"[Desktop Entry]\nPath=relative\n".as_slice(),
        b"[Desktop Entry]\nPath=/a\nPath=/b\n",
        b"[Desktop Entry]\n[Desktop Entry]\n",
        b"[Desktop Entry]\nPath=/a\\q\n",
        b"[Desktop Entry]\nPath=/a\\ncommand\n",
        b"[Desktop Entry]\nPath=/a\0b\n",
    ] {
        assert!(policy::desktop_working_directory(bytes, desktop).is_err());
    }
}
fn s(v: &str) -> B {
    B::String(v.into())
}
fn array(v: &[&str]) -> B {
    B::Array {
        element_signature: "s".into(),
        values: v.iter().map(|v| s(v)).collect(),
    }
}
#[test]
fn frozen_wire_signatures_distinguish_fdo_xfce_trash_and_selected_thunar_calls() {
    let f = Fixture::new();
    let a = f.target("a '$.txt", b"a");
    let b = f.target("b.txt", b"b");
    let uri = a.uri.as_str();
    let startup = "_TIME77";
    let display = ":private";
    let cases = [
        (
            Operation::Reveal,
            "DisplayFolderAndSelect",
            vec![
                s(&file_uri(&f.0).unwrap()),
                s("a '$.txt"),
                s(display),
                s(startup),
            ],
        ),
        (
            Operation::Properties,
            "DisplayFileProperties",
            vec![s(uri), s(display), s(startup)],
        ),
        (
            Operation::OpenWith {
                open: true,
                preselect_default: false,
            },
            "DisplayApplicationChooserDialog",
            vec![
                s(uri),
                B::Bool(true),
                B::Bool(false),
                s(display),
                s(startup),
            ],
        ),
        (
            Operation::Rename,
            "RenameFile",
            vec![s(uri), s(display), s(startup)],
        ),
        (
            Operation::Trash,
            "MoveToTrash",
            vec![array(&[uri]), s(display), s(startup)],
        ),
        (
            Operation::Delete,
            "UnlinkFiles",
            vec![s(""), array(&[uri]), s(display), s(startup)],
        ),
    ];
    for (op, method, body) in cases {
        let wire = policy::wire(&op, &[a.clone()], display, 77, false, &[])
            .unwrap()
            .remove(0);
        assert_eq!(wire.member, method);
        assert_eq!(wire.body, body);
        assert_eq!(wire.path, "/org/xfce/FileManager");
        assert_eq!(
            wire.interface,
            if method == "MoveToTrash" {
                "org.xfce.Trash"
            } else {
                "org.xfce.FileManager"
            }
        );
    }
    for (op, method) in [
        (Operation::Reveal, "ShowItems"),
        (Operation::Properties, "ShowItemProperties"),
    ] {
        let wire = policy::wire(&op, &[a.clone(), b.clone()], display, 77, true, &[])
            .unwrap()
            .remove(0);
        assert_eq!(wire.member, method);
        assert_eq!(wire.service, policy::FDO);
        assert_eq!(wire.path, policy::FDO_PATH);
        assert_eq!(wire.body, vec![array(&[&a.uri, &b.uri]), s(startup)]);
    }
    let wire = policy::wire(&Operation::BulkRename, &[a, b], display, 77, false, &[])
        .unwrap()
        .remove(0);
    assert_eq!(wire.interface, "org.xfce.Thunar");
    assert_eq!(
        wire.body,
        vec![
            s(f.0.to_str().unwrap()),
            array(&["a '$.txt", "b.txt"]),
            B::Bool(false),
            s(display),
            s(startup)
        ]
    );
    let query = policy::wire(&Operation::QueryTrash, &[], display, 77, false, &[])
        .unwrap()
        .remove(0);
    assert_eq!(query.member, "QueryTrash");
    assert!(query.boolean_reply);
    assert!(query.body.is_empty());
    for (op, member, body) in [
        (
            Operation::EmptyTrash,
            "EmptyTrash",
            vec![s(display), s(startup)],
        ),
        (
            Operation::Preferences,
            "DisplayPreferencesDialog",
            vec![s(display), s(startup)],
        ),
        (
            Operation::CreateFile {
                parent: f.0.clone(),
                content_type: "text/plain".into(),
            },
            "CreateFile",
            vec![
                s(&file_uri(&f.0).unwrap()),
                s("text/plain"),
                s(display),
                s(startup),
            ],
        ),
        (
            Operation::CreateFromTemplate {
                parent: f.0.clone(),
                template: f.0.join("template"),
            },
            "CreateFileFromTemplate",
            vec![
                s(&file_uri(&f.0).unwrap()),
                s(&file_uri(&f.0.join("template")).unwrap()),
                s(display),
                s(startup),
            ],
        ),
    ] {
        let wire = policy::wire(&op, &[], display, 77, false, &[])
            .unwrap()
            .remove(0);
        assert_eq!(wire.member, member);
        assert_eq!(wire.body, body);
    }
}
struct Bus {
    _fixture: Fixture,
    daemon: Child,
    address: String,
}
impl Bus {
    fn new() -> Self {
        let f = Fixture::new();
        let config = f.0.join("bus.conf");
        fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",f.0.display())).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg("--nofork")
            .arg("--print-address=1")
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            _fixture: f,
            daemon,
            address: address.trim().into(),
        }
    }
    fn connect(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}
struct Service {
    owner: String,
    calls: Arc<Mutex<Vec<BusMessage>>>,
    mode: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Service {
    fn new(bus: &Bus, name: &str) -> Self {
        let mut conn = bus.connect();
        assert_eq!(conn.request_name(name, 4).unwrap(), 1);
        let owner = conn.unique_name().into();
        let calls = Arc::new(Mutex::new(vec![]));
        let mode = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (recorded, reply_mode, ending) = (calls.clone(), mode.clone(), stop.clone());
        let service_name = name.to_owned();
        let thread = thread::spawn(move || {
            while !ending.load(Ordering::SeqCst) {
                let Some(m) = conn.receive(Duration::from_millis(5)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                assert_eq!(m.destination.as_deref(), Some(conn.unique_name()));
                recorded.lock().unwrap().push(m.clone());
                match reply_mode.load(Ordering::SeqCst) {
                    1 => {
                        conn.reply_error(&m, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                            .unwrap();
                    }
                    2 => {
                        conn.reply_error(&m, "org.freedesktop.DBus.Error.AccessDenied", vec![])
                            .unwrap();
                    }
                    3 => {}
                    4 => {
                        conn.reply(&m, vec![s("malformed")]).unwrap();
                    }
                    5 => {
                        conn.call_timeout(
                            "org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "ReleaseName",
                            vec![s(&service_name)],
                            Duration::from_millis(500),
                        )
                        .unwrap();
                        conn.reply(&m, vec![]).unwrap();
                    }
                    _ => {
                        conn.reply(
                            &m,
                            if m.member.as_deref() == Some("QueryTrash") {
                                vec![B::Bool(reply_mode.load(Ordering::SeqCst) == 6)]
                            } else {
                                vec![]
                            },
                        )
                        .unwrap();
                    }
                }
            }
        });
        Self {
            owner,
            calls,
            mode,
            stop,
            thread: Some(thread),
        }
    }
    fn calls(&self) -> Vec<BusMessage> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
fn request(targets: Vec<Target>, owner: Option<String>) -> Request {
    Request {
        serial: 10,
        epoch: 0,
        expected_owner: owner,
        targets,
        display: ":fixture".into(),
        time: 77,
    }
}
#[test]
fn folder_fdo_precedence_and_definitive_unknown_method_fallback_are_single_issued_calls() {
    let bus = Bus::new();
    let f = Fixture::new();
    let fdo = Service::new(&bus, policy::FDO);
    let xfce = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    let req = request(
        vec![Target::directory(f.0.clone()).unwrap()],
        Some(xfce.owner.clone()),
    );
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 1);
    assert_eq!(fdo.calls()[0].member.as_deref(), Some("ShowFolders"));
    assert!(xfce.calls().is_empty());
    assert_eq!(
        fdo.calls()[0].body,
        vec![array(&[&file_uri(&f.0).unwrap()]), s("_TIME77")]
    );
    let child = f.0.join("second");
    fs::create_dir(&child).unwrap();
    let grouped = request(
        vec![
            Target::directory(f.0.clone()).unwrap(),
            Target::directory(child).unwrap(),
        ],
        Some(xfce.owner.clone()),
    );
    let grouped_out = actions::execute(&mut conn, &grouped, || true);
    assert!(grouped_out.error.is_none());
    assert_eq!(grouped_out.accepted, 2);
    assert_eq!(fdo.calls().len(), 2);
    assert_eq!(
        fdo.calls()[1].body[0],
        array(&[&grouped.targets[0].uri, &grouped.targets[1].uri])
    );
    // Capture the modified parent before subsequent single-folder checks.
    let req = request(
        vec![Target::directory(f.0.clone()).unwrap()],
        Some(xfce.owner.clone()),
    );
    fdo.mode.store(1, Ordering::SeqCst);
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(xfce.calls().len(), 1);
    assert_eq!(xfce.calls()[0].member.as_deref(), Some("DisplayFolder"));
    for mode in [2, 3, 4] {
        fdo.mode.store(mode, Ordering::SeqCst);
        let begin = Instant::now();
        let out = actions::execute(&mut conn, &req, || true);
        assert!(out.error.is_some());
        assert!(out.uncertain);
        assert_eq!(out.accepted, 0);
        assert_eq!(xfce.calls().len(), 1);
        assert!(begin.elapsed() < Duration::from_secs(2));
    }
}
#[test]
fn executable_launcher_and_mime_dispatch_preserve_context_without_running_launcher_commands() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    let marker = f.0.join("not-executed");
    let cwd = f.0.join("working dir");
    fs::create_dir(&cwd).unwrap();
    let launcher=f.target("untrusted.desktop",format!("[Desktop Entry]\nType=Application\nName=Never execute this label\nExec=/usr/bin/touch {}\nPath={}\n",marker.display(),cwd.display()).as_bytes());
    let plain = f.target("literal ' $(nothing).txt", b"literal text");
    let req = request(
        vec![launcher.clone(), plain.clone()],
        Some(backend.owner.clone()),
    );
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 2);
    assert!(!marker.exists());
    let calls = backend.calls();
    assert_eq!(calls[0].member.as_deref(), Some("Execute"));
    assert_eq!(
        calls[0].body,
        vec![
            s(cwd.to_str().unwrap()),
            s(&launcher.uri),
            array(&[]),
            s(":fixture"),
            s("_TIME77")
        ]
    );
    assert_eq!(calls[1].member.as_deref(), Some("LaunchFiles"));
    assert_eq!(
        calls[1].body,
        vec![
            s(f.0.to_str().unwrap()),
            array(&[&plain.uri]),
            s(":fixture"),
            s("_TIME77")
        ]
    );
    fs::write(launcher.path.as_ref().unwrap(), b"changed launcher").unwrap();
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_some());
    assert_eq!(backend.calls().len(), 2);
}
#[test]
fn selected_clients_keep_trash_boolean_and_fdo_properties_precedence_and_open_with_flags() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let a = f.target("a.txt", b"a");
    let b = f.target("b.txt", b"b");
    let req = request(vec![a.clone()], Some(backend.owner.clone()));
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![], Some(backend.owner.clone())),
        &Operation::QueryTrash,
        None,
        || true,
    );
    assert!(out.error.is_none());
    assert_eq!(out.trash_full, Some(false));
    assert_eq!(
        backend.calls()[0].interface.as_deref(),
        Some("org.xfce.Trash")
    );
    for op in [
        Operation::Properties,
        Operation::Reveal,
        Operation::OpenWith {
            open: true,
            preselect_default: false,
        },
        Operation::Rename,
        Operation::Trash,
        Operation::Delete,
        Operation::BulkRename,
    ] {
        let out = actions::execute_operation(&mut conn, &req, &op, None, || true);
        assert!(out.error.is_none(), "op={op:?} {:?}", out.error);
    }
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a, b], Some(backend.owner.clone())),
        &Operation::Properties,
        None,
        || true,
    );
    assert!(out.error.is_none());
    assert_eq!(
        fdo.calls().last().unwrap().member.as_deref(),
        Some("ShowItemProperties")
    );
    let chooser = backend
        .calls()
        .into_iter()
        .find(|c| c.member.as_deref() == Some("DisplayApplicationChooserDialog"))
        .unwrap();
    assert_eq!(&chooser.body[1..3], &[B::Bool(true), B::Bool(false)]);
    backend.mode.store(4, Ordering::SeqCst);
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![], Some(backend.owner.clone())),
        &Operation::QueryTrash,
        None,
        || true,
    );
    assert!(out.error.is_some());
    assert!(out.uncertain);
    assert_eq!(out.trash_full, None);
}
#[test]
fn stale_fdo_owner_generation_and_file_receipts_never_dispatch_or_retry() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let previous = fdo.owner.clone();
    drop(fdo);
    let replacement = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let req = request(
        vec![Target::directory(f.0.clone()).unwrap()],
        Some(backend.owner.clone()),
    );
    let out =
        actions::execute_operation(&mut conn, &req, &Operation::Open, Some(&previous), || true);
    assert!(out.error.is_some());
    assert!(!out.uncertain);
    assert!(backend.calls().is_empty());
    assert!(replacement.calls().is_empty());
    let out = actions::execute(&mut conn, &req, || false);
    assert!(out.error.is_some());
    assert!(replacement.calls().is_empty());
    let file = f.target("stale.txt", b"old");
    let req = request(vec![file.clone()], Some(backend.owner.clone()));
    fs::write(file.path.unwrap(), b"new").unwrap();
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_some());
    assert!(backend.calls().is_empty());
}

#[test]
fn fdo_only_service_properties_and_folder_activation_remain_available_without_xfce_owner() {
    let bus = Bus::new();
    let f = Fixture::new();
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let file = f.target("single.txt", b"data");
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![file], None),
        &Operation::Properties,
        Some(&fdo.owner),
        || true,
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 1);
    assert_eq!(fdo.calls()[0].member.as_deref(), Some("ShowItemProperties"));
    let out = actions::execute(
        &mut conn,
        &request(vec![Target::directory(f.0.clone()).unwrap()], None),
        || true,
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 1);
    assert_eq!(fdo.calls()[1].member.as_deref(), Some("ShowFolders"));
    let worker =
        actions::Worker::with_address(f.0.join("missing-accels"), Some(bus.address.clone()));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !worker.status().fdo_available() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!worker.status().xfce_available());
    assert!(worker.status().available());
    worker
        .submit_operation(request(vec![], None), Operation::QueryTrash)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(outcome) = worker.poll().pop() {
            assert!(outcome.error.is_some());
            assert!(!outcome.uncertain);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn owner_loss_after_admission_reports_uncertainty_and_never_falls_back() {
    let bus = Bus::new();
    let f = Fixture::new();
    let fdo = Service::new(&bus, policy::FDO);
    let xfce = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    fdo.mode.store(5, Ordering::SeqCst);
    let req = request(
        vec![Target::directory(f.0.clone()).unwrap()],
        Some(xfce.owner.clone()),
    );
    let out = actions::execute(&mut conn, &req, || true);
    assert!(out.error.is_some());
    assert!(out.uncertain);
    assert_eq!(out.accepted, 0);
    assert_eq!(fdo.calls().len(), 1);
    assert!(xfce.calls().is_empty());
}

#[test]
fn directory_receipts_allow_contents_churn_but_reject_identity_mode_and_link_changes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new();
    let directory = f.0.join("directory");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let literal = Target::directory(directory.clone()).unwrap();
    let link = f.0.join("link");
    symlink(&directory, &link).unwrap();
    let linked = target(&link);
    fs::write(directory.join("status.json"), b"new state").unwrap();
    fs::create_dir(directory.join("cache")).unwrap();
    fs::remove_file(directory.join("status.json")).unwrap();
    literal.current().unwrap();
    linked.current().unwrap();
    // Directory permissions are part of authority, even when the inode survives.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(literal.current().is_err());
    assert!(linked.current().is_err());
    let literal = Target::directory(directory.clone()).unwrap();
    let linked = target(&link);
    // Keep the original inode alive so a replacement cannot reuse it.
    fs::rename(&directory, f.0.join("retired-directory")).unwrap();
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(literal.current().is_err());
    assert!(linked.current().is_err());
    let linked = target(&link);
    fs::rename(&link, f.0.join("retired-link")).unwrap();
    symlink(&directory, &link).unwrap();
    assert!(linked.current().is_err());
    let file = f.target("ordinary.txt", b"old");
    fs::write(file.path.as_ref().unwrap(), b"new").unwrap();
    assert!(file.current().is_err());
}
#[test]
fn chooser_preselect_default_flags_refusals_and_owner_loss_never_retry_or_switch_services() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let a = f.target("a.txt", b"a");
    let b = f.target("b.txt", b"b");
    // The preselected "Set Default Application" chooser carries both source flags.
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a.clone()], Some(backend.owner.clone())),
        &Operation::OpenWith {
            open: true,
            preselect_default: true,
        },
        None,
        || true,
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 1);
    let chooser_calls = backend.calls();
    let chooser = chooser_calls.last().unwrap();
    assert_eq!(
        chooser.member.as_deref(),
        Some("DisplayApplicationChooserDialog")
    );
    assert_eq!(chooser.interface.as_deref(), Some("org.xfce.FileManager"));
    assert_eq!(chooser.body[0], B::String(a.uri.clone()));
    assert_eq!(&chooser.body[1..3], &[B::Bool(true), B::Bool(true)]);
    assert_eq!(chooser.body[3], B::String(":fixture".into()));
    assert_eq!(chooser.body[4], B::String("_TIME77".into()));
    // A mixed selection has no single chooser target and is refused before dispatch.
    let before = backend.calls().len();
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a.clone(), b], Some(backend.owner.clone())),
        &Operation::OpenWith {
            open: true,
            preselect_default: false,
        },
        None,
        || true,
    );
    assert!(out.error.is_some());
    assert!(!out.uncertain);
    assert_eq!(backend.calls().len(), before);
    // A refused or cancelled chooser is reported once and never retried or delegated.
    backend.mode.store(2, Ordering::SeqCst);
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a.clone()], Some(backend.owner.clone())),
        &Operation::OpenWith {
            open: true,
            preselect_default: true,
        },
        None,
        || true,
    );
    assert!(out.error.is_some());
    assert_eq!(out.accepted, 0);
    assert_eq!(backend.calls().len(), before + 1);
    assert!(fdo.calls().is_empty());
    // Owner loss during the chooser stays uncertain and never falls back.
    backend.mode.store(5, Ordering::SeqCst);
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a], None),
        &Operation::OpenWith {
            open: true,
            preselect_default: true,
        },
        None,
        || true,
    );
    assert!(out.error.is_some());
    assert!(out.uncertain);
    assert_eq!(out.accepted, 0);
    assert_eq!(backend.calls().len(), before + 2);
    assert!(fdo.calls().is_empty());
}

#[test]
fn chooser_and_legacy_properties_ignore_an_unrelated_replaced_fdo_owner() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let a = f.target("no-association.unknown", b"data");
    for operation in [
        Operation::OpenWith {
            open: true,
            preselect_default: false,
        },
        Operation::OpenWith {
            open: true,
            preselect_default: true,
        },
        Operation::Properties,
    ] {
        let out = actions::execute_operation(
            &mut conn,
            &request(vec![a.clone()], Some(backend.owner.clone())),
            &operation,
            Some(":retired.unrelated"),
            || true,
        );
        assert!(out.error.is_none(), "{operation:?}: {:?}", out.error);
        assert_eq!(out.accepted, 1);
    }
    assert_eq!(backend.calls().len(), 3);
    assert!(fdo.calls().is_empty());
}
#[test]
fn multiple_properties_pin_only_the_selected_fdo_service() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let a = f.target("a.txt", b"a");
    let b = f.target("b.bin", b"b");
    let req = request(vec![a, b], Some(":retired.unrelated".into()));
    let out = actions::execute_operation(
        &mut conn,
        &req,
        &Operation::Properties,
        Some(&fdo.owner),
        || true,
    );
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.accepted, 2);
    assert_eq!(fdo.calls().len(), 1);
    assert!(backend.calls().is_empty());
    let out = actions::execute_operation(
        &mut conn,
        &req,
        &Operation::Properties,
        Some(":retired.selected"),
        || true,
    );
    assert!(out.error.is_some());
    assert!(!out.uncertain);
    assert_eq!(fdo.calls().len(), 1);
    assert!(backend.calls().is_empty());
}
#[test]
fn successful_chooser_cancellation_and_denied_properties_preserve_defaults() {
    let bus = Bus::new();
    let f = Fixture::new();
    let backend = Service::new(&bus, actions::SERVICE);
    let fdo = Service::new(&bus, policy::FDO);
    let mut conn = bus.connect();
    let a = f.target("without-handler.unknown", b"a");
    let b = f.target("mixed.txt", b"b");
    let associations = f.0.join("mimeapps.list");
    let original=b"[Default Applications]\ntext/plain=keep.desktop;\napplication/x-unrelated=other.desktop;\n";
    fs::write(&associations, original).unwrap();
    // A delegated dialog may return void after cancellation. That acknowledges
    // the dialog request only and must not cause the desktop to write defaults.
    for preselect in [false, true] {
        let out = actions::execute_operation(
            &mut conn,
            &request(vec![a.clone()], Some(backend.owner.clone())),
            &Operation::OpenWith {
                open: true,
                preselect_default: preselect,
            },
            None,
            || true,
        );
        assert!(out.error.is_none());
        assert_eq!(fs::read(&associations).unwrap(), original);
    }
    fdo.mode.store(2, Ordering::SeqCst);
    let before = backend.calls().len();
    let out = actions::execute_operation(
        &mut conn,
        &request(vec![a, b], Some(backend.owner.clone())),
        &Operation::Properties,
        Some(&fdo.owner),
        || true,
    );
    assert!(out.error.is_some());
    assert_eq!(out.accepted, 0);
    assert_eq!(fdo.calls().len(), 1);
    assert_eq!(backend.calls().len(), before);
    assert_eq!(fs::read(&associations).unwrap(), original);
}

#[test]
fn transfer_results_distinguish_admission_rejection_uncertainty_and_never_retry() {
    use hexface::hex_desktop::{dnd::Action, transfers};
    let bus = Bus::new();
    let f = Fixture::new();
    let service = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    let a = f.target("a", b"original");
    std::fs::create_dir(f.0.join("destination")).unwrap();
    let p = transfers::Plan::new(
        vec![a.clone()],
        Target::directory(f.0.join("destination")).unwrap(),
        Action::Copy,
    )
    .unwrap();
    let w = p.wire(":fixture", 77).unwrap();
    for (i, (mode, state)) in [
        (0, "admitted"),
        (2, "rejected"),
        (4, "uncertain"),
        (3, "uncertain"),
    ]
    .into_iter()
    .enumerate()
    {
        service.mode.store(mode, Ordering::SeqCst);
        let r = transfers::dispatch(&mut conn, Some(&service.owner), &w, || p.current());
        assert_eq!(r.state, state, "{:?}", r.error);
        assert_eq!(service.calls().len(), i + 1);
        assert_eq!(
            std::fs::read(a.path.as_ref().unwrap()).unwrap(),
            b"original"
        );
    }
    let count = service.calls().len();
    let r = transfers::dispatch(&mut conn, Some(":retired"), &w, || Ok(()));
    assert_eq!(r.state, "rejected");
    assert_eq!(service.calls().len(), count);
    let r = transfers::dispatch(&mut conn, Some(&service.owner), &w, || {
        Err(std::io::Error::other("Clipboard owner changed"))
    });
    assert_eq!(r.state, "rejected");
    assert_eq!(service.calls().len(), count);
}
#[test]
fn transfer_owner_loss_after_return_is_explicit_uncertainty_without_fallback() {
    use hexface::hex_desktop::{dnd::Action, transfers};
    let bus = Bus::new();
    let f = Fixture::new();
    let service = Service::new(&bus, actions::SERVICE);
    service.mode.store(5, Ordering::SeqCst);
    let mut conn = bus.connect();
    let a = f.target("a", b"a");
    std::fs::create_dir(f.0.join("dest")).unwrap();
    let p = transfers::Plan::new(
        vec![a],
        Target::directory(f.0.join("dest")).unwrap(),
        Action::Move,
    )
    .unwrap();
    let r = transfers::dispatch(
        &mut conn,
        Some(&service.owner),
        &p.wire(":fixture", 77).unwrap(),
        || p.current(),
    );
    assert_eq!(r.state, "uncertain");
    assert_eq!(service.calls().len(), 1);
}
#[test]
fn deletion_actions_use_entry_receipts_and_do_not_fallback_from_trash_to_unlink() {
    let bus = Bus::new();
    let f = Fixture::new();
    let service = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    let a = f.target("a", b"original");
    for (index, op) in [Operation::Trash, Operation::Delete]
        .into_iter()
        .enumerate()
    {
        let req = request(vec![a.clone()], Some(service.owner.clone()));
        let r = actions::execute_operation(&mut conn, &req, &op, None, || true);
        assert!(r.error.is_none());
        assert_eq!(
            service.calls()[index].member.as_deref(),
            Some(if op == Operation::Trash {
                "MoveToTrash"
            } else {
                "UnlinkFiles"
            })
        );
        assert!(a.path.as_ref().unwrap().exists());
    }
    service.mode.store(2, Ordering::SeqCst);
    let r = actions::execute_operation(
        &mut conn,
        &request(vec![a.clone()], Some(service.owner.clone())),
        &Operation::Trash,
        None,
        || true,
    );
    assert!(r.error.is_some());
    assert_eq!(service.calls().len(), 3);
    assert_eq!(service.calls()[2].member.as_deref(), Some("MoveToTrash"));
    assert_eq!(
        std::fs::read(a.path.as_ref().unwrap()).unwrap(),
        b"original"
    );
    std::os::unix::fs::symlink("missing", f.0.join("broken")).unwrap();
    let t =
        hexface::hex_desktop::transfers::capture(&file_uri(&f.0.join("broken")).unwrap()).unwrap();
    service.mode.store(0, Ordering::SeqCst);
    let r = actions::execute_operation(
        &mut conn,
        &request(vec![t.clone()], Some(service.owner.clone())),
        &Operation::Delete,
        None,
        || true,
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(service.calls().len(), 4);
    std::fs::remove_file(t.path.as_ref().unwrap()).unwrap();
    std::fs::write(t.path.as_ref().unwrap(), b"replacement").unwrap();
    let r = actions::execute_operation(
        &mut conn,
        &request(vec![t], Some(service.owner.clone())),
        &Operation::Delete,
        None,
        || true,
    );
    assert!(r.error.is_some());
    assert_eq!(service.calls().len(), 4);
    assert_eq!(std::fs::read(f.0.join("broken")).unwrap(), b"replacement");
}

#[test]
fn empty_trash_requeries_fullness_and_pins_owner_without_irreversible_fallback() {
    let bus = Bus::new();
    let service = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    let req = request(vec![], Some(service.owner.clone()));
    let r = actions::execute_operation(&mut conn, &req, &Operation::EmptyTrash, None, || true);
    assert!(r.error.is_some());
    assert_eq!(service.calls().len(), 1);
    assert_eq!(service.calls()[0].member.as_deref(), Some("QueryTrash"));
    service.mode.store(6, Ordering::SeqCst);
    let r = actions::execute_operation(&mut conn, &req, &Operation::EmptyTrash, None, || true);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(service.calls().len(), 3);
    assert_eq!(service.calls()[2].member.as_deref(), Some("EmptyTrash"));
    let r = actions::execute_operation(
        &mut conn,
        &request(vec![], Some(":retired".into())),
        &Operation::EmptyTrash,
        None,
        || true,
    );
    assert!(r.error.is_some());
    assert_eq!(service.calls().len(), 4);
    assert_eq!(service.calls()[3].member.as_deref(), Some("QueryTrash"));
    service.mode.store(2, Ordering::SeqCst);
    let r = actions::execute_operation(&mut conn, &req, &Operation::EmptyTrash, None, || true);
    assert!(r.error.is_some());
    assert_eq!(service.calls().len(), 5);
    assert!(
        service.calls()[3..]
            .iter()
            .all(|c| c.member.as_deref() == Some("QueryTrash"))
    );
}

#[test]
fn trash_changed_is_an_empty_owner_qualified_invalidation_not_supplied_fullness() {
    use hexface::hex_desktop::special_places as sp;
    let mut message = BusMessage::new(K::Signal, vec![]);
    message.path = Some(actions::PATH.into());
    message.interface = Some("org.xfce.Trash".into());
    message.member = Some("TrashChanged".into());
    message.sender = Some(":owner".into());
    assert!(sp::trash_signal(&message, Some(":owner")));
    assert!(!sp::trash_signal(&message, None));
    for mode in 0..6 {
        let mut m = message.clone();
        match mode {
            0 => m.sender = Some(":old".into()),
            1 => m.path = Some("/wrong".into()),
            2 => m.interface = Some("org.xfce.FileManager".into()),
            3 => m.member = Some("changed".into()),
            4 => m.body = vec![B::Bool(false)],
            _ => m.kind = K::MethodReturn,
        };
        assert!(!sp::trash_signal(&m, Some(":owner")));
    }
}
#[test]
fn trash_watcher_observes_real_signals_and_owner_replacement_without_accepting_spoofers() {
    use hexface::hex_desktop::special_places as sp;
    let bus = Bus::new();
    let mut owner = bus.connect();
    assert_eq!(owner.request_name(actions::SERVICE, 4).unwrap(), 1);
    let mut watcher = sp::Watcher::connect(bus.connect()).unwrap();
    let _ = watcher.poll().unwrap();
    let signal = || {
        let mut m = BusMessage::new(K::Signal, vec![]);
        m.path = Some(actions::PATH.into());
        m.interface = Some("org.xfce.Trash".into());
        m.member = Some("TrashChanged".into());
        m
    };
    let mut stranger = bus.connect();
    stranger.send(signal()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(!watcher.poll().unwrap());
    owner.send(signal()).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !watcher.poll().unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    owner
        .call_timeout(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ReleaseName",
            vec![s(actions::SERVICE)],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(stranger.request_name(actions::SERVICE, 4).unwrap(), 1);
    let end = Instant::now() + Duration::from_secs(2);
    while !watcher.poll().unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = watcher.poll().unwrap();
    owner.send(signal()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(!watcher.poll().unwrap());
    stranger.send(signal()).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !watcher.poll().unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn trash_query_malformed_denied_and_retired_owner_never_claims_empty() {
    use hexface::hex_desktop::special_places as sp;
    let bus = Bus::new();
    let service = Service::new(&bus, actions::SERVICE);
    let mut conn = bus.connect();
    for mode in [2, 4, 5] {
        service.mode.store(mode, Ordering::SeqCst);
        assert!(sp::query(&mut conn).is_err(), "mode {mode}");
    }
    assert!(sp::query(&mut conn).unwrap().is_none());
    let previous = sp::items(
        Path::new("/"),
        sp::qualify(Ok(0), Ok(Some((":retired".into(), true)))),
    );
    let alone = sp::qualify(Ok(0), Ok(None));
    assert_eq!((alone.count, alone.full), (Some(0), Some(false)));
    assert!(alone.owner.is_none() && alone.error.is_none());
    let state = sp::qualify(Ok(0), Err(std::io::Error::other("denied")));
    assert!(state.count.is_none() && state.full.is_none() && state.owner.is_none());
    let mut current = sp::items(Path::new("/"), state);
    sp::retain_last_art(&previous, &mut current);
    let trash = current.iter().find(|i| i.trash.is_some()).unwrap();
    assert_eq!(trash.icons[0], "user-trash-full");
    assert!(trash.trash.as_ref().unwrap().owner.is_none());
    assert_eq!(trash.tooltip, "Trash state unavailable");
    assert!(trash.emblems.is_empty());
}

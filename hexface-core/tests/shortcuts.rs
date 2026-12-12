use hexface_core::{
    config::{XFCONF_SERVICE, XfconfChannel, XfconfValue as V},
    shortcuts::{capture::*, *},
};
use hextk::{accelerator::*, desktop_bus::DesktopBusConnection};
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

fn binding(key: &str, action: &str) -> Binding {
    Binding {
        accelerator: key.into(),
        action: action.into(),
        startup_notify: false,
    }
}
#[test]
fn provider_order_and_aliases() {
    for order in [[COMMANDS, WM], [WM, COMMANDS]] {
        let mut v = Properties::from([(
            "/providers".into(),
            V::Array(
                order
                    .into_iter()
                    .chain([COMMANDS])
                    .map(|s| V::String(s.into()))
                    .collect(),
            ),
        )]);
        assert_eq!(providers(&v).unwrap(), order);
        v.insert(
            "/commands/default/<Control>F9".into(),
            V::String("true".into()),
        );
        let mut snapshot = Snapshot::default();
        assert_eq!(snapshot.update(&v).unwrap().len(), 1);
        let first = snapshot.revision;
        v.insert(
            "/commands/default/<Primary>F9".into(),
            V::String("false".into()),
        );
        assert!(snapshot.update(&v).is_err());
        assert_eq!(snapshot.revision, first);
        assert_eq!(snapshot.providers[COMMANDS].bindings.len(), 1);
    }
    assert_eq!(WM_FEATURES.len(), 80);
    assert_eq!(binding("F4", "close_window_key").label(WM), "Close window");
}
#[test]
fn capture_one_release() {
    let mut r = Recorder::new(AcceleratorPolicy::default());
    r.press(37, 0xffe3, 0, 0);
    r.release(37);
    assert_eq!(r.outcome(), Outcome::Waiting);
    r.press(
        38,
        65,
        ACCEL_SHIFT | ACCEL_CONTROL | ACCEL_LOCK,
        ACCEL_SHIFT,
    );
    r.release(37);
    let key = accelerator("<Shift><Control>a").unwrap();
    assert_eq!(r.outcome(), Outcome::Pressed(key));
    r.release(38);
    r.cancel();
    assert_eq!(r.outcome(), Outcome::Accepted(key));
    for outcome in [Outcome::Cancelled, Outcome::Unavailable] {
        let mut r = Recorder::new(AcceleratorPolicy::default());
        r.press(107, 0xff15, ACCEL_ALT, ACCEL_ALT);
        assert_eq!(
            r.outcome(),
            Outcome::Pressed(accelerator("<Alt>Print").unwrap())
        );
        if outcome == Outcome::Cancelled {
            r.press(9, 0xff1b, 0, 0)
        } else {
            r.unavailable()
        }
        r.release(107);
        assert_eq!(r.outcome(), outcome);
    }
}

fn private(test: &str) -> bool {
    if env::var_os("HEXFACE_SHORTCUT_TEST").is_some() {
        return true;
    }
    let dir = env::temp_dir().join(format!("hexface-keys-{}-{test}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let system = dir.join("system/xfce4/xfconf/xfce-perchannel-xml");
    fs::create_dir_all(&system).unwrap();
    let pinned = env::var_os("HEXFACE_SHORTCUT_DEFAULTS");
    if test == "source_defaults" {
        if let Some(path) = &pinned {
            fs::copy(path, system.join(format!("{CHANNEL}.xml"))).unwrap();
        }
    }
    fs::write(dir.join("session.conf"),format!(r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><policy context="default"><allow user="*"/><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>"#,dir.display())).unwrap();
    let result = Command::new("dbus-run-session")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("HOME", &dir)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("XDG_CONFIG_HOME", dir.join("user"))
        .env("XDG_CONFIG_DIRS", dir.join("system"))
        .env(
            "HEXFACE_SHORTCUT_TEST",
            if pinned.is_some() {
                "source"
            } else {
                "fixture"
            },
        )
        .arg(format!("--config-file={}/session.conf", dir.display()))
        .arg("--")
        .arg(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .status()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(result.success());
    false
}
fn wait(mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for settings"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status();
        let _ = self.0.wait();
    }
}
fn start() -> Daemon {
    let child = Daemon(
        Command::new(env!("CARGO_BIN_EXE_hexconfd"))
            .spawn()
            .unwrap(),
    );
    let mut bus = DesktopBusConnection::connect_session().unwrap();
    wait(|| bus.get_name_owner(XFCONF_SERVICE).is_ok());
    child
}

#[test]
fn source_defaults() {
    if !private("source_defaults") {
        return;
    }
    let _daemon = start();
    let mut c = XfconfChannel::connect_session(CHANNEL).unwrap();
    if env::var("HEXFACE_SHORTCUT_TEST").unwrap() == "fixture" {
        c.set(
            "/commands/default/<Alt>F2",
            V::String("xfce4-appfinder --collapsed".into()),
        )
        .unwrap();
        c.set("/commands/default/<Alt>F2/startup-notify", V::Bool(true))
            .unwrap();
        c.set(
            "/xfwm4/default/<Alt>F4",
            V::String("close_window_key".into()),
        )
        .unwrap();
    }
    let mut registry = Registry::session().unwrap();
    let original = registry.snapshot().clone();
    for name in [WM, COMMANDS] {
        registry.register(name).unwrap();
        assert_eq!(
            registry.snapshot().providers[name].bindings,
            original.providers[name].bindings
        );
    }
    assert!(
        registry.snapshot().providers[COMMANDS].bindings[&canonical("<Alt>F2").unwrap()]
            .startup_notify
    );
    assert_eq!(
        registry.snapshot().providers[WM].bindings[&canonical("<Alt>F4").unwrap()].action,
        "close_window_key"
    );
}
#[test]
fn changes_and_conflicts() {
    if !private("changes_and_conflicts") {
        return;
    }
    let daemon = start();
    let mut c = XfconfChannel::connect_session(CHANNEL).unwrap();
    let mut a = Registry::session().unwrap();
    a.register(COMMANDS).unwrap();
    a.register(WM).unwrap();
    a.register(COMMANDS).unwrap();
    assert_eq!(
        c.get_or("/providers", Vec::<String>::new()).unwrap(),
        [COMMANDS, WM]
    );
    let mut b = Registry::session().unwrap();
    let groups = OverlapGroups::default();
    for action in ["first", "second", "second"] {
        let p = a
            .edit(COMMANDS, None, Some(binding("<Ctrl>F3", action)), &groups)
            .unwrap();
        let events = a.apply(p, Decision::Replace).unwrap();
        assert_eq!(events, b.poll(Duration::from_millis(100)).unwrap());
        assert!(b.refresh().unwrap().is_empty());
    }
    let prior = a.snapshot().revision;
    assert!(
        a.edit(
            COMMANDS,
            Some("<Primary>F3"),
            Some(binding("F2", "'broken")),
            &groups
        )
        .is_err()
    );
    assert_eq!(prior, a.snapshot().revision);
    let p = a
        .edit(
            WM,
            None,
            Some(binding("<Primary>F3", "close_window_key")),
            &groups,
        )
        .unwrap();
    assert_eq!(p.conflicts().len(), 1);
    assert!(p.prompt(&hextk::Window::new()).unwrap().is_some());
    a.apply(p, Decision::Cancel).unwrap();
    assert_eq!(prior, a.snapshot().revision);
    let mut overlaps = OverlapGroups::default();
    overlaps.allow(&[WM, COMMANDS]);
    assert!(!overlaps.permits(WM, "third"));
    let p = a
        .edit(
            WM,
            None,
            Some(binding("<Primary>F3", "close_window_key")),
            &overlaps,
        )
        .unwrap();
    assert!(p.conflicts().is_empty());
    a.apply(p, Decision::Apply).unwrap();
    let p = a.edit(COMMANDS, Some("<Ctrl>F3"), None, &groups).unwrap();
    c.set("/commands/default/<Control>F3", V::String("upgrade".into()))
        .unwrap();
    c.set(
        "/commands/default/<Control>F3/startup-notify",
        V::Bool(true),
    )
    .unwrap();
    assert!(a.apply(p, Decision::Apply).is_err());
    drop(a);
    drop(b);
    drop(c);
    drop(daemon);
    let _restart = start();
    let mut a = Registry::session().unwrap();
    a.register(COMMANDS).unwrap();
    let key = canonical("<Primary>F3").unwrap();
    assert_eq!(
        a.snapshot().providers[COMMANDS].bindings[&key].action,
        "second"
    );
    let p = a.reset(COMMANDS, &groups).unwrap();
    assert_eq!(p.conflicts().len(), 1);
    assert!(a.apply(p, Decision::Apply).is_err());
    let p = a.reset(COMMANDS, &groups).unwrap();
    a.apply(p, Decision::Replace).unwrap();
    assert!(a.snapshot().providers[WM].bindings.is_empty());
    assert!(a.snapshot().providers[COMMANDS].bindings[&key].startup_notify);
    let mut c = XfconfChannel::connect_session(CHANNEL).unwrap();
    c.reset("/commands/custom/<Control>F3", true).unwrap();
    let diff = a.refresh().unwrap();
    assert_eq!(diff.len(), 1);
    assert!(diff[0].after.is_none());
    let p = a
        .edit(COMMANDS, None, Some(binding("F8", "exec")), &groups)
        .unwrap();
    a.apply(p, Decision::Apply).unwrap();
    let p = a.edit(COMMANDS, Some("F8"), None, &groups).unwrap();
    a.apply(p, Decision::Apply).unwrap();
    assert!(a.snapshot().providers[COMMANDS].bindings.is_empty());
    a.unregister(WM).unwrap();
    assert!(!a.snapshot().providers.contains_key(WM));
}

#[test]
fn wayland_grants_and_revocation() {
    use hextk::desktop_bus::{BusMessageKind, BusValue as B};
    use portal::{Portal, Status};
    if !private("wayland_grants_and_revocation") {
        return;
    }
    let provider = Provider::read(
        &Properties::from([
            (
                "/commands/custom/<Super>F4".into(),
                V::String("editor".into()),
            ),
            (
                "/commands/custom/<Ctrl>F2".into(),
                V::String("terminal".into()),
            ),
        ]),
        COMMANDS,
    )
    .unwrap();
    assert_eq!(portal::trigger("<Super>F4").unwrap(), "LOGO+F4");
    assert_eq!(
        portal::trigger("<Ctrl><Alt>Return").unwrap(),
        "CTRL+ALT+Return"
    );
    assert_eq!(
        Portal::begin(&provider, "").err().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    const ROOT: &str = "/org/freedesktop/portal/desktop";
    const API: &str = "org.freedesktop.portal.GlobalShortcuts";
    const SESSION: &str = "/org/freedesktop/portal/desktop/session/test/keys";
    let mut service = DesktopBusConnection::connect_session().unwrap();
    service
        .request_name("org.freedesktop.portal.Desktop", 4)
        .unwrap();
    let (done, hold) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let dict = |name: &str, value: B| B::Array {
            element_signature: "{sv}".into(),
            values: vec![B::DictEntry(
                Box::new(B::String(name.into())),
                Box::new(B::Variant(Box::new(value))),
            )],
        };
        let list = |values| B::Array {
            element_signature: "(sa{sv})".into(),
            values,
        };
        for (step, operation) in ["CreateSession", "BindShortcuts", "Close", "CreateSession"]
            .into_iter()
            .enumerate()
        {
            let message = loop {
                let m = service
                    .receive(Duration::from_secs(5))
                    .unwrap()
                    .expect("Missing portal request");
                if m.kind == BusMessageKind::MethodCall {
                    break m;
                }
            };
            assert_eq!(message.member.as_deref(), Some(operation));
            if operation == "Close" {
                assert_eq!(message.path.as_deref(), Some(SESSION));
                continue;
            }
            let request = format!("{ROOT}/request/test/{operation}");
            service
                .reply(&message, vec![B::ObjectPath(request.clone())])
                .unwrap();
            let respond = |service: &mut DesktopBusConnection, code, result| {
                service
                    .signal(
                        &request,
                        "org.freedesktop.portal.Request",
                        "Response",
                        vec![B::U32(code), result],
                    )
                    .unwrap();
            };
            if operation == "CreateSession" {
                let result = dict("session_handle", B::String(SESSION.into()));
                assert_eq!(message.body_signature().unwrap(), "a{sv}");
                respond(&mut service, if step == 3 { 1 } else { 0 }, result);
                continue;
            }
            assert_eq!(message.body_signature().unwrap(), "oa(sa{sv})sa{sv}");
            let B::Array { values, .. } = &message.body[1] else {
                panic!()
            };
            assert_eq!(values.len(), 2);
            let ids = values
                .iter()
                .map(|x| {
                    if let B::Struct(fields) = x {
                        fields[0].clone()
                    } else {
                        panic!()
                    }
                })
                .collect::<Vec<_>>();
            respond(
                &mut service,
                0,
                dict("shortcuts", list(vec![values[0].clone()])),
            );
            let activation = |id: B| {
                vec![
                    B::ObjectPath(SESSION.into()),
                    id,
                    B::U64(3),
                    dict("activation_token", B::String("receipt".into())),
                ]
            };
            for id in &ids {
                service
                    .signal(ROOT, API, "Activated", activation(id.clone()))
                    .unwrap();
            }
            service
                .signal(
                    ROOT,
                    API,
                    "ShortcutsChanged",
                    vec![B::ObjectPath(SESSION.into()), list(vec![])],
                )
                .unwrap();
            service
                .signal(ROOT, API, "Activated", activation(ids[0].clone()))
                .unwrap();
            service
                .signal(SESSION, "org.freedesktop.portal.Session", "Closed", vec![])
                .unwrap();
        }
        hold.recv_timeout(Duration::from_secs(6)).unwrap();
    });
    let mut client = Portal::begin(&provider, "").unwrap();
    let mut count = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while *client.status() != Status::Closed {
        assert!(Instant::now() < deadline);
        if let Some(event) = client.poll(Duration::from_millis(100)).unwrap() {
            assert_eq!(event.token.as_deref(), Some("receipt"));
            count += 1;
        }
    }
    assert_eq!(count, 1);
    assert!(client.grants().is_empty());
    drop(client);
    let mut denied = Portal::begin(&provider, "").unwrap();
    while *denied.status() == Status::Creating {
        assert!(Instant::now() < deadline);
        denied.poll(Duration::from_millis(100)).unwrap();
    }
    assert_eq!(denied.status(), &Status::Denied);
    done.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn registration_survives_restart() {
    if !private("registration_survives_restart") {
        return;
    }
    let daemon = start();
    let mut editor = Registry::session().unwrap();
    let groups = OverlapGroups::default();
    for (name, action, key) in [
        (WM, "close_window_key", "<Alt>F4"),
        (COMMANDS, "example", "<Super>x"),
    ] {
        editor.register(name).unwrap();
        let proposal = editor
            .edit(name, None, Some(binding(key, action)), &groups)
            .unwrap();
        editor.apply(proposal, Decision::Apply).unwrap();
        editor.register(name).unwrap();
    }
    let original = editor.snapshot().providers.clone();
    drop(editor);
    drop(daemon);
    let _restart = start();
    let mut registry = Registry::session().unwrap();
    assert_eq!(original, registry.snapshot().providers);
    for name in [COMMANDS, WM] {
        assert_eq!(registry.unregister(name).unwrap().len(), 1);
    }
    assert!(registry.snapshot().providers.is_empty());
    for name in [COMMANDS, WM] {
        registry.register(name).unwrap();
    }
    assert_eq!(original, registry.snapshot().providers);
}

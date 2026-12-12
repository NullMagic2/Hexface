use hexface_core::config::{
    Binding, Channel, FieldType as F, Layout, Layouts, Setting, XFCONF_SERVICE, XfconfChannel,
    XfconfValue as V,
};
use hextk::{
    check_button::CheckButton, color::GdkRgba, desktop_bus::DesktopBusConnection,
    icon_theme::IconTheme,
};
use std::{
    cell::Cell,
    env, fs,
    process::{Child, Command},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn exact_types_and_colors() {
    assert_eq!(u64::decode(&V::U64(u64::MAX)), Some(u64::MAX));
    assert_eq!(u32::decode(&V::U64(1)), None);
    assert_eq!(
        Vec::<String>::decode(&V::Array(vec![V::String("one".into()), V::Bool(false)])),
        None
    );
    assert_eq!(Vec::<String>::decode(&V::Array(vec![])), Some(vec![]));
    assert!(vec![V::Array(vec![])].encode().is_err());
    assert!(GdkRgba::new(0., 1., 0., f64::NAN).encode().is_err());
    assert!([1.1, 0., 0., 0.].encode().is_err());
    assert_eq!(GdkRgba::decode(&V::Array(vec![V::Double(1.); 3])), None);
}

#[test]
fn immutable_layouts() {
    let mut types = Layouts::default();
    assert!(types.register("", &[F::String]).is_err());
    assert!(types.register("pair", &[]).is_err());
    types.register("pair", &[F::I32, F::U64]).unwrap();
    assert!(types.register("pair", &[F::Bool]).is_err());
    let pair = types.named("pair").unwrap();
    assert!(pair.record(vec![V::I32(1)]).is_err());
    assert!(pair.record(vec![V::U64(0), V::I32(1)]).is_err());
    assert!(pair.record(vec![V::I32(1), V::U64(0)]).is_ok());
}

const TIMEOUT: Duration = Duration::from_secs(6);
fn wait(mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < TIMEOUT, "timed out waiting for settings");
        thread::sleep(Duration::from_millis(15));
    }
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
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

fn typed_and_named(c: &mut XfconfChannel) {
    c.set_typed("/wide", u64::MAX).unwrap();
    c.set_typed("/zero", 0i32).unwrap();
    c.set_typed("/empty", String::new()).unwrap();
    c.set_typed("/list", vec!["α".to_owned(), "".into()])
        .unwrap();
    assert_eq!(c.get_or("/wide", 9i32).unwrap(), 9);
    assert_eq!(c.get_or("/wide", 0u64).unwrap(), u64::MAX);
    assert_eq!(c.get_or("/missing", 7i32).unwrap(), 7);
    assert_eq!(c.get_or("/zero", 7i32).unwrap(), 0);
    assert_eq!(c.get_or("/empty", "fallback".to_string()).unwrap(), "");
    assert_eq!(c.get_or("/list", Vec::<String>::new()).unwrap(), ["α", ""]);
    let mut layouts = Layouts::default();
    layouts
        .register("display", &[F::String, F::U32, F::Bool])
        .unwrap();
    let layout = layouts.named("display").unwrap();
    let values = vec![V::String("HDMI".into()), V::U32(2), V::Bool(false)];
    let record = layout.record(values.clone()).unwrap();
    layout.write(c, "/mixed", &record).unwrap();
    let wrong = Layout::new(&[F::U32, F::Bool, F::String]).unwrap();
    assert!(wrong.write(c, "/mixed", &record).is_err());
    assert_eq!(layout.read(c, "/mixed").unwrap().unwrap().fields(), values);
    assert_eq!(
        c.get_or("/mixed", vec!["fallback".to_string()]).unwrap(),
        ["fallback"]
    );
    c.set_typed("/short", values[..2].to_vec()).unwrap();
    assert!(layout.read(c, "/short").is_err());
    // Compare to the native accessors against the same private provider.
    assert!(
        Command::new("/usr/bin/python3")
            .args([
                "-c",
                r#"
import ctypes as c
lib=c.CDLL('libxfconf-0.so.3')
assert lib.xfconf_init(None)
lib.xfconf_channel_get.restype=c.c_void_p
channel=c.c_void_p(lib.xfconf_channel_get(b'fixture'))
assert channel
lib.xfconf_channel_get_uint64.restype=c.c_uint64
assert lib.xfconf_channel_get_uint64(channel,b'/wide',c.c_uint64(0))==2**64-1
assert lib.xfconf_channel_get_int(channel,b'/wide',9)==9
assert lib.xfconf_channel_get_int(channel,b'/missing',7)==7
assert lib.xfconf_channel_get_int(channel,b'/zero',7)==0
lib.xfconf_channel_get_string_list.restype=c.POINTER(c.c_char_p)
assert not lib.xfconf_channel_get_string_list(channel,b'/mixed')
items=lib.xfconf_channel_get_string_list(channel,b'/list')
assert (items[0],items[1],items[2])==('α'.encode(),b'',None)
lib.xfconf_shutdown()
"#
            ])
            .status()
            .unwrap()
            .success()
    );
}

fn scoped_handles(root: &Channel, c: &mut XfconfChannel) {
    let scoped = Channel::shared("fixture")
        .unwrap()
        .with_base("/panel/")
        .unwrap();
    let independent = Channel::independent("fixture").unwrap();
    assert!(root.shares_connection(&scoped));
    assert!(!root.shares_connection(&independent));
    assert!(scoped.get("../x").is_err());
    assert!(scoped.get("//x").is_err());
    let mut a = scoped.subscribe();
    let mut b = scoped.subscribe();
    c.set_typed("/panel2/x", true).unwrap();
    scoped
        .set("x", false)
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    wait(|| independent.get("/panel/x").ok() == Some(Some(V::Bool(false))));
    assert!(!scoped.get_or("/x", true).unwrap());
    let events = a.drain();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].property, "/x");
    assert_eq!(b.drain(), events);
    assert!(a.drain().is_empty());
    scoped
        .reset("/x")
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    assert!(a.drain()[0].removed);
    assert!(
        root.set("/locked", false)
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .is_err()
    );
    assert!(root.get_or("/locked", false).unwrap());
}

fn controls(root: &Channel, c: &mut XfconfChannel) {
    let stale = Binding::new(root, "/volume", 0i32, |_| true).unwrap();
    assert!(stale.sync());
    c.set_typed("/volume", 7i32).unwrap();
    assert!(
        stale
            .change(8)
            .unwrap()
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .is_err()
    );
    assert_eq!(root.get_or("/volume", 0i32).unwrap(), 7);
    let locked = CheckButton::new("Locked");
    let guard = Binding::check_button(root, "/locked", false, &locked).unwrap();
    assert!(locked.is_active());
    locked.set_active(false).unwrap();
    wait(|| {
        guard.sync();
        locked.is_active()
    });
    let a = CheckButton::new("A");
    let b = CheckButton::new("B");
    let ba = Binding::check_button(root, "/toggle", false, &a).unwrap();
    let bb = Binding::check_button(root, "/toggle", false, &b).unwrap();
    a.set_active(true).unwrap();
    wait(|| {
        ba.sync();
        bb.sync();
        b.is_active()
    });
    assert!(c.get_or("/toggle", false).unwrap());
    ba.unbind();
    c.reset("/toggle", false).unwrap();
    wait(|| {
        bb.sync();
        !b.is_active()
    });
    assert!(a.is_active());
    assert_eq!(c.get("/toggle").unwrap(), None);
    drop(b);
    assert!(!bb.is_bound());
    let rgba = GdkRgba::new(0., 0.5, 1., 0.25);
    let calls = Rc::new(Cell::new(0));
    let bind = || {
        let calls = calls.clone();
        Binding::new(root, "/color", GdkRgba::default(), move |value| {
            assert!(value == rgba || value == GdkRgba::default());
            calls.set(calls.get() + 1);
            true
        })
        .unwrap()
    };
    let first = bind();
    let second = bind();
    assert!(first.sync() && second.sync());
    first
        .change(rgba)
        .unwrap()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    assert!(first.sync() && second.sync());
    assert_eq!(calls.get(), 4);
    assert_eq!(c.get_or("/color", GdkRgba::default()).unwrap(), rgba);
    drop(first);
    c.reset("/color", false).unwrap();
    wait(|| second.sync());
    assert!(!second.sync());
    assert_eq!(calls.get(), 5);
}

fn restart(daemon: Daemon, root: &Channel, c: &mut XfconfChannel) {
    const ICON: &str = "/Net/IconThemeName";
    const DND: &str = "/do-not-disturb";
    let theme = IconTheme::new();
    let binding = Binding::icon_theme(theme.clone()).unwrap();
    let panel = Channel::shared("xfce4-notifyd").unwrap();
    let service = Channel::independent("xfce4-notifyd").unwrap();
    let mut writer = XfconfChannel::connect_session("xfce4-notifyd").unwrap();
    writer.set_typed(DND, true).unwrap();
    let mut icon = XfconfChannel::connect_session("xsettings").unwrap();
    icon.set_typed(ICON, "Adwaita".to_owned()).unwrap();
    wait(|| {
        binding.sync();
        theme.current_theme().as_deref() == Some("Adwaita")
            && panel.get_or(DND, false).unwrap_or(false)
            && service.get_or(DND, false).unwrap_or(false)
    });
    let stale = Binding::new(&panel, DND, false, |_| true).unwrap();
    assert!(stale.sync());
    let mut events = root.subscribe();
    let old = c.owner().to_owned();
    c.refresh().unwrap();
    assert!(c.cached("/wide").is_some());
    assert!(
        Command::new("kill")
            .args(["-STOP", &daemon.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let pending = panel.set(DND, false).unwrap();
    thread::sleep(Duration::from_millis(120));
    assert!(pending.try_recv().is_err());
    drop(daemon);
    assert!(pending.recv_timeout(TIMEOUT).unwrap().is_err());
    let _replacement = start();
    assert!(writer.set_typed(DND, false).is_err());
    writer.refresh().unwrap();
    writer.set_typed(DND, true).unwrap();
    icon.refresh().unwrap();
    icon.set_typed(ICON, "hicolor".to_owned()).unwrap();
    assert_eq!(c.get("/wide").unwrap(), None);
    assert_ne!(old, c.owner());
    assert!(c.cached("/wide").is_none());
    wait(|| {
        binding.sync();
        theme.current_theme().as_deref() == Some("hicolor")
            && panel.get_or(DND, false).unwrap_or(false)
            && service.get_or(DND, false).unwrap_or(false)
            && root.get("/wide").ok() == Some(None)
    });
    assert!(
        events
            .drain()
            .iter()
            .any(|e| e.property == "/wide" && e.removed)
    );
    assert!(
        stale
            .change(false)
            .unwrap()
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .is_err()
    );
    assert!(writer.get_or(DND, false).unwrap());
    writer.set_typed(DND, false).unwrap();
    wait(|| {
        panel.get_or(DND, true).ok() == Some(false) && service.get_or(DND, true).ok() == Some(false)
    });
}

// Re-exec under a private session with no activation directories. No test
// mutates the cargo test process's environment or contacts a desktop daemon.
#[test]
fn private_clients() {
    if let Some(dir) = env::var_os("HEXFACE_CLIENT_TEST_DIR") {
        let dir = std::path::PathBuf::from(dir);
        assert!(
            env::var("DBUS_SESSION_BUS_ADDRESS")
                .unwrap()
                .starts_with(&format!("unix:path={}/bus", dir.display()))
        );
        let daemon = start();
        let mut c = XfconfChannel::connect_session("fixture").unwrap();
        typed_and_named(&mut c);
        let root = Channel::shared("fixture").unwrap();
        wait(|| root.ready());
        scoped_handles(&root, &mut c);
        controls(&root, &mut c);
        restart(daemon, &root, &mut c);
        return;
    }
    let dir = env::temp_dir().join(format!("hexface-clients-{}", std::process::id()));
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let system = dir.join("system/xfce4/xfconf/xfce-perchannel-xml");
    fs::create_dir_all(&system).unwrap();
    fs::write(system.join("fixture.xml"),r#"<channel name="fixture" version="1.0"><property name="locked" type="bool" value="true" unlocked="no-such-user-73"/></channel>"#).unwrap();
    fs::write(dir.join("session.conf"),format!(r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><policy context="default"><allow user="*"/><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>"#,dir.display())).unwrap();
    let result = Command::new("dbus-run-session")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("user"))
        .env("XDG_CONFIG_DIRS", dir.join("system"))
        .env("XDG_RUNTIME_DIR", &dir)
        .env("HEXFACE_CLIENT_TEST_DIR", &dir)
        .arg(format!("--config-file={}/session.conf", dir.display()))
        .arg("--")
        .arg(env::current_exe().unwrap())
        .args(["--exact", "private_clients", "--nocapture"])
        .status()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(result.success());
}

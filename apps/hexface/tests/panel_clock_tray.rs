//! Module: hexface.tests.panel_clock_tray
//! Purpose: Verify clock transitions, bounded tray payloads and watcher ownership on private buses.
//! Created: 2026-12-07
//! Architecture: Pure policy fixtures and independent SDK D-Bus clients avoid the live desktop.

use hexface::density_resources::inked;
use hexface::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hexface::local_time::{CivilDate, LocaleTime};
use hexface::panel_clock::*;
use hexface::panel_plugins::*;
use hexface::panel_tray::*;
use hexface::{
    geometry::PixelDimensions,
    surface::{CpuSurface, RgbaPixel},
};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
/// The mark of a D-Bus call that wants no answer.
const NO_REPLY: u8 = 1;
const WAIT: Duration = Duration::from_secs(5);
static NEXT: AtomicU64 = AtomicU64::new(0);
fn seconds(year: i64, month: u32, day: u32, h: i64, m: i64, s: i64) -> i64 {
    CivilDate { year, month, day }.days_since_epoch() * 86400 + h * 3600 + m * 60 + s
}
fn until(mut predicate: impl FnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while !predicate() {
        assert!(Instant::now() < end, "fixture deadline");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn clock_modes_render_distinct_managed_faces_and_fuzzy_boundaries() {
    let at = ClockTime {
        hour: 23,
        minute: 58,
        second: 59,
    };
    assert_eq!(at.fuzzy(0), "twelve o’clock");
    assert_eq!(
        ClockTime {
            hour: 12,
            minute: 7,
            second: 0
        }
        .fuzzy(1),
        "quarter past twelve"
    );
    assert_eq!(
        ClockTime {
            hour: 17,
            minute: 0,
            second: 0
        }
        .fuzzy(2),
        "Afternoon"
    );
    let a = face(ClockMode::Analog, at, 32, true).unwrap();
    let b = face(ClockMode::Binary, at, 32, true).unwrap();
    let c = face(ClockMode::Lcd, at, 32, true).unwrap();
    assert_ne!(a.pixels(), b.pixels());
    assert_eq!(c.dimensions().width(), 128);
    assert!(a.pixels().iter().any(|p| p.alpha != 0));
    assert_ne!(
        face(ClockMode::Analog, ClockTime { second: 1, ..at }, 32, true)
            .unwrap()
            .pixels(),
        a.pixels()
    );
    assert_eq!(
        face(ClockMode::Analog, ClockTime { second: 1, ..at }, 32, false)
            .unwrap()
            .pixels(),
        face(ClockMode::Analog, at, 32, false).unwrap().pixels()
    );
    assert!(face(ClockMode::Digital, at, 32, true).is_err());
}
#[test]
fn clock_abbreviations_follow_dst_fold_and_future_posix_rules_in_two_zones() {
    let mut clock = ClockSettings {
        timezone: "America/New_York".into(),
        format: "%F %H:%M:%S %Z %z".into(),
        ..Default::default()
    };
    let locale = LocaleTime::c_locale();
    assert_eq!(
        clock
            .format_at_with_locale(seconds(2026, 3, 8, 6, 59, 59), &locale)
            .unwrap(),
        "2026-03-08 01:59:59 EST -0500"
    );
    assert_eq!(
        clock
            .format_at_with_locale(seconds(2026, 3, 8, 7, 0, 0), &locale)
            .unwrap(),
        "2026-03-08 03:00:00 EDT -0400"
    );
    let future = clock
        .format_at_with_locale(seconds(2040, 7, 1, 12, 0, 0), &locale)
        .unwrap();
    assert!(future.contains("EDT -0400"), "{future}");
    assert_eq!(
        clock.time_at(seconds(2026, 11, 1, 5, 30, 0)).unwrap().hour,
        1
    );
    assert_eq!(
        clock.time_at(seconds(2026, 11, 1, 6, 30, 0)).unwrap().hour,
        1
    );
    clock.timezone = "Asia/Tokyo".into();
    assert_eq!(
        clock.date_at(seconds(2026, 12, 7, 15, 0, 0)).unwrap(),
        CivilDate {
            year: 2026,
            month: 12,
            day: 8
        }
    );
    assert!(
        clock
            .format_at_with_locale(0, &locale)
            .unwrap()
            .contains("JST +0900")
    );
}
#[test]
fn clock_observer_reanchors_after_suspend_forward_and_backward_wall_changes() {
    let mut clock = ClockObserver::default();
    assert_eq!(clock.observe(100, Duration::ZERO), ClockChange::Tick);
    assert_eq!(
        clock.observe(101, Duration::from_secs(1)),
        ClockChange::Tick
    );
    assert_eq!(
        clock.observe(500, Duration::from_secs(2)),
        ClockChange::WallJump
    );
    assert_eq!(
        clock.observe(1, Duration::from_secs(3)),
        ClockChange::WallJump
    );
    assert_eq!(
        clock.observe(1000, Duration::from_secs(200)),
        ClockChange::Resume
    );
    assert_eq!(
        clock.observe(1001, Duration::from_secs(201)),
        ClockChange::Tick
    );
    assert_eq!(
        ClockTime::at(-1, 0, true),
        ClockTime {
            hour: 23,
            minute: 59,
            second: 59
        }
    );
}
#[test]
fn invalid_tzif_mode_and_clock_preferences_are_rejected_before_changes() {
    for bytes in [vec![], vec![0; 44], b"TZif2broken".to_vec()] {
        assert!(tzif_abbreviation(&bytes, 0, 0).is_err());
    }
    assert!(ClockMode::parse("future").is_err());
    let invalid = ClockSettings {
        fuzziness: 3,
        ..Default::default()
    };
    assert!(invalid.validate().is_err());
    for zone in ["../etc/passwd", "NoSuch/Zone", "/etc/localtime"] {
        assert!(
            ClockSettings {
                timezone: zone.into(),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}
fn pixmap(width: i32, height: i32, bytes: Vec<u8>) -> BusValue {
    BusValue::Array {
        element_signature: "(iiay)".into(),
        values: vec![BusValue::Struct(vec![
            BusValue::I32(width),
            BusValue::I32(height),
            BusValue::ByteArray(bytes),
        ])],
    }
}
fn dict(values: Vec<(&str, BusValue)>) -> BusValue {
    BusValue::Array {
        element_signature: "{sv}".into(),
        values: values
            .into_iter()
            .map(|(k, v)| {
                BusValue::DictEntry(
                    Box::new(BusValue::String(k.into())),
                    Box::new(BusValue::Variant(Box::new(v))),
                )
            })
            .collect(),
    }
}
fn menu(id: i32, children: Vec<BusValue>) -> BusValue {
    BusValue::Struct(vec![
        BusValue::I32(id),
        dict(vec![
            ("label", BusValue::String("_Open __file".into())),
            ("enabled", BusValue::Bool(true)),
        ]),
        BusValue::Array {
            element_signature: "v".into(),
            values: children
                .into_iter()
                .map(|c| BusValue::Variant(Box::new(c)))
                .collect(),
        },
    ])
}
#[test]
fn notifier_pixmaps_require_network_argb_exact_lengths_and_bounded_dimensions() {
    let value = decode_pixmaps(&pixmap(1, 1, vec![255, 10, 20, 30])).unwrap();
    assert_eq!(value[0].argb.as_ref(), [255, 10, 20, 30]);
    for v in [
        pixmap(0, 1, vec![]),
        pixmap(-1, 1, vec![]),
        pixmap(1, 1, vec![0; 3]),
        pixmap(513, 1, vec![0; 513 * 4]),
    ] {
        assert!(decode_pixmaps(&v).is_err());
    }
}
#[test]
fn dbusmenu_decodes_nested_actions_and_rejects_duplicate_ids_and_depth_bombs() {
    let tree = decode_menu(&menu(0, vec![menu(7, vec![])])).unwrap();
    assert_eq!(tree.children[0].id, 7);
    assert_eq!(tree.children[0].label, "Open _file");
    assert!(decode_menu(&menu(0, vec![menu(7, vec![]), menu(7, vec![])])).is_err());
    let mut deep = menu(30, vec![]);
    for n in (0..30).rev() {
        deep = menu(n, vec![deep]);
    }
    assert!(decode_menu(&deep).is_err());
}

struct BusFixture {
    directory: PathBuf,
    child: Child,
    address: String,
}
impl BusFixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-clock-tray-bus-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("bus.conf");
        std::fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",directory.display())).unwrap();
        let mut child = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty());
        Self {
            directory,
            child,
            address: address.trim().into(),
        }
    }
}
impl Drop for BusFixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
#[test]
fn watcher_owns_protocol_properties_and_rejects_forged_or_malformed_registration() {
    let f = BusFixture::new();
    let host = StatusNotifierHost::connect(Some(f.address.clone())).unwrap();
    until(|| host.snapshot().owns_watcher);
    let mut client = DesktopBusConnection::connect_address(&f.address).unwrap();
    let owner = client.unique_name().to_owned();
    let get = client
        .call(
            WATCHERS[0],
            WATCHER_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            vec![
                BusValue::String(WATCHERS[0].into()),
                BusValue::String("ProtocolVersion".into()),
            ],
        )
        .unwrap();
    assert_eq!(
        get.body,
        vec![BusValue::Variant(Box::new(BusValue::I32(0)))]
    );
    for value in [
        BusValue::String("org.freedesktop.DBus".into()),
        BusValue::U32(1),
    ] {
        let reply = client
            .call(
                WATCHERS[0],
                WATCHER_PATH,
                WATCHERS[0],
                "RegisterStatusNotifierItem",
                vec![value],
            )
            .unwrap();
        assert_eq!(reply.kind, BusMessageKind::Error);
    }
    for _ in 0..2 {
        let reply = client
            .call(
                WATCHERS[0],
                WATCHER_PATH,
                WATCHERS[0],
                "RegisterStatusNotifierItem",
                vec![BusValue::String("/CustomItem".into())],
            )
            .unwrap();
        assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    }
    until(|| host.snapshot().items.len() == 1);
    assert_eq!(
        host.snapshot().items[0].key,
        ItemKey {
            owner: owner.clone(),
            path: "/CustomItem".into()
        }
    );
    let props = client
        .call(
            WATCHERS[0],
            WATCHER_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            vec![BusValue::String(WATCHERS[0].into())],
        )
        .unwrap();
    let props = dictionary(&props.body[0]).unwrap();
    assert_eq!(
        props["IsStatusNotifierHostRegistered"],
        BusValue::Bool(true)
    );
    drop(client);
    until(|| host.snapshot().items.is_empty());
}
#[test]
fn watcher_conflict_preserves_owner_and_takes_over_after_external_watcher_exits() {
    let f = BusFixture::new();
    let mut external = DesktopBusConnection::connect_address(&f.address).unwrap();
    assert_eq!(external.request_name(WATCHERS[0], 4).unwrap(), 1);
    let owner = external.unique_name().to_owned();
    let host = StatusNotifierHost::connect(Some(f.address.clone())).unwrap();
    until(|| host.snapshot().connected);
    assert!(!host.snapshot().owns_watcher);
    assert_eq!(
        host.snapshot().watcher_owner.as_deref(),
        Some(owner.as_str())
    );
    drop(external);
    until(|| host.snapshot().owns_watcher);
    assert!(host.snapshot().connected);
}

#[test]
fn explicit_resume_requires_the_logind_owner_and_updates_even_when_monotonic_time_did_not_advance()
{
    let f = BusFixture::new();
    let mut logind = DesktopBusConnection::connect_address(&f.address).unwrap();
    assert_eq!(logind.request_name("org.freedesktop.login1", 4).unwrap(), 1);
    let monitor = SleepMonitor::connect(Some(f.address.clone())).unwrap();
    until(|| monitor.available());
    logind
        .signal(
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            vec![BusValue::Bool(false)],
        )
        .unwrap();
    until(|| monitor.generation() > 0);
    let generation = monitor.generation();
    let mut forged = DesktopBusConnection::connect_address(&f.address).unwrap();
    forged
        .signal(
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            vec![BusValue::Bool(false)],
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(monitor.generation(), generation);
    logind
        .signal(
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            vec![BusValue::Bool(true)],
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(monitor.generation(), generation);
    let mut observer = ClockObserver::default();
    observer.observe(100, Duration::ZERO);
    assert_eq!(
        observer.resumed(3700, Duration::from_millis(100)),
        ClockChange::Resume
    );
    assert_eq!(
        observer.observe(3701, Duration::from_millis(1100)),
        ClockChange::Tick
    );
}
#[test]
fn plugin_schema_two_migrates_with_exact_backup_and_retains_opaque_tray_settings() {
    let dir = std::env::temp_dir().join(format!(
        "hexface-clock-tray-records-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("scales.extensions.json");
    let opaque =
        serde_json::json!({"/plugins/plugin-2/unknown":{"type":"string","value":"preserve"}});
    let old=serde_json::to_vec(&serde_json::json!({"version":2,"initialized_outputs":["OUT"],"next_id":3,"items":[{"id":1,"output":"OUT","kind":"clock","settings":{"format":"%H:%M","timezone":"UTC"}},{"id":2,"output":"OUT","kind":"systray","settings":opaque}]})).unwrap();
    std::fs::write(&path, &old).unwrap();
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    let settings = |id| {
        let mut items = registry.instances.iter();
        &items.find(|item| item.id == id).unwrap().settings
    };
    assert!(matches!(settings(1), PluginSettings::Clock(c) if c.mode == ClockMode::Digital));
    assert_eq!(settings(2).value(), opaque);
    let id = registry.add("OUT", "systray").unwrap();
    registry
        .configure(
            id,
            PluginSettings::Tray(TraySettings {
                icon_size: 28,
                ..Default::default()
            }),
        )
        .unwrap();
    registry
        .configure(
            1,
            PluginSettings::Clock(ClockSettings {
                mode: ClockMode::Fuzzy,
                fuzziness: 2,
                ..Default::default()
            }),
        )
        .unwrap();
    registry.save(&path).unwrap();
    assert_eq!(
        std::fs::read(dir.join(format!(
            "scales.extensions.json.pre-v{RECORD_VERSION}-0.bak"
        )))
        .unwrap(),
        old
    );
    let new = PanelPluginRegistry::load(&path).unwrap();
    assert_eq!(new.instances, registry.instances);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn common_clock_formats_and_posix_local_zone_names_preserve_time_and_offsets() {
    let clock = ClockSettings {
        timezone: "UTC".into(),
        format: "%r|%R|%T|%X|%x|%D|%j|%u|%h|%P|%s".into(),
        ..Default::default()
    };
    assert_eq!(
        clock
            .format_at_with_locale(0, &LocaleTime::c_locale())
            .unwrap(),
        "12:00:00 AM|00:00|00:00:00|00:00:00|01/01/70|01/01/70|001|4|Jan|am|0"
    );
    assert_eq!(
        posix_abbreviation("EST5EDT,M3.2.0,M11.1.0", -18000).as_deref(),
        Some("EST")
    );
    assert_eq!(
        posix_abbreviation("EST5EDT,M3.2.0,M11.1.0", -14400).as_deref(),
        Some("EDT")
    );
    assert_eq!(
        posix_abbreviation("<+0330>-3:30", 12600).as_deref(),
        Some("+0330")
    );
    assert!(posix_abbreviation("Missing/Zone", 0).is_none());
}

/// A program with an icon in the tray. It has a menu, and may know what Activate means.
struct Program {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Vec<String>>>,
    key: ItemKey,
}

impl Program {
    fn new(address: &str, activates: bool) -> Self {
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        let key = ItemKey {
            owner: bus.unique_name().to_owned(),
            path: ITEM_PATH.into(),
        };
        let service = vec![BusValue::String(ITEM_PATH.into())];
        let member = "RegisterStatusNotifierItem";
        bus.call(WATCHERS[0], WATCHER_PATH, WATCHERS[0], member, service)
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut calls = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                let mut messages = bus.take_pending();
                messages.extend(bus.receive(Duration::from_millis(10)).unwrap());
                for message in messages {
                    let Some(member) = message.member.clone() else {
                        continue;
                    };
                    let body = match member.as_str() {
                        "GetAll" => vec![properties(&[
                            ("Title", BusValue::String("Program".into())),
                            ("Status", BusValue::String("Active".into())),
                            ("Menu", BusValue::ObjectPath("/Menu".into())),
                        ])],
                        "AboutToShow" => vec![BusValue::Bool(false)],
                        "GetLayout" => vec![BusValue::U32(1), layout()],
                        "Activate" if activates => Vec::new(),
                        "Activate" => {
                            calls.push(member);
                            let error = "org.freedesktop.DBus.Error.UnknownMethod";
                            bus.reply_error(&message, error, Vec::new()).unwrap();
                            continue;
                        }
                        _ => continue,
                    };
                    calls.push(member);
                    if message.flags & NO_REPLY == 0 {
                        bus.reply(&message, body).unwrap();
                    }
                }
            }
            calls
        });
        Self {
            stop,
            thread: Some(thread),
            key,
        }
    }

    /// Ends the program, and tells what it was asked.
    fn end(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap()
    }
}

fn properties(values: &[(&str, BusValue)]) -> BusValue {
    let entry = |(name, value): &(&str, BusValue)| {
        let value = BusValue::Variant(Box::new(value.clone()));
        BusValue::DictEntry(Box::new(BusValue::String((*name).into())), Box::new(value))
    };
    BusValue::Array {
        element_signature: "{sv}".into(),
        values: values.iter().map(entry).collect(),
    }
}

fn layout() -> BusValue {
    let children = |values| BusValue::Array {
        element_signature: "v".into(),
        values,
    };
    let label = ("label", BusValue::String("Open".into()));
    let entry = BusValue::Struct(vec![
        BusValue::I32(1),
        properties(&[label]),
        children(Vec::new()),
    ]);
    let entries = children(vec![BusValue::Variant(Box::new(entry))]);
    BusValue::Struct(vec![BusValue::I32(0), properties(&[]), entries])
}

#[test]
fn a_program_without_activation_shows_its_menu_and_another_only_activates() {
    let f = BusFixture::new();
    let host = StatusNotifierHost::connect(Some(f.address.clone())).unwrap();
    until(|| host.snapshot().owns_watcher);
    for activates in [false, true] {
        let program = Program::new(&f.address, activates);
        let key = program.key.clone();
        let item = || {
            let items = host.snapshot().items;
            items.into_iter().find(|item| item.key == key)
        };
        until(|| item().is_some_and(|item| item.menu_path.is_some()));
        host.action(key.clone(), TrayAction::Activate(1, 2))
            .unwrap();
        if activates {
            std::thread::sleep(Duration::from_millis(300));
        } else {
            until(|| item().is_some_and(|item| item.menu_generation > 0));
            assert_eq!(item().unwrap().menu.unwrap().children[0].label, "Open");
        }
        assert_eq!(item().unwrap().menu_only, !activates);
        let calls = program.end();
        assert!(calls.iter().any(|call| call == "Activate"));
        assert_eq!(calls.iter().any(|call| call == "GetLayout"), !activates);
    }
}

#[test]
fn only_pale_icons_without_colours_are_drawn_in_ink() {
    let size = PixelDimensions::new(4, 1).unwrap();
    let ink = RgbaPixel::new(10, 20, 30, 255);
    let icon = |pixels: [[u8; 4]; 4]| {
        let mut surface = CpuSurface::new(size, RgbaPixel::TRANSPARENT).unwrap();
        for (x, [red, green, blue, alpha]) in (0..).zip(pixels) {
            let pixel = RgbaPixel::new(red, green, blue, alpha);
            surface.set_pixel(x, 0, pixel).unwrap();
        }
        inked(&surface, ink).map(|icon| icon.pixels().to_vec())
    };
    let pale = [200, 200, 200, 255];
    let shades = icon([[0; 4], pale, [100, 100, 100, 255], pale]).unwrap();
    assert!(
        shades
            .iter()
            .all(|p| [p.red, p.green, p.blue] == [10, 20, 30])
    );
    let alphas: Vec<_> = shades.iter().map(|p| p.alpha).collect();
    assert_eq!(alphas, [0, 255, 127, 255]);
    assert_eq!(icon([pale, pale, pale, [88, 101, 242, 255]]), None);
    assert_eq!(icon([[30, 30, 30, 255]; 4]), None);
    assert_eq!(icon([[0; 4]; 4]), None);
}

#[test]
fn icon_files_are_found_by_name_in_the_folder_of_the_program_and_nowhere_else() {
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("hexface-tray-icons-{}-{number}", std::process::id());
    let root = std::env::temp_dir().join(name);
    let file = |path: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        path
    };
    let plain = file("plain.png");
    file("hicolor/16x16/apps/sized.png");
    let large = file("hicolor/64x64/apps/sized.png");
    let folder = root.to_str().unwrap();
    let find = |folder: &str, name: &str| icon_file(name, folder);
    assert_eq!(find(folder, "plain"), Some(plain.clone()));
    assert_eq!(find("", plain.to_str().unwrap()), Some(plain));
    assert_eq!(find(folder, "sized"), Some(large));
    assert_eq!(find(folder, "../plain"), None);
    assert_eq!(find(folder, "other"), None);
    assert_eq!(find("", "plain"), None);
    std::fs::remove_dir_all(root).unwrap();
}

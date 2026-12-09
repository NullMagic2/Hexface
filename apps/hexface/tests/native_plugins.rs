//! Module: hexface.tests.native_plugins
//! Purpose: Exercise installed-SDK extension lifecycle and hostile subprocess failures.
//! Created: 2026-12-06
//! Architecture: Real Rust children and isolated protocol fixtures use private Unix streams;
//! tests observe acknowledged updates, retired views, bounded restarts and reaped children.

use hexface::native_plugins::*;
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const DEADLINE: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_millis(20);

fn configuration() -> PluginConfiguration {
    PluginConfiguration {
        output: "private-output".into(),
        height: 32,
        mode: "horizontal".into(),
        rows: 1,
        scale_numerator: 3,
        scale_denominator: 2,
    }
}

fn until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < DEADLINE,
            "extension state deadline exceeded"
        );
        std::thread::sleep(STEP);
    }
}

#[test]
fn real_child_updates_acknowledges_and_recovers_without_stale_view() {
    let host =
        NativePluginHost::spawn(std::path::Path::new(DESKTOP), "clock", configuration()).unwrap();
    until(|| host.snapshot().label.is_some());
    let original = host.snapshot();
    assert_eq!(original.label.as_ref().unwrap().len(), 5);
    assert!(host.event("refresh").unwrap());
    assert!(!host.event("absent").unwrap());
    let mut config = configuration();
    config.height = 48;
    config.mode = "vertical".into();
    config.rows = 2;
    config.scale_numerator = 137;
    config.scale_denominator = 100;
    host.configure(config.clone()).unwrap();
    until(|| host.snapshot().configuration.as_ref() == Some(&config));
    assert_eq!(host.snapshot().configuration, Some(config));
    assert!(
        Command::new("kill")
            .args(["-KILL", &original.pid.unwrap().to_string()])
            .status()
            .unwrap()
            .success()
    );
    until(|| host.snapshot().generation == original.generation && host.snapshot().pid.is_none());
    assert!(
        host.snapshot().label.is_none(),
        "failed generation retained a rendered view"
    );
    until(|| host.snapshot().pid.is_some());
    let restarted = host.snapshot();
    assert_eq!(restarted.retired_generation, Some(original.generation));
    assert_ne!(restarted.pid, original.pid);
    assert!(restarted.generation > original.generation);
    let pid = restarted.pid.unwrap();
    drop(host);
    assert!(
        !Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn real_child_rejects_incompatible_and_out_of_order_protocol() {
    for request in [
        json!({"version":99,"generation":1,"sequence":1,"method":"hello","payload":{"kind":"clock"}}),
        json!({"version":1,"generation":1,"sequence":2,"method":"hello","payload":{"kind":"clock"}}),
        json!({"version":1,"generation":1,"sequence":1,"method":"configure","payload":{}}),
    ] {
        let mut child = Command::new(DESKTOP)
            .args(["--native-plugin", "clock"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        write_frame(child.stdin.as_mut().unwrap(), &request).unwrap();
        drop(child.stdin.take());
        assert!(!child.wait().unwrap().success());
    }
    assert!(
        NativePluginHost::spawn(
            std::path::Path::new(DESKTOP),
            "legacy-c-module",
            configuration()
        )
        .is_err()
    );
    let mut config = configuration();
    config.scale_denominator = 0;
    assert!(NativePluginHost::spawn(std::path::Path::new(DESKTOP), "clock", config).is_err());
}

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn malformed_truncated_stale_stalled_and_dripping_children_have_bounded_restarts() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [
        "truncate",
        "killed",
        "malformed",
        "stale",
        "oversize",
        "stall",
        "drip",
    ] {
        let dir = Fixture(
            std::env::temp_dir().join(format!("hexface-plugin-{}-{mode}", std::process::id())),
        );
        std::fs::create_dir(&dir.0).unwrap();
        let executable = dir.0.join("fixture");
        let counter = dir.0.join("pids");
        let script = format!(
            r#"#!/usr/bin/python3
import json,os,struct,sys,time
with open({counter:?},'a') as f: f.write(str(os.getpid())+'\n')
def read():
 n=struct.unpack('>I',sys.stdin.buffer.read(4))[0]
 return json.loads(sys.stdin.buffer.read(n))
def reply(q):
 b=json.dumps(dict(version=1,generation=q['generation'],sequence=q['sequence'],ok=True,label='stale',handled=False)).encode()
 sys.stdout.buffer.write(struct.pack('>I',len(b))+b);sys.stdout.buffer.flush()
q=read();reply(q)
q=read()
mode={mode:?}
if mode=='truncate': sys.stdout.buffer.write(struct.pack('>I',50)+b'{{');sys.stdout.buffer.flush()
elif mode=='killed': sys.stdout.buffer.write(struct.pack('>I',50)+b'{{');sys.stdout.buffer.flush();os.kill(os.getpid(),9)
elif mode=='malformed': sys.stdout.buffer.write(struct.pack('>I',1)+b'x');sys.stdout.buffer.flush()
elif mode=='stale': q['generation']+=1;reply(q)
elif mode=='oversize': sys.stdout.buffer.write(struct.pack('>I',999999));sys.stdout.buffer.flush()
elif mode=='drip':
 sys.stdout.buffer.write(struct.pack('>I',100));sys.stdout.buffer.flush()
 for i in range(100): sys.stdout.buffer.write(b' ');sys.stdout.buffer.flush();time.sleep(0.1)
else: time.sleep(30)
"#,
            counter = counter.to_str().unwrap(),
            mode = mode
        );
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = NativePluginHost::spawn(&executable, "clock", configuration()).unwrap();
        until(|| host.snapshot().failed);
        let snapshot = host.snapshot();
        assert!(
            snapshot.pid.is_none() && snapshot.label.is_none(),
            "{mode}: stale process resources"
        );
        assert_eq!(snapshot.generation, 4, "{mode}: unbounded restart policy");
        let pids = std::fs::read_to_string(&counter).unwrap();
        assert_eq!(pids.lines().count(), 4);
        for pid in pids.lines() {
            assert!(
                !Command::new("kill")
                    .args(["-0", pid])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success(),
                "{mode}: orphan child"
            );
        }
        drop(host);
    }
}

#[test]
fn frames_are_bounded_before_allocation_and_reject_bad_json() {
    assert!(read_frame(&mut (MAX_FRAME as u32 + 1).to_be_bytes().as_slice()).is_err());
    assert!(read_frame(&mut [0_u8; 4].as_slice()).is_err());
    let mut bad = Vec::new();
    bad.write_all(&1_u32.to_be_bytes()).unwrap();
    bad.push(b'x');
    assert!(read_frame(&mut bad.as_slice()).is_err());
}

#[test]
fn child_applies_instance_clock_settings_without_restarting_or_changing_other_hosts() {
    use hexface::panel_plugins::{ClockSettings, PluginSettings};
    let initial = PluginSettings::Clock(ClockSettings {
        format: "%F".into(),
        timezone: "UTC".into(),
        ..Default::default()
    });
    let host = NativePluginHost::spawn_with_settings(
        std::path::Path::new(DESKTOP),
        "clock",
        configuration(),
        initial.clone(),
    )
    .unwrap();
    until(|| host.snapshot().settings.as_ref() == Some(&initial));
    let original = host.snapshot();
    assert_eq!(original.label.as_ref().unwrap().len(), 10);
    let changed = PluginSettings::Clock(ClockSettings {
        format: "%H:%M:%S".into(),
        timezone: "UTC".into(),
        ..Default::default()
    });
    host.configure_settings(changed.clone()).unwrap();
    until(|| host.snapshot().settings.as_ref() == Some(&changed));
    assert_eq!(host.snapshot().label.as_ref().unwrap().len(), 8);
    assert_eq!(host.snapshot().pid, original.pid);
    assert_eq!(host.snapshot().generation, original.generation);
    assert!(
        host.configure_settings(PluginSettings::Clock(ClockSettings {
            format: "%Q".into(),
            timezone: "UTC".into(),
            ..Default::default()
        }))
        .is_err()
    );
    assert_eq!(host.snapshot().settings, Some(changed));
}

#[test]
fn typed_events_preserve_nested_bus_values_and_reject_invalid_or_oversized_envelopes() {
    use hexface::desktop_bus::BusValue as B;
    let values = vec![
        B::I64(i64::MIN),
        B::U64(u64::MAX),
        B::Double(1.5),
        B::Bool(true),
        B::ByteArray(vec![0, 255]),
        B::ObjectPath("/panel/item".into()),
        B::Signature("a{sv}".into()),
        B::Variant(Box::new(B::Struct(vec![
            B::I16(-5),
            B::U16(6),
            B::String("typed ✓".into()),
        ]))),
        B::Array {
            element_signature: "{sv}".into(),
            values: vec![B::DictEntry(
                Box::new(B::String("key".into())),
                Box::new(B::Variant(Box::new(B::U32(9)))),
            )],
        },
    ];
    let host =
        NativePluginHost::spawn(std::path::Path::new(DESKTOP), "clock", configuration()).unwrap();
    until(|| host.snapshot().pid.is_some());
    let original = host.snapshot();
    for value in values {
        let wire = encode_event_value(&value).unwrap();
        assert_eq!(decode_event_value(&wire).unwrap(), value);
        assert!(host.event_value("refresh", &value).unwrap());
        assert!(!host.event_value("no-such-event", &value).unwrap());
    }
    assert_eq!(host.snapshot().generation, original.generation);
    assert_eq!(host.snapshot().pid, original.pid);
    assert!(encode_event_value(&B::String("x".repeat(MAX_FRAME))).is_err());
    assert!(encode_event_value(&B::ObjectPath("invalid".into())).is_err());
    assert!(decode_event_value("z0").is_err());
    assert!(decode_event_value("abc").is_err());
    assert!(decode_event_value(&"ff".repeat(MAX_FRAME)).is_err());
}

fn event_fixture(mode: &str) -> (Fixture, NativePluginHost) {
    use std::os::unix::fs::PermissionsExt;
    let dir =
        Fixture(std::env::temp_dir().join(format!("hexface-event-{}-{mode}", std::process::id())));
    std::fs::create_dir(&dir.0).unwrap();
    let executable = dir.0.join("fixture");
    let events = dir.0.join("events");
    let script = format!(
        r#"#!/usr/bin/python3
import json,struct,sys,time
while True:
 h=sys.stdin.buffer.read(4)
 if len(h)!=4: break
 q=json.loads(sys.stdin.buffer.read(struct.unpack('>I',h)[0]))
 method=q['method']
 if method=='configure' and {mode:?}=='slow': time.sleep(0.30)
 if method=='event':
  with open({events:?},'a') as f: f.write(q['payload']['name']+'\n')
 r=dict(version=1,generation=q['generation'],sequence=q['sequence'],ok=True,label='fixture',handled=method=='event')
 if method=='event': r['event_value']='wrong' if {mode:?}=='wrong' else q['payload']['value']
 b=json.dumps(r).encode();sys.stdout.buffer.write(struct.pack('>I',len(b))+b);sys.stdout.buffer.flush()
"#,
        mode = mode,
        events = events.to_str().unwrap()
    );
    std::fs::write(&executable, script).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let host = NativePluginHost::spawn(&executable, "clock", configuration()).unwrap();
    until(|| host.snapshot().pid.is_some());
    (dir, host)
}

#[test]
fn mismatched_payload_acknowledgements_retire_generation_without_success_or_replay() {
    let (dir, host) = event_fixture("wrong");
    let generation = host.snapshot().generation;
    assert!(
        host.event_value("refresh", &hexface::desktop_bus::BusValue::U64(u64::MAX))
            .is_err()
    );
    until(|| host.snapshot().generation > generation && host.snapshot().pid.is_some());
    assert!(host.snapshot().last_event.is_none());
    assert_eq!(
        std::fs::read_to_string(dir.0.join("events"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn queued_events_expire_before_delivery_and_do_not_leak_after_caller_deadlines() {
    let (dir, host) = event_fixture("slow");
    let mut replies = Vec::new();
    for _ in 0..8 {
        replies.push(
            host.submit_event_value("refresh", &hexface::desktop_bus::BusValue::Bool(false))
                .unwrap()
                .unwrap(),
        );
    }
    let accepted = replies
        .into_iter()
        .map(|r| usize::from(r.recv_timeout(Duration::from_secs(4)).unwrap().unwrap()))
        .sum::<usize>();
    assert!(
        accepted > 0 && accepted < 8,
        "expired queued events must be skipped: {accepted}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.0.join("events"))
            .unwrap()
            .lines()
            .count(),
        accepted
    );
}

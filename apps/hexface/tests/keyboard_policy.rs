//! Module: hexface.tests.keyboard_policy
//! Purpose: Verify typed repeat validation and native XKB readback without host input mutation.
//! Created: 2026-12-07
//! Architecture: Private Xvfb plus independent xset/xdotool observe repeat and NumLock state.
use hexface::keyboard_policy::*;
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

#[test]
fn keyboard_preferences_validate_types_bounds_defaults_and_round_interval() {
    let empty = BTreeMap::new();
    let p = KeyboardPreferences::from_values(&empty).unwrap();
    assert!(p.repeat && p.restore);
    assert_eq!(p.interval(), 50);
    assert_eq!(p.numlock, None);
    for bad in [0, -1, 1001] {
        let v = BTreeMap::from([(RATE.into(), V::I32(bad))]);
        assert!(KeyboardPreferences::from_values(&v).is_err());
    }
    let v = BTreeMap::from([
        (RATE.into(), V::I32(30)),
        (DELAY.into(), V::I32(250)),
        (RESTORE.into(), V::Bool(false)),
    ]);
    let p = KeyboardPreferences::from_values(&v).unwrap();
    assert_eq!(p.interval(), 33);
    assert!(!p.restore);
    assert!(
        KeyboardPreferences::from_values(&BTreeMap::from([(REPEAT.into(), V::I32(1))])).is_err()
    );
}

struct Server {
    child: Child,
    display: String,
}
impl Server {
    fn new() -> Self {
        let mut child = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut n = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut n)
            .unwrap();
        Self {
            child,
            display: format!(":{}", n.trim()),
        }
    }
    fn tool(&self, tool: &str, args: &[&str]) -> String {
        let o = Command::new(tool)
            .env("DISPLAY", &self.display)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{:?}", o);
        String::from_utf8(o.stdout).unwrap()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn native_repeat_controls_read_back_and_preserve_unselected_keyboard_controls() {
    let s = Server::new();
    let mut c = KeyboardControl::connect(&s.display).unwrap();
    let before = c.snapshot().unwrap();
    let mut p = KeyboardPreferences::from_values(&BTreeMap::new()).unwrap();
    p.delay = 321;
    p.rate = 25;
    p.repeat = false;
    p.restore = false;
    let state = c.apply(&p, None).unwrap();
    assert!(!state.repeat);
    assert_eq!(state.delay, 321);
    assert_eq!(state.interval, 40);
    assert_eq!(state.numlock, before.numlock);
    let independent = s.tool("xset", &["q"]);
    assert!(independent.contains("auto repeat:  off"));
    assert!(independent.contains("321"));
    p.repeat = true;
    let state = c.apply(&p, None).unwrap();
    assert!(state.repeat);
    assert!(s.tool("xset", &["q"]).contains("auto repeat:  on"));
}

#[test]
fn native_numlock_restore_respects_disabled_policy_and_a_user_change_during_startup() {
    let s = Server::new();
    let mut c = KeyboardControl::connect(&s.display).unwrap();
    let before = c.snapshot().unwrap();
    assert!(before.numlock.is_some());
    let mut p = KeyboardPreferences::from_values(&BTreeMap::new()).unwrap();
    p.numlock = before.numlock.map(|b| !b);
    let restored = c.apply(&p, Some(before)).unwrap();
    assert_eq!(restored.numlock, p.numlock);
    let start = restored;
    p.restore = false;
    p.numlock = before.numlock;
    assert_eq!(c.apply(&p, Some(start)).unwrap().numlock, start.numlock);
    p.restore = true;
    let start = c.snapshot().unwrap();
    s.tool("xdotool", &["key", "Num_Lock"]);
    let user = c.snapshot().unwrap();
    assert_ne!(start.numlock, user.numlock);
    p.numlock = start.numlock;
    assert_eq!(c.apply(&p, Some(start)).unwrap().numlock, user.numlock);
    // Ordinary preference refresh is never a second startup restoration.
    assert_eq!(c.apply(&p, None).unwrap().numlock, user.numlock);
}

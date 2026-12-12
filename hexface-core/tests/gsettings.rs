use hexface_core::config::gsettings::{Backend, Edit};
use std::{env, path::Path, process::Command, time::Duration};

#[test]
fn gsettings_clients() {
    let Ok(tmp) = env::var("HEXFACE_GIO_FIXTURE") else {
        let test = Path::new(env!("CARGO_MANIFEST_DIR")).join("test_gsettings.py");
        let bin = Path::new(env!("CARGO_BIN_EXE_hexconfd")).parent().unwrap();
        assert!(
            Command::new("/usr/bin/python3")
                .arg("-B")
                .arg(test)
                .arg(bin)
                .arg(env::current_exe().unwrap())
                .status()
                .unwrap()
                .success()
        );
        return;
    };
    assert_eq!(
        env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
        format!("unix:path={tmp}/bus")
    );
    assert_eq!(env::var("HOME").unwrap(), tmp);
    let mut c = Backend::connect().unwrap();
    let prefix = "/org/hexface/check/";
    let flag = "/org/hexface/check/enabled";
    let position = "/org/hexface/check/position";
    let label = "/org/hexface/check/label";
    let lock = "/org/hexface/check/locked";
    assert_eq!(c.read(flag, "b", false).unwrap().as_deref(), Some("true"));
    assert_eq!(
        c.read(position, "(ii)", false).unwrap().as_deref(),
        Some("(3, 5)")
    );
    assert_eq!(c.read(position, "(ii)", true).unwrap(), None);
    assert_eq!(c.read(flag, "i", false).unwrap(), None);
    assert_eq!(c.read(label, "s", false).unwrap(), None);
    assert!(!c.writable(lock).unwrap());
    let off = || Edit {
        key: flag,
        value: Some(("b", "false")),
    };
    for bad in [
        Edit {
            key: lock,
            value: Some(("i", "8")),
        },
        Edit {
            key: position,
            value: Some(("(ii)", "oops")),
        },
        off(),
    ] {
        assert!(c.write_tree(&[off(), bad], 1).is_err());
        assert_eq!(c.read(flag, "b", false).unwrap().as_deref(), Some("true"));
    }
    c.subscribe(1, prefix).unwrap();
    c.subscribe(2, prefix).unwrap();
    c.subscribe(3, "/other/").unwrap();
    c.write_tree(
        &[
            Edit {
                key: position,
                value: Some(("(ii)", "(8, 13)")),
            },
            off(),
        ],
        1,
    )
    .unwrap();
    for key in [flag, position] {
        let change = c.poll(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(change.key, key);
        assert_eq!(change.recipients, [2]);
    }
    c.unsubscribe(2);
    c.write(label, "s", "'from Rust'", 1).unwrap();
    c.sync().unwrap();
    assert!(c.poll(Duration::ZERO).unwrap().is_none());
    // An external writer has no local origin. A no-op cannot consume its signal.
    c.write(flag, "b", "false", 1).unwrap();
    let mut other = Backend::connect().unwrap();
    let extra = "/org/hexface/check/external";
    other.write(extra, "i", "9", 1).unwrap();
    let external = c.poll(Duration::from_secs(1)).unwrap().unwrap();
    assert_eq!(external.key, extra);
    assert_eq!(external.recipients, [1]);
    other.reset(extra, 1).unwrap();
    assert_eq!(c.poll(Duration::from_secs(1)).unwrap().unwrap().key, extra);
    assert_eq!(c.read(extra, "i", false).unwrap(), None);
    c.unsubscribe(1);
    other.write(extra, "i", "10", 2).unwrap();
    c.sync().unwrap();
    assert!(c.poll(Duration::ZERO).unwrap().is_none());
}

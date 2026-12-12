use hex_power_management::{COMPONENTS, POWER, Profile, SCREENSAVER, SleepLockPreferences};
use hexface_core::config::{self, MemoryStore, XfconfChannel, XfconfError, XfconfValue};
use std::{collections::BTreeSet, process::Command, sync::mpsc, thread, time::Duration};

#[test]
fn catalog_preserves_namespaces() {
    assert_eq!(COMPONENTS.map(|c| c.keys.len()), [42, 19]);
    let mut keys = BTreeSet::new();
    for role in COMPONENTS {
        assert!(role.keys.contains(&role.sleep_lock_key));
        for path in role.keys {
            assert!(path.starts_with('/') && keys.insert((role.channel, path)));
        }
    }
    assert_ne!(POWER.channel, SCREENSAVER.channel);
    assert_eq!(POWER.endpoints[0].interface, "org.xfce.Power.Manager");
}

#[test]
fn read_private_channels() {
    if std::env::var_os("HEX_POWER_PROFILE_CHILD").is_none() {
        assert!(
            Command::new("dbus-run-session")
                .arg("--")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "read_private_channels"])
                .env("HEX_POWER_PROFILE_CHILD", "1")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let (tx, rx) = mpsc::channel();
    let (ready, started) = mpsc::sync_channel(1);
    let daemon = thread::spawn(move || {
        config::serve_until(MemoryStore::default(), || {
            let _ = ready.try_send(());
            rx.try_recv().is_ok()
        })
        .unwrap()
    });
    // A client connecting before Core owns its name could activate a system provider.
    started.recv_timeout(Duration::from_secs(4)).unwrap();
    let mut power = XfconfChannel::connect_address(&address, POWER.channel).unwrap();
    let mut saver = XfconfChannel::connect_address(&address, SCREENSAVER.channel).unwrap();
    let read = || Profile::read(&address).unwrap();
    assert_eq!(
        read().sleep_lock().unwrap(),
        SleepLockPreferences {
            power: true,
            screensaver: true
        }
    );
    power
        .set(POWER.sleep_lock_key, XfconfValue::Bool(false))
        .unwrap();
    power.set("/extension", XfconfValue::U32(9)).unwrap();
    saver.set("/extension", XfconfValue::U32(7)).unwrap();
    saver
        .set(SCREENSAVER.sleep_lock_key, XfconfValue::Bool(true))
        .unwrap();
    let profile = read();
    assert_eq!(profile.owner(), power.owner());
    assert_eq!(
        profile.sleep_lock().unwrap(),
        SleepLockPreferences {
            power: false,
            screensaver: true
        }
    );
    assert_eq!(
        profile.channel(POWER.channel).unwrap()["/extension"],
        XfconfValue::U32(9)
    );
    assert_eq!(
        profile.channel(SCREENSAVER.channel).unwrap()["/extension"],
        XfconfValue::U32(7)
    );
    assert!(profile.channel("unknown").is_none());
    saver
        .set(SCREENSAVER.sleep_lock_key, XfconfValue::U32(1))
        .unwrap();
    assert!(matches!(
        read().sleep_lock(),
        Err(XfconfError::TypeMismatch(_))
    ));
    tx.send(()).unwrap();
    daemon.join().unwrap();
}

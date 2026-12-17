//! Module: hexface.tests.hex_desktop_media
//! Purpose: Verify special identities, live trash and typed media discovery/operation receipts.
//! Created: 2026-12-10
//! Architecture: Temporary files and private D-Bus endpoints simulate media; no real mount,
//! eject, authorization prompt, host system bus or user trash is used as a mutation fixture.
#[path = "support/media_fixture.rs"]
mod media;
use hexface::{
    desktop_bus::{BusValue as B, DesktopBusConnection},
    hex_desktop::{
        devices as d,
        file_actions::{self},
        file_model::Model,
        icon_metadata as m,
        icon_policy::{Kind, Visibility},
        special_places as sp,
    },
};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    bus: Child,
    address: String,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-media-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&root).unwrap();
        let config = root.join("bus.conf");
        fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",root.display())).unwrap();
        let mut bus = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            root,
            bus,
            address: address.trim().into(),
        }
    }
    fn connect(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn semantic_special_identities_do_not_alias_regular_paths_and_device_mount_changes_keep_ids() {
    let f = Fixture::new();
    let home = m::special("file:///same".into(), "Home", Kind::Home, "user-home", None);
    let mut home2 = home.clone();
    home2.identity = Some("home".into());
    let mut regular = home;
    regular.kind = Kind::File { hidden: false };
    let mut model = Model::default();
    let (items, _) = model.reconcile(vec![home2.clone(), regular.clone()]);
    assert_eq!(items.len(), 2);
    let special = items.iter().find(|i| i.identity.is_some()).unwrap().id;
    regular.label = "file renamed label".into();
    let (items, _) = model.reconcile(vec![home2, regular]);
    assert_eq!(
        items.iter().find(|i| i.identity.is_some()).unwrap().id,
        special
    );
    let mut state = media::State::default();
    let before = d::decode(":fixture", &media::objects(&state, &f.root))
        .unwrap()
        .remove(0);
    let (items, _) = model.reconcile(vec![before.item()]);
    let id = items[0].id;
    state.mounted = true;
    let after = d::decode(":fixture", &media::objects(&state, &f.root))
        .unwrap()
        .remove(0);
    let (items, _) = model.reconcile(vec![after.item()]);
    assert_eq!(items[0].id, id);
    assert_eq!(items[0].position_key(), before.id);
    assert_ne!(items[0].uri, before.item().uri);
}
#[test]
fn typed_inventory_filters_hidden_devices_and_refuses_malformed_or_duplicate_objects() {
    let f = Fixture::new();
    let mut state = media::State::default();
    let devices = d::decode(":owner", &media::objects(&state, &f.root)).unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].can_mount && devices[0].can_eject);
    assert_eq!(devices[0].owner, ":owner");
    state.ignored = true;
    assert!(
        d::decode(":owner", &media::objects(&state, &f.root))
            .unwrap()
            .is_empty()
    );
    assert!(d::decode(":owner", &[B::Bool(false)]).is_err());
    state.ignored = false;
    let mut body = media::objects(&state, &f.root);
    let B::Array { values, .. } = &mut body[0] else {
        unreachable!()
    };
    values.push(values[0].clone());
    assert!(d::decode(":owner", &body).is_err());
}
#[test]
fn mount_inventory_deduplicates_device_roots_and_respects_network_fixed_unknown_preferences() {
    let f = Fixture::new();
    let network = f.root.join("network share");
    let unknown = f.root.join("unknown");
    fs::create_dir(&network).unwrap();
    fs::create_dir(&unknown).unwrap();
    let escape = |p: &Path| p.to_str().unwrap().replace(' ', "\\040");
    let text = format!(
        "1 0 1:1 / {} rw - nfs server:/share rw\n2 0 0:2 / {} rw - fuse mystery rw\n",
        escape(&network),
        escape(&unknown)
    );
    let mounts = d::mount_table(&text, &f.root).unwrap();
    assert_eq!(mounts.len(), 2);
    assert!(!mounts[0].can_unmount);
    let mut visibility = Visibility::default();
    assert!(visibility.accepts(&mounts[0].item().kind, true));
    visibility.network = false;
    assert!(!visibility.accepts(&mounts[0].item().kind, true));
    assert!(visibility.accepts(&mounts[1].item().kind, true));
    visibility.unknown = false;
    assert!(!visibility.accepts(&mounts[1].item().kind, true));
    let mut state = media::State::default();
    state.mounted = true;
    let devices = d::decode(":owner", &media::objects(&state, &network)).unwrap();
    assert_eq!(d::merge(devices, mounts).unwrap().len(), 2);
}
#[test]
fn trash_counts_are_owned_bounded_and_remote_fullness_never_claims_an_exact_local_count() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let root = f.root.join("trash");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("literal file"), b"x").unwrap();
    let uid = fs::metadata(&root).unwrap().uid();
    assert_eq!(
        sp::local_count(&[root.clone(), root.clone()], uid).unwrap(),
        1
    );
    assert_eq!(
        sp::qualify(Ok(1), Ok(Some((":owner".into(), true)))).count,
        Some(1)
    );
    let state = sp::qualify(Ok(0), Ok(Some((":owner".into(), true))));
    assert_eq!(state.count, None);
    assert_eq!(state.full, Some(true));
    assert_eq!(
        sp::qualify(Ok(0), Err(std::io::Error::other("Denied"))).full,
        None
    );
    std::os::unix::fs::symlink(&root, f.root.join("link")).unwrap();
    assert!(sp::local_count(&[f.root.join("link")], uid).is_err());
}
#[test]
fn successful_mount_open_unmount_and_eject_are_pinned_and_open_exactly_once() {
    let f = Fixture::new();
    let service = media::Service::start(&f.address, f.root.join("mounted"));
    let mut bus = f.connect();
    let before = d::query(&mut bus).unwrap().remove(0);
    assert_eq!(before.owner, service.owner);
    let mut opened = vec![];
    let result = d::execute(&mut bus, &before, d::Operation::Open, &|| true, |t| {
        opened.push(t);
        Ok(())
    });
    assert_eq!(result.state, "completed", "{:?}", result.error);
    assert!(result.open_attempted);
    assert_eq!(opened.len(), 1);
    assert_eq!(
        opened[0].path.as_deref(),
        Some(f.root.join("mounted").as_path())
    );
    assert_eq!(service.calls().len(), 1);
    let mounted = d::query(&mut bus).unwrap().remove(0);
    let r = d::execute(&mut bus, &mounted, d::Operation::Unmount, &|| true, |_| {
        panic!("unmount opens nothing")
    });
    assert_eq!(r.state, "completed");
    let unmounted = d::query(&mut bus).unwrap().remove(0);
    let r = d::execute(&mut bus, &unmounted, d::Operation::Eject, &|| true, |_| {
        panic!("eject opens nothing")
    });
    assert_eq!(r.state, "completed");
    assert!(d::query(&mut bus).unwrap().is_empty());
    assert_eq!(service.calls().len(), 3);
}
#[test]
fn denial_busy_malformed_wrong_root_disappearance_and_replacement_never_open_or_retry() {
    for mode in [1, 2, 4, 6, 8, 9] {
        let f = Fixture::new();
        let service = media::Service::start(&f.address, f.root.join("mounted"));
        service.mode.store(mode, Ordering::SeqCst);
        let mut bus = f.connect();
        let before = d::query(&mut bus).unwrap().remove(0);
        let r = d::execute(&mut bus, &before, d::Operation::Open, &|| true, |_| {
            panic!("failed mount must not open")
        });
        assert_ne!(r.state, "completed", "mode {mode}");
        assert!(!r.open_attempted);
        assert_eq!(service.calls().len(), 1);
    }
}
#[test]
fn owner_loss_cancel_and_stale_media_epoch_cannot_redirect_or_open_a_successor() {
    let f = Fixture::new();
    let service = media::Service::start(&f.address, f.root.join("mounted"));
    let mut bus = f.connect();
    let old = d::query(&mut bus).unwrap().remove(0);
    service.state.lock().unwrap().epoch += 1;
    let r = d::execute(&mut bus, &old, d::Operation::Open, &|| true, |_| panic!());
    assert_eq!(r.state, "rejected");
    assert!(service.calls().is_empty());
    let now = d::query(&mut bus).unwrap().remove(0);
    let calls = AtomicUsize::new(0);
    let r = d::execute(
        &mut bus,
        &now,
        d::Operation::Open,
        &|| calls.fetch_add(1, Ordering::SeqCst) < 2,
        |_| panic!("retired result opens nothing"),
    );
    assert_eq!(r.state, "cancelled");
    assert!(r.retired);
    assert_eq!(service.calls().len(), 1);
    service.state.lock().unwrap().mounted = false;
    service.mode.store(5, Ordering::SeqCst);
    let now = d::query(&mut bus).unwrap().remove(0);
    let r = d::execute(&mut bus, &now, d::Operation::Open, &|| true, |_| panic!());
    assert_ne!(r.state, "completed");
    assert_eq!(service.calls().len(), 2);
}
#[test]
fn eject_does_not_unmount_a_sibling_and_unmount_failure_is_not_success() {
    let f = Fixture::new();
    let service = media::Service::start(&f.address, f.root.join("mounted"));
    {
        let mut s = service.state.lock().unwrap();
        s.mounted = true;
        s.sibling = true;
    }
    let mut bus = f.connect();
    let before = d::query(&mut bus)
        .unwrap()
        .into_iter()
        .find(|d| d.object == media::BLOCK_PATH)
        .unwrap();
    let r = d::execute(
        &mut bus,
        &before,
        d::Operation::Eject,
        &|| true,
        |_| panic!(),
    );
    assert_eq!(r.state, "rejected");
    assert!(service.calls().is_empty());
    service.state.lock().unwrap().sibling = false;
    service.mode.store(10, Ordering::SeqCst);
    let before = d::query(&mut bus).unwrap().remove(0);
    let r = d::execute(
        &mut bus,
        &before,
        d::Operation::Unmount,
        &|| true,
        |_| panic!(),
    );
    assert_eq!(r.state, "uncertain");
    assert_eq!(service.calls().len(), 1);
}
#[test]
fn readonly_and_special_kinds_never_gain_ordinary_mutating_file_capabilities() {
    let f = Fixture::new();
    let state = media::State {
        readonly: true,
        ..Default::default()
    };
    let item = d::decode(":owner", &media::objects(&state, &f.root))
        .unwrap()
        .remove(0)
        .item();
    assert!(item.tooltip.contains("Read-only"));
    assert!(!hexface::hex_desktop::transfers::deletable(&item));
    assert!(file_actions::Target::capture(&item).is_err());
    let special = sp::items(&f.root, sp::qualify(Ok(0), Ok(None)));
    for i in special {
        assert!(!hexface::hex_desktop::transfers::deletable(&i));
    }
}

#[test]
fn fstab_inventory_preserves_mounted_identity_and_qualified_os_helper_authority() {
    let f = Fixture::new();
    let path = f.root.join("network");
    fs::create_dir(&path).unwrap();
    let line = format!("server:/share {} nfs user,noauto 0 0\n", path.display());
    let before = d::fstab(&line, &[]).unwrap().remove(0);
    assert!(before.mounts.is_empty());
    assert_eq!(
        before.can_mount,
        d::helper_program(d::Operation::Mount).is_ok()
    );
    let mounts = d::mount_table(
        &format!("1 0 0:2 / {} rw - nfs server:/share rw\n", path.display()),
        &f.root,
    )
    .unwrap();
    let after = d::fstab(&line, &mounts).unwrap().remove(0);
    assert_eq!(before.id, after.id);
    assert_eq!(
        after.can_unmount,
        d::helper_program(d::Operation::Unmount).is_ok()
    );
    assert_eq!(after.mounted(), Some(path.as_path()));
    assert_eq!(after.class.as_deref(), Some("network"));
}

#[test]
fn fstab_operations_recheck_authority_and_observe_real_success_before_opening() {
    use std::sync::{Arc, atomic::AtomicBool};
    let f = Fixture::new();
    let root = f.root.join("mounted");
    fs::create_dir(&root).unwrap();
    let line = format!("server:/share {} nfs user,noauto 0 0\n", root.display());
    let before = d::fstab(&line, &[]).unwrap().remove(0);
    let mounted = Arc::new(AtomicBool::new(false));
    let calls = AtomicUsize::new(0);
    let opened = AtomicUsize::new(0);
    let observe = || {
        let m = if mounted.load(Ordering::SeqCst) {
            d::mount_table(
                &format!("1 0 0:2 / {} rw - nfs server:/share rw\n", root.display()),
                &f.root,
            )?
        } else {
            vec![]
        };
        d::fstab(&line, &m)
    };
    let r = d::fstab_operation(
        &before,
        d::Operation::Open,
        &|| true,
        observe,
        |op, path, _| {
            assert_eq!(op, d::Operation::Mount);
            assert_eq!(path, root);
            calls.fetch_add(1, Ordering::SeqCst);
            mounted.store(true, Ordering::SeqCst);
            Ok(())
        },
        |t| {
            assert_eq!(t.path.as_deref(), Some(root.as_path()));
            opened.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    assert_eq!(r.state, "completed", "{:?}", r.error);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    mounted.store(false, Ordering::SeqCst);
    let r = d::fstab_operation(
        &before,
        d::Operation::Open,
        &|| true,
        || Ok(vec![]),
        |_, _, _| panic!("stale authority cannot invoke a helper"),
        |_| panic!(),
    );
    assert_eq!(r.state, "rejected");
    let active = AtomicBool::new(true);
    let r = d::fstab_operation(
        &before,
        d::Operation::Open,
        &|| active.load(Ordering::SeqCst),
        || Ok(vec![before.clone()]),
        |_, _, _| {
            active.store(false, Ordering::SeqCst);
            Ok(())
        },
        |_| panic!("cancelled mount must not open"),
    );
    assert_eq!(r.state, "cancelled");
    assert!(!r.open_attempted);
}

#[test]
fn home_contents_do_not_invalidate_the_icon_or_weaken_action_checks() {
    let mut home = m::special("file:///same".into(), "Home", Kind::Home, "user-home", None);
    home.stamp = Some(m::Stamp(1, 2, 3, 0o755, 4, 0, 4, 0));
    let mut updated = home.clone();
    updated.stamp = Some(m::Stamp(1, 2, 5, 0o755, 6, 0, 6, 0));
    assert!(home.same_icon(&updated));
    assert!(!home.same(&updated));
    updated.stamp.as_mut().unwrap().1 += 1;
    assert!(!home.same_icon(&updated));
    updated.stamp = home.stamp.clone();
    updated.available = false;
    assert!(!home.same_icon(&updated));
}

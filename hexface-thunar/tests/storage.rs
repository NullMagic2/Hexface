use hexface_thunar::{
    jobs::Target,
    media::{self, Kind, Policy, Suggestion},
    remote,
    volumes::{self, Inventory, Operation, Provider, Volume},
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
static ID: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    rows: Vec<Volume>,
    calls: Vec<Operation>,
    reject: Option<Operation>,
    swap: bool,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "thunar-device-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("volume")).unwrap();
        Self {
            root,
            rows: vec![Volume {
                id: "v".into(),
                drive: "drive".into(),
                insertion: "1".into(),
                node: "/dev/example".into(),
                removable: true,
                filesystem: true,
                eject: true,
                stop: true,
                ..Default::default()
            }],
            calls: vec![],
            reject: None,
            swap: false,
        }
    }
    fn volume(&self) -> Volume {
        self.rows[0].clone()
    }
    fn mounted(&mut self) -> Volume {
        self.rows[0].roots.push(self.root.join("volume"));
        self.volume()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Provider for Fixture {
    fn list(&mut self) -> io::Result<Vec<Volume>> {
        Ok(self.rows.clone())
    }
    fn call(&mut self, v: &Volume, op: Operation, _: &AtomicBool) -> io::Result<()> {
        self.calls.push(op);
        if self.reject == Some(op) {
            return Err(io::Error::other("Provider refused"));
        }
        let item = self.rows.iter_mut().find(|n| n.same(v)).unwrap();
        match op {
            Operation::Mount => {
                item.roots.push(self.root.join("volume"));
                if self.swap {
                    item.insertion = "2".into()
                }
            }
            Operation::Unmount => item.roots.clear(),
            _ => (),
        }
        Ok(())
    }
}
fn active() -> AtomicBool {
    AtomicBool::new(false)
}
#[test]
fn ordered_snapshots() {
    let mut f = Fixture::new();
    let mut inv = Inventory::default();
    inv.reconcile(1, vec![]);
    let a = f.volume();
    assert!(inv.reconcile(3, vec![a.clone(), a.clone()]));
    assert!(!inv.reconcile(2, vec![]));
    assert_eq!(inv.rows.len(), 1);
    let b = f.mounted();
    assert!(inv.reconcile(4, vec![b.clone()]));
    assert_eq!(inv.next_event(), Some(b));
    assert!(inv.next_event().is_none());
    inv.reconcile(6, vec![]);
    inv.reconcile(5, vec![a]);
    assert!(inv.rows.is_empty())
}
#[test]
fn rejected_mount_retry() {
    let mut f = Fixture::new();
    let v = f.volume();
    f.reject = Some(Operation::Mount);
    assert!(volumes::mount(&mut f, &v, &active()).is_err());
    f.reject = None;
    assert!(volumes::mount(&mut f, &v, &AtomicBool::new(true)).is_err());
    assert_eq!(f.calls.len(), 1);
    let mounted = volumes::mount(&mut f, &v, &active()).unwrap();
    assert_eq!(mounted.mounted().unwrap(), f.root.join("volume"));
    f.rows.clear();
    assert!(volumes::mount(&mut f, &v, &active()).is_err());
}
#[test]
fn busy_unmount() {
    let mut f = Fixture::new();
    let v = f.mounted();
    assert!(volumes::remove(&mut f, &v, Operation::Unmount, true, &active()).is_err());
    assert!(f.calls.is_empty());
    f.reject = Some(Operation::Unmount);
    assert!(volumes::remove(&mut f, &v, Operation::Unmount, false, &active()).is_err());
    assert!(v.matches(&f.rows));
    f.reject = None;
    volumes::remove(&mut f, &v, Operation::Unmount, false, &active()).unwrap();
    assert!(f.volume().roots.is_empty())
}
#[test]
fn multi_volume_eject() {
    use Operation::*;
    let mut f = Fixture::new();
    let v = f.mounted();
    let mut other = v.clone();
    other.id = "second".into();
    f.rows.push(other);
    f.reject = Some(Eject);
    assert!(volumes::remove(&mut f, &v, Eject, false, &active()).is_err());
    assert_eq!(f.calls, [Unmount, Unmount, Eject]);
    let v = f.volume();
    volumes::remove(&mut f, &v, Stop, false, &active()).unwrap();
    assert_eq!(f.calls.last(), Some(&Stop))
}
#[test]
fn remote_listing() {
    let root = "smb://host/share";
    let f = remote::parse(
        root,
        None,
        "smb://host/share/a%20b\t1\t(regular)\nsmb://host/share/dir\t0\t(directory)\n",
    )
    .unwrap();
    assert!(f.entries[0].directory);
    assert!(remote::parse(root, None, "smb://host/share/dir\t0").is_err());
    assert!(remote::parse(root, None, "file:///etc\t0\t(directory)\n").is_err());
    assert!(remote::validate("sftp://name:pass@host/").is_err());
    assert!(remote::read(root.into(), None, false, &AtomicBool::new(true)).is_err());
}
#[test]
fn swapped_destination() {
    let mut f = Fixture::new();
    let v = f.volume();
    let path = f.root.join("one");
    fs::write(&path, "one").unwrap();
    let items = [Target::new(&path).unwrap()];
    f.swap = true;
    assert!(volumes::send_to(&mut f, &v, &items, &active()).is_err());
    let v = f.volume();
    f.rows[0].readonly = true;
    assert!(volumes::send_to(&mut f, &v, &items, &active()).is_err());
    f.rows[0].readonly = false;
    let (_, d) = volumes::send_to(&mut f, &v, &items, &active()).unwrap();
    fs::rename(&d.path, f.root.join("old")).unwrap();
    fs::create_dir(&d.path).unwrap();
    assert!(d.check(&items).is_err());
}
#[test]
fn one_handler_per_insertion() {
    let f = Fixture::new();
    let mut inv = Inventory::default();
    inv.reconcile(1, vec![]);
    let v = f.volume();
    let mut other = v.clone();
    other.id = "partition2".into();
    inv.reconcile(2, vec![v.clone(), other]);
    inv.reconcile(3, vec![v.clone()]);
    assert_eq!(inv.added.len(), 1);
    inv.reconcile(4, vec![]);
    assert!(inv.next_event().is_none());
    inv.reconcile(5, vec![v.clone()]);
    assert_eq!(inv.next_event(), Some(v));
}
#[test]
fn mount_and_browse() {
    let mut f = Fixture::new();
    let mut p = Policy::default();
    assert!(p.enabled(&f.volume()));
    assert!(p.mount && !p.browse && !p.autorun && p.commands.is_empty());
    assert!(p.needs_mount(&f.volume()));
    let v = f.mounted();
    assert!(matches!(media::choose(&v, &p).unwrap(), Suggestion::None));
    p.mount = false;
    p.browse = true;
    assert!(!p.needs_mount(&v));
    assert!(matches!(media::choose(&v, &p).unwrap(), Suggestion::Browse))
}
#[test]
fn software_requires_consent() {
    let mut f = Fixture::new();
    let v = f.mounted();
    let file = v.roots[0].join("autorun.sh");
    fs::write(&file, "inert").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
    let mut p = Policy::default();
    assert!(matches!(media::choose(&v, &p).unwrap(), Suggestion::None));
    p.autorun = true;
    let Suggestion::Run(t) = media::choose(&v, &p).unwrap() else {
        panic!()
    };
    fs::write(file, "replaced").unwrap();
    assert!(t.check().is_err());
    f.rows.clear();
    assert!(!v.matches(&f.rows));
}
#[test]
fn disc_selection() {
    let mut f = Fixture::new();
    let mut v = f.mounted();
    let mut p = Policy::default();
    for k in [Kind::Audio, Kind::Video, Kind::Blank] {
        p.commands.insert(k, k.key().into());
    }
    v.kinds.push(Kind::Audio);
    assert!(matches!(
        media::choose(&v, &p).unwrap(),
        Suggestion::Handler(Kind::Audio, _)
    ));
    fs::create_dir(v.roots[0].join("VIDEO_TS")).unwrap();
    assert!(matches!(
        media::choose(&v, &p).unwrap(),
        Suggestion::Handler(Kind::Video, _)
    ));
    v.kinds = vec![Kind::Blank];
    assert!(matches!(
        media::choose(&v, &p).unwrap(),
        Suggestion::Handler(Kind::Blank, _)
    ))
}
#[test]
fn usb_classification() {
    for (fields, kind) in [
        ("E:ID_GPHOTO2=1", Kind::Camera),
        ("ID_MEDIA_PLAYER=ipod", Kind::Player),
        ("ID_INPUT_KEYBOARD=1", Kind::Keyboard),
        ("ID_INPUT_TABLET=1", Kind::Tablet),
        ("ID_INPUT_MOUSE=1", Kind::Mouse),
        ("ID_USB_DRIVER=usblp", Kind::Printer),
    ] {
        assert_eq!(media::classify(fields), vec![kind]);
    }
    let mut v = Fixture::new().volume();
    v.kinds = media::classify("ID_GPHOTO2=1\nID_MEDIA_PLAYER=portable");
    let p = Policy::read(|_| false, |_| "/usr/bin/true".into());
    assert!(matches!(
        media::choose(&v, &p).unwrap(),
        Suggestion::Handler(Kind::Camera, _)
    ))
}
#[test]
fn command_validation() {
    let mut f = Fixture::new();
    let v = f.mounted();
    assert!(media::validate(&["/missing/helper".into()]).is_err());
    assert!(media::validate(&["/usr/bin/true".into(), "%q".into()]).is_err());
    let args = media::arguments(&v, &["/usr/bin/true".into(), "%d".into(), "%m".into()]).unwrap();
    assert_eq!(args[1], v.node);
    assert_eq!(args[2], v.roots[0]);
    let mut new = v.clone();
    new.insertion = "new".into();
    assert_eq!(v.profile(), new.profile());
}

#[test]
fn remote_names_are_literal() {
    let parent = "dav://server/Trips/";
    let name = "夏 #100%? &+.txt";
    let uri = remote::child(parent, name).unwrap();
    assert_eq!(
        uri,
        "dav://server/Trips/%E5%A4%8F%20%23100%25%3F%20%26%2B.txt"
    );
    let listing = format!("{uri}\t8\t(regular)\tetag::value=\"v1\" time::modified=1\n");
    let f = remote::parse(parent, None, &listing).unwrap();
    assert_eq!(f.entries[0].name, name);
    assert_eq!(f.entries[0].etag(), Some("\"v1\""));
    for bad in ["", ".", "..", "a/b", "a\\b", "a\0b", "a\nb"] {
        assert!(remote::child(parent, bad).is_err());
    }
    for component in ["%2F", "%2e%2E", "bad%", "%00", "%5c", "%zz"] {
        assert!(
            remote::parse(
                parent,
                None,
                &format!("{parent}{component}\t8\t(regular)\n")
            )
            .is_err()
        );
    }
    assert!(remote::parse(parent, None, &listing.repeat(2)).is_err());
}

#[test]
fn cancelled_network_write() {
    let folder = remote::parse("dav://host/", None, "").unwrap();
    assert_eq!(
        folder
            .apply(
                &remote::Change::NewFolder("unused".into()),
                &AtomicBool::new(true)
            )
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn provider_restart_is_not_hotplug() {
    let mut v = Fixture::new().volume();
    let mut inventory = Inventory::default();
    v.owner = ":1.10".into();
    inventory.reconcile(1, vec![v.clone()]);
    v.owner = ":1.12".into();
    inventory.reconcile(2, vec![v.clone()]);
    assert!(inventory.next_event().is_none());
    inventory.reconcile(3, vec![]);
    inventory.reconcile(4, vec![v.clone()]);
    assert_eq!(inventory.next_event(), Some(v));
}

#[test]
fn automatic_mount_eligibility() {
    let mut v = Fixture::new().volume();
    let defaults = Policy::default();
    assert!(defaults.needs_mount(&v));
    let disabled = Policy::read(|_| false, |_| String::new());
    assert!(!disabled.enabled(&v));
    v.manual_mount_only = true;
    assert!(!defaults.enabled(&v) && !defaults.needs_mount(&v));
    let mut partition = v.clone();
    partition.manual_mount_only = false;
    partition.id = "z".into();
    let mut inventory = Inventory::default();
    inventory.reconcile(1, vec![]);
    inventory.reconcile(2, vec![v.clone(), partition.clone()]);
    assert_eq!(inventory.next_event(), Some(partition));
    assert!(inventory.next_event().is_none());
    v.manual_mount_only = false;
    v.removable = false;
    assert!(!defaults.needs_mount(&v));
    v.removable = true;
    v.kinds.push(Kind::Blank);
    assert!(!defaults.needs_mount(&v));
}

// Observe only. Never mount, unmount or modify the specified drives.
#[test]
#[ignore = "requires mounted USB filesystem nodes and the real system bus"]
fn mounted_usb_inventory() {
    let devices = std::env::var("THUNAR_TEST_MOUNTED_USB").expect("specify mounted device nodes");
    assert!(!devices.trim().is_empty());
    let mut provider = volumes::system::System::default();
    let rows = provider.list().expect("read UDisks inventory");
    let mut inventory = Inventory::default();
    inventory.reconcile(1, rows.clone());
    inventory.reconcile(2, provider.list().unwrap());
    assert!(inventory.next_event().is_none());
    for node in devices.split_whitespace() {
        let disk = rows
            .iter()
            .find(|v| v.node == std::path::Path::new(node))
            .expect("missing USB volume");
        assert!(disk.filesystem && disk.removable);
        let mount = disk.mounted().unwrap();
        assert!(mount.is_dir());
        assert!(disk.matches(&inventory.rows));
        assert!(!Policy::default().needs_mount(disk));
        assert!(matches!(
            media::choose(disk, &Policy::default()).unwrap(),
            Suggestion::None
        ));
        println!(
            "{node} mounted, stable, manual_only={}",
            disk.manual_mount_only
        );
    }
}

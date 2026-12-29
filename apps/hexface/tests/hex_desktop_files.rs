//! Module: hexface.tests.hex_desktop_files
//! Purpose: Exercise directory/model/filter/metadata contracts with independent filesystem fixtures.
//! Created: 2026-12-09
//! Architecture: Temporary roots and explicit source descriptors avoid environment mutation.
use hexface::hex_desktop::{
    file_model::{Cache, MAX_FILES, Model, Source, Worker},
    icon_metadata::{self as metadata, Item},
    icon_policy::{Kind, Visibility},
    policy::{Policy, file_uri},
};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-files-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(p.join("config")).unwrap();
        Self(p)
    }
    fn source(&self) -> Source {
        Source {
            home: self.0.clone(),
            config: self.0.join("config"),
            data: vec![],
            override_directory: None,
            hints: self.0.join("hints.json"),
            languages: vec!["pt_BR".into(), "pt".into()],
            thumbnails: true,
            places: false,
            raster_edge: 64,
            raster_epoch: 0,
        }
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join("Desktop").join(n)
    }
    fn scan(&self, cache: &mut Cache) -> Vec<Item> {
        cache.scan(&self.source(), || Ok(())).unwrap().items
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            self.0.join("Desktop"),
            std::fs::Permissions::from_mode(0o700),
        );
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "File observer did not converge");
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn xdg_resolution_creation_refusal_and_literal_escaping_have_explicit_outcomes() {
    let f = Fixture::new();
    let mut source = f.source();
    assert_eq!(source.resolve().unwrap(), f.0.join("Desktop"));
    let mut cache = Cache::default();
    assert!(f.scan(&mut cache).is_empty());
    assert!(f.path("").is_dir());
    std::fs::write(
        f.0.join("config/user-dirs.dirs"),
        "XDG_DESKTOP_DIR=\"${HOME}/Desk \\\"quoted\\\"\"\n",
    )
    .unwrap();
    let expected = f.0.join("Desk \"quoted\"");
    assert_eq!(source.resolve().unwrap(), expected);
    cache.scan(&source, || Ok(())).unwrap();
    assert!(expected.is_dir());
    source.override_directory = Some(f.0.join("literal"));
    std::fs::write(source.override_directory.as_ref().unwrap(), b"preserve").unwrap();
    assert!(
        cache
            .scan(&source, || Ok(()))
            .err()
            .unwrap()
            .to_string()
            .contains("not a directory")
    );
    assert_eq!(
        std::fs::read(source.override_directory.as_ref().unwrap()).unwrap(),
        b"preserve"
    );
    source.override_directory = None;
    std::fs::write(
        f.0.join("config/user-dirs.dirs"),
        "XDG_DESKTOP_DIR=\"$(touch /tmp/should-never-run)\"\n",
    )
    .unwrap();
    assert!(source.resolve().is_err());
}
#[test]
fn non_utf8_names_links_backups_and_hidden_entries_keep_distinct_literal_uris() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    for n in ["normal.txt", ".hidden", "backup~"] {
        std::fs::write(f.path(n), b"data").unwrap();
    }
    let raw = std::ffi::OsString::from_vec(vec![b'a', 0xff]);
    std::fs::write(f.path("").join(&raw), b"x").unwrap();
    std::fs::write(f.path("a�"), b"y").unwrap();
    symlink("missing", f.path("broken")).unwrap();
    let items = f.scan(&mut cache);
    assert_eq!(items.len(), 6);
    assert_eq!(
        items.iter().map(|i| &i.uri).collect::<BTreeSet<_>>().len(),
        6
    );
    assert!(items.iter().any(|i| i.uri.ends_with("a%FF")));
    assert_eq!(
        items
            .iter()
            .filter(|i| matches!(i.kind, Kind::File { hidden: true }))
            .count(),
        2
    );
    let broken = items.iter().find(|i| i.name == "broken").unwrap();
    assert_eq!(broken.mime, "inode/symlink");
    assert!(broken.tooltip.contains("broken"));
    assert!(broken.emblems.iter().any(|s| s == "emblem-symbolic-link"));
}
#[test]
fn model_reconciliation_preserves_rename_identity_and_deduplicates_overwrites_and_hardlinks() {
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    std::fs::write(f.path("a"), b"a").unwrap();
    std::fs::write(f.path("b"), b"b").unwrap();
    let mut model = Model::default();
    let (initial, _) = model.reconcile(f.scan(&mut cache));
    let a = initial.iter().find(|i| i.name == "a").unwrap().id;
    let b = initial.iter().find(|i| i.name == "b").unwrap().id;
    std::fs::rename(f.path("a"), f.path("renamed")).unwrap();
    let (items, events) = model.reconcile(f.scan(&mut cache));
    assert_eq!(items.iter().find(|i| i.name == "renamed").unwrap().id, a);
    assert!(events.iter().any(|e| e.kind == "renamed"));
    std::fs::rename(f.path("renamed"), f.path("b")).unwrap();
    let (items, events) = model.reconcile(f.scan(&mut cache));
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, b);
    assert!(events.iter().any(|e| e.kind == "deleted" && e.id == a));
    std::fs::hard_link(f.path("b"), f.path("link")).unwrap();
    let (items, _) = model.reconcile(f.scan(&mut cache));
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].id, items[1].id);
}
#[test]
fn enumeration_denial_replacement_cancellation_and_resource_bounds_never_publish_partial_models() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    std::fs::set_permissions(f.path(""), std::fs::Permissions::from_mode(0)).unwrap();
    assert!(cache.scan(&f.source(), || Ok(())).is_err());
    std::fs::set_permissions(f.path(""), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        cache
            .scan(&f.source(), || Err(std::io::Error::other("cancelled")))
            .is_err()
    );
    std::fs::write(f.path("a"), b"x").unwrap();
    let calls = AtomicUsize::new(0);
    let moved = f.0.join("old");
    let result = cache.scan(&f.source(), || {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            std::fs::rename(f.path(""), &moved)?;
            std::fs::create_dir(f.path(""))?;
        }
        Ok(())
    });
    assert!(result.is_err());
    for n in 0..=MAX_FILES {
        std::fs::write(f.path(&n.to_string()), b"").unwrap();
    }
    assert!(
        cache
            .scan(&f.source(), || Ok(()))
            .err()
            .unwrap()
            .to_string()
            .contains("budget")
    );
}
#[test]
fn joined_observer_reconciles_bursts_attributes_xdg_changes_pause_and_shutdown() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let mut worker = Worker::new();
    worker.submit(f.source()).unwrap();
    until(|| worker.poll());
    std::fs::write(f.path("a"), b"first").unwrap();
    let a = until(|| {
        worker
            .poll()
            .filter(|s| s.items.iter().any(|i| i.name == "a"))
    });
    let id = a.items.iter().find(|i| i.name == "a").unwrap().id;
    std::fs::rename(f.path("a"), f.path("renamed")).unwrap();
    let changed = until(|| {
        worker
            .poll()
            .filter(|s| s.items.iter().any(|i| i.name == "renamed"))
    });
    assert_eq!(changed.items[0].id, id);
    std::fs::set_permissions(f.path("renamed"), std::fs::Permissions::from_mode(0o444)).unwrap();
    let attrs = until(|| {
        worker
            .poll()
            .filter(|s| s.events.iter().any(|e| e.kind == "changed"))
    });
    assert!(
        attrs.items[0]
            .emblems
            .iter()
            .any(|e| e == "emblem-readonly")
    );
    for n in 0..20 {
        std::fs::write(f.path(&format!("burst{n}")), b"").unwrap();
    }
    std::fs::remove_file(f.path("renamed")).unwrap();
    let burst = until(|| worker.poll().filter(|s| s.items.len() == 20));
    assert_eq!(
        burst
            .items
            .iter()
            .map(|i| &i.uri)
            .collect::<BTreeSet<_>>()
            .len(),
        20
    );
    std::fs::write(
        f.0.join("config/user-dirs.dirs"),
        "XDG_DESKTOP_DIR=\"$HOME/Other\"\n",
    )
    .unwrap();
    until(|| {
        worker.poll().filter(|s| {
            s.directory.as_deref() == Some(f.0.join("Other").as_path()) && s.items.is_empty()
        })
    });
    worker.pause();
    std::fs::write(f.0.join("Other/paused"), b"").unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(worker.poll().is_none());
    worker.submit(f.source()).unwrap();
    until(|| worker.poll().filter(|s| s.items.len() == 1));
    worker.shutdown();
    assert!(worker.poll().is_none());
    assert!(worker.submit(f.source()).is_err());
}
#[test]
fn built_in_icons_are_hidden_by_their_settings() {
    use hexface::hex_desktop::icon_policy::{BUILT_IN, SHOWN};
    use hexface::hex_desktop::shortcuts::Shortcut;
    let kinds = [
        Kind::Home,
        Kind::Filesystem,
        Kind::Shortcut(Shortcut::Documents),
        Kind::Shortcut(Shortcut::Settings),
        Kind::Trash,
    ];
    assert_eq!(kinds.each_ref().map(Kind::built_in), BUILT_IN.map(|(name, _)| Some(name)));
    assert_eq!(Kind::File { hidden: false }.built_in(), None);
    for (name, _) in BUILT_IN {
        let hidden = format!("{SHOWN}{name}");
        let known = Visibility::configured(true, |path, usual| usual && path != hidden);
        for (kind, (other, _)) in kinds.iter().zip(BUILT_IN) {
            let shown = known.accepts(kind, true);
            assert_eq!(shown, other != name && other != "home", "{name} {other}");
        }
    }
}

#[test]
fn visibility_covers_every_volume_mount_special_hidden_and_monitor_rule() {
    // The default desktop shows only Computer, Documents, Trash and Settings.
    let mut p = Visibility::default();
    assert!(p.accepts(&Kind::Filesystem, true) && p.accepts(&Kind::Trash, true));
    assert!(p.documents && p.settings);
    assert!(!p.accepts(&Kind::Home, true));
    assert!(!p.accepts(&Kind::Volume { class: Some("device".into()), removable: true }, true));
    p.home = true;
    assert!(p.accepts(&Kind::Home, true));
    p.home = false;
    assert!(!p.accepts(&Kind::Home, true));
    p.filesystem = false;
    assert!(!p.accepts(&Kind::Filesystem, true));
    p.trash = false;
    assert!(!p.accepts(&Kind::Trash, true));
    assert!(!p.accepts(&Kind::File { hidden: true }, true));
    p.hidden = true;
    assert!(p.accepts(&Kind::File { hidden: true }, true));
    assert!(!p.accepts(&Kind::File { hidden: false }, false));
    for (class, removable) in [
        (Some("network"), false),
        (Some("device"), true),
        (Some("device"), false),
        (Some("loop"), false),
        (None, false),
    ] {
        let kind = Kind::Volume {
            class: class.map(str::to_owned),
            removable,
        };
        let mut one = Visibility {
            removable: true,
            ..Visibility::default()
        };
        assert!(one.accepts(&kind, true));
        match (class, removable) {
            (Some("network"), _) => one.network = false,
            (Some("device"), true) => one.device = false,
            (Some("device"), false) => one.fixed = false,
            _ => one.unknown = false,
        }
        assert!(!one.accepts(&kind, true));
        one = Visibility {
            removable: true,
            ..Visibility::default()
        };
        one.removable = false;
        assert!(!one.accepts(&kind, true));
    }
    assert!(!p.accepts(
        &Kind::Volume {
            class: Some("other".into()),
            removable: true
        },
        true
    ));
    for scheme in ["gphoto2", "mtp", "cdda"] {
        assert!(!p.accepts(
            &Kind::Mount {
                scheme: scheme.into(),
                removable: true,
                local: false
            },
            true
        ));
    }
    let mut p = Visibility {
        removable: true,
        ..Visibility::default()
    };
    p.device = false;
    p.fixed = false;
    p.network = false;
    assert!(p.accepts(
        &Kind::Mount {
            scheme: "file".into(),
            removable: true,
            local: true
        },
        true
    ));
    assert!(!p.accepts(
        &Kind::Mount {
            scheme: "file".into(),
            removable: false,
            local: true
        },
        true
    ));
    assert!(!p.accepts(
        &Kind::Mount {
            scheme: "smb".into(),
            removable: false,
            local: false
        },
        true
    ));
    let outputs = BTreeSet::from(["A".into(), "B".into()]);
    assert_eq!(p.owner(Some("B"), Some("A"), &outputs), Some("B"));
    p.primary_only = true;
    assert_eq!(p.owner(Some("B"), Some("A"), &outputs), Some("A"));
    p.primary_only = false;
    assert_eq!(p.owner(Some("absent"), Some("B"), &outputs), Some("B"));
    assert_eq!(p.owner(None, None, &outputs), None);
}
#[test]
fn localized_launcher_presentation_is_not_its_path_or_execution_authority() {
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    let path = f.path("literal.desktop");
    std::fs::write(&path,"[Desktop Entry]\nType=Application\nName=English\nName[pt_BR]=Nome local\nComment[pt]=Comentário\nIcon=missing.png\nExec=touch /tmp/never-run\nNoDisplay=true\nOnlyShowIn=XFCE;\n").unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert_eq!(item.label, "Nome local");
    assert_eq!(item.name, "literal.desktop");
    assert_eq!(item.path.as_deref(), Some(path.as_path()));
    assert!(item.tooltip.starts_with("Comentário\nName: Nome local"));
    assert!(matches!(item.kind, Kind::File { hidden: false }));
    assert!(item.icons.iter().any(|i| i == "missing"));
    std::fs::write(&path, "[Desktop Entry]\nName=Changed\nNotShowIn=XFCE;\n").unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert_eq!(item.label, "Changed");
    assert!(matches!(item.kind, Kind::File { hidden: true }));
    assert_eq!(
        metadata::languages("pt_BR.UTF-8:de_DE@euro"),
        ["pt_BR", "pt", "de_DE@euro", "de_DE", "de"]
    );
}
#[test]
fn hidden_list_and_native_decorative_metadata_update_without_removing_model_identity() {
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    std::fs::write(f.path("file.txt"), b"x").unwrap();
    std::fs::write(f.path(".hidden"), b"file.txt\n").unwrap();
    let uri = file_uri(&f.path("file.txt")).unwrap();
    std::fs::write(&f.source().hints,serde_json::to_vec(&serde_json::json!({"version":1,"items":{uri.clone():{"emblems":["emblem-favorite"],"monitor":"B"}}})).unwrap()).unwrap();
    let initial = f.scan(&mut cache);
    let item = initial.iter().find(|i| i.name == "file.txt").unwrap();
    assert!(matches!(item.kind, Kind::File { hidden: true }));
    assert_eq!(item.assigned.as_deref(), Some("B"));
    assert!(item.emblems.contains(&"emblem-favorite".into()));
    std::fs::write(&f.source().hints, b"{bad").unwrap();
    let s = cache.scan(&f.source(), || Ok(())).unwrap();
    assert!(!s.diagnostics.is_empty());
    assert_eq!(
        s.items
            .iter()
            .find(|i| i.name == "file.txt")
            .unwrap()
            .assigned
            .as_deref(),
        Some("B")
    );
    std::fs::remove_file(&f.source().hints).unwrap();
    std::fs::remove_file(f.path(".hidden")).unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert_eq!(item.assigned, None);
    assert!(!item.emblems.contains(&"emblem-favorite".into()));
    assert!(matches!(item.kind, Kind::File { hidden: false }));
    let p = Policy::parse(&serde_json::json!({"version":1,"icon_order":[".hidden","file.txt"]}))
        .unwrap();
    assert_eq!(p.icon_order[0], ".hidden");
}
#[test]
fn custom_file_icons_and_folder_art_invalidate_by_revision_with_stable_fallbacks() {
    use hexface::{
        color::RgbProfile,
        geometry::PixelDimensions,
        png::{PngEncodeOptions, encode_png_rgba},
        surface::RgbaPixel,
    };
    let f = Fixture::new();
    let mut cache = Cache::default();
    f.scan(&mut cache);
    let icon = f.0.join("custom.png");
    let encode = |red| {
        encode_png_rgba(
            PixelDimensions::new(2, 2).unwrap(),
            &[RgbaPixel::new(red, 0, 0, 255); 4],
            RgbProfile::Srgb,
            PngEncodeOptions::default(),
        )
        .unwrap()
        .into_bytes()
    };
    std::fs::write(&icon, encode(180)).unwrap();
    std::fs::write(
        f.path("launcher.desktop"),
        format!("[Desktop Entry]\nName=Launcher\nIcon={}\n", icon.display()),
    )
    .unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert_eq!(item.custom.unwrap().surface().pixel(0, 0).unwrap().red, 180);
    std::fs::write(&icon, encode(40)).unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert_eq!(item.custom.unwrap().surface().pixel(0, 0).unwrap().red, 40);
    let linked = f.0.join("linked.png");
    std::os::unix::fs::symlink(&icon, &linked).unwrap();
    std::fs::write(
        f.path("launcher.desktop"),
        format!(
            "[Desktop Entry]\nName=Launcher\nIcon={}\n",
            linked.display()
        ),
    )
    .unwrap();
    assert_eq!(
        f.scan(&mut cache)
            .pop()
            .unwrap()
            .custom
            .unwrap()
            .surface()
            .pixel(0, 0)
            .unwrap()
            .red,
        40
    );
    std::fs::write(&icon, encode(75)).unwrap();
    assert_eq!(
        f.scan(&mut cache)
            .pop()
            .unwrap()
            .custom
            .unwrap()
            .surface()
            .pixel(0, 0)
            .unwrap()
            .red,
        75
    );
    std::fs::remove_file(&icon).unwrap();
    let item = f.scan(&mut cache).pop().unwrap();
    assert!(item.custom.is_none());
    assert!(item.error.is_some());
    assert!(item.icons.contains(&"image-missing".into()));
    std::fs::write(&icon, encode(95)).unwrap();
    assert_eq!(
        f.scan(&mut cache)
            .pop()
            .unwrap()
            .custom
            .unwrap()
            .surface()
            .pixel(0, 0)
            .unwrap()
            .red,
        95
    );

    std::fs::create_dir(f.path("folder")).unwrap();
    std::fs::write(f.path("folder/Folder.jpg"), encode(90)).unwrap();
    let items = f.scan(&mut cache);
    assert!(
        items
            .iter()
            .find(|i| i.name == "folder")
            .unwrap()
            .custom
            .is_some()
    );
}

#[test]
fn changed_mime_database_invalidates_cached_file_type_and_preserves_literal_identity() {
    let f = Fixture::new();
    let mut source = f.source();
    let data = f.0.join("data");
    std::fs::create_dir_all(data.join("mime")).unwrap();
    source.data = vec![data.clone()];
    let mut cache = Cache::default();
    cache.scan(&source, || Ok(())).unwrap();
    std::fs::write(f.path("file.port"), b"payload").unwrap();
    std::fs::write(data.join("mime/globs2"), "80:application/x-hex-a:*.port\n").unwrap();
    let first = cache.scan(&source, || Ok(())).unwrap().items.pop().unwrap();
    assert_eq!(first.mime, "application/x-hex-a");
    std::fs::write(data.join("mime/globs2"), "80:application/x-hex-b:*.port\n").unwrap();
    let next = cache.scan(&source, || Ok(())).unwrap().items.pop().unwrap();
    assert_eq!(next.mime, "application/x-hex-b");
    assert_eq!(next.uri, first.uri);
    assert!(next.icons.contains(&"application-x-hex-b".into()));
}

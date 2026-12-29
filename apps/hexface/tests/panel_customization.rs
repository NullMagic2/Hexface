//! Module: hexface.tests.panel_customization
//! Purpose: Verify panel appearance bounds, stable item moves, row packing and edit rollback.
//! Created: 2026-12-06
//! Architecture: Temporary native records and explicit geometry exercise policy without a live
//! display or user configuration; image fixtures use the installed SDK's Rust PNG encoder.

use hexface::desktop_panel::PanelItems;
use hexface::geometry::{PixelDimensions, PixelRect};
use hexface::panel_customization::*;
use hexface::panel_plugins::{
    PanelPluginRegistry, PluginSettings, SeparatorSettings, SeparatorStyle,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    directory: PathBuf,
    config: PathBuf,
    panels: PanelItems,
    plugins: PanelPluginRegistry,
    store: PanelCustomizationStore,
}

impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-customization-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("scales.json");
        let mut panels = PanelItems::default();
        panels.bind_panels(&["a".into(), "b".into()]).unwrap();
        panels.panel_mut("a").unwrap().launchers = vec![
            "first.desktop".into(),
            "same.desktop".into(),
            "same.desktop".into(),
        ];
        panels.panel_mut("b").unwrap().launchers = vec!["target.desktop".into()];
        let mut plugins = PanelPluginRegistry::default();
        plugins.bind_outputs(&["a".into(), "b".into()]).unwrap();
        let mut store = PanelCustomizationStore::default();
        store.synchronize(&panels, &plugins).unwrap();
        Self {
            directory,
            config,
            panels,
            plugins,
            store,
        }
    }

    fn save(&self) {
        self.panels
            .save(&PanelItems::path_for(&self.config))
            .unwrap();
        self.plugins
            .save(&PanelPluginRegistry::path_for(&self.config))
            .unwrap();
        self.store
            .save(&PanelCustomizationStore::path_for(&self.config))
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn appearance_validates_colors_pngs_css_escaping_and_opaque_fallback() {
    let fixture = Fixture::new();
    let path = fixture.directory.join("quoted \" background.png");
    let pixels = vec![hexface::surface::RgbaPixel::new(19, 110, 170, 255); 4];
    let png = hexface::png::encode_png_rgba(
        PixelDimensions::new(2, 2).unwrap(),
        &pixels,
        hexface::color::RgbProfile::Srgb,
        Default::default(),
    )
    .unwrap();
    std::fs::write(&path, png.bytes()).unwrap();
    let mut appearance = PanelAppearance {
        style: BackgroundStyle::Image,
        image: Some(path),
        color: "#102030".into(),
        foreground: "#ddeeff".into(),
        enter_opacity: 80,
        leave_opacity: 40,
    };
    appearance.validate().unwrap();
    appearance.image_ready().unwrap();
    let css = appearance.css("panel-fixture", true);
    assert!(css.contains("%22"));
    assert!(!css.contains("quoted \""));
    hexface::css::CssProvider::new()
        .load_from_data(&css, 601)
        .unwrap();
    assert_eq!(appearance.effective_opacity(false, false), 100);
    assert_eq!(appearance.effective_opacity(true, false), 100);
    assert_eq!(appearance.effective_opacity(false, true), 40);
    assert_eq!(appearance.effective_opacity(true, true), 80);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let mut invalid = appearance.clone();
        invalid.image = Some(
            fixture
                .directory
                .join(std::ffi::OsString::from_vec(vec![0xff])),
        );
        assert!(invalid.validate().is_err());
    }
    appearance.color = "red;opacity:0".into();
    assert!(appearance.validate().is_err());
    appearance.color = "#102030".into();
    appearance.enter_opacity = 101;
    assert!(appearance.validate().is_err());
    appearance.enter_opacity = 80;
    let corrupt = fixture.directory.join("corrupt.png");
    std::fs::write(&corrupt, b"invalid PNG").unwrap();
    appearance.image = Some(corrupt);
    assert!(appearance.image_ready().is_err());
    appearance.image = Some(fixture.directory.join("absent.png"));
    assert!(appearance.image_ready().is_err());
    appearance.image = Some(fixture.directory.clone());
    assert!(appearance.image_ready().is_err());
    #[cfg(unix)]
    {
        let fifo = fixture.directory.join("background-fifo.png");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        appearance.image = Some(fifo);
        assert!(appearance.image_ready().is_err());
    }
    assert!(
        appearance
            .css("panel-fixture", false)
            .contains("background-image:none")
    );
}

#[test]
fn synchronized_items_keep_duplicate_launcher_identities_and_preserve_user_order() {
    let mut f = Fixture::new();
    let ids = f.store.panels["a"]
        .launchers
        .iter()
        .map(|l| l.id)
        .collect::<Vec<_>>();
    let clock = f
        .plugins
        .instances
        .iter()
        .find(|i| i.output == "a")
        .unwrap()
        .id;
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "a",
            &PanelItemId::Plugin(clock),
            Some(&PanelItemId::Builtin(BuiltinItem::Applications)),
        )
        .unwrap();
    assert!(!f.store.synchronize(&f.panels, &f.plugins).unwrap());
    assert_eq!(f.store.panels["a"].items[0].id, PanelItemId::Plugin(clock));
    f.panels
        .panel_mut("a")
        .unwrap()
        .launchers
        .insert(0, "new.desktop".into());
    assert!(f.store.synchronize(&f.panels, &f.plugins).unwrap());
    let now = &f.store.panels["a"].launchers;
    assert_eq!(now.iter().skip(1).map(|l| l.id).collect::<Vec<_>>(), ids);
    assert_ne!(now[0].id, ids[0]);
    f.save();
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&f.config)).unwrap(),
        f.store
    );
}

#[test]
fn external_service_reorders_keep_item_slots_packing_and_launcher_identities() {
    let mut f = Fixture::new();
    let separator = f.plugins.add("a", "separator").unwrap();
    f.store.synchronize(&f.panels, &f.plugins).unwrap();
    let clock = f
        .plugins
        .instances
        .iter()
        .find(|p| p.output == "a")
        .unwrap()
        .id;
    let launchers = f.store.panels["a"].launchers.clone();
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "a",
            &PanelItemId::Plugin(clock),
            Some(&PanelItemId::Launcher(launchers[1].id)),
        )
        .unwrap();
    f.store
        .configure_item(
            "a",
            &PanelItemId::Plugin(clock),
            ItemPacking {
                minimum_size: 59,
                row_span: 2,
                expand: false,
            },
            false,
        )
        .unwrap();
    f.store
        .configure_item(
            "a",
            &PanelItemId::Launcher(launchers[0].id),
            ItemPacking {
                minimum_size: 47,
                row_span: 1,
                expand: true,
            },
            true,
        )
        .unwrap();
    let before = f.store.panels["a"].items.clone();
    let others: Vec<_> = f
        .plugins
        .instances
        .iter()
        .filter(|p| p.output == "a")
        .collect();
    let others = others.iter().map(|p| PanelItemId::Plugin(p.id));
    let others: Vec<_> = others
        .filter(|id| *id != PanelItemId::Plugin(separator))
        .collect();
    for _ in &others {
        f.plugins.move_by(separator, -1).unwrap();
    }
    f.panels.panel_mut("a").unwrap().launchers.rotate_left(1);
    assert!(f.store.synchronize(&f.panels, &f.plugins).unwrap());
    let after = &f.store.panels["a"].items;
    let expected_plugins = [vec![PanelItemId::Plugin(separator)], others].concat();
    let expected_launchers = [
        PanelItemId::Launcher(launchers[1].id),
        PanelItemId::Launcher(launchers[2].id),
        PanelItemId::Launcher(launchers[0].id),
    ];
    assert_eq!(
        after
            .iter()
            .filter(|i| matches!(i.id, PanelItemId::Plugin(_)))
            .map(|i| i.id.clone())
            .collect::<Vec<_>>(),
        expected_plugins
    );
    assert_eq!(
        after
            .iter()
            .filter(|i| matches!(i.id, PanelItemId::Launcher(_)))
            .map(|i| i.id.clone())
            .collect::<Vec<_>>(),
        expected_launchers
    );
    for (old, new) in before.iter().zip(after) {
        assert_eq!(
            std::mem::discriminant(&old.id),
            std::mem::discriminant(&new.id)
        );
        if matches!(old.id, PanelItemId::Builtin(_)) {
            assert_eq!(old, new);
        }
        assert_eq!(old, after.iter().find(|i| i.id == old.id).unwrap());
    }
    assert!(!f.store.synchronize(&f.panels, &f.plugins).unwrap());
}

#[test]
fn complete_bar_provider_moves_mirror_legacy_service_order_and_survive_reload() {
    let mut f = Fixture::new();
    let separator = f.plugins.add("a", "separator").unwrap();
    f.store.synchronize(&f.panels, &f.plugins).unwrap();
    let items = f.plugins.instances.iter();
    let others = items.filter(|p| p.output == "a" && p.id != separator);
    let mut expected: Vec<_> = others.map(|p| p.id).collect();
    expected.insert(0, separator);
    let other_before = f
        .plugins
        .instances
        .iter()
        .filter(|p| p.output == "b")
        .cloned()
        .collect::<Vec<_>>();
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "a",
            &PanelItemId::Plugin(separator),
            Some(&PanelItemId::Builtin(BuiltinItem::Applications)),
        )
        .unwrap();
    assert_eq!(
        f.plugins
            .instances
            .iter()
            .filter(|p| p.output == "a")
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        f.plugins
            .instances
            .iter()
            .filter(|p| p.output == "b")
            .cloned()
            .collect::<Vec<_>>(),
        other_before
    );
    assert!(!f.store.synchronize(&f.panels, &f.plugins).unwrap());
    let mut expected: Vec<_> = other_before.iter().map(|p| p.id).collect();
    expected.insert(0, separator);
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "b",
            &PanelItemId::Plugin(separator),
            Some(&PanelItemId::Builtin(BuiltinItem::Applications)),
        )
        .unwrap();
    assert_eq!(
        f.plugins
            .instances
            .iter()
            .filter(|p| p.output == "b")
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        expected
    );
    f.save();
    let mut reloaded =
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&f.config)).unwrap();
    let registry = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config)).unwrap();
    assert!(!reloaded.synchronize(&f.panels, &registry).unwrap());
    assert_eq!(reloaded, f.store);
}

#[test]
fn cross_panel_plugins_and_launchers_keep_ids_settings_and_destination_order() {
    let mut f = Fixture::new();
    let id = f.plugins.add("a", "separator").unwrap();
    let settings = PluginSettings::Separator(SeparatorSettings {
        style: SeparatorStyle::Dots,
        expand: true,
        size: 29,
    });
    f.plugins.configure(id, settings.clone()).unwrap();
    f.store.synchronize(&f.panels, &f.plugins).unwrap();
    let first = f.store.panels["b"].items[0].id.clone();
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "b",
            &PanelItemId::Plugin(id),
            Some(&first),
        )
        .unwrap();
    assert_eq!(f.store.panels["b"].items[0].id, PanelItemId::Plugin(id));
    let moved = f.plugins.instances.iter().find(|p| p.id == id).unwrap();
    assert_eq!(moved.output, "b");
    assert_eq!(moved.settings, settings);
    let launcher = f.store.panels["a"].launchers[1].id;
    let target = f.store.panels["b"].launchers[0].id;
    f.store
        .move_item(
            &mut f.panels,
            &mut f.plugins,
            "a",
            "b",
            &PanelItemId::Launcher(launcher),
            Some(&PanelItemId::Launcher(target)),
        )
        .unwrap();
    assert_eq!(f.store.panels["b"].launchers[0].id, launcher);
    assert_eq!(
        f.panels.for_panel("b").unwrap().launchers,
        ["same.desktop", "target.desktop"]
    );
    assert_eq!(
        f.panels.for_panel("a").unwrap().launchers,
        ["first.desktop", "same.desktop"]
    );
    assert!(!f.store.synchronize(&f.panels, &f.plugins).unwrap());
}

#[test]
fn old_shared_slot_keeps_only_the_power_indicator() {
    let slot = PanelItemId::parse("builtin:actions").unwrap();
    assert_eq!(slot, PanelItemId::Builtin(BuiltinItem::PowerIndicator));
    assert_eq!(slot.key(), "builtin:power-manager-plugin");
}

#[test]
fn builtins_enforce_destination_uniqueness_and_locked_layouts_reject_mutation() {
    let mut f = Fixture::new();
    let id = PanelItemId::Builtin(BuiltinItem::ShowDesktop);
    let before = (f.store.clone(), f.panels.clone(), f.plugins.clone());
    assert!(
        f.store
            .move_item(&mut f.panels, &mut f.plugins, "a", "b", &id, None)
            .is_err()
    );
    assert_eq!(
        (f.store.clone(), f.panels.clone(), f.plugins.clone()),
        before
    );
    f.store
        .configure_item("b", &id, Default::default(), false)
        .unwrap();
    f.store
        .move_item(&mut f.panels, &mut f.plugins, "a", "b", &id, None)
        .unwrap();
    assert!(
        !f.store.panels["a"]
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .enabled
    );
    assert!(f.store.panels["b"].items.last().unwrap().enabled);
    f.store.panels.get_mut("b").unwrap().locked = true;
    let before = f.store.clone();
    assert!(
        f.store
            .configure_item(
                "b",
                &id,
                ItemPacking {
                    expand: true,
                    ..Default::default()
                },
                true
            )
            .is_err()
    );
    assert!(
        f.store
            .move_item(&mut f.panels, &mut f.plugins, "b", "a", &id, None)
            .is_err()
    );
    assert_eq!(f.store, before);
}

#[test]
fn row_packing_preserves_order_full_row_spans_and_nonoverlapping_cells() {
    let make = |kind, span| PanelItem {
        id: PanelItemId::Builtin(kind),
        enabled: true,
        packing: ItemPacking {
            row_span: span,
            ..Default::default()
        },
    };
    let items = [
        make(BuiltinItem::Applications, 1),
        make(BuiltinItem::Workspaces, 1),
        make(BuiltinItem::Tasks, 0),
        make(BuiltinItem::PowerIndicator, 1),
    ];
    let cells = pack_items(&items, 3).unwrap();
    assert_eq!(
        cells,
        [
            ItemCell {
                major: 0,
                cross: 0,
                span: 1
            },
            ItemCell {
                major: 0,
                cross: 1,
                span: 1
            },
            ItemCell {
                major: 1,
                cross: 0,
                span: 3
            },
            ItemCell {
                major: 2,
                cross: 0,
                span: 1
            }
        ]
    );
    assert!(pack_items(&items, 0).is_err());
    let mut f = Fixture::new();
    let original = f.store.clone();
    assert!(
        f.store
            .configure_item(
                "a",
                &items[0].id,
                ItemPacking {
                    minimum_size: MAX_ITEM_SIZE + 1,
                    ..Default::default()
                },
                true
            )
            .is_err()
    );
    assert_eq!(f.store, original);
}

#[test]
fn drop_markers_follow_actual_rows_and_clip_to_visible_panel_bounds() {
    let id1 = PanelItemId::Builtin(BuiltinItem::Applications);
    let id2 = PanelItemId::Builtin(BuiltinItem::Tasks);
    let bounds = PixelRect::new(640, 120, 200, 64).unwrap();
    let items = [
        ItemBounds {
            id: id1.clone(),
            bounds: PixelRect::new(640, 120, 80, 32).unwrap(),
        },
        ItemBounds {
            id: id2.clone(),
            bounds: PixelRect::new(640, 152, 80, 32).unwrap(),
        },
    ];
    let first = drop_position(&items, 650, 125, true, bounds).unwrap();
    assert_eq!(first.before, Some(id1));
    assert_eq!(first.marker, PixelRect::new(640, 120, 2, 32).unwrap());
    let second = drop_position(&items, 650, 160, true, bounds).unwrap();
    assert_eq!(second.before, Some(id2));
    assert_eq!(second.marker, PixelRect::new(640, 152, 2, 32).unwrap());
    let end = drop_position(&items, 730, 160, true, bounds).unwrap();
    assert_eq!(end.before, None);
    assert_eq!(end.marker, PixelRect::new(720, 152, 2, 32).unwrap());
    let filled = [ItemBounds {
        id: PanelItemId::Builtin(BuiltinItem::Tasks),
        bounds,
    }];
    let append = drop_position(&filled, 839, 170, true, bounds).unwrap();
    assert_eq!(append.before, None);
    assert_eq!(append.marker, PixelRect::new(838, 120, 2, 64).unwrap());
    let vertical = PixelRect::new(640, 120, 64, 200).unwrap();
    let filled = [ItemBounds {
        id: PanelItemId::Builtin(BuiltinItem::Tasks),
        bounds: vertical,
    }];
    assert_eq!(
        drop_position(&filled, 650, 319, false, vertical)
            .unwrap()
            .marker,
        PixelRect::new(640, 318, 64, 2).unwrap()
    );
}

#[test]
fn commit_rejects_concurrent_and_invalid_edits_before_publication() {
    let f = Fixture::new();
    f.save();
    let custom = PanelCustomizationStore::path_for(&f.config);
    let panels = PanelItems::path_for(&f.config);
    let plugins = PanelPluginRegistry::path_for(&f.config);
    let original = [
        std::fs::read(&custom).unwrap(),
        std::fs::read(&panels).unwrap(),
        std::fs::read(&plugins).unwrap(),
    ];
    let mut updated = f.store.clone();
    updated.panels.get_mut("a").unwrap().locked = true;
    let mut changed_panels = f.panels.clone();
    changed_panels.panel_mut("a").unwrap().height = Some(60);
    let mut invalid_plugins = f.plugins.clone();
    invalid_plugins.instances[0].id = 0;
    assert!(
        commit_customization(
            &f.config,
            &f.store,
            &updated,
            &f.panels,
            &changed_panels,
            &f.plugins,
            &invalid_plugins
        )
        .is_err()
    );
    for (index, path) in [&custom, &panels, &plugins].into_iter().enumerate() {
        assert_eq!(std::fs::read(path).unwrap(), original[index]);
    }
    let mut concurrent = f.store.clone();
    concurrent.panels.get_mut("b").unwrap().locked = true;
    concurrent.save(&custom).unwrap();
    assert!(
        commit_customization(
            &f.config, &f.store, &updated, &f.panels, &f.panels, &f.plugins, &f.plugins
        )
        .is_err()
    );
    assert_eq!(PanelCustomizationStore::load(&custom).unwrap(), concurrent);
}

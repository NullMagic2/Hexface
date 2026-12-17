//! Module: hexface.tests.panel_applications
//! Purpose: Exercise XDG menus, desktop visibility and launcher argument/drop policy.
//! Created: 2026-12-07
//! Architecture: Temporary XDG trees and argument-recording processes verify application policy
//! independently of native widgets; composition/profile tests cover persisted preferences.

use hexface::desktop_panel::PanelItems;
use hexface::panel_applications::*;
use hexface::panel_customization::*;
use hexface::panel_plugins::PanelPluginRegistry;
use hexface::uri_launcher::DesktopDirectories;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hexface-applications-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, data: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }
    fn desktop(&self, id: &str, extra: &str) -> PathBuf {
        self.write(
            &format!("user/applications/{id}"),
            &format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/true %U\n{extra}\n"),
        )
    }
    fn dirs(&self) -> DesktopDirectories {
        DesktopDirectories {
            data: vec![self.0.join("user"), self.0.join("system")],
            config: vec![self.0.join("config"), self.0.join("etc")],
            desktops: vec!["XFCE".into(), "Hexface".into()],
        }
    }
    fn menu(&self, body: &str) -> MenuInventory {
        self.write("config/menus/xfce-applications.menu", body);
        MenuInventory::load(&self.dirs(), &[], &Default::default()).unwrap()
    }
    fn entry(&self, exec: &str) -> ApplicationEntry {
        let p = self.desktop("test.desktop", &format!("Exec={exec}"));
        ApplicationEntry::read("test.desktop", &p, &self.dirs().desktops, &[])
            .unwrap()
            .unwrap()
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn ids(nodes: &[MenuNode]) -> Vec<String> {
    nodes
        .iter()
        .flat_map(|n| match n {
            MenuNode::Application(id) => vec![id.clone()],
            MenuNode::Menu { children, .. } => ids(children),
            _ => vec![],
        })
        .collect()
}

#[test]
fn menu_categories_boolean_rules_layout_and_localized_internal_names() {
    let t = Tree::new();
    t.desktop("editor.desktop", "Categories=Utility;TextEditor;");
    t.desktop("hidden.desktop", "Categories=Utility;\nNoDisplay=true");
    t.desktop("net.desktop", "Categories=Network;");
    t.write("user/desktop-directories/tools.directory","[Desktop Entry]\nType=Directory\nName=Tools\nName[pt_BR]=Ferramentas\nIcon=applications-utilities\n");
    let menu=t.write("custom.menu",r#"<!DOCTYPE Menu PUBLIC "-//freedesktop//DTD Menu 1.0//EN" "http://example.invalid/menu.dtd"><Menu><Name>Root</Name><DefaultAppDirs/><DefaultDirectoryDirs/><Menu><Name>Tools</Name><Directory>tools.directory</Directory><Include><And><Category>Utility</Category><Not><Filename>hidden.desktop</Filename></Not></And></Include></Menu><Include><Category>Network</Category></Include><Layout><Filename>net.desktop</Filename><Separator/><Menuname>Tools</Menuname></Layout></Menu>"#);
    let i = MenuInventory::load(
        &t.dirs(),
        &["pt_BR".into()],
        &ApplicationsSettings {
            custom_file: Some(menu),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ids(&i.model.entries), ["net.desktop", "editor.desktop"]);
    assert!(
        matches!(&i.model.entries[2],MenuNode::Menu{id,name,..}if id=="Tools"&&name=="Ferramentas")
    );
}
#[test]
fn user_hidden_entries_mask_system_and_desktop_visibility_filters() {
    let t = Tree::new();
    t.write(
        "system/applications/masked.desktop",
        "[Desktop Entry]\nType=Application\nName=System\nExec=/bin/true\n",
    );
    t.desktop("masked.desktop", "Hidden=true");
    t.desktop("other.desktop", "OnlyShowIn=GNOME;");
    t.desktop("excluded.desktop", "NotShowIn=Hexface;");
    t.desktop(
        "unavailable.desktop",
        "TryExec=/nonexistent/hexface-program",
    );
    t.desktop("shown.desktop", "OnlyShowIn=XFCE;");
    let i = t.menu("<Menu><Name>All</Name><DefaultAppDirs/><Include><All/></Include></Menu>");
    assert_eq!(ids(&i.model.entries), ["shown.desktop"]);
    assert!(!i.catalog.entries.contains_key("masked.desktop"));
}
#[test]
fn menu_merges_parent_files_directories_and_deleted_submenus() {
    let t = Tree::new();
    t.desktop("a.desktop", "Categories=Utility;");
    t.desktop("b.desktop", "Categories=Network;");
    t.write("etc/menus/xfce-applications.menu","<Menu><Name>Root</Name><Menu><Name>Tools</Name><Include><Category>Utility</Category></Include></Menu></Menu>");
    t.write("config/menus/xfce-applications-merged/network.menu","<Menu><Name>Root</Name><Menu><Name>Network</Name><Include><Category>Network</Category></Include></Menu></Menu>");
    let i=t.menu("<Menu><Name>Root</Name><DefaultAppDirs/><MergeFile type='parent'/><DefaultMergeDirs/><Menu><Name>Tools</Name><Deleted/></Menu></Menu>");
    assert_eq!(ids(&i.model.entries), ["b.desktop"], "{:?}", i.model);
}
#[test]
fn menu_and_new_deleted_or_hidden_entries_refresh_revision() {
    let t = Tree::new();
    t.desktop("one.desktop", "Categories=Utility;");
    let i = t.menu("<Menu><Name>Root</Name><DefaultAppDirs/><Include><All/></Include></Menu>");
    t.desktop("two.desktop", "Categories=Network;");
    let j = MenuInventory::load(&t.dirs(), &[], &Default::default()).unwrap();
    assert_ne!(i.model.revision, j.model.revision);
    assert_eq!(ids(&j.model.entries).len(), 2);
    t.desktop("one.desktop", "Hidden=true");
    std::fs::remove_file(t.0.join("user/applications/two.desktop")).unwrap();
    let k = MenuInventory::load(&t.dirs(), &[], &Default::default()).unwrap();
    assert!(k.model.entries.is_empty());
    assert_ne!(j.model.revision, k.model.revision);
}
#[test]
fn menu_rejects_cycles_entities_oversized_and_malformed_documents() {
    let t = Tree::new();
    let p = t.write(
        "cycle.menu",
        "<Menu><Name>Root</Name><MergeFile>cycle.menu</MergeFile></Menu>",
    );
    let settings = ApplicationsSettings {
        custom_file: Some(p.clone()),
        ..Default::default()
    };
    assert!(MenuInventory::load(&t.dirs(), &[], &settings).is_err());
    for body in [
        "<!DOCTYPE Menu [<!ENTITY x 'X'>]><Menu><Name>&x;</Name></Menu>",
        "<Menu><Name>X</Menu>",
        "<Menu><Name>&external;</Name></Menu>",
    ] {
        std::fs::write(&p, body).unwrap();
        assert!(MenuInventory::load(&t.dirs(), &[], &settings).is_err());
    }
    std::fs::write(&p, vec![b' '; MAX_MENU_BYTES + 1]).unwrap();
    assert!(MenuInventory::load(&t.dirs(), &[], &settings).is_err());
}
fn commands(plan: LaunchPlan) -> Vec<CommandPlan> {
    let LaunchPlan::Commands(v) = plan else {
        panic!("expected command plan")
    };
    v
}
#[test]
fn exec_multi_uri_quoting_literal_percent_name_icon_and_desktop_path() {
    let t = Tree::new();
    let a = t.entry(r#"/bin/echo "two words" 'literal $(touch /tmp/unwanted)' %% %c %k %i %U"#);
    let uris = vec![
        "file:///tmp/a%20b".into(),
        "https://example.invalid/item?q=a%20b".into(),
    ];
    let mut a = a;
    a.name = "Named App".into();
    a.icon = Some("app-icon".into());
    let c = commands(launch_plan(&a, &uris, None).unwrap());
    assert_eq!(c.len(), 1);
    assert_eq!(
        c[0].argv,
        [
            "/bin/echo",
            "two words",
            "literal $(touch /tmp/unwanted)",
            "%",
            "Named App",
            a.path.to_str().unwrap(),
            "--icon",
            "app-icon",
            &uris[0],
            &uris[1]
        ]
    );
}
#[test]
fn exec_single_file_launches_each_operand_and_multi_file_decodes_spaces() {
    let t = Tree::new();
    let uris = vec![
        "file:///tmp/first%20file".into(),
        "file:///tmp/second".into(),
    ];
    let a = t.entry("/bin/echo %f");
    let c = commands(launch_plan(&a, &uris, None).unwrap());
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].argv, ["/bin/echo", "/tmp/first file"]);
    let a = t.entry("/bin/echo %F");
    let c = commands(launch_plan(&a, &uris, None).unwrap());
    assert_eq!(c[0].argv, ["/bin/echo", "/tmp/first file", "/tmp/second"]);
    assert!(launch_plan(&a, &["https://example.invalid/file".into()], None).is_err());
}
#[test]
fn no_operand_launch_removes_fields_and_invalid_drops_or_exec_never_plan() {
    let t = Tree::new();
    let a = t.entry("/bin/echo --fixed %F");
    assert_eq!(
        commands(launch_plan(&a, &[], None).unwrap())[0].argv,
        ["/bin/echo", "--fixed"]
    );
    for exec in [
        "/bin/echo %F %u",
        "/bin/echo pre%U",
        "/bin/echo %x",
        "/bin/echo %",
        "/bin/echo \"bad",
    ] {
        assert!(launch_plan(&t.entry(exec), &[], None).is_err(), "{exec}");
    }
    for uri in [
        "relative/path",
        "file:///tmp/line\nnext",
        "file:///tmp/bad%ZZ",
    ] {
        assert!(validate_uris(&[uri.into()]).is_err(), "{uri}");
    }
    assert!(validate_uris(&[]).is_err());
    assert!(launch_plan(&t.entry("/bin/true"), &["file:///tmp/x".into()], None).is_err());
}
#[test]
fn desktop_actions_and_dbus_preserve_original_identity_and_uri_vector() {
    let t = Tree::new();
    let p=t.desktop("org.example.Test.desktop","DBusActivatable=true\nActions=New;\n[Desktop Action New]\nName=New window\nExec=/bin/echo --new");
    let a = ApplicationEntry::read("org.example.Test.desktop", &p, &[], &[])
        .unwrap()
        .unwrap();
    let u = vec![
        "file:///tmp/one".into(),
        "https://example.invalid/two".into(),
    ];
    assert!(
        matches!(launch_plan(&a,&u,None).unwrap(),LaunchPlan::Bus{name,uris,action:None}if name=="org.example.Test"&&uris==u)
    );
    assert!(
        matches!(launch_plan(&a,&[],Some("New")).unwrap(),LaunchPlan::Bus{action:Some(s),..}if s=="New")
    );
    assert!(launch_plan(&a, &[], Some("Removed")).is_err());
}
#[test]
fn actual_exec_records_distinct_arguments_cwd_and_no_invented_operand() {
    let t = Tree::new();
    let record = t.0.join("argv.json");
    let script=t.write("record.py","import sys,os,json\nwith open(sys.argv[1]+'.tmp', 'w') as f: json.dump([os.getcwd(),sys.argv[2:]],f)\nos.replace(sys.argv[1]+'.tmp', sys.argv[1])\n");
    let mut a = t.entry(&format!(
        "/usr/bin/python3 \"{}\" \"{}\" \"fixed words\" %F",
        script.display(),
        record.display()
    ));
    a.directory = Some(t.0.clone());
    let uris = vec!["file:///tmp/space%20name".into(), "file:///tmp/two".into()];
    execute_plan(launch_plan(&a, &uris, None).unwrap(), ":nonexistent-test").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !record.is_file() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!([t.0, ["fixed words", "/tmp/space name", "/tmp/two"]])
    );
    std::fs::remove_file(&record).unwrap();
    execute_plan(launch_plan(&a, &[], None).unwrap(), ":nonexistent-test").unwrap();
    while !record.is_file() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!([t.0, ["fixed words"]]));
}
#[test]
fn composition_three_upgrades_with_exact_backup_and_profiles_preserve_menu_groups() {
    let t = Tree::new();
    let config = t.0.join("scales.json");
    let path = PanelCustomizationStore::path_for(&config);
    let mut panels = PanelItems::default();
    panels.bind_panels(&["OUT".into()]).unwrap();
    panels.panels.get_mut("OUT").unwrap().launchers = vec!["one.desktop".into()];
    panels.save(&PanelItems::path_for(&config)).unwrap();
    let plugins = PanelPluginRegistry::default();
    plugins
        .save(&PanelPluginRegistry::path_for(&config))
        .unwrap();
    let mut store = PanelCustomizationStore::default();
    store.synchronize(&panels, &plugins).unwrap();
    store.save(&path).unwrap();
    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["version"] = 3.into();
    let p = old["panels"]["OUT"].as_object_mut().unwrap();
    p.remove("applications");
    p.remove("launcher_settings");
    let bytes = serde_json::to_vec(&old).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut migrated = PanelCustomizationStore::load(&path).unwrap();
    let p = migrated.panels.get_mut("OUT").unwrap();
    p.applications.title = "Programs".into();
    let id = p.launchers[0].id;
    p.launcher_settings.insert(
        id,
        LauncherSettings {
            entries: vec!["two.desktop".into()],
            ..Default::default()
        },
    );
    migrated.save(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("scales.panel-customization.json.pre-v4-0.bak")).unwrap(),
        bytes
    );
    let profile = t.0.join("profile.json");
    hexface::panel_profiles::export_profile(&config, &profile).unwrap();
    let other = t.0.join("other/scales.json");
    hexface::panel_profiles::ProfilePlan::preview(&other, &profile, &["OUT".into()])
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&other)).unwrap(),
        migrated
    );
}
#[test]
fn moving_group_between_panels_keeps_preferences_and_removal_prunes_them() {
    let mut panels = PanelItems::default();
    panels.bind_panels(&["A".into(), "B".into()]).unwrap();
    panels.panels.get_mut("A").unwrap().launchers = vec!["one.desktop".into()];
    let mut plugins = PanelPluginRegistry::default();
    let mut store = PanelCustomizationStore::default();
    store.synchronize(&panels, &plugins).unwrap();
    let id = store.panels["A"].launchers[0].id;
    let s = LauncherSettings {
        entries: vec!["two.desktop".into()],
        ..Default::default()
    };
    store
        .panels
        .get_mut("A")
        .unwrap()
        .launcher_settings
        .insert(id, s.clone());
    store
        .move_item(
            &mut panels,
            &mut plugins,
            "A",
            "B",
            &PanelItemId::Launcher(id),
            None,
        )
        .unwrap();
    assert_eq!(store.panels["B"].launcher_settings[&id], s);
    assert!(store.panels["A"].launcher_settings.is_empty());
    panels.panels.get_mut("B").unwrap().launchers.clear();
    store.synchronize(&panels, &plugins).unwrap();
    assert!(store.panels["B"].launcher_settings.is_empty());
}

#[test]
fn xml_profile_maps_application_preferences_and_preserves_launcher_group_identity() {
    let t = Tree::new();
    let source=t.write("input.xml",r#"<channel name="xfce4-panel" version="1.0"><property name="panels" type="array"><value type="int" value="1"/><property name="panel-1" type="empty"><property name="plugin-ids" type="array"><value type="int" value="2"/><value type="int" value="3"/></property></property></property><property name="plugins" type="empty"><property name="plugin-2" type="string" value="applicationsmenu"><property name="show-generic-names" type="bool" value="true"/><property name="show-menu-icons" type="bool" value="false"/><property name="button-title" type="string" value="Programs"/><property name="custom-menu" type="bool" value="true"/><property name="custom-menu-file" type="string" value="/tmp/fixture.menu"/></property><property name="plugin-3" type="string" value="launcher"><property name="items" type="array"><value type="string" value="one.desktop"/><value type="string" value="two.desktop"/></property><property name="move-first" type="bool" value="true"/><property name="disable-tooltips" type="bool" value="true"/><property name="arrow-position" type="uint" value="5"/></property></property></channel>"#);
    let config = t.0.join("scales.json");
    let plan =
        hexface::panel_profiles::ProfilePlan::preview(&config, &source, &["OUT".into()]).unwrap();
    assert!(!plan.diagnostics.iter().any(|s| s.contains("unmapped")));
    plan.apply().unwrap();
    let store = PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&config)).unwrap();
    let p = &store.panels["OUT"];
    assert_eq!(p.applications.title, "Programs");
    assert!(p.applications.generic_names);
    assert!(!p.applications.icons);
    assert_eq!(
        p.applications.custom_file,
        Some(PathBuf::from("/tmp/fixture.menu"))
    );
    assert_eq!(p.launchers.len(), 1);
    let s = &p.launcher_settings[&p.launchers[0].id];
    assert_eq!(s.entries, ["two.desktop"]);
    assert!(s.move_first && s.internal_arrow);
    assert!(!s.tooltips);
}

#[test]
fn menu_moves_merge_targets_and_unallocated_ignores_layout_declaration_order() {
    let t = Tree::new();
    t.desktop("root.desktop", "Categories=Root;");
    t.desktop("tool.desktop", "Categories=Utility;");
    t.desktop("other.desktop", "Categories=Uncategorized;");
    let i=t.menu("<Menu><Name>Root</Name><DefaultAppDirs/><Menu><Name>Other</Name><OnlyUnallocated/><Include><All/></Include></Menu><Menu><Name>Tools</Name><Include><Category>Utility</Category></Include></Menu><Menu><Name>Destination</Name><Menu><Name>Renamed</Name><Include><Filename>root.desktop</Filename></Include></Menu></Menu><Include><Category>Root</Category></Include><Move><Old>Tools</Old><New>Destination/Renamed</New></Move></Menu>");
    let other = i
        .model
        .entries
        .iter()
        .find_map(|n| match n {
            MenuNode::Menu { id, children, .. } if id == "Other" => Some(children),
            _ => None,
        })
        .unwrap();
    assert_eq!(ids(other), ["other.desktop"]);
    assert!(
        !i.model
            .entries
            .iter()
            .any(|n| matches!(n,MenuNode::Menu{id,..}if id=="Tools"))
    );
    let destination = i
        .model
        .entries
        .iter()
        .find_map(|n| match n {
            MenuNode::Menu { id, children, .. } if id == "Destination" => Some(children),
            _ => None,
        })
        .unwrap();
    assert_eq!(ids(destination), ["root.desktop", "tool.desktop"]);
}

#[test]
fn idle_menu_skips_reloading_but_observes_new_roots_edits_and_removals() {
    let tree = Tree::new();
    let dirs = tree.dirs();
    let custom = tree.write("config/custom.menu", "<Menu/>");
    let mut watch = MenuWatch::default();
    assert!(watch.changed(&dirs, Some(&custom)));
    tree.write("config/display-scales.json.edit.lock", "");
    let staged = tree.write("config/staged.tmp", "<Menu><Name>Apps</Name></Menu>");
    assert!(!watch.changed(&dirs, Some(&custom)));
    std::fs::rename(staged, &custom).unwrap();
    assert!(watch.changed(&dirs, Some(&custom)));
    assert!(!watch.changed(&dirs, Some(&custom)));
    assert!(watch.changed(&dirs, None));
    assert!(!watch.changed(&dirs, None));
    let file = tree.desktop("nested/entry.desktop", "");
    assert!(watch.changed(&dirs, None));
    assert!(!watch.changed(&dirs, None));
    std::thread::sleep(std::time::Duration::from_millis(10));
    tree.desktop("nested/entry.desktop", "Hidden=true");
    assert!(watch.changed(&dirs, None));
    std::fs::remove_file(file).unwrap();
    assert!(watch.changed(&dirs, None));
    assert!(!watch.changed(&dirs, None));
}

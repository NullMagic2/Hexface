//! Module: hexface.tests.hex_desktop_menus
//! Purpose: Verify source-derived menu grouping, receipt fences and XDG launch context.
//! Created: 2026-12-10
//! Architecture: Pure scenes and disposable XDG roots encode golden rules discovered in
//! Garcon/libxfce4windowing. These are source-derived cases, not an executed C differential.
#[cfg(feature = "desktop-applications-menu")]
use hexface::panel_applications::{self as pa, MenuNode as N};
use hexface::{
    geometry::PixelRect,
    hex_desktop::{applications_menu as app, window_icons, window_menu as wm},
    uri_launcher::DesktopDirectories,
};
#[cfg(feature = "desktop-applications-menu")]
use std::time::{Duration, Instant};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-menus-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn write(&self, name: &str, bytes: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        p
    }
    fn dirs(&self) -> DesktopDirectories {
        DesktopDirectories {
            config: vec![self.0.join("config")],
            data: vec![self.0.join("data")],
            desktops: vec!["GNOME".into()],
        }
    }
    fn desktop(&self, id: &str, extra: &str) {
        self.write(
            &format!("data/applications/{id}.desktop"),
            &format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/true\n{extra}\n"),
        );
    }
    fn menu(&self, body: &str) {
        self.write("config/menus/xfce-applications.menu", body);
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn w(id: u32, space: Option<u32>) -> wm::Window {
    wm::Window {
        client: window_icons::Window {
            id,
            title: format!("literal <{id}>_&"),
            class: "Fixture".into(),
            pid: Some(id),
            workspace: space,
            minimized: false,
            skip: false,
            bounds: PixelRect::new(0, 0, 100, 100).unwrap(),
            icon: vec![],
        },
        urgent: false,
        shaded: false,
        skip_pager: false,
    }
}
fn scene() -> wm::Scene {
    wm::Scene {
        authority: Some(wm::Authority {
            selection: 10,
            check: 11,
        }),
        count: 3,
        current: 1,
        names: vec!["One".into(), "Two".into(), "Three".into()],
        active: Some(2),
        windows: vec![w(2, Some(1)), w(1, Some(0)), w(3, None)],
        activate: true,
        switch: true,
        resize: true,
    }
}
fn window_ids(nodes: &[wm::Node]) -> Vec<u32> {
    nodes
        .iter()
        .flat_map(|n| match n {
            wm::Node::Item {
                operation: wm::Operation::Activate(w),
                ..
            } => vec![w.client.id],
            wm::Node::Submenu { children, .. } => window_ids(children),
            _ => vec![],
        })
        .collect()
}
#[test]
fn source_defaults_group_stacking_order_and_repeat_pinned_on_each_workspace() {
    let s = scene();
    assert_eq!(
        window_ids(&wm::nodes(&s, &Default::default())),
        [1, 3, 2, 3, 3]
    );
    let d = wm::Settings::default();
    assert!(!d.submenus && !d.urgent && !d.sticky_once);
}
#[test]
fn current_workspace_sticky_once_and_urgent_section_are_independent() {
    let mut s = scene();
    s.windows[1].urgent = true;
    let p = wm::Settings {
        all: false,
        sticky_once: true,
        urgent: true,
        ..Default::default()
    };
    let n = wm::nodes(&s, &p);
    assert_eq!(window_ids(&n), [2, 3, 1]);
    assert!(n.contains(&wm::Node::Header("Urgent Windows".into())));
    let p = wm::Settings { all: true, ..p };
    assert_eq!(window_ids(&wm::nodes(&s, &p)), [1, 2, 3, 1]);
}
#[test]
fn skip_both_pager_and_tasklist_empty_submenus_and_literal_state_captions() {
    let mut s = scene();
    s.windows[0].skip_pager = true;
    s.windows[1].client.skip = true;
    s.windows[2].client.minimized = true;
    let p = wm::Settings {
        submenus: true,
        ..Default::default()
    };
    let n = wm::nodes(&s, &p);
    assert_eq!(window_ids(&n), [3, 3, 3]);
    assert!(
        matches!(&n[0],wm::Node::Submenu{children,..}if matches!(&children[0],wm::Node::Item{caption,..}if caption=="[literal <3>_&]"))
    );
    s.windows.clear();
    assert_eq!(
        wm::nodes(&s, &p)
            .iter()
            .filter(|n| matches!(n,wm::Node::Submenu{children,..}if children.is_empty()))
            .count(),
        3
    );
}
#[test]
fn unsupported_wm_actions_and_single_workspace_removal_never_become_enabled() {
    let mut s = scene();
    s.authority = None;
    let n = wm::nodes(&s, &Default::default());
    assert!(
        n.iter()
            .all(|n| !matches!(n, wm::Node::Item { enabled: true, .. }))
    );
    s.authority = Some(wm::Authority {
        selection: 10,
        check: 11,
    });
    s.count = 1;
    s.current = 0;
    s.names.truncate(1);
    assert!(wm::qualify(&s, &s, &wm::Operation::Remove).is_err());
    s.count = hexface::workspaces::MAX_WORKSPACES;
    assert!(wm::qualify(&s, &s, &wm::Operation::Add).is_err());
    s.current = 0;
    s.windows = (0..100).map(|id| w(id + 100, None)).collect();
    assert_eq!(
        wm::nodes(&s, &Default::default()),
        vec![wm::Node::Header(
            "Window list exceeds menu item limit".into()
        )]
    );
}
#[test]
fn receipt_rejects_replaced_wm_topology_target_and_missing_capability() {
    let s = scene();
    let op = wm::Operation::Activate(s.windows[1].clone());
    assert!(wm::qualify(&s, &s, &op).is_ok());
    for mode in 0..6 {
        let mut c = s.clone();
        match mode {
            0 => c.authority.as_mut().unwrap().selection += 1,
            1 => c.authority.as_mut().unwrap().check += 1,
            2 => c.names[0] = "replacement".into(),
            3 => c.windows[1].client.pid = Some(999),
            4 => {
                c.windows.remove(1);
            }
            _ => {
                c.switch = false;
            }
        };
        assert!(wm::qualify(&s, &c, &op).is_err(), "mode {mode}");
    }
}
#[test]
fn workspace_actions_target_last_and_do_not_depend_on_active_workspace() {
    let s = scene();
    let n = wm::nodes(&s, &Default::default());
    assert!(n.iter().any(|n|matches!(n,wm::Node::Item{caption,operation:wm::Operation::Remove,..}if caption=="Remove Workspace \"Three\"")));
    let mut c = s.clone();
    c.current = 2;
    assert!(wm::qualify(&s, &c, &wm::Operation::Remove).is_ok());
    c.count -= 1;
    assert!(wm::qualify(&s, &c, &wm::Operation::Remove).is_err());
}
#[cfg(feature = "desktop-applications-menu")]
#[test]
fn applications_require_real_backend_and_force_xfce_visibility() {
    let t = Tree::new();
    assert!(app::load(&t.dirs(), &[]).is_err());
    t.desktop("xfce", "OnlyShowIn=XFCE;");
    t.desktop("gnome", "OnlyShowIn=GNOME;");
    t.desktop("hidden", "Hidden=true");
    t.desktop("missing", "TryExec=/nonexistent-hexface");
    t.menu("<Menu><Name>Root</Name><DefaultAppDirs/><Include><All/></Include></Menu>");
    let i = app::load(&t.dirs(), &[]).unwrap();
    assert!(app::contains(&i.model.entries, "xfce.desktop"));
    for id in ["gnome", "hidden", "missing"] {
        assert!(!app::contains(&i.model.entries, &format!("{id}.desktop")));
    }
}
#[cfg(feature = "desktop-applications-menu")]
#[test]
fn layout_merge_excludes_explicit_items_even_after_merge() {
    let t = Tree::new();
    for id in ["a", "b", "c"] {
        t.desktop(id, "");
    }
    t.menu("<Menu><Name>Root</Name><DefaultAppDirs/><Include><All/></Include><Layout><Merge type=\"files\"/><Separator/><Filename>a.desktop</Filename></Layout></Menu>");
    let i = app::load(&t.dirs(), &[]).unwrap();
    assert_eq!(
        i.model.entries,
        vec![
            N::Application("b.desktop".into()),
            N::Application("c.desktop".into()),
            N::Separator,
            N::Application("a.desktop".into())
        ]
    );
}
#[cfg(feature = "desktop-applications-menu")]
#[test]
fn menu_revision_and_membership_change_even_when_desktop_entry_is_unchanged() {
    let t = Tree::new();
    t.desktop("a", "");
    t.menu("<Menu><Name>Root</Name><Include><All/></Include></Menu>");
    let a = app::load(&t.dirs(), &[]).unwrap();
    t.menu("<Menu><Name>Root</Name><Include><All/></Include><Exclude><Filename>a.desktop</Filename></Exclude></Menu>");
    let b = app::load(&t.dirs(), &[]).unwrap();
    assert_ne!(a.model.revision, b.model.revision);
    assert_eq!(a.catalog.entries, b.catalog.entries);
    assert!(!app::contains(&b.model.entries, "a.desktop"));
}
#[cfg(feature = "desktop-applications-menu")]
#[test]
fn launch_keeps_display_timestamp_cwd_and_literal_arguments() {
    let t = Tree::new();
    let output = t.0.join("argv.json");
    let script=t.write("record.py","import os,sys,json\njson.dump([sys.argv[1:],os.getcwd(),os.environ.get('DISPLAY'),os.environ.get('DESKTOP_STARTUP_ID')],open(sys.argv[1],'w'))\n");
    let path=t.write("launch.desktop",&format!("[Desktop Entry]\nType=Application\nName=Literal <caption>_&\nIcon=utilities-terminal\nExec=/usr/bin/python3 {} {} %c %% %i\nPath={}\n",script.display(),output.display(),t.0.display()));
    let entry = pa::ApplicationEntry::read("launch.desktop", &path, &["XFCE".into()], &[])
        .unwrap()
        .unwrap();
    pa::execute_plan_with_context(
        pa::launch_plan(&entry, &[], None).unwrap(),
        ":555",
        Some(1234),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while !output.is_file() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let v: serde_json::Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    assert_eq!(v[0][1], "Literal <caption>_&");
    assert_eq!(v[0][2], "%");
    assert_eq!(v[0][3], "--icon");
    assert_eq!(v[1], t.0.to_str().unwrap());
    assert_eq!(v[2], ":555");
    assert_eq!(v[3], "_TIME1234");
}

#[cfg(not(feature = "desktop-applications-menu"))]
#[test]
fn no_menu_build_exposes_no_application_backend() {
    let t = Tree::new();
    t.desktop("a", "");
    t.menu("<Menu><Name>Root</Name><Include><All/></Include></Menu>");
    assert!(
        app::load(&t.dirs(), &[])
            .err()
            .unwrap()
            .to_string()
            .contains("disabled at build time")
    );
}

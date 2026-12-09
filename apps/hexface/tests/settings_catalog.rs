//! Module: hexface.tests.settings_catalog
//! Purpose: Verify live XDG settings discovery, category/search and checked standalone commands.
//! Created: 2026-12-07
//! Architecture: Temporary desktop entries and argument-recording processes avoid host settings.

use hexface::settings_catalog::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Files(PathBuf);
impl Files {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hexface-settings-discovery-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(p.join("user")).unwrap();
        std::fs::create_dir_all(p.join("system")).unwrap();
        Self(p)
    }

    fn entry(&self, root: &str, id: &str, body: &str) {
        std::fs::write(self.0.join(root).join(id),format!("[Desktop Entry]\nType=Application\nName=Fixture\nExec=/usr/bin/true\nCategories=Settings;X-XFCE-HardwareSettings;\n{body}")).unwrap();
    }

    fn catalog(&self) -> SettingsCatalog {
        SettingsCatalog::load(
            &[self.0.join("user"), self.0.join("system")],
            &["XFCE".into(), "Hexface".into()],
            &["pt_BR".into(), "pt".into()],
        )
        .unwrap()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_discovery_respects_xdg_overrides_visibility_tryexec_and_manager_hidden() {
    let f = Files::new();
    f.entry("system", "masked.desktop", "");
    f.entry("user", "masked.desktop", "Hidden=true");
    for (id, body) in [
        ("noshow.desktop", "NoDisplay=true"),
        ("other.desktop", "OnlyShowIn=GNOME;"),
        ("excluded.desktop", "NotShowIn=XFCE;"),
        ("missing.desktop", "TryExec=/nonexistent/hextk-fixture"),
        ("hidden.desktop", "X-XfceSettingsManagerHidden=true"),
        ("notsettings.desktop", "Categories=Utility;"),
    ] {
        f.entry("user", id, body);
    }
    f.entry("user", "visible.desktop", "Name=Visible");
    let c = f.catalog();
    let external = c
        .modules
        .iter()
        .filter(|m| matches!(m.launch, SettingsLaunch::Desktop(_)))
        .collect::<Vec<_>>();
    assert_eq!(external.len(), 1);
    assert_eq!(external[0].id, "visible.desktop");
    assert!(
        c.modules
            .iter()
            .any(|m| m.id == "hexface-native-display-modes")
    );
}

#[test]
fn settings_search_uses_localized_name_description_keywords_and_category() {
    let f = Files::new();
    f.entry(
        "user",
        "display-test.desktop",
        "Name[pt_BR]=Vídeo\nComment[pt_BR]=Painel de testes\nKeywords[pt_BR]=tela;monitor;\n",
    );
    let c = f.catalog();
    let m = c
        .modules
        .iter()
        .find(|m| m.id == "display-test.desktop")
        .unwrap();
    assert_eq!(m.name, "Vídeo");
    assert!(m.matches("VÍDEO monitor", "hardware"));
    assert!(m.matches("painel tela", "Hardware"));
    assert!(!m.matches("monitor", "Personal"));
    assert!(!m.matches("unrelated", ""));
    assert!(c.categories().contains("Hardware"));
}

#[test]
fn missing_malformed_or_embedded_only_commands_are_explicit_without_hiding_other_modules() {
    let f = Files::new();
    f.entry(
        "user",
        "missing.desktop",
        "Exec=/nonexistent/settings-module",
    );
    f.entry("user", "broken.desktop", "Exec=\"unterminated");
    f.entry(
        "user",
        "socket.desktop",
        "Exec=/usr/bin/true --socket-id=%u\nX-XfcePluggable=true",
    );
    f.entry("user", "standalone.desktop", "X-XfcePluggable=true");
    let c = f.catalog();
    for id in ["missing.desktop", "broken.desktop", "socket.desktop"] {
        assert!(
            c.modules
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .unavailable
                .is_some()
        );
    }
    let m = c
        .modules
        .iter()
        .find(|m| m.id == "standalone.desktop")
        .unwrap();
    assert!(m.standalone_notice && m.unavailable.is_none());
}

#[test]
fn discovery_revalidates_removed_or_changed_settings_entries_before_launch() {
    let f = Files::new();
    f.entry("user", "live.desktop", "Name=First");
    let c = f.catalog();
    let old = c.modules.iter().find(|m| m.id == "live.desktop").unwrap();
    f.entry("user", "live.desktop", "Name=Changed");
    assert!(f.catalog().revalidate(old).is_err());
    std::fs::remove_file(f.0.join("user/live.desktop")).unwrap();
    assert!(f.catalog().revalidate(old).is_err());
}

#[test]
fn standalone_launch_preserves_quoted_arguments_and_never_adds_socket_or_shell_syntax() {
    let f = Files::new();
    let script = f.0.join("record.sh");
    let output = f.0.join("args");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \\\"$@\\\" > '{}'\n",
            output.display()
        )
        .replace("\\\"", "\""),
    )
    .unwrap();
    f.entry("user","record.desktop",&format!("Name=Recorder\nExec=/bin/sh \"{}\" \"space argument\" literal\\;token\nX-XfcePluggable=true",script.display()));
    let c = f.catalog();
    let module = c.modules.iter().find(|m| m.id == "record.desktop").unwrap();
    let SettingsLaunch::Desktop(entry) = &module.launch else {
        panic!()
    };
    let plan = hexface::panel_applications::launch_plan(entry, &[], None).unwrap();
    hexface::panel_applications::execute_plan(plan, ":private-fixture").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !output.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let args = std::fs::read_to_string(output).unwrap();
    assert!(args.contains("space argument"));
    assert!(!args.contains("--socket-id"));
}

#[test]
fn non_settings_entries_and_exec_arguments_do_not_impersonate_native_modules() {
    let f = Files::new();
    f.entry(
        "user",
        "foreign.desktop",
        "Exec=/bin/echo hextk-desktop-session\nName=Foreign preferences",
    );
    let c = f.catalog();
    assert!(c.modules.iter().any(|m| m.id == "foreign.desktop"));
    let displays = c
        .modules
        .iter()
        .find(|m| m.id == "hexface-native-display-modes")
        .unwrap();
    assert_eq!(
        displays.launch,
        SettingsLaunch::Native("display-modes".into())
    );
    assert!(displays.matches("resolution primary", "Hardware"));
}

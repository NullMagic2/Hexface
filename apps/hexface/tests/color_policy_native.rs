//! Module: hexface.tests.color_policy_native
//! Purpose: Observe one native owner, immutable revisions and real renderer subscriptions.
//! Created: 2026-12-08
//! Architecture: Private Xorg/D-Bus fixtures and independent SDK connections inspect live policy.
extern crate hexface as hex_toolkit;
#[path = "support/color_fixture.rs"]
mod data;
mod wm_contracts_support;
use hexface::color_policy::*;
use hexface::x11::*;
use std::{
    fs,
    process::{Command, Stdio},
    sync::Arc,
};
use wm_contracts_support::*;
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
fn store(f: &Fixture) -> ColorStore {
    ColorStore::for_config(&f.directory.join("scales.json"))
}
fn publisher(f: &Fixture) -> ColorPublisher {
    ColorPublisher::connect(&f.server.name(), &f.directory.join("scales.json")).unwrap()
}
fn asset(f: &Fixture, gamma: Option<u16>, padding: usize) -> u32 {
    let p = f.directory.join("fixture.icc");
    fs::write(&p, data::profile(gamma, padding)).unwrap();
    store(f).import(&p, "Fixture").unwrap()
}
fn assign(f: &Fixture, p: &mut ColorPublisher, connector: &str, id: u32) {
    let live = p.outputs().unwrap();
    store(f)
        .edit(|c| {
            let d = c.device_for_edit(&live, connector)?;
            c.assign(d, id, true)
        })
        .unwrap();
}
fn client(f: &Fixture, role: &str) -> ColorClient {
    ColorClient::connect(&f.server.name(), role).unwrap()
}
fn cli(f: &Fixture, args: &[&str]) -> std::process::Output {
    let base = f.application("--panel");
    let mut c = Command::new(PROGRAM);
    for (k, v) in base.get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    c.args(["--display", &f.server.name(), "--config"])
        .arg(f.directory.join("scales.json"))
        .args(args)
        .output()
        .unwrap()
}
fn json(output: std::process::Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn two_outputs_publish_one_revision_and_reuse_unchanged_profile_objects() {
    let mut f = Fixture::new();
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "hexface1280x800"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY1",
            "--mode",
            "hexface1280x800",
            "--pos",
            "1280x0",
            "--fb",
            "2560x800",
        ],
    );
    let a = asset(&f, None, 0);
    let b = asset(&f, Some(512), 0);
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", a);
    assign(&f, &mut p, "DUMMY1", b);
    assert!(p.reconcile().unwrap());
    let mut x = client(&f, "renderer-a");
    let mut y = client(&f, "renderer-b");
    x.refresh().unwrap();
    y.refresh().unwrap();
    let old = x.current.clone().unwrap();
    assert_eq!(old.token, y.current.as_ref().unwrap().token);
    assert_eq!(
        old.plan
            .outputs
            .iter()
            .map(|o| o.profile)
            .collect::<Vec<_>>(),
        vec![Some(a), Some(b)]
    );
    let unchanged = old.plan.outputs[0].output.id;
    let profile = old.profile_for(unchanged).unwrap().unwrap().clone();
    assert!(!p.reconcile().unwrap());
    assign(&f, &mut p, "DUMMY1", a);
    p.reconcile().unwrap();
    x.refresh().unwrap();
    y.refresh().unwrap();
    let new = x.current.as_ref().unwrap();
    assert!(new.token.revision > old.token.revision);
    assert_eq!(new.token, y.current.as_ref().unwrap().token);
    assert!(Arc::ptr_eq(
        &profile,
        new.profile_for(unchanged).unwrap().unwrap()
    ));
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "1280x800"],
    );
    p.reconcile().unwrap();
    x.refresh().unwrap();
    assert_eq!(x.current.as_ref().unwrap().plan.outputs.len(), 1);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY1",
            "--mode",
            "hexface1280x800",
            "--pos",
            "1280x0",
            "--fb",
            "2560x800",
        ],
    );
    p.reconcile().unwrap();
    x.refresh().unwrap();
    assert_eq!(x.current.as_ref().unwrap().plan.outputs.len(), 2);
    let previous = p.token.unwrap();
    drop(p);
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    x.refresh().unwrap();
    assert!(x.current.as_ref().unwrap().token.revision > previous.revision);
    assert!(
        x.current
            .as_ref()
            .unwrap()
            .plan
            .outputs
            .iter()
            .all(|o| o.profile == Some(a))
    );
    assert!(f.root_words(b"_ICC_PROFILE").is_empty());
    assert!(f.root_words(b"_HEXFACE_COLOR_POLICY").len() == 5);
}
#[test]
fn selection_conflict_replacement_cleanup_and_restart_preserve_foreign_state() {
    let mut f = Fixture::new();
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    let first = p.token.unwrap();
    assert!(ColorPublisher::connect(&f.server.name(), &f.directory.join("other.json")).is_err());
    let selection = atom(&mut f.x, b"_HEXFACE_COLOR_POLICY_S0");
    let replacement = f.window(0, 0, true);
    f.x.set_selection_owner(selection, Some(replacement), 0)
        .unwrap();
    let pointer = atom(&mut f.x, b"_HEXFACE_COLOR_POLICY");
    let cardinal = atom(&mut f.x, b"CARDINAL");
    let foreign = vec![1, replacement.id(), replacement.id(), 999, 0];
    let root = f.root();
    f.x.change_peer_property(
        root,
        pointer,
        cardinal,
        &X11PropertyData::from_words(foreign.clone()).unwrap(),
    )
    .unwrap();
    f.x.synchronize().unwrap();
    assert!(p.reconcile().is_err());
    drop(p);
    assert_eq!(f.root_words(b"_HEXFACE_COLOR_POLICY"), foreign);
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        replacement.id()
    );
    f.x.set_selection_owner(selection, None, 0).unwrap();
    f.x.synchronize().unwrap();
    let mut next = publisher(&f);
    next.reconcile().unwrap();
    assert!(next.token.unwrap().revision > first.revision);
    drop(next);
    assert!(f.root_words(b"_HEXFACE_COLOR_POLICY").is_empty());
    assert!(f.x.get_selection_owner(selection).unwrap().window.is_none());
}
#[test]
fn chunked_large_profiles_invalid_snapshot_rejection_and_recovery_are_generation_fenced() {
    let mut f = Fixture::new();
    let id = asset(&f, Some(512), 50_000);
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id);
    p.reconcile().unwrap();
    let mut c = client(&f, "large-profile");
    c.refresh().unwrap();
    assert!(c.current.as_ref().unwrap().plan.profiles[&id].bytes().len() > MAX_X11_PROPERTY_BYTES);
    // A newly committed pointer with corrupt metadata must clear the previous accepted snapshot.
    let snapshot = p.token.unwrap().snapshot;
    let peer = f.x.peer_window(snapshot).unwrap();
    let property = atom(&mut f.x, b"_HEXFACE_COLOR_SNAPSHOT");
    let kind = atom(&mut f.x, b"UTF8_STRING");
    f.x.change_peer_property(
        peer,
        property,
        kind,
        &X11PropertyData::from_bytes(b"broken".to_vec()).unwrap(),
    )
    .unwrap();
    let mut token = p.token.unwrap();
    token.revision += 1;
    let pointer = atom(&mut f.x, b"_HEXFACE_COLOR_POLICY");
    let cardinal = atom(&mut f.x, b"CARDINAL");
    let root = f.root();
    f.x.change_peer_property(
        root,
        pointer,
        cardinal,
        &X11PropertyData::from_words(token.words()).unwrap(),
    )
    .unwrap();
    f.x.synchronize().unwrap();
    assert!(c.refresh().is_err());
    assert!(c.current.is_none());
    let live = p.outputs().unwrap();
    store(&f)
        .edit(|cat| {
            let d = cat.device_for_edit(&live, "DUMMY0")?;
            cat.reset(d)
        })
        .unwrap();
    p.reconcile().unwrap();
    c.refresh().unwrap();
    assert_eq!(
        c.current.as_ref().unwrap().plan.outputs[0].state,
        "unassigned"
    );
}
#[test]
fn a_closed_client_connection_is_replaced_instead_of_failing_every_later_frame() {
    use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
    let f = Fixture::new();
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    let (x, screen) = x11rb::connect(Some(&f.server.name())).unwrap();
    let root = x.setup().roots[screen].root;
    let children = || x.query_tree(root).unwrap().reply().unwrap().children;
    let before = children();
    let mut c = client(&f, "reconnecting");
    let observer = *children().iter().find(|w| !before.contains(w)).unwrap();
    c.refresh().unwrap();
    let token = c.current.as_ref().unwrap().token;
    x.kill_client(observer).unwrap().check().unwrap();
    // The first read may only find the connection closed.
    let _ = c.refresh();
    c.refresh().unwrap();
    assert_eq!(c.current.as_ref().unwrap().token, token);
}
#[test]
fn malformed_catalog_retains_last_valid_intent_but_missing_assets_never_remain_active() {
    let f = Fixture::new();
    let id = asset(&f, None, 0);
    let s = store(&f);
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id);
    p.reconcile().unwrap();
    let saved = fs::read(&s.catalog).unwrap();
    fs::write(&s.catalog, b"corrupt").unwrap();
    p.reconcile().unwrap();
    let mut c = client(&f, "missing-profile");
    c.refresh().unwrap();
    assert!(c.current.as_ref().unwrap().plan.diagnostic.is_some());
    assert_eq!(
        c.current.as_ref().unwrap().plan.outputs[0].profile,
        Some(id)
    );
    fs::remove_file(s.profile_path(id)).unwrap();
    p.reconcile().unwrap();
    c.refresh().unwrap();
    assert!(
        c.current.as_ref().unwrap().plan.outputs[0]
            .state
            .starts_with("unavailable:")
    );
    assert!(
        c.current
            .as_ref()
            .unwrap()
            .profile_for(c.current.as_ref().unwrap().plan.outputs[0].output.id)
            .is_err()
    );
    fs::write(&s.catalog, saved).unwrap();
    drop(p);
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    c.refresh().unwrap();
    assert!(
        c.current.as_ref().unwrap().plan.outputs[0]
            .state
            .starts_with("unavailable:")
    );
}
#[test]
fn actual_commands_validate_import_assign_default_disable_remove_reset_and_reject_conflicting_config()
 {
    let f = Fixture::new();
    let source = f.directory.join("source.icc");
    fs::write(&source, data::profile(None, 0)).unwrap();
    let caps = json(cli(&f, &["--color-validate", source.to_str().unwrap()]));
    assert_eq!(caps["lut"], false);
    let id = json(cli(&f, &["--color-import", source.to_str().unwrap()]))["profile"]
        .as_u64()
        .unwrap()
        .to_string();
    let mut p = publisher(&f);
    for args in [
        vec!["--color-assign", "DUMMY0", &id],
        vec!["--color-default", "DUMMY0", &id],
        vec!["--color-enable", "DUMMY0", "false"],
    ] {
        json(cli(&f, &args));
    }
    p.reconcile().unwrap();
    assert_eq!(
        json(cli(&f, &["--color-status"]))["active"]["policy"]["outputs"][0]["state"],
        "disabled"
    );
    assert!(
        !cli(&f, &["--color-enable", "DUMMY0", "yes"])
            .status
            .success()
    );
    json(cli(&f, &["--color-remove", "DUMMY0", &id]));
    json(cli(&f, &["--color-reset", "DUMMY0"]));
    let before = fs::read(&store(&f).catalog).unwrap();
    let other = f.directory.join("other.json");
    let result = cli(
        &f,
        &[
            "--config",
            other.to_str().unwrap(),
            "--color-reset",
            "DUMMY0",
        ],
    );
    assert!(!result.status.success());
    assert!(!ColorStore::for_config(&other).catalog.exists());
    assert_eq!(fs::read(&store(&f).catalog).unwrap(), before);
}
#[test]
fn competing_owners_never_both_claim_the_same_screen() {
    let mut f = Fixture::new();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let display = f.server.name();
    let config = f.directory.join("scales.json");
    let handles = (0..2)
        .map(|_| {
            let b = barrier.clone();
            let display = display.clone();
            let config = config.clone();
            std::thread::spawn(move || {
                b.wait();
                let p = ColorPublisher::connect(&display, &config);
                b.wait();
                p
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    barrier.wait();
    let results = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let selection = atom(&mut f.x, b"_HEXFACE_COLOR_POLICY_S0");
    let original =
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id();
    let follower = ColorService::start(&display, &config);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        original
    );
    drop(results);
    f.until(
        "cooperative session service recovers after owner exit",
        |f| f.root_words(b"_HEXFACE_COLOR_POLICY").len() == 5,
    );
    let replacement =
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id();
    assert_eq!(f.root_words(b"_HEXFACE_COLOR_POLICY")[1], replacement);
    drop(follower);
    assert!(f.root_words(b"_HEXFACE_COLOR_POLICY").is_empty());
}
#[test]
fn panel_desktop_notifications_settings_wm_and_compositor_subscribe_to_one_live_revision() {
    let mut f = Fixture::new();
    f.set("use_compositing", hexface::xfconf::XfconfValue::Bool(true));
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    f.start(90);
    let mut roles = Vec::new();
    for role in ["--panel", "--desktop", "--notifications", "--appearance"] {
        roles.push(Process(
            f.application(role)
                .args(["--duration", "90"])
                .stdout(Stdio::null())
                .stderr(fs::File::create(f.directory.join(format!("{role}.log"))).unwrap())
                .spawn()
                .unwrap(),
        ));
    }
    let a = asset(&f, None, 0);
    assign(&f, &mut p, "DUMMY0", a);
    p.reconcile().unwrap();
    wait_roles(&mut f, p.token.unwrap());
    let b = asset(&f, Some(512), 0);
    assign(&f, &mut p, "DUMMY0", b);
    p.reconcile().unwrap();
    wait_roles(&mut f, p.token.unwrap());
}
fn wait_roles(f: &mut Fixture, token: PolicyToken) {
    let observer = atom(&mut f.x, b"_HEXFACE_COLOR_OBSERVER");
    let string = atom(&mut f.x, b"UTF8_STRING");
    f.until(
        "all renderer observers accepted one color generation",
        |f| {
            let children = f.x.query_window_tree(f.root()).unwrap().children;
            let mut found = std::collections::BTreeSet::new();
            for w in children {
                if let Ok(reply) = f.x.get_property(w, observer, Some(string), 0, 1024, false) {
                    if let Some(data) = reply.data {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(data.encoded()) {
                            if v["token"] == serde_json::json!(token.words())
                                && v["error"].is_null()
                            {
                                if let Some(role) = v["role"].as_str() {
                                    found.insert(role.to_owned());
                                }
                            }
                        }
                    }
                }
            }
            [
                "panel",
                "desktop",
                "notifications",
                "appearance",
                "window-manager",
                "compositor",
            ]
            .iter()
            .all(|s| found.contains(*s))
        },
    );
}

//! Module: hexface.tests.session_store
//! Purpose: Verify durable sessions, hostile IO, import preservation, selection fencing and restore intent.
//! Created: 2026-12-08
//! Architecture: Private temporary stores exercise production parsing and atomic replacement without launches.
use hexface::session_manager::*;
use serde_json::json;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(1);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hexface-session-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn store(&self) -> SessionStore {
        SessionStore::open(&self.0.join("sessions")).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn editor_batch_removal_is_atomic_preserves_foreign_files_and_rejects_stale_or_redirected_manifests()
 {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(session("One", 1)).unwrap();
    store.save(session("Two", 2)).unwrap();
    let original = store.catalog().unwrap();
    let foreign = store.path().join("xfce4-session-imported");
    fs::write(&foreign, b"original imported bytes").unwrap();
    fs::write(store.path().join("unrelated-cache"), b"foreign").unwrap();
    assert!(store.remove_selected(&original, &[]).is_err());
    assert!(
        store
            .remove_selected(&original, &["One".into(), "missing".into()])
            .is_err()
    );
    assert!(
        store
            .remove_selected(&original, &["One".into(), "One".into()])
            .is_err()
    );
    assert_eq!(store.catalog().unwrap(), original);
    let next = store.remove_selected(&original, &["One".into()]).unwrap();
    assert_eq!(next.revision, original.revision + 1);
    assert_eq!(next.sessions.len(), 1);
    assert!(store.remove_selected(&original, &["Two".into()]).is_err());
    assert_eq!(store.catalog().unwrap(), next);
    let before = fs::read(store.path().join("sessions.json")).unwrap();
    fs::write(store.path().join("writer.lock"), b"busy").unwrap();
    assert!(store.remove_selected(&next, &["Two".into()]).is_err());
    assert_eq!(
        fs::read(store.path().join("sessions.json")).unwrap(),
        before
    );
    fs::remove_file(store.path().join("writer.lock")).unwrap();
    store.remove_selected(&next, &["Two".into()]).unwrap();
    assert!(store.catalog().unwrap().sessions.is_empty());
    assert_eq!(fs::read(&foreign).unwrap(), b"original imported bytes");
    assert_eq!(
        fs::read(store.path().join("unrelated-cache")).unwrap(),
        b"foreign"
    );
    fs::remove_file(store.path().join("sessions.json")).unwrap();
    symlink(&foreign, store.path().join("sessions.json")).unwrap();
    assert!(store.remove_selected(&original, &["One".into()]).is_err());
    assert_eq!(fs::read(&foreign).unwrap(), b"original imported bytes");
}
fn client(id: &str, style: u8) -> SavedClient {
    let mut properties = SmProperties::default();
    properties
        .set(vec![
            ("Program".into(), SmValue::String("fixture".into())),
            (
                "RestartCommand".into(),
                SmValue::Strings(vec![
                    "/bin/echo".into(),
                    "literal ; $()".into(),
                    "comma,slash\\".into(),
                ]),
            ),
            ("CurrentDirectory".into(), SmValue::String("/tmp".into())),
            ("RestartStyleHint".into(), SmValue::Byte(style)),
            (
                "DiscardCommand".into(),
                SmValue::Strings(vec!["/bin/echo".into(), "discard".into()]),
            ),
            (
                "_Vendor.State".into(),
                SmValue::Strings(vec!["saved".into()]),
            ),
        ])
        .unwrap();
    SavedClient {
        id: id.into(),
        hostname: "fixture-host".into(),
        properties,
    }
}
fn session(name: &str, at: u64) -> SavedSession {
    SavedSession {
        name: name.into(),
        revision: 0,
        last_access: at,
        workspaces: vec![2, 1],
        clients: vec![client("previous", 0)],
        legacy: vec![],
        preview: None,
        wm_layout: None,
    }
}

#[test]
fn durable_roundtrip_replaces_only_named_session_with_private_modes_and_all_metadata() {
    let f = Fixture::new();
    let store = f.store();
    let first = store.save(session("First", 10)).unwrap();
    let second = store.save(session("Second", 20)).unwrap();
    let mut changed = first.clone();
    changed.clients[0]
        .properties
        .set(vec![(
            "_Vendor.State".into(),
            SmValue::Strings(vec!["changed".into()]),
        )])
        .unwrap();
    let changed = store.save(changed).unwrap();
    assert!(changed.revision > second.revision);
    let catalog = store.catalog().unwrap();
    assert_eq!(catalog.sessions.len(), 2);
    assert!(catalog.sessions.contains(&changed));
    assert!(catalog.sessions.contains(&second));
    drop(store);
    let reloaded = SessionStore::open(&f.0.join("sessions"))
        .unwrap()
        .catalog()
        .unwrap();
    assert_eq!(catalog, reloaded);
    assert_eq!(
        fs::metadata(f.0.join("sessions"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(f.0.join("sessions/sessions.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!f.0.join("sessions/writer.lock").exists());
}

#[test]
fn malformed_oversized_unknown_and_duplicate_session_records_cannot_replace_original() {
    let f = Fixture::new();
    let store = f.store();
    store.save(session("Good", 1)).unwrap();
    let path = f.0.join("sessions/sessions.json");
    let original = fs::read(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let duplicate = value["sessions"][0].clone();
    value["sessions"].as_array_mut().unwrap().push(duplicate);
    assert!(SessionCatalog::from_bytes(&serde_json::to_vec(&value).unwrap()).is_err());
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["version"] = json!(99);
    assert!(SessionCatalog::from_bytes(&serde_json::to_vec(&value).unwrap()).is_err());
    assert!(SessionCatalog::from_bytes(&vec![b' '; MAX_STORE_BYTES + 1]).is_err());
    fs::write(&path, b"interrupted malformed").unwrap();
    assert!(store.save(session("Another", 2)).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"interrupted malformed");
    fs::write(&path, &original).unwrap();
    let mut invalid = session("Invalid", 3);
    invalid.clients[0]
        .properties
        .set(vec![(
            "CurrentDirectory".into(),
            SmValue::String("relative".into()),
        )])
        .unwrap();
    assert!(store.save(invalid).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn orphan_temporary_file_and_held_writer_lock_preserve_last_complete_manifest() {
    let f = Fixture::new();
    let store = f.store();
    store.save(session("Good", 1)).unwrap();
    let original = fs::read(f.0.join("sessions/sessions.json")).unwrap();
    fs::write(f.0.join("sessions/.write-interrupted"), b"{\"partial\":").unwrap();
    assert_eq!(store.catalog().unwrap().sessions.len(), 1);
    fs::write(f.0.join("sessions/writer.lock"), b"held").unwrap();
    assert!(store.save(session("Blocked", 2)).is_err());
    assert_eq!(
        fs::read(f.0.join("sessions/sessions.json")).unwrap(),
        original
    );
    fs::remove_file(f.0.join("sessions/writer.lock")).unwrap();
    store.save(session("Recovered", 3)).unwrap();
    assert_eq!(store.catalog().unwrap().sessions.len(), 2);
}

#[test]
fn symlinks_hardlinks_nonprivate_paths_and_fifo_destinations_are_rejected() {
    let f = Fixture::new();
    let elsewhere = f.0.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&elsewhere, f.0.join("redirect")).unwrap();
    assert!(SessionStore::open(&f.0.join("redirect/child")).is_err());
    let store = f.store();
    let victim = f.0.join("victim");
    fs::write(&victim, b"keep").unwrap();
    symlink(&victim, f.0.join("sessions/sessions.json")).unwrap();
    assert!(store.save(session("No", 1)).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"keep");
    fs::remove_file(f.0.join("sessions/sessions.json")).unwrap();
    fs::hard_link(&victim, f.0.join("sessions/sessions.json")).unwrap();
    assert!(store.catalog().is_err());
    let public = f.0.join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(SessionStore::open(&public).is_err());
    assert!(SessionStore::open(&PathBuf::from("relative")).is_err());
}

#[test]
fn renamed_directory_cannot_redirect_an_open_stores_writes() {
    let f = Fixture::new();
    let store = f.store();
    store.save(session("Before", 1)).unwrap();
    fs::rename(f.0.join("sessions"), f.0.join("original")).unwrap();
    fs::create_dir(f.0.join("sessions")).unwrap();
    fs::set_permissions(f.0.join("sessions"), fs::Permissions::from_mode(0o700)).unwrap();
    store.save(session("After", 2)).unwrap();
    assert!(!f.0.join("sessions/sessions.json").exists());
    assert_eq!(
        SessionStore::open(&f.0.join("original"))
            .unwrap()
            .catalog()
            .unwrap()
            .sessions
            .len(),
        2
    );
}

#[test]
fn selection_uses_immutable_record_receipts_and_updates_access_order_without_name_fallback() {
    let f = Fixture::new();
    let store = f.store();
    let old = store.save(session("Older", 10)).unwrap();
    let recent = store.save(session("Recent", 20)).unwrap();
    let model = ChooserModel::new(&store.catalog().unwrap());
    assert_eq!(model.entries()[0].name, "Recent");
    assert_eq!(model.entries()[1].name, "Older");
    let selected = store.select(&old, 30).unwrap();
    assert_eq!(store.catalog().unwrap().ordered()[0].name, "Older");
    assert!(store.select(&old, 40).is_err());
    store.save(session("Older", 40)).unwrap();
    assert!(store.select(&selected, 50).is_err());
    assert_eq!(store.select(&recent, 50).unwrap().name, "Recent");
}

#[test]
fn chooser_keyboard_selection_is_explicit_and_invalid_previews_do_not_change_identity() {
    let f = Fixture::new();
    let store = f.store();
    let mut broken = session("Broken preview", 20);
    broken.preview = Some(b"not a png".to_vec());
    store.save(broken).unwrap();
    store.save(session("Other", 10)).unwrap();
    let mut model = ChooserModel::new(&store.catalog().unwrap());
    assert_eq!(model.selected().unwrap().name, "Broken preview");
    assert!(!valid_preview(
        model.selected().unwrap().preview.as_ref().unwrap()
    ));
    assert!(model.key(0xff54).is_none());
    assert_eq!(model.selected().unwrap().name, "Other");
    assert!(matches!(model.key(0xff0d),Some(SessionChoice::Saved(s))if s.name=="Other"));
    model.key(0xff50);
    assert_eq!(model.selected().unwrap().name, "Broken preview");
    assert_eq!(model.key(0xff1b), Some(SessionChoice::Cancel));
    assert!(model.select(9).is_err());
    let mut empty = ChooserModel::new(&SessionCatalog::default());
    assert!(empty.key(0xff0d).is_none());
    assert_eq!(empty.key(0xff1b), Some(SessionChoice::Cancel));
}

#[test]
fn import_preserves_exact_keyfile_commands_discard_workspace_access_and_existing_native_sessions() {
    let f = Fixture::new();
    let store = f.store();
    let imported = f.0.join("original.keyfile");
    let raw = "[Session: Imported]\nCount=1\nClient0_ClientId=prior-id\nClient0_Hostname=fixture-host\nClient0_Program=fixture\nClient0_RestartCommand=/bin/echo,literal ; $(),\nClient0_DiscardCommand=/bin/echo,never executed,\nClient0_CurrentDirectory=/tmp\nClient0_Priority=17\nClient0_RestartStyleHint=2\nLastAccess=99\nScreen0_ActiveWorkspace=3\nLegacyCount=1\nLegacy0_Screen=0\nLegacy0_Command=/bin/echo,legacy,\nLegacy0_ClientMachine=fixture-host\n[Session: Existing]\nCount=0\nLastAccess=3\n";
    fs::write(&imported, raw).unwrap();
    let existing = store.save(session("Existing", 1)).unwrap();
    assert_eq!(store.import_key_file(&imported, None).unwrap(), 1);
    assert_eq!(fs::read_to_string(&imported).unwrap(), raw);
    assert_eq!(
        fs::read_to_string(f.0.join("sessions/import-1.keyfile")).unwrap(),
        raw
    );
    let catalog = store.catalog().unwrap();
    assert!(catalog.sessions.contains(&existing));
    let migrated = catalog
        .sessions
        .iter()
        .find(|s| s.name == "Imported")
        .unwrap();
    assert_eq!(migrated.last_access, 99);
    assert_eq!(migrated.workspaces, vec![3]);
    assert_eq!(migrated.legacy.len(), 1);
    assert_eq!(migrated.clients[0].properties.restart_style(), 2);
    assert!(
        migrated.clients[0]
            .properties
            .get("DiscardCommand")
            .is_some()
    );
    assert_eq!(store.import_key_file(&imported, None).unwrap(), 0);
}

#[test]
fn invalid_import_never_replaces_store_and_preview_path_traversal_is_never_followed() {
    let f = Fixture::new();
    let store = f.store();
    store.save(session("Good", 1)).unwrap();
    let before = store.catalog().unwrap();
    let input = f.0.join("invalid.keyfile");
    fs::write(&input, "[Session: Invalid]\nCount=99999\n").unwrap();
    assert!(store.import_key_file(&input, None).is_err());
    assert_eq!(store.catalog().unwrap(), before);
    fs::write(&input, "[Session: ../outside]\nCount=0\n").unwrap();
    assert_eq!(store.import_key_file(&input, Some(&f.0)).unwrap(), 1);
    let record = store
        .catalog()
        .unwrap()
        .sessions
        .into_iter()
        .find(|s| s.name == "../outside")
        .unwrap();
    assert!(record.preview.is_none());
    assert!(!f.0.parent().unwrap().join("outside.png").exists());
}

#[test]
fn checkpoint_filters_never_and_invalid_clients_preserves_literal_metadata_and_refuses_failed_save()
{
    let mut checkpoint = CheckpointResult {
        generation: 8,
        target: CheckpointTarget::new("Saved", "Current", 2).unwrap(),
        success: true,
        clients: vec![
            CheckpointClient {
                id: "one".into(),
                path: "/one".into(),
                properties: client("one", 0).properties,
            },
            CheckpointClient {
                id: "never".into(),
                path: "/never".into(),
                properties: client("never", 3).properties,
            },
            CheckpointClient {
                id: "empty".into(),
                path: "/empty".into(),
                properties: SmProperties::default(),
            },
        ],
        legacy: vec![],
    };
    let saved = SavedSession::from_checkpoint(&checkpoint, "fixture-host", vec![1], 30).unwrap();
    assert_eq!(saved.clients.len(), 1);
    assert_eq!(saved.name, "Saved");
    assert!(saved.clients[0].properties.get("DiscardCommand").is_some());
    checkpoint.success = false;
    assert!(SavedSession::from_checkpoint(&checkpoint, "fixture-host", vec![1], 30).is_err());
}

#[test]
fn restore_plan_requires_local_identity_preserves_argv_cwd_and_ignores_saved_environment_authority()
{
    let mut saved = session("Restore", 1);
    let mut remote = client("remote", 0);
    remote.hostname = "other-host".into();
    saved.clients.push(remote);
    saved.clients.push(client("never", 3));
    saved.clients[0]
        .properties
        .set(vec![(
            "Environment".into(),
            SmValue::Strings(vec![
                "DISPLAY=:hostile".into(),
                "SESSION_MANAGER=stale".into(),
            ]),
        )])
        .unwrap();
    let plan = saved.startup_plan("fixture-host", 1).unwrap();
    assert_eq!(plan.clients.len(), 1);
    assert_eq!(plan.clients[0].previous_id.as_deref(), Some("previous"));
    assert_eq!(plan.clients[0].command[1], "literal ; $()");
    assert_eq!(plan.clients[0].directory, Some(PathBuf::from("/tmp")));
    assert!(plan.diagnostics[0].contains("remote host"));
}

#[test]
fn restore_is_explicit_requires_enabled_startup_and_preserves_schema_five_defaults() {
    let config = SessionConfig::default();
    assert!(!config.features.restore);
    let mut enabled = config.clone();
    enabled.features.restore = true;
    assert!(enabled.validate().is_err());
    enabled.startup.enabled = true;
    enabled.validate().unwrap();
    assert_eq!(
        SessionConfig::parse(&serde_json::to_vec(&enabled.value()).unwrap()).unwrap(),
        enabled
    );
}

#[test]
fn valid_png_previews_roundtrip_and_import_while_corrupt_or_oversized_images_remain_optional() {
    use hexface::color::RgbProfile;
    use hexface::png::{PngEncodeOptions, encode_png_rgba};
    use hexface::surface::RgbaPixel;
    let pixels = vec![RgbaPixel::new(32, 96, 128, 255); 4];
    let png = encode_png_rgba(
        hexface::PixelDimensions::new(2, 2).unwrap(),
        &pixels,
        RgbProfile::Srgb,
        PngEncodeOptions::default(),
    )
    .unwrap()
    .into_bytes();
    assert!(valid_preview(&png));
    let f = Fixture::new();
    let store = f.store();
    let mut previewed = session("Preview", 1);
    previewed.preview = Some(png.clone());
    let saved = store.save(previewed).unwrap();
    assert_eq!(store.catalog().unwrap().sessions[0], saved);
    let source = f.0.join("preview.keyfile");
    std::fs::write(&source, "[Session: Imported preview]\nCount=0\n").unwrap();
    std::fs::write(f.0.join("Imported preview.png"), &png).unwrap();
    store.import_key_file(&source, Some(&f.0)).unwrap();
    assert!(
        store
            .catalog()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.name == "Imported preview" && s.preview.as_ref() == Some(&png))
    );
    assert!(!valid_preview(&vec![0; MAX_PREVIEW_BYTES + 1]));
    assert!(!valid_preview(b"broken PNG"));
}

fn lifecycle_environment(f: &Fixture) -> SessionEnvironment {
    SessionEnvironment::new(
        std::collections::BTreeMap::from([
            ("HOME".into(), f.0.as_os_str().to_owned()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ]),
        ":998",
    )
    .unwrap()
}
fn logging_command(f: &Fixture, kind: LifecycleKind) -> LifecycleCommand {
    LifecycleCommand{kind,argv:vec!["/usr/bin/python3".into(),"-c".into(),"import json,os,sys;open(sys.argv[1],'a').write(json.dumps({'args':sys.argv[2:],'cwd':os.getcwd()})+'\\n')".into(),f.0.join("effects.log").to_str().unwrap().into(),"literal ; $() `echo nope`".into()],directory:Some(f.0.clone())}
}
fn finish_lifecycle(runner: &mut LifecycleRunner) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while runner.value()["active"] != 0 {
        runner.poll(std::time::Instant::now()).unwrap();
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn lifecycle_receipts_survive_reopen_and_run_literal_cleanup_once_per_resource() {
    let f = Fixture::new();
    let store = f.store();
    let environment = lifecycle_environment(&f);
    let mut runner = LifecycleRunner::default();
    let command = logging_command(&f, LifecycleKind::Discard);
    assert!(
        runner
            .admit(
                &store,
                "first",
                command.clone(),
                &environment,
                std::time::Instant::now()
            )
            .unwrap()
    );
    finish_lifecycle(&mut runner);
    assert!(
        !runner
            .admit(
                &store,
                "re-registered",
                command.clone(),
                &environment,
                std::time::Instant::now()
            )
            .unwrap()
    );
    drop(store);
    let store = f.store();
    let mut runner = LifecycleRunner::default();
    assert!(
        !runner
            .admit(
                &store,
                "restart",
                command,
                &environment,
                std::time::Instant::now()
            )
            .unwrap()
    );
    let text = fs::read_to_string(f.0.join("effects.log")).unwrap();
    assert_eq!(text.lines().count(), 1);
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["args"], json!(["literal ; $() `echo nope`"]));
    assert_eq!(v["cwd"], f.0.to_str().unwrap());
}

#[test]
fn cleanup_is_returned_only_after_successful_retirement_and_last_named_reference() {
    let f = Fixture::new();
    let store = f.store();
    let one = store.save(session("One", 1)).unwrap();
    let two = store.save(session("Two", 2)).unwrap();
    assert!(store.retire(&one).unwrap().is_empty());
    assert!(store.retire(&one).is_err());
    let retired = store.retire(&two).unwrap();
    assert_eq!(retired.len(), 1);
    assert!(!f.0.join("effects.log").exists());
    let old = store.save(session("Replace", 3)).unwrap();
    let mut replacement = old.clone();
    replacement.clients[0]
        .properties
        .set(vec![(
            "DiscardCommand".into(),
            SmValue::Strings(vec!["/bin/echo".into(), "different resource".into()]),
        )])
        .unwrap();
    let (_, retired) = store.save_retiring(replacement).unwrap();
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0], old.clients[0]);
}

#[test]
fn malformed_or_failed_lifecycle_attempts_do_not_repeat_and_timeout_only_owned_child() {
    let f = Fixture::new();
    let store = f.store();
    let environment = lifecycle_environment(&f);
    let mut runner = LifecycleRunner::default();
    let mut missing = logging_command(&f, LifecycleKind::Discard);
    missing.argv[0] = "/not/an/executable".into();
    assert!(
        runner
            .admit(
                &store,
                "failed",
                missing.clone(),
                &environment,
                std::time::Instant::now()
            )
            .is_err()
    );
    assert!(
        !runner
            .admit(
                &store,
                "retry",
                missing,
                &environment,
                std::time::Instant::now()
            )
            .unwrap()
    );
    let malformed = LifecycleCommand {
        kind: LifecycleKind::Discard,
        argv: vec![],
        directory: None,
    };
    assert!(
        runner
            .admit(
                &store,
                "bad",
                malformed,
                &environment,
                std::time::Instant::now()
            )
            .is_err()
    );
    let now = std::time::Instant::now();
    let hung = LifecycleCommand {
        kind: LifecycleKind::Resign,
        argv: vec!["/bin/sleep".into(), "30".into()],
        directory: None,
    };
    runner
        .admit(&store, "resign", hung, &environment, now)
        .unwrap();
    runner.poll(now + LIFECYCLE_TIMEOUT).unwrap();
    assert_eq!(runner.value()["active"], 0);
    assert!(
        runner.value()["observations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["state"] == "timed-out")
    );
    assert!(!f.0.join("effects.log").exists());
}

#[test]
fn schema_six_lifecycle_policy_is_opt_in_and_all_older_schemas_migrate_disabled() {
    let mut current = SessionConfig::default();
    current.features.command_lifecycle = true;
    assert!(
        SessionConfig::parse(&serde_json::to_vec(&current.value()).unwrap())
            .unwrap()
            .features
            .command_lifecycle
    );
    let mut old = current.value();
    old["version"] = json!(5);
    old["features"]
        .as_object_mut()
        .unwrap()
        .remove("command_lifecycle");
    assert!(
        !SessionConfig::parse(&serde_json::to_vec(&old).unwrap())
            .unwrap()
            .features
            .command_lifecycle
    );
}

#[test]
fn store_version_one_migrates_without_layout_and_named_layout_rejects_foreign_client_ids() {
    let f = Fixture::new();
    let store = f.store();
    store.save(session("Old", 1)).unwrap();
    let bytes = store.catalog().unwrap().bytes().unwrap();
    let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["version"] = json!(1);
    for s in v["sessions"].as_array_mut().unwrap() {
        s.as_object_mut().unwrap().remove("wm_layout");
    }
    let migrated = SessionCatalog::from_bytes(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(migrated.sessions[0].wm_layout.is_none());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&migrated.bytes().unwrap()).unwrap()["version"],
        STORE_VERSION
    );
    let mut bad = session("Bad", 2);
    let mut layout = hexface::wm_session::SessionBook::default().value();
    layout["current"] = json!(999999);
    bad.wm_layout = Some(layout);
    assert!(store.save(bad).is_err());
}

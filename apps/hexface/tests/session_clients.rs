//! Module: hexface.tests.session_clients
//! Purpose: Verify shared registry generation fences, bounded storage and atomic SM edits.
//! Created: 2026-12-08
//! Architecture: Pure provider scenarios and kernel identity reads complement private D-Bus tests.
use hexface::desktop_bus::BusValue as B;
use hexface::session_manager::*;

fn process(pid: u32, start_time: u64) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        uid: 1000,
        start_time,
    }
}
fn transport(sender: &str, identity: ProcessIdentity) -> ClientTransport {
    ClientTransport::Dbus {
        sender: sender.into(),
        process: identity,
    }
}
fn provenance(generation: u64, identity: Option<ProcessIdentity>) -> RestoreProvenance {
    RestoreProvenance {
        ticket: LaunchTicket {
            generation,
            index: 0,
        },
        source: "saved:Fixture".into(),
        process: identity,
    }
}

#[test]
fn restore_requires_reserved_kernel_identity_and_replacement_paths_never_reuse() {
    let mut registry = ClientRegistry::new(3).unwrap();
    let original = process(42, 10);
    registry
        .reserve(
            "saved-id",
            provenance(1, Some(original)),
            SmProperties::default(),
        )
        .unwrap();
    assert!(
        registry
            .register("app", "saved-id", transport(":1.1", process(42, 11)))
            .is_err()
    );
    assert!(
        registry
            .register(
                "app",
                "saved-id",
                ClientTransport::Xsmp {
                    connection: 1,
                    generation: 1
                }
            )
            .is_err()
    );
    let first = registry
        .register("app", "saved-id", transport(":1.1", original))
        .unwrap();
    assert_eq!(registry.running(&first).unwrap().id, "saved-id");
    assert!(
        registry
            .register("app", "saved-id", transport(":1.2", original))
            .is_err()
    );
    registry.disconnect(&first).unwrap();
    assert_eq!(registry.clients()[0].phase, ClientPhase::RestartPending);
    assert!(
        registry
            .register("app", "saved-id", transport(":1.1", original))
            .is_err()
    );
    registry
        .reserve(
            "saved-id",
            provenance(2, Some(process(42, 11))),
            SmProperties::default(),
        )
        .unwrap();
    let replacement = registry
        .register("app", "saved-id", transport(":1.2", process(42, 11)))
        .unwrap();
    assert_ne!(first, replacement);
    assert!(registry.running(&first).is_none());
    assert!(
        registry
            .reserve(
                "saved-id",
                provenance(1, Some(original)),
                SmProperties::default()
            )
            .is_err()
    );
    assert!(
        registry
            .reserve(
                "saved-id",
                provenance(2, Some(process(42, 12))),
                SmProperties::default()
            )
            .is_err()
    );
    registry
        .reserve("saved-id", provenance(2, None), SmProperties::default())
        .unwrap();
    assert!(
        registry
            .reserve(
                "saved-id",
                provenance(2, Some(process(42, 12))),
                SmProperties::default()
            )
            .is_err()
    );
    assert_eq!(registry.paths(), &[replacement]);
}

#[test]
fn shared_registry_keeps_transport_owners_distinct_even_when_pid_matches() {
    let mut registry = ClientRegistry::new(4).unwrap();
    let identity = process(42, 10);
    let first = registry
        .register("same-app", "external-token", transport(":1.1", identity))
        .unwrap();
    assert!(
        registry
            .register("same-app", "", transport(":1.1", identity))
            .is_err()
    );
    assert!(
        registry
            .register("same-app", "external-token", transport(":1.2", identity))
            .is_err()
    );
    let second = registry
        .register("same-app", "", transport(":1.2", identity))
        .unwrap();
    let third = registry
        .register(
            "same-app",
            "",
            ClientTransport::Xsmp {
                connection: 1,
                generation: 1,
            },
        )
        .unwrap();
    assert!(
        registry
            .register("same-app", "", transport(":1.1", process(42, 11)))
            .is_err()
    );
    assert!(
        registry
            .register(
                "same-app",
                "",
                ClientTransport::Xsmp {
                    connection: 1,
                    generation: 2
                }
            )
            .is_err()
    );
    assert_ne!(
        registry.running(&first).unwrap().id,
        registry.running(&second).unwrap().id
    );
    assert_eq!(registry.owner_paths(":1.1"), vec![first.clone()]);
    assert!(!registry.running(&first).unwrap().owned_by(":1.2", identity));
    registry.disconnect(&first).unwrap();
    assert_eq!(registry.paths(), &[second, third]);
}

#[test]
fn bounded_registry_evicts_only_disconnected_external_records_and_not_pending_slots() {
    let mut registry = ClientRegistry::new(2).unwrap();
    registry
        .reserve("restored", provenance(1, None), SmProperties::default())
        .unwrap();
    let first = registry
        .register("app", "", transport(":1.1", process(1, 1)))
        .unwrap();
    assert!(
        registry
            .register("app", "", transport(":1.2", process(2, 1)))
            .is_err()
    );
    registry.disconnect(&first).unwrap();
    let second = registry
        .register("app", "", transport(":1.2", process(2, 1)))
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(registry.clients().len(), 2);
    assert_eq!(registry.clients()[0].id, "restored");
    assert!(
        registry
            .reserve(
                "restored",
                RestoreProvenance {
                    ticket: LaunchTicket {
                        generation: 1,
                        index: 1
                    },
                    ..provenance(1, None)
                },
                SmProperties::default()
            )
            .is_err()
    );
}

#[test]
fn manager_instances_and_long_registration_churn_never_reuse_object_paths() {
    let mut first = ClientRegistry::new(1).unwrap();
    let mut second = ClientRegistry::new(1).unwrap();
    let mut paths = std::collections::BTreeSet::new();
    for _ in 0..100 {
        let path = first
            .register("app", "", transport(":1.1", process(1, 1)))
            .unwrap();
        assert!(paths.insert(path.clone()));
        first.disconnect(&path).unwrap();
        assert_eq!(first.clients().len(), 1);
    }
    let path = second
        .register("app", "", transport(":1.1", process(1, 1)))
        .unwrap();
    assert!(!paths.contains(&path));
    assert!(
        first
            .register(
                &"x".repeat(MAX_NAME_BYTES + 1),
                "",
                transport(":1.1", process(1, 1))
            )
            .is_err()
    );
}

#[test]
fn malformed_edit_is_atomic_and_unknown_extensions_keep_only_supported_types() {
    let mut props = SmProperties::default();
    props
        .set(vec![("Program".into(), SmValue::String("original".into()))])
        .unwrap();
    for changes in [
        vec![
            ("Program".into(), SmValue::String("changed".into())),
            ("RestartStyleHint".into(), SmValue::Byte(4)),
        ],
        vec![
            ("Program".into(), SmValue::String("one".into())),
            ("Program".into(), SmValue::String("two".into())),
        ],
        vec![
            ("Program".into(), SmValue::String("changed".into())),
            ("ProcessID".into(), SmValue::String("999".into())),
        ],
        vec![(
            "RestartCommand".into(),
            SmValue::String("shell text".into()),
        )],
        vec![("RestartCommand".into(), SmValue::Strings(vec![]))],
    ] {
        assert!(props.set(changes).is_err());
        assert_eq!(
            props.get("Program"),
            Some(&SmValue::String("original".into()))
        );
    }
    assert!(SmValue::from_bus(&B::Bool(true)).is_err());
    let value = SmValue::Strings(vec!["literal ; $()".into()]);
    assert_eq!(
        props
            .set(vec![("_Vendor.Extension".into(), value.clone())])
            .unwrap(),
        vec![ClientEvent::PropertyChanged {
            name: "_Vendor.Extension".into(),
            value
        }]
    );
    assert!(
        props
            .set(vec![("bad/name".into(), SmValue::Byte(1))])
            .is_err()
    );
}

#[test]
fn deletes_are_atomic_noops_are_silent_and_effective_defaults_return() {
    let mut props = SmProperties::default();
    assert_eq!(props.priority(), DEFAULT_PRIORITY);
    assert_eq!(props.restart_style(), DEFAULT_RESTART_STYLE);
    props
        .set(vec![
            ("_GSM_Priority".into(), SmValue::Byte(80)),
            ("RestartStyleHint".into(), SmValue::Byte(2)),
        ])
        .unwrap();
    assert!(
        props
            .set(vec![("RestartStyleHint".into(), SmValue::Byte(2))])
            .unwrap()
            .is_empty()
    );
    assert!(
        props
            .delete(&["RestartStyleHint".into(), "ProcessID".into()])
            .is_err()
    );
    assert_eq!(props.restart_style(), 2);
    assert_eq!(
        props
            .delete(&["RestartStyleHint".into(), "_GSM_Priority".into()])
            .unwrap()
            .len(),
        2
    );
    assert_eq!(props.restart_style(), DEFAULT_RESTART_STYLE);
    assert_eq!(props.priority(), DEFAULT_PRIORITY);
    assert!(props.delete(&["missing".into()]).unwrap().is_empty());
}

#[test]
fn xsmp_cardinality_lengths_encoding_and_transport_roundtrips_are_explicit() {
    for value in [
        SmValue::String("café".into()),
        SmValue::Strings(vec!["app".into(), "--literal=$x".into()]),
        SmValue::Byte(255),
    ] {
        let (kind, bytes) = value.to_xsmp();
        assert_eq!(SmValue::from_xsmp(kind, &bytes).unwrap(), value);
        assert_eq!(SmValue::from_bus(&value.to_bus()).unwrap(), value);
    }
    for (kind, values) in [
        ("CARD8", vec![]),
        ("CARD8", vec![vec![]]),
        ("CARD8", vec![vec![1, 2]]),
        ("CARD8", vec![vec![1], vec![2]]),
        ("ARRAY8", vec![vec![0xff]]),
        ("ARRAY8", vec![b"a\0b".to_vec()]),
        ("UNKNOWN", vec![]),
    ] {
        assert!(
            SmValue::from_xsmp(kind, &values).is_err(),
            "{kind} {values:?}"
        );
    }
    assert_eq!(
        SmValue::from_xsmp("ARRAY8", &[b"app\0".to_vec()]).unwrap(),
        SmValue::String("app".into())
    );
    assert!(SmValue::from_xsmp("LISTofARRAY8", &vec![vec![b'x'; MAX_PROPERTY_STRING]; 5]).is_err());
}

#[test]
fn properties_enforce_total_storage_budget_and_dictionary_structure() {
    let mut props = SmProperties::default();
    let initial = props.clone();
    assert!(
        props
            .set(
                (0..5)
                    .map(|i| (
                        format!("field{i}"),
                        SmValue::String("x".repeat(MAX_PROPERTY_STRING))
                    ))
                    .collect()
            )
            .is_err()
    );
    assert_eq!(props, initial);
    assert!(
        props
            .set(
                (0..=MAX_PROPERTIES)
                    .map(|i| (format!("field{i}"), SmValue::Byte(1)))
                    .collect()
            )
            .is_err()
    );
    let duplicate = B::Array {
        element_signature: "{sv}".into(),
        values: (0..2)
            .map(|_| {
                B::DictEntry(
                    Box::new(B::String("Program".into())),
                    Box::new(B::Variant(Box::new(B::String("app".into())))),
                )
            })
            .collect(),
    };
    assert!(
        props
            .set(SmProperties::from_bus(&duplicate).unwrap())
            .is_err()
    );
    assert!(
        SmProperties::from_bus(&B::Array {
            element_signature: "{sv}".into(),
            values: vec![B::DictEntry(
                Box::new(B::String("Program".into())),
                Box::new(B::Variant(Box::new(B::Bool(true))))
            )]
        })
        .is_err()
    );
}

#[test]
fn client_introspection_matches_every_frozen_method_and_signal() {
    let frozen: serde_json::Value = serde_json::from_str(include_str!(
        "../../../reports/hexface-session-source-baseline.json"
    ))
    .unwrap();
    let interface = frozen["dbus_interfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == CLIENT_INTERFACE)
        .unwrap();
    let xml = client_introspection("/org/xfce/SessionClients/fixture");
    for method in interface["methods"].as_array().unwrap() {
        let name = method["name"].as_str().unwrap();
        let opening = format!("<method name=\"{name}\">");
        let section = xml
            .split_once(&opening)
            .unwrap()
            .1
            .split_once("</method>")
            .unwrap()
            .0;
        for direction in ["in", "out"] {
            let prefix = format!("<arg direction=\"{direction}\" type=\"");
            assert_eq!(
                section
                    .split(&prefix)
                    .skip(1)
                    .map(|p| p.split_once('"').unwrap().0)
                    .collect::<String>(),
                method[direction]
            );
        }
        assert!(!section.contains("value=\"false\""));
    }
    for signal in interface["signals"].as_array().unwrap() {
        let opening = format!("<signal name=\"{}\">", signal["name"].as_str().unwrap());
        let section = xml
            .split_once(&opening)
            .unwrap()
            .1
            .split_once("</signal>")
            .unwrap()
            .0;
        assert_eq!(
            section
                .split("<arg type=\"")
                .skip(1)
                .map(|p| p.split_once('"').unwrap().0)
                .collect::<String>(),
            signal["signature"]
        );
    }
    assert_eq!(xml.matches("<signal ").count(), 7);
}

#[test]
fn kernel_start_identity_rejects_fake_uid_missing_pid_and_reuse_generation() {
    use std::os::unix::fs::MetadataExt;
    let pid = std::process::id();
    let uid = std::fs::metadata(format!("/proc/{pid}")).unwrap().uid();
    let identity = ProcessIdentity::read(pid, uid).unwrap();
    assert!(identity.is_current());
    assert!(
        !ProcessIdentity {
            start_time: identity.start_time + 1,
            ..identity
        }
        .is_current()
    );
    assert!(ProcessIdentity::read(pid, uid + 1).is_err());
    assert!(ProcessIdentity::read(0, uid).is_err());
}

#[test]
fn authenticated_xsmp_provider_uses_same_pending_registry_with_exact_coordinator_ticket() {
    let mut registry = ClientRegistry::new(2).unwrap();
    let pending = provenance(5, None);
    registry
        .reserve("xsmp-saved", pending.clone(), SmProperties::default())
        .unwrap();
    assert!(
        registry
            .register_restored_xsmp("app", "unknown", 1, 1, pending.ticket)
            .is_err()
    );
    assert!(
        registry
            .register_restored_xsmp(
                "app",
                "xsmp-saved",
                1,
                1,
                LaunchTicket {
                    generation: 4,
                    index: 0
                }
            )
            .is_err()
    );
    let path = registry
        .register_restored_xsmp("app", "xsmp-saved", 1, 1, pending.ticket)
        .unwrap();
    assert_eq!(
        registry.running(&path).unwrap().provenance,
        Some(pending.clone())
    );
    assert!(
        registry
            .register_restored_xsmp("app", "xsmp-saved", 2, 1, pending.ticket)
            .is_err()
    );
    assert!(
        registry
            .register("other", "xsmp-saved", transport(":1.3", process(42, 10)))
            .is_err()
    );
    registry.disconnect(&path).unwrap();
    assert!(
        registry
            .register_restored_xsmp("app", "xsmp-saved", 1, 2, pending.ticket)
            .is_err()
    );
    registry
        .reserve("xsmp-saved", provenance(6, None), SmProperties::default())
        .unwrap();
    let replacement = registry
        .register_restored_xsmp("app", "xsmp-saved", 1, 2, provenance(6, None).ticket)
        .unwrap();
    assert_ne!(path, replacement);
}

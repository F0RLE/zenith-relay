use super::super::backup_original_config;
use super::*;
use crate::local_pool::{
    error::ErrorCode,
    profiles::opencode::config::{
        backup_name_path, backup_path, missing_marker_path, read_config,
        write_config_with_model_order,
    },
};
use serde_json::{Value, json};
use std::fs;

mod interruption;

#[test]
fn oversized_opencode_files_do_not_replace_or_consume_recovery() {
    use super::super::{MAX_CONFIG_BYTES, MAX_SNAPSHOT_NAME_BYTES, MISSING_CONFIG_MARKER};

    for target in ["config", "backup", "missing", "name"] {
        with_config("opencode-restore-oversized", |state, path| {
            write_value(path, json!({"model": "foreign/original"}));
            backup_original_config(state, path, Some("Before connection")).unwrap();
            write_value(path, json!({"model": "zenith-relay/test"}));
            let (replaced, limit) = match target {
                "config" => (path.to_path_buf(), MAX_CONFIG_BYTES),
                "backup" => (backup_path(state), MAX_CONFIG_BYTES),
                "missing" => (
                    missing_marker_path(state),
                    MISSING_CONFIG_MARKER.len() as u64,
                ),
                "name" => (backup_name_path(state), MAX_SNAPSHOT_NAME_BYTES),
                _ => unreachable!(),
            };
            fs::File::create(&replaced)
                .unwrap()
                .set_len(limit + 1)
                .unwrap();
            assert!(restore_saved_config(state, path).is_err(), "{target}");
            assert!(backup_path(state).is_file());
            assert!(backup_name_path(state).is_file());
            assert_eq!(fs::metadata(replaced).unwrap().len(), limit + 1);
            if target != "config" {
                assert_eq!(read_config(path).unwrap()["model"], "zenith-relay/test");
            }
        });
    }
}

#[test]
fn oversized_original_is_not_snapshotted_or_treated_as_missing() {
    with_config("opencode-backup-oversized", |state, path| {
        fs::File::create(path)
            .unwrap()
            .set_len(super::super::MAX_CONFIG_BYTES + 1)
            .unwrap();
        assert!(read_config(path).is_err());
        assert!(backup_original_config(state, path, Some("Before connection")).is_err());
        assert!(!backup_path(state).exists());
        assert!(!missing_marker_path(state).exists());
        assert!(!backup_name_path(state).exists());
    });
}

#[test]
fn a_file_that_grows_after_preparation_keeps_the_current_config_and_recovery() {
    with_config("opencode-restore-grown-record", |state, path| {
        write_value(path, json!({"model": "foreign/original"}));
        backup_original_config(state, path, Some("Before connection")).unwrap();
        write_value(path, json!({"model": "zenith-relay/test"}));
        let prepared = plan::prepare(state, path).unwrap().unwrap();
        let current = fs::read(path).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(backup_path(state))
            .unwrap()
            .set_len(super::super::MAX_CONFIG_BYTES + 1)
            .unwrap();
        assert!(prepared.apply().is_err());
        assert_eq!(fs::read(path).unwrap(), current);
        assert!(backup_path(state).is_file());
        assert!(backup_name_path(state).is_file());
    });
}

#[test]
fn the_maximum_multibyte_snapshot_name_remains_readable() {
    with_config("opencode-unicode-snapshot-name", |state, path| {
        let name = "\u{1f600}".repeat(super::super::MAX_SNAPSHOT_NAME_CHARS);
        write_value(path, json!({"model": "foreign/original"}));
        let error = backup_original_config(state, path, Some("bad\nname")).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidState);
        assert!(!backup_path(state).exists());
        assert!(!backup_name_path(state).exists());
        assert!(backup_original_config(state, path, Some(&format!(" {name} "))).unwrap());
        let error = backup_original_config(state, path, Some("bad\nname")).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidState);
        assert!(!backup_original_config(state, path, Some("Other recovery point")).unwrap());
        assert_eq!(super::super::backup_name(state), Some(name));
        assert!(restore_saved_config(state, path).unwrap());
    });
}

#[test]
fn directories_instead_of_opencode_files_are_rejected_before_mutation() {
    for target in ["config", "backup", "name"] {
        with_config("opencode-restore-directory", |state, path| {
            write_value(path, json!({"model": "foreign/original"}));
            backup_original_config(state, path, Some("Before connection")).unwrap();
            write_value(path, json!({"model": "zenith-relay/test"}));
            let replaced = match target {
                "config" => path.to_path_buf(),
                "backup" => backup_path(state),
                "name" => backup_name_path(state),
                _ => unreachable!(),
            };
            fs::remove_file(&replaced).unwrap();
            fs::create_dir(&replaced).unwrap();
            assert!(restore_saved_config(state, path).is_err(), "{target}");
            assert!(replaced.is_dir());
            assert!(backup_path(state).exists());
            assert!(backup_name_path(state).exists());
        });
    }
}

#[cfg(unix)]
#[test]
fn opencode_links_are_not_read_or_treated_as_missing_recovery() {
    use std::os::unix::fs::symlink;

    for dangling in [false, true] {
        for target in ["config", "backup", "missing", "name"] {
            with_config("opencode-restore-symlink", |state, path| {
                write_value(path, json!({"model": "foreign/original"}));
                backup_original_config(state, path, Some("Before connection")).unwrap();
                write_value(path, json!({"model": "zenith-relay/test"}));
                let replaced = match target {
                    "config" => path.to_path_buf(),
                    "backup" => backup_path(state),
                    "missing" => missing_marker_path(state),
                    "name" => backup_name_path(state),
                    _ => unreachable!(),
                };
                let outside = path.parent().unwrap().join("outside.json");
                if !dangling {
                    fs::write(&outside, b"{}").unwrap();
                }
                if replaced.exists() {
                    fs::remove_file(&replaced).unwrap();
                }
                symlink(&outside, &replaced).unwrap();
                assert!(restore_saved_config(state, path).is_err());
                assert!(
                    fs::symlink_metadata(&replaced)
                        .unwrap()
                        .file_type()
                        .is_symlink()
                );
                assert!(fs::symlink_metadata(backup_path(state)).is_ok());
                assert_eq!(
                    fs::read(&outside).ok().as_deref(),
                    if dangling {
                        None
                    } else {
                        Some(b"{}".as_slice())
                    }
                );
            });
        }
    }
}

fn with_config(name: &str, check: impl FnOnce(&DesktopState, &Path)) {
    let root = crate::files::test_temp_root(name);
    let state = DesktopState::open(root.clone()).unwrap();
    let path = root.join("client/opencode.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    check(&state, &path);
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

fn write_value(path: &Path, value: Value) {
    write_config_with_model_order(path, value.as_object().unwrap(), &[]).unwrap();
}

#[test]
fn explicit_restore_reinstates_the_saved_connection_after_external_changes() {
    with_config("opencode-restore-external-edit", |state, path| {
        write_value(
            path,
            json!({
                "provider": {"foreign": {"options": {"apiKey": "synthetic-original"}}},
                "model": "foreign/original", "theme": "before"
            }),
        );
        assert!(backup_original_config(state, path, Some("Before connection")).unwrap());
        let current = concat!(
            "{\n  // Another application changed the connection.\n",
            "  \"provider\": {\"foreign\": {\"options\": {\"apiKey\": \"synthetic-newer\"}}},\n",
            "  \"model\": \"foreign/newer\", \"theme\": \"after\", \"plugin\": [\"user-plugin\"]\n}\n"
        );
        fs::write(path, current).unwrap();
        assert!(restore_saved_config(state, path).unwrap());
        let restored = read_config(path).unwrap();
        assert_eq!(restored["model"], "foreign/original");
        assert_eq!(
            restored["provider"]["foreign"]["options"]["apiKey"],
            "synthetic-original"
        );
        assert_eq!(restored["theme"], "after");
        assert_eq!(restored["plugin"], json!(["user-plugin"]));
        assert!(!backup_path(state).exists());
        assert!(!backup_name_path(state).exists());
        assert!(!restore_saved_config(state, path).unwrap());
    });
}

#[test]
fn explicit_restore_keeps_other_providers_and_recovers_the_exact_saved_variant() {
    with_config("opencode-external-switch", |state, path| {
        let model = json!({"providerID":"saved","model":"one","variant":"high"});
        write_value(
            path,
            json!({"model": model, "providers":{"saved":{"name":"Original"}}}),
        );
        backup_original_config(state, path, None).unwrap();
        write_value(
            path,
            json!({
                "provider":{"saved":{"name":"Newer"},"other":{"name":"Keep"}},
                "model":"other/two", "theme":"dark"
            }),
        );
        assert!(restore_saved_config(state, path).unwrap());
        let restored = read_config(path).unwrap();
        assert_eq!(restored["model"], model);
        assert_eq!(restored["providers"]["saved"]["name"], "Original");
        assert_eq!(restored["provider"], json!({"other":{"name":"Keep"}}));
        assert_eq!(restored["theme"], "dark");
    });
}

#[test]
fn explicit_restore_returns_to_default_selection_even_without_an_original_file() {
    with_config("opencode-default-selection", |state, path| {
        backup_original_config(state, path, Some("Default")).unwrap();
        write_value(path, json!({"model":"other/two","theme":"dark"}));
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(
            Value::Object(read_config(path).unwrap()),
            json!({"theme":"dark"})
        );
    });
}

#[test]
fn restore_replaces_only_managed_connection_and_keeps_foreign_providers_and_preferences() {
    with_config("opencode-restore-managed", |state, path| {
        write_value(
            path,
            json!({
                "providers": {"original": {"settings": {"apiKey": "synthetic-original"}}},
                "model": {"providerID":"original","model":"model"}, "theme": "before"
            }),
        );
        backup_original_config(state, path, None).unwrap();
        write_value(
            path,
            json!({
                "providers": {
                    "zenith-relay": {"settings": {"apiKey": "synthetic-relay"}},
                    "newer": {"settings": {"apiKey": "synthetic-newer"}}
                },
                "model": {"providerID":"zenith-relay","model":"test","variant":"high"},
                "theme": "after", "plugin": ["user-plugin"]
            }),
        );
        assert!(restore_saved_config(state, path).unwrap());
        let restored = read_config(path).unwrap();
        assert!(restored["providers"].get("zenith-relay").is_none());
        assert_eq!(
            restored["providers"]["original"]["settings"]["apiKey"],
            "synthetic-original"
        );
        assert_eq!(
            restored["providers"]["newer"]["settings"]["apiKey"],
            "synthetic-newer"
        );
        assert_eq!(
            restored["model"],
            json!({"providerID":"original","model":"model"})
        );
        assert_eq!(restored["theme"], "after");
        assert_eq!(restored["plugin"], json!(["user-plugin"]));
    });
}

#[test]
fn restoring_a_legacy_snapshot_does_not_revive_relay_or_override_a_newer_key() {
    for current_exists in [true, false] {
        with_config("opencode-restore-legacy-snapshot", |state, path| {
            let original = json!({
                "model": "zenith-relay-gemini/old-model#high",
                "provider": {
                    "zenith-relay-gemini":{"options":{"apiKey":"synthetic-legacy"}},
                    "foreign-legacy":{"name":"Keep"}
                },
                "providers": {"foreign":{"settings":{"apiKey":"synthetic-original"}}}
            });
            write_value(path, original);
            backup_original_config(state, path, None).unwrap();
            if current_exists {
                write_value(
                    path,
                    json!({
                        "model": "zenith-relay/test#high",
                        "providers": {"zenith-relay":{"settings":{"apiKey":"synthetic-relay"}}},
                        "provider": {"foreign":{"options":{"apiKey":"synthetic-newer"}}}
                    }),
                );
            } else {
                fs::remove_file(path).unwrap();
            }
            assert!(restore_saved_config(state, path).unwrap());
            let restored = read_config(path).unwrap();
            assert!(!restored.contains_key("model"));
            assert_eq!(restored["provider"]["foreign-legacy"]["name"], "Keep");
            assert!(restored["provider"].get("zenith-relay-gemini").is_none());
            if current_exists {
                assert_eq!(
                    restored["provider"]["foreign"]["options"]["apiKey"],
                    "synthetic-newer"
                );
                assert!(!restored.contains_key("providers"));
            } else {
                assert_eq!(
                    restored["providers"]["foreign"]["settings"]["apiKey"],
                    "synthetic-original"
                );
            }
        });
    }
}

#[test]
fn recovery_restores_a_saved_native_relay_connection() {
    with_config("opencode-restore-native-profile", |state, path| {
        let original = json!({
            "model": "zenith-relay/saved#high",
            "providers": {"zenith-relay":{"settings":{"apiKey":"synthetic-original"}}}
        });
        write_value(path, original.clone());
        backup_original_config(state, path, None).unwrap();
        write_value(
            path,
            json!({
                "model": "zenith-relay-chat/other",
                "providers": {"zenith-relay-chat":{"settings":{"apiKey":"synthetic-other"}}}
            }),
        );
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(Value::Object(read_config(path).unwrap()), original);
    });
}

#[test]
fn restore_keeps_unrelated_preferences_that_the_user_removed_absent() {
    with_config("opencode-restore-removed-preferences", |state, path| {
        write_value(
            path,
            json!({
                "theme": "original", "plugin": ["original-plugin"], "model": "original/model"
            }),
        );
        backup_original_config(state, path, None).unwrap();
        write_value(path, json!({"model": "zenith-relay/test"}));
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(
            Value::Object(read_config(path).unwrap()),
            json!({"model": "original/model"})
        );
    });
}

#[test]
fn a_missing_current_file_restores_the_original_connection_and_selection() {
    with_config("opencode-restore-missing-current", |state, path| {
        let original = json!({
            "provider": {"original": {"options": {"apiKey": "synthetic-original"}}},
            "model": "original/model", "theme": "before"
        });
        write_value(path, original.clone());
        backup_original_config(state, path, None).unwrap();
        fs::remove_file(path).unwrap();
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(Value::Object(read_config(path).unwrap()), original);
    });
}

#[test]
fn an_originally_missing_file_keeps_newer_settings_after_the_managed_connection_is_removed() {
    with_config("opencode-restore-missing-original", |state, path| {
        backup_original_config(state, path, Some("Before connection")).unwrap();
        let current = "{\n  // The user already disconnected Relay.\n  \"theme\": \"current\"\n}\n";
        fs::write(path, current).unwrap();
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(fs::read_to_string(path).unwrap(), current);
        assert!(!missing_marker_path(state).exists());
        assert!(!backup_name_path(state).exists());
    });
}

#[test]
fn restoring_an_originally_missing_file_removes_only_managed_configuration() {
    with_config("opencode-restore-strip-managed", |state, path| {
        backup_original_config(state, path, None).unwrap();
        write_value(
            path,
            json!({
                "provider": {
                    "zenith-relay-chat": {"options": {"apiKey": "synthetic-legacy"}},
                    "foreign": {"options": {"apiKey": "synthetic-foreign"}}
                },
                "providers": {"zenith-relay":{"settings":{"apiKey":"synthetic-relay"}}},
                "model": "zenith-relay/test", "theme": "current"
            }),
        );
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(
            Value::Object(read_config(path).unwrap()),
            json!({
                "provider": {"foreign": {"options": {"apiKey": "synthetic-foreign"}}},
                "theme": "current"
            })
        );
    });
}

#[test]
fn invalid_current_or_snapshot_files_keep_the_recovery_record_and_current_bytes() {
    for (name, current, snapshot, expected_code) in [
        (
            "opencode-invalid-current",
            b"{".as_slice(),
            None,
            ErrorCode::InvalidState,
        ),
        (
            "opencode-invalid-snapshot",
            b"{}",
            Some(b"{".as_slice()),
            ErrorCode::RecoveryRequired,
        ),
        (
            "opencode-invalid-snapshot-root",
            b"{}",
            Some(b"[]"),
            ErrorCode::RecoveryRequired,
        ),
        (
            "opencode-empty-snapshot",
            b"{}",
            Some(b" \r\n\t"),
            ErrorCode::RecoveryRequired,
        ),
        (
            "opencode-non-utf8-current",
            b"\xFF",
            None,
            ErrorCode::InvalidState,
        ),
        (
            "opencode-non-utf8-snapshot",
            b"{}",
            Some(b"\xFF"),
            ErrorCode::RecoveryRequired,
        ),
        (
            "opencode-unclosed-current-comment",
            b"{} /* unfinished comment",
            None,
            ErrorCode::InvalidState,
        ),
        (
            "opencode-unclosed-snapshot-comment",
            b"{}",
            Some(b"{} /* unfinished comment"),
            ErrorCode::RecoveryRequired,
        ),
    ] {
        with_config(name, |state, path| {
            write_value(path, json!({"theme": "original"}));
            backup_original_config(state, path, Some("Before connection")).unwrap();
            if let Some(snapshot) = snapshot {
                fs::write(backup_path(state), snapshot).unwrap();
            }
            fs::write(path, current).unwrap();
            let recovery = fs::read(backup_path(state)).unwrap();
            let error = restore_saved_config(state, path).unwrap_err();
            assert_eq!(error.code, expected_code);
            assert_eq!(fs::read(path).unwrap(), current);
            assert_eq!(fs::read(backup_path(state)).unwrap(), recovery);
            assert!(backup_name_path(state).exists());
        });
    }
}

#[test]
fn attaching_to_an_existing_blank_document_creates_a_restorable_snapshot() {
    for original in [b"".as_slice(), b" \r\n\t", "\u{2003}".as_bytes()] {
        with_config("opencode-blank-original", |state, path| {
            fs::write(path, original).unwrap();
            let attached = json!({"model": "zenith-relay/test", "provider": {"zenith-relay": {}}});
            assert!(
                super::super::update_config(
                    state,
                    path,
                    Some(original),
                    attached.as_object().unwrap(),
                    &[],
                    false,
                )
                .unwrap()
            );
            assert!(backup_path(state).is_file());
            assert!(!missing_marker_path(state).exists());
            write_value(path, json!({"model":"zenith-relay/test", "theme":"new"}));
            assert!(restore_saved_config(state, path).unwrap());
            assert_eq!(
                Value::Object(read_config(path).unwrap()),
                json!({"theme":"new"})
            );
            assert!(!restore_saved_config(state, path).unwrap());
        });
    }
}

#[test]
fn invalid_original_does_not_publish_an_unrestorable_backup_or_label() {
    for original in [b"{".as_slice(), br#"{"providers":false}"#, b"\xff"] {
        with_config("opencode-invalid-original", |state, path| {
            fs::write(path, original).unwrap();
            let error = backup_original_config(state, path, Some("Before")).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidState);
            assert_eq!(fs::read(path).unwrap(), original);
            assert!(!backup_path(state).exists());
            assert!(!missing_marker_path(state).exists());
            assert!(!backup_name_path(state).exists());
        });
    }
}

#[test]
fn blank_live_config_is_valid_during_normal_reads_and_recovery() {
    with_config("opencode-blank-current", |state, path| {
        write_value(path, json!({"providers": {"original": {}}}));
        backup_original_config(state, path, None).unwrap();
        fs::write(path, b" \r\n\t").unwrap();
        assert!(read_config(path).unwrap().is_empty());
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(
            read_config(path).unwrap()["providers"],
            json!({"original": {}})
        );
        assert!(!backup_path(state).exists());
    });
}

#[test]
fn non_object_provider_settings_are_preserved_instead_of_silently_replaced() {
    for provider in [
        Value::Null,
        json!(false),
        json!(7),
        json!([]),
        json!("external-config"),
    ] {
        for original_is_missing in [false, true] {
            with_config("opencode-unmergeable-current-provider", |state, path| {
                if !original_is_missing {
                    write_value(path, json!({"provider": {"original": {}}}));
                }
                backup_original_config(state, path, Some("Before connection")).unwrap();
                let key = if original_is_missing {
                    "provider"
                } else {
                    "providers"
                };
                write_value(path, json!({(key): provider, "theme": "current"}));
                let current = fs::read(path).unwrap();
                let error = restore_saved_config(state, path).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidState);
                assert_eq!(fs::read(path).unwrap(), current);
                assert!(backup_path(state).exists() || missing_marker_path(state).exists());
                assert!(backup_name_path(state).exists());
            });
        }
        with_config("opencode-unmergeable-snapshot-provider", |state, path| {
            write_value(path, json!({"theme": "original"}));
            backup_original_config(state, path, None).unwrap();
            let invalid = json!({"providers": provider});
            fs::write(backup_path(state), serde_json::to_vec(&invalid).unwrap()).unwrap();
            let current = fs::read(path).unwrap();
            let recovery = fs::read(backup_path(state)).unwrap();
            let error = restore_saved_config(state, path).unwrap_err();
            assert_eq!(error.code, ErrorCode::RecoveryRequired);
            assert_eq!(fs::read(path).unwrap(), current);
            assert_eq!(fs::read(backup_path(state)).unwrap(), recovery);
        });
    }
}

#[test]
fn changed_files_are_not_overwritten_or_consumed_after_preparation() {
    for original_is_missing in [false, true] {
        for change in [
            "config",
            "remove-config",
            "record",
            "remove-record",
            "name",
            "other-record",
        ] {
            with_config("opencode-restore-concurrent-edit", |state, path| {
                if !original_is_missing {
                    write_value(path, json!({"model": "original/model"}));
                }
                backup_original_config(state, path, Some("Before connection")).unwrap();
                write_value(path, json!({"model": "zenith-relay/test"}));
                let prepared = plan::prepare(state, path).unwrap().unwrap();
                let (record, other) = if original_is_missing {
                    (missing_marker_path(state), backup_path(state))
                } else {
                    (backup_path(state), missing_marker_path(state))
                };
                match change {
                    "config" => fs::write(path, "{\"theme\":\"external\"}\n").unwrap(),
                    "remove-config" => fs::remove_file(path).unwrap(),
                    "record" => fs::write(record, b"changed recovery record").unwrap(),
                    "remove-record" => fs::remove_file(record).unwrap(),
                    "name" => fs::write(backup_name_path(state), b"New snapshot name").unwrap(),
                    "other-record" => fs::write(other, b"new recovery record").unwrap(),
                    _ => unreachable!(),
                }
                let paths = [
                    path.to_path_buf(),
                    backup_path(state),
                    missing_marker_path(state),
                    backup_name_path(state),
                ];
                let expected: Vec<_> = paths.iter().map(|path| fs::read(path).ok()).collect();
                let error = prepared.apply().unwrap_err();
                assert_eq!(error.code, ErrorCode::Conflict);
                let actual: Vec<_> = paths.iter().map(|path| fs::read(path).ok()).collect();
                assert_eq!(actual, expected, "files changed after conflict: {change}");
            });
        }
    }
}

#[test]
fn a_new_config_created_after_preparation_keeps_its_contents_and_recovery() {
    with_config("opencode-restore-created-current", |state, path| {
        write_value(path, json!({"model": "original/model"}));
        backup_original_config(state, path, None).unwrap();
        fs::remove_file(path).unwrap();
        let prepared = plan::prepare(state, path).unwrap().unwrap();
        let external = "{\"model\":\"foreign/newer\"}\n";
        fs::write(path, external).unwrap();
        let error = prepared.apply().unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(fs::read_to_string(path).unwrap(), external);
        assert!(backup_path(state).exists());
    });
}

#[test]
fn inconsistent_recovery_records_are_preserved_without_touching_the_client() {
    for additional_backup in [false, true] {
        with_config("opencode-inconsistent-recovery", |state, path| {
            backup_original_config(state, path, Some("Before connection")).unwrap();
            write_value(path, json!({"model": "zenith-relay/test"}));
            if additional_backup {
                fs::write(backup_path(state), b"{}").unwrap();
            } else {
                fs::write(missing_marker_path(state), b"corrupt marker").unwrap();
            }
            let current = fs::read(path).unwrap();
            let recovery = fs::read(missing_marker_path(state)).unwrap();
            let error = restore_saved_config(state, path).unwrap_err();
            assert_eq!(error.code, ErrorCode::RecoveryRequired);
            assert_eq!(fs::read(path).unwrap(), current);
            assert_eq!(fs::read(missing_marker_path(state)).unwrap(), recovery);
            assert_eq!(backup_path(state).exists(), additional_backup);
            assert!(backup_name_path(state).exists());
        });
    }
}

#[test]
fn write_failure_keeps_the_config_and_recovery_available_for_retry() {
    with_config("opencode-restore-write-failure", |state, path| {
        write_value(path, json!({"model": "original/model"}));
        backup_original_config(state, path, Some("Before connection")).unwrap();
        write_value(path, json!({"model": "zenith-relay/test"}));
        let current = fs::read(path).unwrap();
        let recovery = fs::read(backup_path(state)).unwrap();
        crate::files::fail_next_atomic_write(fs::canonicalize(path).unwrap());
        let error = restore_saved_config(state, path).unwrap_err();
        assert_eq!(error.code, ErrorCode::Io);
        assert_eq!(fs::read(path).unwrap(), current);
        assert_eq!(fs::read(backup_path(state)).unwrap(), recovery);
        assert!(backup_name_path(state).exists());
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        assert!(restore_saved_config(state, path).unwrap());
        assert_eq!(read_config(path).unwrap()["model"], "original/model");
    });
}

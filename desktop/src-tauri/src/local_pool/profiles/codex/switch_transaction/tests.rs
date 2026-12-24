use super::*;
use crate::storage_paths::StoragePaths;
use journal::interruption;
use rusqlite::Connection;
use std::io::Write;

// A process-independent fixture in place of the OS credential store. No
// test ever reads the user's keychain or points the child at an actual home.
struct FixtureStore(PathBuf);

impl SecretBackend for FixtureStore {
    fn save(&self, key: &str, value: &str) -> Result<()> {
        assert_eq!(key, "fixture");
        crate::files::atomic_write(&self.0, value).map_err(recovery_error)
    }
    fn load(&self, key: &str) -> Result<Option<String>> {
        assert_eq!(key, "fixture");
        Ok(snapshot_text(&read_optional_bytes(&self.0)?, &self.0)?.map(str::to_owned))
    }
    fn delete(&self, key: &str) -> Result<()> {
        assert_eq!(key, "fixture");
        crate::files::remove_regular_file(&self.0).map_err(|_| profile_restore_blocked())
    }
}

fn switch(root: &Path, provider: &str) -> Result<()> {
    let paths = StoragePaths::from_root(root.join("state"));
    let home = root.join("profile");
    let backups = paths.profile_backup_root();
    let target = ProfileSwitch::new(&home, &backups).with_history(
        &paths.transient_root(),
        &paths.history_repair_backup_root(),
        provider,
    );
    let _guard = lock_codex_profile();
    run(target, &FixtureStore(root.join("slot")), |secrets| {
        let config = home.join(CONFIG_FILE);
        let auth = home.join(AUTH_FILE);
        replace_if_unchanged(&config, &read_optional_bytes(&config)?, "detached")?;
        secrets.delete("fixture")?;
        replace_if_unchanged(&auth, &read_optional_bytes(&auth)?, "synthetic-new")?;
        secrets.save("fixture", "synthetic-undo")?;
        replace_if_unchanged(&config, &Some(b"detached".to_vec()), provider)
    })
}

fn recover(root: &Path) -> Result<()> {
    let paths = StoragePaths::from_root(root.join("state"));
    let backups = paths.profile_backup_root();
    let _lock = backups.is_dir().then(|| lock(&backups)).transpose()?;
    recovery::recover_with(&backups, &FixtureStore(root.join("slot")))?;
    repair::recover_interrupted(&paths.history_repair_backup_root()).map_err(recovery_error)
}

#[test]
fn successful_round_trip_keeps_every_chat_addressable_with_its_new_messages() {
    let (root, _, _, home, rollout, database) = repair::tests::fixture("ab");
    fs::write(home.join(CONFIG_FILE), "openai").unwrap();
    fs::write(root.join("slot"), "synthetic-old").unwrap();
    let content = fs::read_to_string(&rollout).unwrap();
    let first = content.split_once('\n').unwrap().1.to_owned();
    let mut chats = vec![("thread-test".to_owned(), rollout, first)];
    for (step, provider) in ["openai", PROVIDER_ID, "openai"].into_iter().enumerate() {
        if step != 0 {
            switch(&root, provider).unwrap();
        }
        let id = format!("thread-{step}");
        let path = home.join(format!("sessions/rollout-{id}.jsonl"));
        let header = serde_json::json!({"type":"session_meta","payload":{"id":id,"model_provider":provider}});
        fs::write(&path, format!("{header}\n")).unwrap();
        let db = Connection::open(&database).unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?1,?2,?3)",
            rusqlite::params![id, provider, path.to_str().unwrap()],
        )
        .unwrap();
        chats.push((id, path, String::new()));
        for (id, path, expected) in &mut chats {
            let message = serde_json::json!({"type":"response_item","payload":{"content":format!("{id}-{step}")}});
            let bytes = format!("{message}\n");
            fs::OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(bytes.as_bytes())
                .unwrap();
            expected.push_str(&bytes);
        }
        drop(db);
        recover(&root).unwrap();
        let db = Connection::open(&database).unwrap();
        let visible: i64 = db
            .query_row(
                "SELECT count(*) FROM threads WHERE model_provider=?1",
                [provider],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(visible, chats.len() as i64);
        assert_eq!(
            fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
            provider
        );
        for (id, path, expected) in &chats {
            let visible_path: String = db
                .query_row(
                    "SELECT rollout_path FROM threads WHERE id=?1 AND model_provider=?2",
                    [id.as_str(), provider],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(Path::new(&visible_path), path);
            let bytes = fs::read_to_string(visible_path).unwrap();
            let (header, content) = bytes.split_once('\n').unwrap();
            let meta: Value = zenith_relay_core::bounded_json::from_str(header).unwrap();
            assert_eq!(meta["payload"]["id"], id.as_str());
            assert_eq!(meta["payload"]["model_provider"], provider);
            assert_eq!(content, expected);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_switch_cut_keeps_files_history_and_secret_on_one_side_of_commit() {
    interruption::child(|root| switch(root, PROVIDER_ID).unwrap());
    // Two history changes, start of switch, five profile changes, commit,
    // history acknowledgement. Each change has prepare/write/confirm cuts.
    for step in 1..=24 {
        let (root, state, _, home, rollout, db) = repair::tests::fixture("x");
        let backups = StoragePaths::from_root(state).profile_backup_root();
        fs::write(home.join(CONFIG_FILE), "openai").unwrap();
        fs::write(root.join("slot"), "synthetic-old").unwrap();
        interruption::run(&root, step);
        if (7..=24).contains(&step) {
            let bytes = fs::read(backups.join(CHECKPOINT)).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-"));
        }
        let tail = b"{\"type\":\"response_item\",\"payload\":{\"content\":\"new\"}}\n";
        fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(tail)
            .unwrap();
        for _ in 0..2 {
            recover(&root).unwrap();
            let committed = step >= 23;
            let expected = if committed { PROVIDER_ID } else { "openai" };
            assert_eq!(
                fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
                expected
            );
            assert_eq!(
                read_optional_bytes(&home.join(AUTH_FILE)).unwrap(),
                committed.then(|| b"synthetic-new".to_vec())
            );
            assert_eq!(
                fs::read_to_string(root.join("slot")).unwrap(),
                if committed {
                    "synthetic-undo"
                } else {
                    "synthetic-old"
                }
            );
            let content = fs::read_to_string(&rollout).unwrap();
            assert!(content.lines().next().unwrap().contains(expected));
            assert!(content.as_bytes().ends_with(tail));
            let provider: String = Connection::open(&db)
                .unwrap()
                .query_row("SELECT model_provider FROM threads", [], |row| row.get(0))
                .unwrap();
            assert_eq!(provider, expected);
            assert!(!backups.join(CHECKPOINT).exists());
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn interrupted_switch_keeps_external_login_and_quarantines_its_original_checkpoint() {
    interruption::child(|root| switch(root, PROVIDER_ID).unwrap());
    let (root, state, _, home, rollout, _) = repair::tests::fixture("e");
    let paths = StoragePaths::from_root(state);
    let backups = paths.profile_backup_root();
    fs::write(home.join(CONFIG_FILE), "openai").unwrap();
    fs::write(root.join("slot"), "synthetic-old").unwrap();
    interruption::run(&root, 22);
    fs::write(home.join(AUTH_FILE), "external").unwrap();
    fs::write(home.join(CONFIG_FILE), "model = 'external'").unwrap();
    assert_eq!(
        recover(&root).unwrap_err().code,
        ErrorCode::ProfileRestoreBlocked
    );
    recover(&root).unwrap();
    assert_eq!(
        fs::read_to_string(home.join(AUTH_FILE)).unwrap(),
        "external"
    );
    assert_eq!(
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
        "model = 'external'"
    );
    assert!(fs::read_to_string(&rollout).unwrap().contains(PROVIDER_ID));
    assert!(!backups.join(CHECKPOINT).exists());
    let conflict = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("switch-conflict-")
        })
        .unwrap();
    let record = journal::load::<Record>(&conflict.path()).unwrap().unwrap();
    assert!(record.history.is_some());
    assert!(matches!(record.decision, Decision::Conflict(_)));
    // Even when a later state resembles the failed write, never replay it.
    fs::write(home.join(AUTH_FILE), "synthetic-new").unwrap();
    fs::write(home.join(CONFIG_FILE), PROVIDER_ID).unwrap();
    recover(&root).unwrap();
    assert_eq!(
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
        PROVIDER_ID
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn restarting_while_archiving_a_conflict_never_reconsiders_the_login() {
    interruption::child(|root| {
        if root.join("recover").exists() {
            let _ = recover(root);
        } else {
            switch(root, PROVIDER_ID).unwrap();
        }
    });
    for cut in 1..=3 {
        let (root, state, _, home, rollout, _) = repair::tests::fixture("c");
        let backups = StoragePaths::from_root(state).profile_backup_root();
        fs::write(home.join(CONFIG_FILE), "openai").unwrap();
        fs::write(root.join("slot"), "synthetic-old").unwrap();
        interruption::run(&root, 22);
        fs::write(home.join(AUTH_FILE), "newer").unwrap();
        fs::write(root.join("recover"), []).unwrap();
        interruption::run(&root, cut);
        fs::write(home.join(AUTH_FILE), "synthetic-new").unwrap();
        assert_eq!(
            recover(&root).unwrap_err().code,
            ErrorCode::ProfileRestoreBlocked
        );
        recover(&root).unwrap();
        assert_eq!(fs::read(home.join(AUTH_FILE)).unwrap(), b"synthetic-new");
        assert!(fs::read_to_string(rollout).unwrap().contains(PROVIDER_ID));
        assert_eq!(
            fs::read_dir(backups)
                .unwrap()
                .flatten()
                .filter(|file| file
                    .file_name()
                    .to_string_lossy()
                    .starts_with("switch-conflict-"))
                .count(),
            1
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn external_changes_before_commit_are_not_acknowledged_as_relay_writes() {
    let (root, _, backups, home, _, _) = repair::tests::fixture("v");
    let config = home.join(CONFIG_FILE);
    let store = FixtureStore(root.join("slot"));
    let result = run(ProfileSwitch::new(&home, &backups), &store, |secrets| {
        replace_if_unchanged(&config, &None, "synthetic")?;
        secrets.save("fixture", "synthetic")?;
        fs::write(&config, "external-model").unwrap();
        store.save("fixture", "external-login")
    });
    assert!(result.is_err());
    recovery::recover_with(&backups, &store).unwrap();
    assert_eq!(fs::read(&config).unwrap(), b"external-model");
    assert_eq!(fs::read(&store.0).unwrap(), b"external-login");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_and_snapshot_recovery_restore_only_the_selected_test_keyring() {
    use snapshot_credentials::{NATIVE_AUTH_REF, RestoreSecrets};
    interruption::child(|root| {
        let home = root.join("profile");
        let backups = root.join("backups");
        let encrypted = root.join("encrypted").exists();
        let mut target = ProfileSwitch::new(&home, &backups);
        let secrets = FixtureStore(root.join("slot"));
        NativeAuthKeyring
            .replace(&home, encrypted, Some("before"))
            .unwrap();
        if root.join("snapshot").exists() {
            let _lock = snapshot_credentials::lock(&home).unwrap();
            target.snapshot_store = Some(encrypted);
            let backend = RestoreSecrets {
                home: &home,
                encrypted,
                secrets: &secrets,
                keyring: &NativeAuthKeyring,
            };
            run(target, &backend, |s| s.save(NATIVE_AUTH_REF, "after")).unwrap();
        } else {
            run(target, &secrets, |_| {
                let _lock = snapshot_credentials::lock(&home)?;
                replace_native_auth(&home, encrypted, &Some("before".into()), Some("after"))
            })
            .unwrap();
        }
    });
    for encrypted in [true, false] {
        for snapshot in [true, false] {
            let (root, _, backups, home, _, _) = repair::tests::fixture("n");
            if encrypted {
                fs::write(root.join("encrypted"), []).unwrap();
            }
            if snapshot {
                fs::write(root.join("snapshot"), []).unwrap();
            }
            interruption::run(&root, 3);
            // The mock keyring is process-local. Recreate the value at the cut.
            NativeAuthKeyring
                .replace(&home, encrypted, Some("after"))
                .unwrap();
            NativeAuthKeyring
                .replace(&home, !encrypted, Some("unrelated"))
                .unwrap();
            let secrets = FixtureStore(root.join("slot"));
            let busy = snapshot_credentials::lock(&home).unwrap();
            assert!(recovery::recover_with(&backups, &secrets).is_err());
            assert!(backups.join(CHECKPOINT).is_file());
            drop(busy);
            for _ in 0..2 {
                recovery::recover_with(&backups, &secrets).unwrap();
                assert_eq!(
                    NativeAuthKeyring.load(&home, encrypted).unwrap().as_deref(),
                    Some("before")
                );
                assert_eq!(
                    NativeAuthKeyring
                        .load(&home, !encrypted)
                        .unwrap()
                        .as_deref(),
                    Some("unrelated")
                );
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn journal_write_failures_do_not_commit_or_displace_the_original_profile() {
    for fail_commit in [false, true] {
        let (root, _, backups, home, _, _) = repair::tests::fixture("f");
        let config = home.join(CONFIG_FILE);
        let target = ProfileSwitch::new(&home, &backups);
        let result = run(target, &FixtureStore(root.join("slot")), |_| {
            if !fail_commit {
                crate::files::fail_next_atomic_write(backups.join(CHECKPOINT));
            }
            replace_if_unchanged(&config, &None, "synthetic")?;
            crate::files::fail_next_atomic_write(backups.join(CHECKPOINT));
            Ok(())
        });
        assert!(result.is_err());
        assert!(!config.exists());
        assert!(!backups.join(CHECKPOINT).exists());
        fs::remove_dir_all(root).unwrap();
    }
}

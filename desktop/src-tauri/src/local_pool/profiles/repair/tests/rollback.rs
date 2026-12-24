use super::*;

#[test]
fn failed_switch_in_both_directions_preserves_new_messages_and_archived_chats() {
    let (root, state, backups, profile, rollout, database) = fixture("rollback-roundtrip");
    let archives = profile.join("archived_sessions");
    fs::create_dir(&archives).unwrap();
    let connection = Connection::open(&database).unwrap();
    connection
        .execute_batch("ALTER TABLE threads ADD COLUMN title TEXT")
        .unwrap();
    drop(connection);

    for (index, (previous, next)) in [
        (TargetProvider::Openai, TargetProvider::ZenithRelayLocal),
        (TargetProvider::ZenithRelayLocal, TargetProvider::Openai),
    ]
    .into_iter()
    .enumerate()
    {
        let mut expected = fs::read(&rollout).unwrap();
        let switched = synchronize(&state, &backups, &profile, next)
            .unwrap()
            .unwrap();
        let message = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"content\":\"synthetic-message-{index}\"}}}}\n"
        );
        OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(message.as_bytes())
            .unwrap();
        expected.extend_from_slice(message.as_bytes());

        let thread = format!("new-thread-{index}");
        let archived = archives.join(format!("{thread}.jsonl"));
        let archived_history = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{thread}\",\"model_provider\":\"{}\"}}}}\n{message}",
            previous.as_str()
        );
        fs::write(&archived, &archived_history).unwrap();
        let connection = Connection::open(&database).unwrap();
        let new_title = format!("updated-title-{index}");
        connection
            .execute(
                "UPDATE threads SET title = ?1 WHERE id = 'thread-test'",
                [&new_title],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO threads(id, model_provider, rollout_path, title) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![thread, previous.as_str(), path_string(&archived), "new-chat"],
            )
            .unwrap();
        drop(connection);

        // Account attachment failed after the history switch.
        rollback(&backups, &switched.backup_id).unwrap();
        assert_eq!(fs::read(&rollout).unwrap(), expected);
        assert_eq!(fs::read_to_string(&archived).unwrap(), archived_history);
        let connection = Connection::open(&database).unwrap();
        for (id, title) in [
            ("thread-test", new_title.as_str()),
            (thread.as_str(), "new-chat"),
        ] {
            let row: (String, String) = connection
                .query_row(
                    "SELECT model_provider, title FROM threads WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(row, (previous.as_str().to_owned(), title.to_owned()));
        }
        drop(connection);
        assert_eq!(
            rollback(&backups, &switched.backup_id)
                .unwrap()
                .files_restored,
            0
        );

        synchronize(&state, &backups, &profile, next)
            .unwrap()
            .unwrap();
        assert_eq!(rollout_provider_from_file(&rollout), next.as_str());
        assert_eq!(rollout_provider_from_file(&archived), next.as_str());
        assert!(fs::read(&rollout).unwrap().ends_with(message.as_bytes()));
        assert!(fs::read(&archived).unwrap().ends_with(message.as_bytes()));
        let connection = Connection::open(&database).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM threads WHERE model_provider = ?1",
                [next.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, index as i64 + 2);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_database_update_rolls_back_the_written_rollout() {
    let (root, state, backups, profile, rollout, database) = fixture("rollback-partial-apply");
    let original = fs::read(&rollout).unwrap();
    Connection::open(&database)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_provider_update BEFORE UPDATE OF model_provider ON threads \
             BEGIN SELECT RAISE(ABORT, 'synthetic database failure'); END;",
        )
        .unwrap();

    let error = synchronize(&state, &backups, &profile, TargetProvider::ZenithRelayLocal)
        .err()
        .unwrap();
    assert!(error.contains("synthetic database failure"));
    assert!(!error.contains("automatic rollback failed"));
    assert_eq!(fs::read(&rollout).unwrap(), original);
    assert_eq!(database_provider(&database), "openai");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn partial_apply_leaves_a_rollout_changed_after_backup_alone() {
    let (root, state, backups, profile, _, _) = fixture("rollback-unwritten-rollout");
    fs::write(
        profile.join("sessions/second.jsonl"),
        b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"second\",\"model_provider\":\"openai\"}}\n",
    )
    .unwrap();
    let preview = preview(&state, &[profile], TargetProvider::ZenithRelayLocal, false).unwrap();
    let snapshot = load_snapshot(&state, &preview.session_id).unwrap();
    let backup_id = format!("history_repair_{}", uuid::Uuid::new_v4().simple());
    let directory = backups.join(&backup_id);
    let manifest = create_backup(&directory, &backup_id, &snapshot).unwrap();
    let first = Path::new(&snapshot.rollout_files[0].path);
    let expected_first = fs::read(first).unwrap();
    let second = Path::new(&snapshot.rollout_files[1].path);
    let newer = fs::read_to_string(second)
        .unwrap()
        .replace("\"openai\"", "\"zenith_relay_local\"")
        + "{\"type\":\"response_item\",\"payload\":{\"content\":\"synthetic-concurrent\"}}\n";
    fs::write(second, &newer).unwrap();

    let mut applied_entries = 0;
    assert!(apply_snapshot(&snapshot, &mut applied_entries, |_, _| Ok(())).is_err());
    assert_eq!(applied_entries, 1);
    assert_eq!(
        restore_manifest(&manifest, &directory, applied_entries).unwrap(),
        1
    );
    assert_eq!(fs::read(first).unwrap(), expected_first);
    assert_eq!(fs::read_to_string(second).unwrap(), newer);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rollback_preserves_catalog_edits_and_restores_nullable_fields() {
    let (root, state, backups, profile, _, database) = fixture("rollback-catalog");
    let connection = Connection::open(&database).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE local_thread_catalog(host_id TEXT, thread_id TEXT, model_provider TEXT, \
                 missing_candidate INTEGER, title TEXT);
             CREATE TABLE local_thread_catalog_metadata(id INTEGER PRIMARY KEY, catalog_revision INTEGER);
             INSERT INTO local_thread_catalog VALUES (NULL, 'thread-test', NULL, NULL, 'initial');
             INSERT INTO local_thread_catalog_metadata VALUES (1, 7);",
        )
        .unwrap();
    drop(connection);

    let switched = synchronize(&state, &backups, &profile, TargetProvider::ZenithRelayLocal)
        .unwrap()
        .unwrap();
    let connection = Connection::open(&database).unwrap();
    connection
        .execute_batch(
            "UPDATE local_thread_catalog SET title = 'new title';
             UPDATE local_thread_catalog_metadata SET catalog_revision = 20;",
        )
        .unwrap();
    drop(connection);
    rollback(&backups, &switched.backup_id).unwrap();

    let connection = Connection::open(&database).unwrap();
    let row: (Option<String>, Option<i64>, String) = connection
        .query_row(
            "SELECT model_provider, missing_candidate, title FROM local_thread_catalog WHERE host_id IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (None, None, "new title".to_owned()));
    let revision: i64 = connection
        .query_row(
            "SELECT catalog_revision FROM local_thread_catalog_metadata",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, 21);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

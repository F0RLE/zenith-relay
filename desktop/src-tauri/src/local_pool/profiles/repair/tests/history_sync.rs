use super::*;

#[test]
fn scan_reads_and_fingerprints_history_in_one_pass() {
    struct CountingReader<'a> {
        bytes: &'a [u8],
        consumed: &'a std::cell::Cell<usize>,
    }
    impl Read for CountingReader<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = self.bytes.read(buffer)?;
            self.consumed.set(self.consumed.get() + count);
            Ok(count)
        }
    }
    let mut body = String::from(
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"first\",\"model_provider\":\"openai\"}}\r\n",
    );
    for _ in 0..5_000 {
        body.push_str("{\"type\":\"event_msg\",\"payload\":{\"type\":\"session_meta\",\"text\":\"synthetic\"}}\n");
    }
    body.push_str("{\"type\":\"event_msg\",\"payload\":{\"text\":\"");
    body.extend(std::iter::repeat_n('x', MAX_ROLLOUT_HEADER_BYTES + 1));
    body.push_str("\"}}\n");
    let second_record_start = body.len() as u64;
    // Also accept payload before the escaped type, with no final newline.
    body.push_str("{\"payload\":{\"id\":\"second\",\"model_provider\":\"openai\"},\"type\":\"session\\u005fmeta\"}");
    let consumed = std::cell::Cell::new(0);
    let mut digest = Sha256::new();
    let metadata = read_session_metadata_from(
        CountingReader {
            bytes: body.as_bytes(),
            consumed: &consumed,
        },
        Some(&mut digest),
    )
    .unwrap();
    assert_eq!(consumed.get(), body.len());
    assert_eq!(metadata.records.len(), 2);
    assert_eq!(metadata.records[0].separator, b"\r\n");
    assert_eq!(metadata.records[1].start, second_record_start);
    assert_eq!(metadata.records[1].end, body.len() as u64);
    assert_eq!(
        hex::encode(digest.finalize()),
        hex::encode(Sha256::digest(body.as_bytes()))
    );
}

#[test]
fn scan_bounds_the_first_record_and_retained_session_metadata() {
    let oversized_first = vec![b' '; MAX_ROLLOUT_HEADER_BYTES + 1];
    assert_eq!(
        read_session_metadata_from(oversized_first.as_slice(), None)
            .err()
            .as_deref(),
        Some("ChatGPT rollout session metadata is too large")
    );

    let record = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"synthetic\",\"text\":\"{}\"}}}}\n",
        "x".repeat(MAX_ROLLOUT_HEADER_BYTES / 2)
    );
    let repeated = record.repeat(MAX_RETAINED_ROLLOUT_METADATA_BYTES / record.len() + 1);
    assert_eq!(
        read_session_metadata_from(repeated.as_bytes(), None)
            .err()
            .as_deref(),
        Some("ChatGPT rollout has too much session metadata")
    );
}

#[test]
fn preview_apply_and_rollback_repair_only_provider_metadata() {
    let (root, state, backups, profile, rollout, database) = fixture("round-trip");
    let preview = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        true,
    )
    .unwrap();
    assert_eq!(preview.profile_count, 1);
    assert_eq!(preview.rollout_file_count, 1);
    assert_eq!(preview.rollout_record_count, 1);
    assert_eq!(preview.sqlite_row_count, 1);
    assert!(preview.codex_running);
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains("synthetic-private-prompt")
    );

    let applied = apply(&state, &backups, &preview.session_id).unwrap();
    assert_eq!(applied.rollout_records_changed, 1);
    assert_eq!(applied.sqlite_rows_changed, 1);
    assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
    assert_eq!(database_provider(&database), "zenith_relay_local");
    assert!(
        fs::read_to_string(&rollout)
            .unwrap()
            .contains("synthetic-private-prompt")
    );

    let rolled_back = rollback(&backups, &applied.backup_id).unwrap();
    assert_eq!(rolled_back.files_restored, 2);
    assert_eq!(rollout_provider_from_file(&rollout), "openai");
    assert_eq!(database_provider(&database), "openai");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn automatic_sync_supports_ready_api_and_reuses_matching_history() {
    let (root, state, backups, profile, rollout, database) = fixture("automatic-ready-api");
    let applied = synchronize(&state, &backups, &profile, TargetProvider::CodexLocalAccess)
        .unwrap()
        .unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "codex_local_access");
    assert_eq!(database_provider(&database), "codex_local_access");
    assert!(
        synchronize(&state, &backups, &profile, TargetProvider::CodexLocalAccess,)
            .unwrap()
            .is_none()
    );

    rollback(&backups, &applied.backup_id).unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "openai");
    assert_eq!(database_provider(&database), "openai");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn saved_custom_provider_repairs_both_rollouts_and_database_rows() {
    let (root, state, backups, profile, rollout, database) = fixture("snapshot-custom-api");
    let result = synchronize_provider(&state, &backups, &profile, "saved-custom-api", false)
        .unwrap()
        .unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "saved-custom-api");
    assert_eq!(database_provider(&database), "saved-custom-api");
    assert!(
        synchronize_provider(&state, &backups, &profile, "saved-custom-api", false)
            .unwrap()
            .is_none()
    );
    rollback(&backups, &result.backup_id).unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "openai");
    assert_eq!(database_provider(&database), "openai");
    for invalid in ["", " unsafe", "unsafe\n", "unsafe\0"] {
        assert!(synchronize_provider(&state, &backups, &profile, invalid, false).is_err());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn matching_history_is_not_backed_up_or_rewritten() {
    let (root, state, backups, profile, rollout, database) = fixture("matching-history");
    let matching = profile.join("sessions").join("already-matching.jsonl");
    let matching_content = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"matching\",\"model_provider\":\"zenith_relay_local\"}}}}\n{}",
        "{\"type\":\"event_msg\",\"payload\":{\"text\":\"synthetic\"}}\n".repeat(100)
    );
    fs::write(&matching, &matching_content).unwrap();
    let repair_preview = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        false,
    )
    .unwrap();
    assert_eq!(repair_preview.rollout_record_count, 1);
    assert_eq!(repair_preview.sqlite_row_count, 1);
    let applied = apply(&state, &backups, &repair_preview.session_id).unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
    assert_eq!(database_provider(&database), "zenith_relay_local");
    assert_eq!(fs::read_to_string(&matching).unwrap(), matching_content);
    let manifest: RepairManifest = zenith_relay_core::bounded_json::from_slice(
        &fs::read(backups.join(&applied.backup_id).join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        manifest
            .entries
            .iter()
            .filter(|backup_entry| !backup_entry.sqlite)
            .count(),
        1
    );

    let unchanged = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        false,
    )
    .unwrap();
    assert_eq!(unchanged.rollout_record_count, 0);
    assert_eq!(unchanged.sqlite_row_count, 0);
    rollback(&backups, &applied.backup_id).unwrap();
    assert_eq!(rollout_provider_from_file(&rollout), "openai");
    assert_eq!(fs::read_to_string(&matching).unwrap(), matching_content);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "streams more than 4 GiB of synthetic history"]
fn history_above_four_gib_switches_and_rolls_back() {
    let (root, state, backups, profile, rollout, database) = fixture("four-gib");
    let mut file = OpenOptions::new().append(true).open(&rollout).unwrap();
    file.write_all(b"{\"type\":\"event_msg\",\"payload\":{\"text\":\"")
        .unwrap();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..4096 {
        file.write_all(&chunk).unwrap();
    }
    file.write_all(
        b"\"}}\n{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-test\",\"model_provider\":\"openai\"}}",
    )
    .unwrap();
    drop(file);

    let repair_preview =
        preview(&state, &[profile], TargetProvider::ZenithRelayLocal, false).unwrap();
    assert_eq!(repair_preview.rollout_record_count, 2);
    let original = load_snapshot(&state, &repair_preview.session_id).unwrap();
    let result = apply(&state, &backups, &repair_preview.session_id).unwrap();
    assert_eq!(result.sqlite_rows_changed, 1);
    assert_eq!(database_provider(&database), "zenith_relay_local");
    let repaired = read_session_metadata(&rollout).unwrap();
    assert_eq!(repaired.records.len(), 2);
    assert!(repaired.records.iter().all(|record| {
        session_meta_provider(&record.session_record) == Some("zenith_relay_local")
    }));
    assert!(repaired.records[1].start > 4 * 1024 * 1024 * 1024);

    rollback(&backups, &result.backup_id).unwrap();
    let restored = scan_rollout(&rollout, "openai").unwrap();
    assert_eq!(restored.hash, original.rollout_files[0].hash);
    assert_eq!(database_provider(&database), "openai");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_switch_updates_versioned_history_databases_without_losing_the_chat() {
    for relative_path in [
        "state_6.sqlite",
        "state_11.sqlite",
        "desktop-catalog.sqlite3",
        "sqlite/state_6.sqlite",
        "sqlite/catalog.DB",
    ] {
        let (root, state, backups, profile, rollout, database) = fixture("versioned-history");
        synchronize(&state, &backups, &profile, TargetProvider::ZenithRelayLocal)
            .unwrap()
            .expect("initial Relay attachment");
        let versioned_database = profile.join(relative_path);
        fs::create_dir_all(versioned_database.parent().unwrap()).unwrap();
        fs::rename(&database, &versioned_database).unwrap();

        let switched = synchronize(&state, &backups, &profile, TargetProvider::Openai)
            .unwrap()
            .expect("native account switch");

        assert_eq!(rollout_provider_from_file(&rollout), "openai");
        assert_eq!(
            database_provider(&versioned_database),
            "openai",
            "the native profile must not leave this chat pointing at the removed Relay provider"
        );
        assert!(
            synchronize(&state, &backups, &profile, TargetProvider::Openai)
                .unwrap()
                .is_none()
        );
        rollback(&backups, &switched.backup_id).unwrap();
        assert_eq!(database_provider(&versioned_database), "zenith_relay_local");
        assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn native_switch_leaves_unrelated_root_database_unchanged() {
    let (root, state, backups, profile, rollout, database) = fixture("unrelated-root-database");
    synchronize(&state, &backups, &profile, TargetProvider::ZenithRelayLocal)
        .unwrap()
        .expect("initial Relay attachment");
    let unrelated = profile.join("logs_2.sqlite");
    let connection = Connection::open(&unrelated).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE logs(message TEXT NOT NULL);\
             INSERT INTO logs(message) VALUES ('synthetic');\
             CREATE TABLE threads(id TEXT PRIMARY KEY, model_provider TEXT);\
             INSERT INTO threads(id, model_provider) VALUES ('thread-test', 'zenith_relay_local');",
        )
        .unwrap();
    drop(connection);
    let original = fs::read(&unrelated).unwrap();

    let switched = synchronize(&state, &backups, &profile, TargetProvider::Openai)
        .unwrap()
        .expect("native account switch");

    assert_eq!(switched.sqlite_rows_changed, 1);
    assert_eq!(database_provider(&database), "openai");
    assert_eq!(rollout_provider_from_file(&rollout), "openai");
    assert_eq!(fs::read(&unrelated).unwrap(), original);
    rollback(&backups, &switched.backup_id).unwrap();
    assert_eq!(fs::read(&unrelated).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn automatic_sync_from_ready_api_to_chatgpt_repairs_the_latest_session_metadata() {
    let (root, state, backups, profile, rollout, database) = fixture("ready-api-to-chatgpt");
    synchronize(&state, &backups, &profile, TargetProvider::CodexLocalAccess)
        .unwrap()
        .expect("initial API migration");
    let mut file = OpenOptions::new().append(true).open(&rollout).unwrap();
    writeln!(
        file,
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"thread-test\",\"model_provider\":\"codex_local_access\",\"cwd\":\"C:/latest\"}}}}"
    )
    .unwrap();
    drop(file);

    let applied = synchronize(&state, &backups, &profile, TargetProvider::Openai)
        .unwrap()
        .expect("account migration");

    assert_eq!(applied.rollout_records_changed, 2);
    assert_eq!(database_provider(&database), "openai");
    assert_eq!(latest_rollout_provider_from_file(&rollout), "openai");
    assert_eq!(
        rollout_providers_from_file(&rollout),
        vec!["openai".to_string(), "openai".to_string()]
    );
    assert!(
        fs::read_to_string(&rollout)
            .unwrap()
            .contains("\"cwd\":\"C:/latest\"")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repair_rewrites_every_session_metadata_record_in_a_rollout() {
    let (root, state, backups, profile, rollout, database) = fixture("all-session-meta");
    let mut file = OpenOptions::new().append(true).open(&rollout).unwrap();
    for id in ["thread-middle", "thread-last"] {
        writeln!(
            file,
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"model_provider\":\"openai\"}}}}"
        )
        .unwrap();
    }
    drop(file);

    let preview = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        false,
    )
    .unwrap();
    assert_eq!(preview.rollout_record_count, 3);
    apply(&state, &backups, &preview.session_id).unwrap();
    assert_eq!(
        rollout_providers_from_file(&rollout),
        vec![
            "zenith_relay_local".to_string(),
            "zenith_relay_local".to_string(),
            "zenith_relay_local".to_string(),
        ]
    );
    fs::remove_dir_all(root).unwrap();
    let _ = database;
}

#[test]
fn repair_keeps_rollout_chronology_when_rewriting_provider_metadata() {
    let (root, state, backups, profile, rollout, _database) = fixture("preserve-rollout-time");
    let expected_modified = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    OpenOptions::new()
        .write(true)
        .open(&rollout)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(expected_modified))
        .unwrap();

    let preview = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        false,
    )
    .unwrap();
    apply(&state, &backups, &preview.session_id).unwrap();

    assert_eq!(
        fs::metadata(&rollout)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap(),
        expected_modified.duration_since(UNIX_EPOCH).unwrap()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repair_does_not_update_threads_without_a_processed_rollout() {
    let (root, state, backups, profile, rollout, database) = fixture("linked-threads");
    let missing = profile.join("sessions/missing-rollout.jsonl");
    let connection = Connection::open(&database).unwrap();
    connection
        .execute(
            "INSERT INTO threads(id, model_provider, rollout_path) VALUES ('thread-missing', 'openai', ?1)",
            [path_string(&missing)],
        )
        .unwrap();
    drop(connection);

    let preview = preview(
        &state,
        std::slice::from_ref(&profile),
        TargetProvider::ZenithRelayLocal,
        false,
    )
    .unwrap();
    assert_eq!(preview.sqlite_row_count, 1);
    apply(&state, &backups, &preview.session_id).unwrap();

    let connection = Connection::open(&database).unwrap();
    let missing_provider: String = connection
        .query_row(
            "SELECT model_provider FROM threads WHERE id='thread-missing'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(connection);
    assert_eq!(database_provider(&database), "zenith_relay_local");
    assert_eq!(missing_provider, "openai");
    assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
    fs::remove_dir_all(root).unwrap();
}

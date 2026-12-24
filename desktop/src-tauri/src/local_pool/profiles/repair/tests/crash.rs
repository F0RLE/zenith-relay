use super::*;
use crate::{local_pool::state::DesktopState, storage_paths::StoragePaths};
use std::{process::Command, time::Duration};

#[tokio::test]
async fn startup_repairs_a_process_loss_between_rollout_and_sqlite_without_losing_appends() {
    const CHILD: &str = "RELAY_TEST_INTERRUPT_HISTORY_SYNC";
    if let Some(expected) = std::env::var_os(CHILD) {
        let root = std::env::current_dir().unwrap();
        assert_eq!(fs::canonicalize(&root).unwrap(), PathBuf::from(expected));
        assert_eq!(
            std::env::var_os("CODEX_HOME").unwrap(),
            root.join("profile")
        );
        let paths = StoragePaths::from_root(root.join("state"));
        synchronize(
            &paths.transient_root(),
            &paths.history_repair_backup_root(),
            &root.join("profile"),
            TargetProvider::ZenithRelayLocal,
        )
        .unwrap();
        panic!("expected the SQLite writer to be blocked");
    }

    let (root, state, _, profile, rollout, database) = fixture("cut");
    let mut expected = fs::read(&rollout).unwrap();
    // The child can read and back up the database but cannot commit its edit.
    // Terminate only the test subprocess, after the atomic file replacement.
    let db = Connection::open(&database).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .current_dir(&root)
        .env(CHILD, fs::canonicalize(&root).unwrap())
        .env("CODEX_HOME", &profile)
        .args(["--exact", std::thread::current().name().unwrap()])
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let switched = loop {
        if fs::read_to_string(&rollout).is_ok_and(|v| v.contains("zenith_relay_local")) {
            break true;
        }
        if start.elapsed() > Duration::from_secs(10) || child.try_wait().unwrap().is_some() {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    assert!(!child.wait().unwrap().success());
    db.execute_batch("ROLLBACK").unwrap();
    drop(db);
    assert!(switched);
    assert_eq!(database_provider(&database), "openai");
    let tail = b"{\"type\":\"response_item\",\"payload\":{\"content\":\"after-exit\"}}\n";
    OpenOptions::new()
        .append(true)
        .open(&rollout)
        .unwrap()
        .write_all(tail)
        .unwrap();
    expected.extend_from_slice(tail);
    for _ in 0..2 {
        let app = DesktopState::open(state.clone()).unwrap();
        assert_eq!(rollout_provider_from_file(&rollout), "openai");
        assert_eq!(fs::read(&rollout).unwrap(), expected);
        assert_eq!(database_provider(&database), "openai");
        app.refresh.shutdown().await;
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_checkpoint_requires_the_original_manifest_location_and_ciphertext() {
    let (root, state, backups, profile, rollout, database) = fixture("bind");
    let original = fs::read(&rollout).unwrap();
    let plan = preview(&state, &[profile], TargetProvider::ZenithRelayLocal, false).unwrap();
    let snapshot = load_snapshot(&state, &plan.session_id).unwrap();
    let id = format!("history_repair_{}", uuid::Uuid::new_v4().simple());
    let directory = backups.join(&id);
    let manifest = create_backup(&directory, &id, &snapshot).unwrap();
    let mut progress = recovery::Progress::start(&manifest).unwrap();
    progress.checkpoint(&directory, 0, true).unwrap();
    rewrite_rollout(&snapshot.rollout_files[0], &snapshot.target_provider).unwrap();
    let file = directory.join("progress.enc");
    let bytes = fs::read(&file).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("thread-test"));
    assert!(discard(&backups, &id).is_err());
    let other = backups.join(format!("history_repair_{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&other).unwrap();
    fs::write(other.join("progress.enc"), &bytes).unwrap();
    assert!(
        super::super::super::journal::load::<recovery::Progress>(&other.join("progress.enc"))
            .is_err()
    );
    fs::remove_file(other.join("progress.enc")).unwrap();
    fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
    assert!(recover_interrupted(&backups).is_err());
    assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
    fs::write(&file, bytes).unwrap();
    let metadata = directory.join("manifest.json");
    let saved = fs::read(&metadata).unwrap();
    let mut record: RepairManifest = serde_json::from_slice(&saved).unwrap();
    record.created_at_ms = 1;
    fs::write(&metadata, serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(recover_interrupted(&backups).is_err());
    assert_eq!(cleanup_history_repair_backups(&backups).unwrap(), 0);
    assert_eq!(rollout_provider_from_file(&rollout), "zenith_relay_local");
    fs::write(metadata, saved).unwrap();
    for _ in 0..2 {
        recover_interrupted(&backups).unwrap();
        assert_eq!(fs::read(&rollout).unwrap(), original);
        assert_eq!(database_provider(&database), "openai");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn committed_sqlite_edit_before_acknowledgement_preserves_new_threads_and_provider_changes() {
    let (root, state, backups, profile, rollout, database) = fixture("sql");
    let plan = preview(&state, &[profile], TargetProvider::ZenithRelayLocal, false).unwrap();
    let snapshot = load_snapshot(&state, &plan.session_id).unwrap();
    let id = format!("history_repair_{}", uuid::Uuid::new_v4().simple());
    let directory = backups.join(&id);
    let manifest = create_backup(&directory, &id, &snapshot).unwrap();
    let mut progress = recovery::Progress::start(&manifest).unwrap();
    let mut applied = 0;
    let result = apply_snapshot(&snapshot, &mut applied, |count, pending| {
        if count == 2 && !pending {
            return Err("simulated interruption after commit".to_owned());
        }
        progress.checkpoint(&directory, count, pending)
    });
    assert!(result.is_err());
    assert_eq!(applied, 2);
    assert_eq!(database_provider(&database), "zenith_relay_local");
    Connection::open(&database)
        .unwrap()
        .execute_batch("INSERT INTO threads VALUES ('new', 'another', 'other.jsonl')")
        .unwrap();
    let newer = fs::read_to_string(&rollout)
        .unwrap()
        .replace("zenith_relay_local", "newer-selection");
    fs::write(&rollout, &newer).unwrap();
    for _ in 0..2 {
        recover_interrupted(&backups).unwrap();
        assert_eq!(fs::read_to_string(&rollout).unwrap(), newer);
        assert_eq!(database_provider(&database), "openai");
        let provider: String = Connection::open(&database)
            .unwrap()
            .query_row(
                "SELECT model_provider FROM threads WHERE id='new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(provider, "another");
    }
    fs::remove_dir_all(root).unwrap();
}

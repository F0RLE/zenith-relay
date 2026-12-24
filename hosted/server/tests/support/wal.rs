//! Shared physical WAL drill for the vault and account inventory.
use std::{fs, io::Write, path::Path};

pub fn pg_conf(data: &Path, block: &str) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("postgresql.auto.conf"))
        .unwrap();
    writeln!(file, "\n{block}").unwrap();
}

pub fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

pub fn path_text(path: &Path) -> String {
    let value = path.to_str().unwrap().replace('\\', "/");
    assert!(!value.contains(['%', '!', '\r', '\n', '"', '\'']));
    value
}

pub fn archive(data: &Path, dir: &Path) {
    pg_conf(
        data,
        &format!(
            "wal_level='replica'\narchive_mode='on'\narchive_library='basic_archive'\nbasic_archive.archive_directory={}",
            quoted(&path_text(dir))
        ),
    );
}

pub fn replay(data: &Path, dir: &Path, point: &str) {
    let archive = path_text(dir);
    #[cfg(unix)]
    let command = format!("cp -- '{archive}/%f' '%p'");
    #[cfg(windows)]
    let command = format!(
        "powershell.exe -NoProfile -NonInteractive -Command \
         \"try {{ [IO.File]::Copy('{archive}/%f','%p',$true) }} catch {{ exit 1 }}\""
    );
    pg_conf(
        data,
        &format!(
            "restore_command={}\nrecovery_target_name={}\n\
             recovery_target_action='promote'\nrecovery_target_timeline='current'",
            quoted(&command),
            quoted(point)
        ),
    );
    fs::File::create_new(data.join("recovery.signal")).unwrap();
}

pub fn isolate(data: &Path) {
    pg_conf(
        data,
        "archive_mode='off'\narchive_library=''\narchive_command=''\nhot_standby=off",
    );
}

// pg_ctl -w may return as soon as the postmaster reports standby. With
// hot_standby off, SQL is still unavailable while restore_command finishes.
// Use the fixture's startup budget, not a running Relay worker's timeout.
pub async fn connect_at_point(dsn: &str, lsn: &str) -> sqlx::PgPool {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(dsn)
        .await
        .expect("connect to the recovered PostgreSQL fixture");
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT pg_is_in_recovery() AND pg_last_wal_replay_lsn() = $1::pg_lsn",
        )
        .bind(lsn)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "replay must end at the named restore point"
    );
    pool
}

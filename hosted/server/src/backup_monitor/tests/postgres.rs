use super::*;
use crate::{config::Config, db, fixture_files, test_cluster::Cluster};
use std::{
    fs::{self, FileTimes, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const ROLE: &str = "fixture_backup_monitor";

fn config(cluster: &Cluster, body: &str) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(cluster.data().join("postgresql.auto.conf"))
        .unwrap();
    writeln!(file, "\n{body}").unwrap();
}

async fn archived(primary_pool: &PgPool, wal: &str) {
    time::timeout(Duration::from_secs(15), async {
        loop {
            let delivered: bool = sqlx::query_scalar(
                "SELECT coalesce(last_archived_wal=$1,false) FROM pg_stat_archiver",
            )
            .bind(wal)
            .fetch_one(primary_pool)
            .await
            .unwrap();
            if delivered {
                return;
            }
            time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("PostgreSQL did not archive the fixture WAL");
}

async fn named_segment(pool: &PgPool) -> String {
    let wal =
        sqlx::query_scalar("SELECT pg_walfile_name(pg_create_restore_point('relay-fixture'))")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("SELECT pg_switch_wal()")
        .execute(pool)
        .await
        .unwrap();
    wal
}

fn repo_fixture(root: &Path) -> (PathBuf, PathBuf) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/backup_repo_fixture.rs");
    let program = root.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    let status = Command::new("rustc")
        .args(["--edition=2024", "--crate-name", "backup_repo_fixture"])
        .arg(source)
        .arg("-o")
        .arg(&program)
        .status()
        .unwrap();
    assert!(status.success());
    let config = root.join("pgbackrest-monitor.conf");
    fs::write(&config, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    }
    (program, config)
}

fn fixture_wal(root: &Path, version: i32, wal: &str, at: i64) -> Value {
    let path = format!("archive/{STANZA}/{version}-9/{}", &wal[..16]);
    let name = format!("{wal}-{}.gz", "d".repeat(40));
    fs::write(root.join("wal-args"), &path).unwrap();
    fs::write(root.join("wal-path"), format!("{path}/{name}")).unwrap();
    json!({name: {"type":"file", "size":32, "time":at}})
}

// Use the next segment in the isolated cluster, not a hardcoded segment ID.
// PostgreSQL still has to archive it; only the repository reader is synthetic.
pub(crate) async fn checkpoint_fixture(
    root: &Path,
    pool: &PgPool,
    origin: &str,
    id: Uuid,
) -> Repository {
    let (program, conf) = repo_fixture(root);
    let mut db = primary(pool, origin, id).await.unwrap();
    let wal: String = sqlx::query_scalar("SELECT pg_walfile_name(pg_current_wal_insert_lsn()+1)")
        .fetch_one(pool)
        .await
        .unwrap();
    db.wal_file = Some(wal.clone());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (path, value) in [
        ("info.json", json!([stanza(&db, now)])),
        ("wal.json", fixture_wal(root, db.version, &wal, now as i64)),
        ("manifest.json", json!({".": {"type":"file","size":104}})),
    ] {
        fs::write(root.join(path), value.to_string()).unwrap();
    }
    fs::write(root.join("manifest.raw"), [0x81; 104]).unwrap();
    fs::write(root.join("wal.raw"), [0xfe; 32]).unwrap();
    Repository::new(&program, &conf, STANZA, 3).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires disposable PostgreSQL with basic_archive and the pinned Rust compiler"]
async fn primary_queue_identity_and_repository_evidence_fail_closed() {
    let c = Config::parse(include_str!("../../../config.example.toml")).unwrap();
    let origin = &c.server.public_origin;
    let db = Cluster::new();
    let owner = db::connect(&c, &db.dsn("fixture_boot")).await.unwrap();
    db::migrate(&owner, origin).await.unwrap();
    let id = sqlx::query_scalar("SELECT id FROM relay_hosted.installations WHERE singleton")
        .fetch_one(&owner)
        .await
        .unwrap();
    db.create_logins(&owner, &[ROLE, "fixture_ungranted"]).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../../../backup-monitor-grants.sql")
            .replace(":\"backup_monitor_role\"", ROLE),
    ))
    .execute(&owner)
    .await
    .unwrap();
    let connect = |role| {
        let dsn = db.dsn(role);
        let c = &c;
        async move { db::connect(c, &dsn).await.unwrap() }
    };
    let monitor = connect(ROLE).await;
    assert!(
        primary(&monitor, origin, id).await.is_none(),
        "archive mode is off"
    );
    owner.close().await;
    monitor.close().await;

    db.stop();
    let archive = fixture_files::private_root();
    let dir = archive
        .path()
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace('\'', "''");
    config(
        &db,
        &format!(
            "archive_mode='on'\narchive_library='basic_archive'\nbasic_archive.archive_directory='{dir}'"
        ),
    );
    db.start();
    let owner = connect("fixture_boot").await;
    let monitor = connect(ROLE).await;
    let ungranted = connect("fixture_ungranted").await;
    let allowed: bool = sqlx::query_scalar(
        "SELECT NOT pg_has_role('pg_monitor','MEMBER') AND NOT current_setting('is_superuser')::bool",
    )
    .fetch_one(&monitor)
    .await
    .unwrap();
    assert!(allowed);
    for denied in [
        "UPDATE relay_hosted.service_control SET restore_operation=NULL",
        "SELECT * FROM relay_hosted.admin_credentials",
        "SELECT pg_catalog.pg_switch_wal()",
    ] {
        let err = sqlx::query(denied).execute(&monitor).await.unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{denied}"
        );
    }
    assert!(primary(&ungranted, origin, id).await.is_none());
    assert!(primary(&monitor, origin, Uuid::new_v4()).await.is_none());
    assert!(
        primary(&monitor, "https://other.invalid", id)
            .await
            .is_none()
    );
    let wal = named_segment(&owner).await;
    archived(&owner, &wal).await;
    let observed = primary(&monitor, origin, id).await.unwrap();
    assert!(on_timeline(&wal, &observed.timeline));
    assert_eq!(observed.wal_file.as_deref(), Some(wal.as_str()));
    assert!(archive.path().join(&wal).is_file());
    assert_eq!(observed.oldest_pending, None);

    // Pause the disposable archiver; recent successful delivery cannot mask a queue.
    config(&db, "archive_library=''\narchive_command=''");
    sqlx::query("SELECT pg_reload_conf()")
        .execute(&owner)
        .await
        .unwrap();
    time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>("SELECT current_setting('archive_library')=''")
            .fetch_one(&owner)
            .await
            .unwrap()
        {
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let queued = named_segment(&owner).await;
    let ready = db
        .data()
        .join("pg_wal/archive_status")
        .join(format!("{queued}.ready"));
    let stamp = UNIX_EPOCH + Duration::from_secs(observed.wal_at.unwrap() as u64 - 400);
    OpenOptions::new()
        .write(true)
        .open(&ready)
        .unwrap()
        .set_times(FileTimes::new().set_modified(stamp))
        .unwrap();
    assert_eq!(
        primary(&monitor, origin, id).await.unwrap().oldest_pending,
        Some(stamp.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64)
    );

    let stub = fixture_files::private_root();
    let (program, conf) = repo_fixture(stub.path());
    let repo = Repository::new(&program, &conf, STANZA, 3).unwrap();
    let archived_at = observed.wal_at.unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let metadata = stanza(&observed, now);
    let input = |name, value: Value| fs::write(stub.path().join(name), value.to_string()).unwrap();
    input("info.json", json!([metadata]));
    input(
        "manifest.json",
        json!({".": {"type":"file","size":104,"time":archived_at}}),
    );
    let delivered = |at| fixture_wal(stub.path(), observed.version, &wal, at);
    input("wal.json", delivered(archived_at - 3));
    let base = |system_id, at| repo.checkpoint_base(&monitor, origin, id, system_id, at, &wal);
    // The listings alone cannot prove that this principal can read either
    // object. Even an exit code of zero is insufficient for a short read.
    let state = check(&monitor, origin, id, &repo).await.unwrap();
    assert!(state.backup_at.is_none() && state.wal_at.is_none());
    assert!(base(observed.system_id, now).await.is_none());
    fs::write(stub.path().join("manifest.raw"), [0x81; 104]).unwrap();
    for length in [31, 33] {
        fs::write(stub.path().join("wal.raw"), vec![0xfe; length]).unwrap();
        let state = check(&monitor, origin, id, &repo).await.unwrap();
        assert_eq!(state.backup_at, Some(now - 10));
        assert!(state.wal_at.is_none());
    }
    fs::write(stub.path().join("wal.raw"), [0xfe; 32]).unwrap();
    let state = check(&monitor, origin, id, &repo).await.unwrap();
    assert_eq!(state.backup_at, Some(now - 10));
    assert_eq!(state.wal_at, Some(archived_at as u64 - 3));
    assert_eq!(state.oldest_pending, Some(archived_at as u64 - 400));
    assert_eq!(base(observed.system_id, now).await.as_deref(), Some(LABEL));
    assert!(base(observed.system_id, now - 10).await.is_none());
    assert!(base(observed.system_id, now - 11).await.is_none());
    assert!(base(observed.system_id ^ 1, now).await.is_none());

    input("wal.json", json!({}));
    input("manifest.json", json!({".": {"type":"path"}}));
    let state = check(&monitor, origin, id, &repo).await.unwrap();
    assert!(state.backup_at.is_none() && state.wal_at.is_none());
    assert!(state.oldest_pending.is_some());
    let mut other = metadata.clone();
    other["db"][1]["system-id"] = json!(1);
    input("info.json", json!([other]));
    input("wal.json", delivered(archived_at));
    input("manifest.json", json!({".": {"type":"file","size":104}}));
    let wrong = check(&monitor, origin, id, &repo).await.unwrap();
    assert!(wrong.backup_at.is_none() && wrong.wal_at.is_none());
    fs::remove_file(stub.path().join("info.json")).unwrap();
    let unavailable = check(&monitor, origin, id, &repo).await.unwrap();
    assert!(unavailable.backup_at.is_none() && unavailable.wal_at.is_none());
    assert!(unavailable.oldest_pending.is_some());
    fs::write(
        stub.path().join("info.json"),
        format!("{}{}", json!([metadata]), " ".repeat(2 * 1024 * 1024)),
    )
    .unwrap();
    let oversized = check(&monitor, origin, id, &repo).await.unwrap();
    assert!(oversized.backup_at.is_none() && oversized.wal_at.is_none());
    input("info.json", json!([metadata]));
    assert_eq!(
        check(&monitor, origin, id, &repo).await.unwrap().wal_at,
        Some(archived_at as u64)
    );

    let replica = db.base_backup();
    fs::write(replica.data().join("standby.signal"), "").unwrap();
    replica.start();
    let standby = db::connect(&c, &replica.dsn(ROLE)).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT pg_is_in_recovery() AND current_setting('archive_mode')='on'"
        )
        .fetch_one(&standby)
        .await
        .unwrap()
    );
    assert!(check(&standby, origin, id, &repo).await.is_none());

    db::fence_restore(&owner, origin, id, Uuid::new_v4())
        .await
        .unwrap();
    assert!(check(&monitor, origin, id, &repo).await.is_none());
}

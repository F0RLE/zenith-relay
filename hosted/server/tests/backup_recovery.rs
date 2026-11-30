#[allow(dead_code, unused_imports)]
mod support;

#[path = "support/prerelease_migrations.rs"]
mod prerelease;
#[cfg(unix)]
#[path = "support/backup_s3.rs"]
mod s3;
#[path = "support/vault_archive_upgrade.rs"]
mod upgrade;

use sqlx::PgPool;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Output,
    time::{Duration, Instant},
};
use support::{Cluster, fixture_files};
use uuid::Uuid;
use zenith_relay_hosted::{
    config::Config,
    db,
    vault::{Purpose, Vault},
};

const CONFIG: &str = include_str!("../config.example.toml");
const ROLE: &str = "fixture_vault_backup";
const POINT: &str = "relay_fixture_vault_backup";
const PROXY_ROUTE: &[u8] = b"http://127.0.0.1:9080/";

enum Archive {
    Files(tempfile::TempDir),
    #[cfg(unix)]
    S3(Box<s3::Repository>),
}

impl Archive {
    async fn configure(&self, source: &Cluster) {
        match self {
            Self::Files(archive) => {
                source.stop();
                pg_conf(
                    source,
                    &format!(
                        "wal_level='replica'\narchive_mode='on'\narchive_library='basic_archive'\nbasic_archive.archive_directory={}",
                        quoted(&path_text(archive.path()))
                    ),
                );
                source.start();
            }
            #[cfg(unix)]
            Self::S3(repo) => repo.configure(source).await,
        }
    }

    async fn await_delivery(&self, _admin: &PgPool, wal: &str) {
        tokio::time::timeout(Duration::from_secs(90), async {
            loop {
                let delivered = match self {
                    Self::Files(archive) => archive.path().join(wal).is_file(),
                    #[cfg(unix)]
                    Self::S3(_) => sqlx::query_scalar::<_, bool>(
                        "SELECT last_archived_wal IS NOT DISTINCT FROM $1 AND NOT EXISTS (
                            SELECT FROM pg_ls_archive_statusdir() WHERE name=$1 || '.ready'
                         ) FROM pg_stat_archiver",
                    )
                    .bind(wal)
                    .fetch_one(_admin)
                    .await
                    .unwrap(),
                };
                if delivered {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("WAL segment {wal} was not archived"));
    }
}

fn private_file(path: &Path, bytes: &[u8]) {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).unwrap().write_all(bytes).unwrap();
}

fn pg_conf(cluster: &Cluster, block: &str) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cluster.data().join("postgresql.auto.conf"))
        .unwrap();
    writeln!(file, "\n{block}").unwrap();
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

fn path_text(path: &Path) -> String {
    let value = path.to_str().unwrap().replace('\\', "/");
    assert!(!value.contains(['%', '!', '\r', '\n', '"', '\'']));
    value
}

fn restore_command(archive: &Path) -> String {
    let archive = path_text(archive);
    #[cfg(unix)]
    return format!("cp -- '{archive}/%f' '%p'");
    #[cfg(windows)]
    return format!(
        "powershell.exe -NoProfile -NonInteractive -Command \
         \"try {{ [IO.File]::Copy('{archive}/%f','%p',$true) }} catch {{ exit 1 }}\""
    );
}

fn slot_path(cluster: &Cluster, filename: &str) -> PathBuf {
    cluster.temp.path().join(filename)
}

fn require_ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "backup drill command: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn grants(pool: &PgPool, sql: &str, parameter: &str, role: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace(parameter, role)))
        .execute(pool)
        .await
        .unwrap();
}

async fn slot_revision(pool: &PgPool, source: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT revision FROM relay_hosted.connection_secret_slots WHERE connection_id=$1 AND purpose='provider'",
    )
    .bind(source)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn frame_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM relay_hosted.vault_recovery_frames")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn recover_command(
    cluster: &Cluster,
    cfg: &Path,
    role: &str,
    command: &str,
    installation: Uuid,
    vault: &Path,
    key: &Path,
) -> Output {
    cluster
        .cli(role, cfg)
        .args([
            command,
            "--installation",
            &installation.to_string(),
            "--vault-dir",
        ])
        .arg(vault)
        .env("ZENITH_RELAY_HOSTED_VAULT_KEY_FILE", key)
        .output()
        .unwrap()
}

async fn shared_proxy(
    admin: &PgPool,
    vault: &Vault,
    installation: Uuid,
    origin: &str,
    sources: [Uuid; 2],
) -> Uuid {
    let owner = Uuid::new_v4();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.bind_first_owner($1,1,$2,$3,$4,'{\"cred\":{\"counter\":0}}',9223372036854775807)",
        )
        .bind(installation)
        .bind(origin)
        .bind(owner)
        .bind([18_u8; 32].as_slice())
        .fetch_one(admin)
        .await
        .unwrap()
    );
    let proxy = Uuid::new_v4();
    vault
        .put(proxy, Purpose::Proxy, 0, PROXY_ROUTE)
        .await
        .unwrap();
    sqlx::query(
        "WITH device AS (
             INSERT INTO relay_hosted.management_devices
                (id,installation_id,owner_id,installation_epoch,owner_epoch,label,scope,invited_at,approve_by)
             VALUES (gen_random_uuid(),$1,$2,1,1,'Backup fixture','connections.read',now(),now()+interval '5 minutes')
             RETURNING id
         )
         INSERT INTO relay_hosted.desktop_copy_proxies(installation_id,device_id,binding_id,proxy_id,route_tag)
         SELECT $1,id,gen_random_uuid(),$3,decode(repeat('61',32),'hex') FROM device",
    )
    .bind(installation)
    .bind(owner)
    .bind(proxy)
    .execute(admin)
    .await
    .unwrap();
    // Keep one ciphertext authenticated to the proxy subject, referenced by two slots.
    sqlx::query_scalar(
        "WITH sealed AS (
             DELETE FROM relay_hosted.connection_secret_slots WHERE connection_id=$1
             RETURNING installation_id,purpose,revision,generation,manifest_digest
         )
         INSERT INTO relay_hosted.connection_secret_slots
             (installation_id,connection_id,purpose,revision,generation,manifest_digest,shared_proxy_id)
         SELECT installation_id,source,purpose,revision,generation,manifest_digest,$1
         FROM sealed CROSS JOIN unnest($2::uuid[]) AS source
         RETURNING generation",
    )
    .bind(proxy)
    .bind(sources.as_slice())
    .fetch_one(admin)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with basic_archive, pg_basebackup and pg_verifybackup"]
async fn archived_wal_restores_the_vault_at_the_named_point() {
    recover(Archive::Files(fixture_files::private_root())).await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires PostgreSQL, pgBackRest, MinIO, its client and OpenSSL"]
async fn pgbackrest_tls_s3_restores_the_vault_at_the_named_point() {
    recover(Archive::S3(Box::new(s3::Repository::new().await))).await;
}

async fn recover(#[allow(unused_mut)] mut archive: Archive) {
    let source = Cluster::new();
    archive.configure(&source).await;
    let key_custody = fixture_files::private_root();
    let snapshots = fixture_files::private_root();
    let active_vault = fixture_files::private_root();
    let key = key_custody.path().join("vault-key");
    let wrong_key = key_custody.path().join("wrong-key");
    private_file(&key, &[61; 32]);
    private_file(&wrong_key, &[62; 32]);
    let config = Config::parse(CONFIG).unwrap();
    let origin = &config.server.public_origin;
    let initial_config = slot_path(&source, "fixture.toml");
    private_file(&initial_config, CONFIG.as_bytes());
    let admin = PgPool::connect(&source.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, origin).await.unwrap();
    source.create_logins(&admin, &["fixture_vault", ROLE]).await;
    grants(
        &admin,
        include_str!("../vault-grants.sql"),
        ":\"vault_role\"",
        "fixture_vault",
    )
    .await;
    grants(
        &admin,
        include_str!("../vault-backup-grants.sql"),
        ":\"vault_backup_role\"",
        ROLE,
    )
    .await;
    #[cfg(unix)]
    if let Archive::S3(_) = &archive {
        s3::grant_monitor(&source, &admin).await;
    }
    let reader = db::connect(&config, &source.dsn(ROLE)).await.unwrap();
    let unauthorized = sqlx::query("UPDATE relay_hosted.connection_secret_slots SET revision=2")
        .execute(&reader)
        .await
        .unwrap_err();
    assert_eq!(
        unauthorized.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
    let writer = db::connect(&config, &source.dsn("fixture_vault"))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT ciphertext FROM relay_hosted.vault_recovery_frames"
        )
        .fetch_optional(&writer)
        .await
        .unwrap_err()
        .as_database_error()
        .unwrap()
        .code()
        .as_deref(),
        Some("42501")
    );
    let vault = Vault::open(&writer, origin, active_vault.path(), &key)
        .await
        .unwrap();
    let installation: Uuid =
        sqlx::query_scalar("SELECT id FROM relay_hosted.installations WHERE singleton")
            .fetch_one(&admin)
            .await
            .unwrap();
    let id = Uuid::new_v4();
    let another_id = Uuid::new_v4();
    let provider = Purpose::Provider;
    let canary = b"synthetic-backup-vault-plaintext";
    assert_eq!(vault.put(id, provider, 0, b"original").await.unwrap(), 1);
    let (restored, _backup_label) = match &archive {
        Archive::Files(_) => (source.base_backup(), None::<String>),
        #[cfg(unix)]
        Archive::S3(repo) => (source.restore_target(), Some(repo.backup(&source).await)),
    };
    assert_eq!(vault.put(id, provider, 1, canary).await.unwrap(), 2);
    assert_eq!(
        vault.put(another_id, provider, 0, b"second").await.unwrap(),
        1
    );
    let proxy = shared_proxy(&admin, &vault, installation, origin, [id, another_id]).await;
    assert_eq!(frame_count(&reader).await, 4);
    let capture = |id: Uuid, dir: &Path| {
        source
            .cli(ROLE, &initial_config)
            .args([
                "backup-vault",
                "--installation",
                &id.to_string(),
                "--vault-dir",
            ])
            .arg(active_vault.path())
            .arg("--backup-dir")
            .arg(dir)
            .env("ZENITH_RELAY_HOSTED_VAULT_KEY_FILE", &key)
            .output()
            .unwrap()
    };
    let staged = snapshots.path().join("point-vault");
    assert!(!capture(installation, &staged).status.success());
    assert!(!staged.exists());
    sqlx::query("UPDATE relay_hosted.service_control SET mode='maintenance'")
        .execute(&admin)
        .await
        .unwrap();
    assert!(!capture(Uuid::new_v4(), &staged).status.success());
    assert!(!staged.exists());
    assert!(
        !capture(installation, &active_vault.path().join("nested"))
            .status
            .success()
    );
    assert!(!active_vault.path().join("nested").exists());
    assert!(require_ok(capture(installation, &staged)).contains("3 encrypted vault generations"));
    let saved: Vec<_> = fs::read_dir(&staged)
        .unwrap()
        .map(|entry| {
            let name = entry.unwrap().file_name();
            let path = fixture_files::child(&staged, &name);
            (name, fs::read(path).unwrap())
        })
        .collect();
    assert_eq!(saved.len(), 4); // marker, two providers and one shared proxy
    assert!(
        saved
            .iter()
            .any(|(name, _)| *name == format!("{proxy}.zhv").as_str())
    );
    assert!(!capture(installation, &staged).status.success());
    for (name, ciphertext) in &saved {
        assert!(!ciphertext.windows(canary.len()).any(|b| b == canary));
        assert_eq!(
            fs::read(active_vault.path().join(name)).unwrap(),
            *ciphertext
        );
    }
    let target_at = Instant::now();
    let (point_lsn, point_wal): (String, String) = sqlx::query_as(
        "SELECT lsn::text, pg_walfile_name(lsn) FROM pg_create_restore_point($1) AS lsn",
    )
    .bind(POINT)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(!restored.data().join("pg_wal").join(&point_wal).exists());
    sqlx::query("SELECT pg_switch_wal()")
        .execute(&admin)
        .await
        .unwrap();
    archive.await_delivery(&admin, &point_wal).await;
    #[cfg(unix)]
    if let Archive::S3(repo) = &mut archive {
        repo.assert_delivery(&source, &initial_config, installation, true)
            .await;
        repo.stop();
    }
    assert_eq!(
        vault.put(id, provider, 2, b"after-target").await.unwrap(),
        3
    );
    assert_eq!(
        frame_count(&reader).await,
        4,
        "rotation retires the old frame"
    );
    vault.revoke(id, Purpose::Proxy, 1).await.unwrap();
    assert_eq!(
        frame_count(&reader).await,
        4,
        "shared proxy still referenced"
    );
    assert_eq!(
        vault
            .read(another_id, Purpose::Proxy, 1)
            .await
            .unwrap()
            .as_slice(),
        PROXY_ROUTE
    );
    vault.revoke(another_id, Purpose::Proxy, 1).await.unwrap();
    assert_eq!(
        frame_count(&reader).await,
        3,
        "last proxy reference retired"
    );
    let later_wal: String = sqlx::query_scalar("SELECT pg_walfile_name(pg_switch_wal())")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_ne!(point_wal, later_wal);
    #[cfg(unix)]
    if let Archive::S3(repo) = &mut archive {
        s3::await_pending(&admin, &later_wal).await;
        repo.assert_delivery(&source, &initial_config, installation, false)
            .await;
        repo.start().await;
    }
    archive.await_delivery(&admin, &later_wal).await;
    #[cfg(unix)]
    if let Archive::S3(repo) = &archive {
        repo.assert_delivery(&source, &initial_config, installation, true)
            .await;
    }
    assert_eq!(slot_revision(&admin, id).await, 3);
    source.stop();
    let simulated_gap = target_at.elapsed();
    fs::rename(source.data(), slot_path(&source, "unavailable-pgdata")).unwrap();
    let unavailable_vault = fixture_files::private_root();
    fs::rename(active_vault.path(), unavailable_vault.path().join("vault")).unwrap();
    drop(snapshots);
    assert!(!staged.exists());

    let isolated_config = slot_path(&restored, "fixture.toml");
    private_file(&isolated_config, CONFIG.as_bytes());
    let recovery_started = Instant::now();
    match &archive {
        Archive::Files(archive) => {
            pg_conf(
                &restored,
                &format!(
                    "restore_command={}\nrecovery_target_name='{POINT}'\n\
                     recovery_target_action='promote'\nrecovery_target_timeline='current'",
                    quoted(&restore_command(archive.path()))
                ),
            );
            private_file(&restored.data().join("recovery.signal"), b"");
        }
        #[cfg(unix)]
        Archive::S3(repo) => {
            repo.restore(&restored, _backup_label.as_deref().unwrap())
                .await;
        }
    }
    pg_conf(
        &restored,
        "archive_mode='off'\narchive_library=''\narchive_command=''\nhot_standby=off",
    );
    restored.start();
    let admin = PgPool::connect(&restored.dsn("fixture_boot"))
        .await
        .unwrap_or_else(|error| {
            let log = fs::read_to_string(restored.temp.path().join("pg.log")).unwrap_or_default();
            panic!("isolated recovery connection failed: {error}; PostgreSQL log: {log:?}");
        });
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT pg_is_in_recovery() AND pg_last_wal_replay_lsn() = $1::pg_lsn",
        )
        .bind(&point_lsn)
        .fetch_one(&admin)
        .await
        .unwrap(),
        "replay must end at the named restore point"
    );
    assert_eq!(slot_revision(&admin, id).await, 2);
    assert_eq!(slot_revision(&admin, another_id).await, 1);
    assert_eq!(frame_count(&admin).await, 4);
    let recovery_root = fixture_files::private_root();
    let recovered = recovery_root.path().join("restored-vault");
    let recover_files = |command, key: &Path| {
        recover_command(
            &restored,
            &isolated_config,
            ROLE,
            command,
            installation,
            &recovered,
            key,
        )
    };
    let materialize = |key: &Path| recover_files("restore-vault", key);
    let verify = |key: &Path| recover_files("verify-restored-vault", key);
    assert!(!materialize(&key).status.success());
    assert!(!recovered.exists());
    let fence = Uuid::new_v4();
    require_ok(
        restored
            .cli("fixture_boot", &isolated_config)
            .args([
                "restore-fence",
                "--installation",
                &installation.to_string(),
                "--operation",
                &fence.to_string(),
            ])
            .output()
            .unwrap(),
    );
    assert!(!materialize(&wrong_key).status.success());
    assert!(!recovered.exists());
    assert!(require_ok(materialize(&key)).contains("Restored 3 encrypted vault generations"));
    assert!(require_ok(verify(&key)).contains("Verified 3 restored vault generations"));
    eprintln!(
        "Local named-point drill: {:.2}s from restore to fenced vault verification; \
         {:.2}s from the named point to simulated source loss",
        recovery_started.elapsed().as_secs_f64(),
        simulated_gap.as_secs_f64(),
    );
    assert_eq!(fs::read_dir(&recovered).unwrap().count(), saved.len());
    for (name, frame) in saved {
        assert_eq!(fs::read(recovered.join(name)).unwrap(), frame);
    }
    assert!(!materialize(&key).status.success());
    let invalid = recovered.join(format!("{proxy}.zhv"));
    fs::remove_file(&invalid).unwrap();
    assert!(!verify(&key).status.success());
    assert!(!invalid.exists());
    assert_eq!(slot_revision(&admin, id).await, 2);
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT restore_operation FROM relay_hosted.service_control")
            .fetch_one(&admin)
            .await
            .unwrap(),
        fence
    );
}

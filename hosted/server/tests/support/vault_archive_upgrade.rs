use super::{
    CONFIG, Cluster, PgPool, Uuid, fixture_files, frame_count, grants, prerelease, private_file,
    recover_command, require_ok,
};
use sqlx::PgConnection;
use std::fs;
use zenith_relay_hosted::{config::Config, db, vault::Vault};
use zenith_relay_vault_envelope::Envelope;

const WRITER: &str = "fixture_seed";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL for archived migrations"]
async fn prerelease_vault_migration_preserves_existing_file_references() {
    let cluster = Cluster::new();
    let config = Config::parse(CONFIG).unwrap();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let prior = prerelease::migrations();
    let mut conn = admin.acquire().await.unwrap();
    sqlx::query("SELECT set_config('relay_hosted.initial_public_origin',$1,false)")
        .bind(&config.server.public_origin)
        .execute(&mut *conn)
        .await
        .unwrap();
    prior.run_to(89, &mut *conn).await.unwrap();
    let installation: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let source = Uuid::new_v4();
    let generation = Uuid::new_v4();
    file_backed_slots(
        &mut conn,
        installation,
        source,
        generation,
        b"fixture marker",
        b"fixture generation",
    )
    .await;
    prior.run_to(90, &mut *conn).await.unwrap();
    drop(conn);
    assert_eq!(frame_count(&admin).await, 0);
    assert_eq!(super::slot_revision(&admin, source).await, 1);
    rejects_orphan_slot(&admin, installation).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL for the vault seed drill"]
async fn unseeded_vault_requires_an_atomic_idempotent_recovery_seed() {
    let cluster = Cluster::new();
    let root = fixture_files::private_root();
    let vault = fixture_files::private_root();
    let cfg = root.path().join("relay.toml");
    let key = root.path().join("vault-key");
    let wrong_key = root.path().join("wrong-key");
    let rng = ring::rand::SystemRandom::new();
    let wrapping_key = ring::rand::generate::<[u8; 32]>(&rng).unwrap().expose();
    let other_key = ring::rand::generate::<[u8; 32]>(&rng).unwrap().expose();
    private_file(&cfg, CONFIG.as_bytes());
    private_file(&key, &wrapping_key);
    private_file(&wrong_key, &other_key);
    let config = Config::parse(CONFIG).unwrap();
    let origin = &config.server.public_origin;
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, origin).await.unwrap();
    let installation: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
        .fetch_one(&admin)
        .await
        .unwrap();
    let source = Uuid::new_v4();
    let generation = Uuid::new_v4();
    let seal = |id: Uuid, purpose: u8, revision: i64, generation: Uuid, plain: &[u8]| {
        let aad = [
            &b"relay-hosted-vault:v1:key1"[..],
            installation.as_bytes(),
            id.as_bytes(),
            &[purpose],
            &revision.to_be_bytes(),
            generation.as_bytes(),
        ]
        .concat();
        Envelope::Hosted(&aad).seal(&wrapping_key, plain).unwrap()
    };
    let marker = seal(Uuid::nil(), 0, 0, Uuid::nil(), b"Relay Hosted vault v1");
    let frame = seal(source, 1, 1, generation, b"synthetic legacy secret");
    private_file(&vault.path().join("installation.zhv"), &marker);
    let slot_file = vault.path().join(format!("{generation}.zhv"));
    private_file(&slot_file, &frame);
    // Reproduce an unseeded file-backed state in this fixture only.
    let mut tx = admin.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    file_backed_slots(&mut tx, installation, source, generation, &marker, &frame).await;
    tx.commit().await.unwrap();
    cluster.create_logins(&admin, &[WRITER]).await;
    grants(
        &admin,
        include_str!("../../vault-grants.sql"),
        ":\"vault_role\"",
        WRITER,
    )
    .await;
    let worker = db::connect(&config, &cluster.dsn(WRITER)).await.unwrap();
    assert!(matches!(
        Vault::open(&worker, origin, vault.path(), &key).await,
        Err(zenith_relay_hosted::vault::Error::RecoverySeedRequired)
    ));
    let seed = |key: &std::path::Path| {
        recover_command(
            &cluster,
            &cfg,
            WRITER,
            "seed-vault-recovery",
            installation,
            vault.path(),
            key,
        )
    };
    assert!(!seed(&key).status.success());
    sqlx::query("UPDATE relay_hosted.service_control SET mode='maintenance'")
        .execute(&admin)
        .await
        .unwrap();
    assert!(!seed(&wrong_key).status.success());
    assert_eq!(frame_count(&admin).await, 0);
    fs::remove_file(&slot_file).unwrap();
    assert!(!seed(&key).status.success());
    assert_eq!(
        frame_count(&admin).await,
        0,
        "incomplete seed must roll back"
    );
    private_file(&slot_file, &frame);
    for _ in 0..2 {
        assert!(require_ok(seed(&key)).contains("Seeded 1 encrypted vault generations"));
        assert_eq!(frame_count(&admin).await, 2);
    }
    assert!(
        Vault::open(&worker, origin, vault.path(), &key)
            .await
            .is_ok()
    );
    assert_eq!(fs::read(&slot_file).unwrap(), frame);
    assert_eq!(super::slot_revision(&admin, source).await, 1);
    rejects_orphan_slot(&admin, installation).await;
}

async fn file_backed_slots(
    conn: &mut PgConnection,
    installation: Uuid,
    source: Uuid,
    generation: Uuid,
    marker: &[u8],
    frame: &[u8],
) {
    sqlx::query("INSERT INTO relay_hosted.vault_bindings VALUES ($1,1,sha256($2::bytea))")
        .bind(installation)
        .bind(marker)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.connection_secret_slots
            (installation_id,connection_id,purpose,revision,generation,manifest_digest)
         VALUES ($1,$2,'provider',1,$3,sha256($4::bytea))",
    )
    .bind(installation)
    .bind(source)
    .bind(generation)
    .bind(frame)
    .execute(conn)
    .await
    .unwrap();
}

async fn rejects_orphan_slot(admin: &PgPool, installation: Uuid) {
    let rejected = sqlx::query(
        "INSERT INTO relay_hosted.connection_secret_slots
            (installation_id,connection_id,purpose,revision,generation,manifest_digest)
         VALUES ($1,gen_random_uuid(),'provider',1,gen_random_uuid(),decode(repeat('ab',32),'hex'))",
    )
    .bind(installation)
    .execute(admin)
    .await
    .unwrap_err();
    assert_eq!(
        rejected.as_database_error().unwrap().code().as_deref(),
        Some("23503")
    );
}

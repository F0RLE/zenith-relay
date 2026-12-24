use super::*;
use customer_access_cases::{access_state, close_account};
use customer_reader::{Reader, setup_reader};
use refund_race::fixture::Merchant;
use supply_confirmation_race::serving_change;
use zenith_relay_hosted::payments::{
    CreditError,
    refunds::{RefundError, submit_next},
};

#[path = "../support/wal.rs"]
mod wal;

const REMOVAL_POINT: &str = "relay_fixture_after_source_removal";
const LATE_REQUEST: &str = "after-backup-dispatch";
const LATE_INVOICE: &str = "after-backup-credit";
const REFUND: i64 = 100_000;

type Fence = (String, i64, i64, i64, Option<Uuid>);

async fn fence_state(db: &PgPool) -> Fence {
    sqlx::query_as(
        "SELECT s.mode,s.revision,s.admission_epoch,i.authorization_epoch,s.restore_operation
         FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON s.installation_id=i.id",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

async fn key_workspace(worker: &PgPool, key: Uuid, bearer: &str) -> Option<Uuid> {
    sqlx::query_scalar("SELECT relay_hosted.qualified_key_workspace($1,$2,$3)")
        .bind(ORIGIN)
        .bind(key)
        .bind(digest(&SHA256, bearer.as_bytes()).as_ref())
        .fetch_one(worker)
        .await
        .unwrap()
}

async fn owner_mode(runtime: &PgPool) -> Option<String> {
    sqlx::query_scalar("SELECT mode FROM relay_hosted.owner_service_view($1,$2)")
        .bind(ORIGIN)
        .bind(refund_race::OWNER)
        .fetch_optional(runtime)
        .await
        .unwrap()
}

async fn key_revocation(admin: &PgPool, key: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT revoked_at::text FROM relay_hosted.customer_keys WHERE id=$1")
        .bind(key)
        .fetch_one(admin)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_basebackup and pg_verifybackup"]
async fn physical_restore_fences_missing_claims_and_keeps_obligations() {
    restore_drill(None).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with basic_archive, pg_basebackup and pg_verifybackup"]
async fn missing_wal_blocks_restore_until_source_removal_is_replayed() {
    let archive = support::fixture_files::private_root();
    restore_drill(Some(archive.path())).await;
}

async fn removal_point(db: &PgPool, archive: &std::path::Path) -> (String, String) {
    let (lsn, segment): (String, String) = sqlx::query_as(
        "SELECT lsn::text, pg_walfile_name(lsn) FROM pg_create_restore_point($1) AS lsn",
    )
    .bind(REMOVAL_POINT)
    .fetch_one(db)
    .await
    .unwrap();
    assert!(segment.len() == 24 && segment.bytes().all(|b| b.is_ascii_hexdigit()));
    sqlx::query("SELECT pg_switch_wal()")
        .execute(db)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(45), async {
        while !archive.join(&segment).is_file() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("source-removal WAL segment was not archived");
    (lsn, segment)
}

async fn interrupt_delivery(snapshot: &Cluster, archive: &std::path::Path, segment: &str) {
    let data = snapshot.data();
    assert!(!data.join("pg_wal").join(segment).exists());
    let delivered = snapshot.temp.path().join("delivered");
    fs::create_dir(&delivered).unwrap();
    wal::replay(&data, &delivered, REMOVAL_POINT);
    wal::isolate(&data);
    // pg_ctl -w can succeed in standby before replay reaches the missing
    // segment. Require the server itself to reject promotion for this reason.
    let started = snapshot.try_start();
    tokio::time::timeout(Duration::from_secs(20), async {
        while data.join("postmaster.pid").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("server did not shut down without the target WAL");
    let log = fs::read_to_string(snapshot.temp.path().join("pg.log")).unwrap();
    assert!(
        log.contains("recovery ended before configured recovery target was reached"),
        "expected a missing recovery target, pg_ctl: {started:?}"
    );
    assert!(data.join("recovery.signal").is_file());
    let file = support::fixture_files::child(archive, segment.as_ref());
    fs::copy(file, delivered.join(segment)).unwrap();
}

async fn check_source(vault: &Vault, id: Uuid, removed: bool) {
    for purpose in [Purpose::Provider, Purpose::Proxy] {
        let slot = vault.read(id, purpose, 1).await;
        if removed {
            assert!(matches!(
                slot,
                Err(zenith_relay_hosted::vault::Error::Stale)
            ));
        } else {
            assert!(slot.is_ok());
        }
    }
}

async fn restore_drill(archive: Option<&std::path::Path>) {
    let source = Cluster::new();
    if let Some(dir) = archive {
        source.stop();
        wal::archive(&source.data(), dir);
        source.start();
    }
    let f = Fixture::setup_in(source, ORIGIN, true, 1000).await;
    setup_reader(&f).await;
    refund_race::owner_session(&f.admin).await;
    f.vault
        .put(f.a.id, Purpose::Proxy, 0, b"http://127.0.0.1:1")
        .await
        .unwrap();
    let customer = Reader::new(&f, f.space, 27).await;
    let (other_key, other_bearer) = issue(&f.admin, f.scope, f.space).await;
    let (installation, early_payment): (Uuid, Uuid) = sqlx::query_as(
        "SELECT i.id,p.id FROM relay_hosted.installations i CROSS JOIN relay_hosted.payment_intents p",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let refund = refund_race::request(&customer, early_payment, REFUND).await;
    assert_eq!(
        refund_race::review(&customer.pool, refund, Uuid::new_v4(), "approve", Some(1)).await,
        "applied"
    );
    let queued_invoice: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
            quoted_currency,quoted_amount_minor,credit_micro_usd,checkout_method_id)
         SELECT $1,gen_random_uuid(),gen_random_uuid(),merchant_binding_id,'USD',100,$2,id
         FROM relay_hosted.checkout_methods RETURNING id",
    )
    .bind(f.space)
    .bind(CREDIT)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let late_payment =
        payment::invoice(&f.admin, f.space, f.merchant.binding, LATE_INVOICE, CREDIT).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    let before = fence_state(&f.admin).await;
    let reserved = held.amount + REFUND;
    let snapshot = f._cluster.base_backup();
    let copied_vault = snapshot.temp.path().join("encrypted-vault");
    fs::create_dir(&copied_vault).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&copied_vault, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let source_vault = f._cluster.temp.path().join("vault");
    for entry in fs::read_dir(&source_vault).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name = if name == "installation.zhv" {
            "installation.zhv".to_owned()
        } else {
            let id = Uuid::parse_str(name.to_str().unwrap().strip_suffix(".zhv").unwrap()).unwrap();
            format!("{id}.zhv")
        };
        let source =
            crate::support::fixture_files::child(&source_vault, std::ffi::OsStr::new(&name));
        let mut input = fs::File::open(source).unwrap();
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(copied_vault.join(name)).unwrap();
        std::io::copy(&mut input, &mut output).unwrap();
    }

    // The base backup still contains both encrypted generations. Only the
    // named point includes the owner's terminal removal, not the later money.
    for (revision, action) in [(0, "trash"), (1, "remove")] {
        assert_eq!(
            serving_change(&f.admin, f.a.id, Uuid::new_v4(), revision, action).await,
            "applied"
        );
    }
    check_source(&f.vault, f.a.id, true).await;
    let point = match archive {
        Some(dir) => Some((dir, removal_point(&f.admin, dir).await)),
        None => None,
    };

    // All three effects commit AFTER the recovery point. The merchant's effect
    // registry and the supplier's count are independent of the restored DB.
    let merchant = Merchant::new(f.merchant.binding, "fund-route-test".into());
    assert_eq!(submit_next(&f.pay, &merchant).await, Ok(Some(refund)));
    assert_eq!(merchant.submissions(), 1);
    let delivery = f.merchant.paid("after-backup-event", LATE_INVOICE);
    reconcile_paid(&f.pay, &f.merchant, &delivery)
        .await
        .unwrap();
    let response = f.submit(LATE_REQUEST, 1000, 100).send().await.unwrap();
    let late_request = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet_with_holds(
        &f.admin,
        f.space,
        2 * CREDIT - reserved - 3500,
        held.amount,
        7,
    )
    .await;
    let revoked: String =
        sqlx::query_scalar("SELECT relay_hosted.revoke_customer_key($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(customer.provider)
            .bind([17_u8; 32].as_slice())
            .bind(customer.tag.as_slice())
            .bind(f.key)
            .fetch_one(&customer.pool)
            .await
            .unwrap();
    assert_eq!(revoked, "revoked");
    let revoked_at = key_revocation(&f.admin, f.key).await.unwrap();
    assert_eq!(key_workspace(&f.worker, f.key, &f.bearer).await, None);
    let closure = Uuid::new_v4();
    assert_eq!(
        close_account(&customer.pool, f.space, closure, Some(2)).await,
        "applied"
    );
    let closed = access_state(&f.admin, f.space).await;
    assert_eq!((&*closed.0, closed.1), ("closed", 2));
    let exported = f
        ._cluster
        .cli("fixture_boot", &fixture_config_file(&f._cluster))
        .args([
            "export-customer-access",
            "--installation",
            &installation.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let evidence = snapshot.temp.path().join("customer-access.json");
    fs::write(&evidence, exported.stdout).unwrap();

    // Never run a second active authority. The replacement is a direct
    // PostgreSQL restore on a new loopback port, with no Relay listeners.
    f.server.task.abort();
    customer.pool.close().await;
    f.worker.close().await;
    f.pay.close().await;
    f.admin.close().await;
    f._cluster.stop();
    if let Some((dir, (_, segment))) = &point {
        interrupt_delivery(&snapshot, dir, segment).await;
    }
    snapshot.start();
    let config = fixture_config();
    let boot_dsn = snapshot.dsn("fixture_boot");
    if let Some((_, (lsn, _))) = &point {
        wal::connect_at_point(&boot_dsn, lsn).await.close().await;
    }
    let boot = || db::connect(&config, &boot_dsn);
    let restore = boot().await.unwrap();
    let runtime = db::connect(&config, &snapshot.dsn("report_reader"))
        .await
        .unwrap();
    let worker = db::connect(&config, &snapshot.dsn("route_worker"))
        .await
        .unwrap();
    let pay = db::connect(&config, &snapshot.dsn("route_payment"))
        .await
        .unwrap();
    let vault_pool = db::connect(&config, &snapshot.dsn("route_vault"))
        .await
        .unwrap();
    let vault = Vault::open(
        &vault_pool,
        ORIGIN,
        &copied_vault,
        &f._cluster.temp.path().join("vault-key"),
    )
    .await
    .unwrap();
    assert!(vault.read(f.b.id, Purpose::Provider, 1).await.is_ok());
    // An earlier cut still has live references. Never serve that copy.
    check_source(&vault, f.a.id, point.is_some()).await;
    let stale_router = inference::router(
        worker.clone(),
        ORIGIN,
        vault,
        OutboundPolicy::default(),
        inference::WorkerOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(fence_state(&restore).await, before);
    assert_eq!(owner_mode(&runtime).await.as_deref(), Some("qualification"));
    assert_eq!(key_revocation(&restore, f.key).await, None);
    assert_eq!(
        access_state(&restore, f.space).await,
        ("active".into(), 1, None)
    );
    assert_eq!(
        key_workspace(&worker, f.key, &f.bearer).await,
        Some(f.space)
    );
    let lost_claims: (bool, bool) = sqlx::query_as(
        "SELECT NOT EXISTS(SELECT FROM relay_hosted.text_requests WHERE id=$1),
                NOT EXISTS(SELECT FROM relay_hosted.journal_transactions WHERE payment_id=$2)",
    )
    .bind(late_request)
    .bind(late_payment)
    .fetch_one(&restore)
    .await
    .unwrap();
    assert_eq!(lost_claims, (true, true));

    let cfg = snapshot.temp.path().join("restore.toml");
    let bind = format!("127.0.0.1:{}", support::port());
    fs::write(
        &cfg,
        include_str!("../../config.example.toml").replace("127.0.0.1:1443", &bind),
    )
    .unwrap();
    let operation = Uuid::new_v4();
    let replay_access = |op: Uuid| {
        snapshot
            .cli("fixture_boot", &cfg)
            .args([
                "restore-customer-access",
                "--installation",
                &installation.to_string(),
                "--operation",
                &op.to_string(),
                "--receipts",
            ])
            .arg(&evidence)
            .output()
            .unwrap()
    };
    assert!(!replay_access(operation).status.success());
    let fence = |role, installation: Uuid, operation: Uuid| {
        snapshot
            .cli(role, &cfg)
            .args([
                "restore-fence",
                "--installation",
                &installation.to_string(),
                "--operation",
                &operation.to_string(),
            ])
            .output()
            .unwrap()
    };
    let wrong = fence("fixture_boot", Uuid::new_v4(), operation);
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("installation ID does not match"));
    assert!(
        !fence("report_reader", installation, operation)
            .status
            .success()
    );
    assert_eq!(fence_state(&restore).await, before);
    for _ in 0..2 {
        let out = fence("fixture_boot", installation, operation);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(
        !fence("fixture_boot", installation, Uuid::new_v4())
            .status
            .success()
    );
    let fenced = (
        "maintenance".into(),
        before.1 + 1,
        before.2 + 1,
        before.3 + 1,
        Some(operation),
    );
    assert_eq!(fence_state(&restore).await, fenced);
    assert!(matches!(
        Vault::open(
            &vault_pool,
            ORIGIN,
            &copied_vault,
            &f._cluster.temp.path().join("vault-key"),
        )
        .await,
        Err(zenith_relay_hosted::vault::Error::Database)
    ));
    assert_eq!(
        serving_change(&restore, f.a.id, Uuid::new_v4(), 2, "restore").await,
        "denied"
    );
    assert!(!replay_access(Uuid::new_v4()).status.success());
    for count in [1, 0] {
        let out = replay_access(operation);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout)
                .contains(&format!("Applied {count} customer access receipts"))
        );
        assert_eq!(access_state(&restore, f.space).await, closed);
    }
    for ready in [
        db::check_runtime(&runtime, ORIGIN).await,
        inference::check_worker(&worker, ORIGIN).await,
    ] {
        assert_eq!(ready, Err("installation restore is fenced"));
    }
    let mut web = support::Process(
        snapshot
            .cli("report_reader", &cfg)
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let status = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(status) = web.0.try_wait().unwrap() {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("serve must exit before binding");
    assert!(!status.success());
    assert_eq!(owner_mode(&runtime).await, None);
    assert_eq!(key_workspace(&worker, f.key, &f.bearer).await, None);
    assert_eq!(key_workspace(&worker, other_key, &other_bearer).await, None);
    assert_eq!(
        held.claim_on(&worker, f.space, f.b.id, f.b.item, 1).await,
        "denied"
    );

    // Replay a known revocation from outside the backup; absence of an entry
    // is not permission to restore any other pre-backup credential.
    for _ in 0..2 {
        let applied: String = sqlx::query_scalar(
            "UPDATE relay_hosted.customer_keys SET revoked_at=coalesce(revoked_at,$2::text::timestamptz)
             WHERE id=$1 RETURNING revoked_at::text",
        )
        .bind(f.key)
        .bind(&revoked_at)
        .fetch_one(&restore)
        .await
        .unwrap();
        assert_eq!(applied, revoked_at);
    }
    let stale = Listener::start(stale_router).await;
    let replay = f
        .http
        .post(format!("{}/v1/responses", stale.url))
        .bearer_auth(&f.bearer)
        .header("idempotency-key", LATE_REQUEST)
        .json(&json!({"model": MODEL, "input": "x".repeat(1000), "max_output_tokens": 100}))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 503);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "relay_unavailable"
    );
    assert_eq!(f.sends(), (0, 1));
    drop(stale);

    // No new merchant claims, and do not acknowledge automatic credit replay
    // while the newer obligations have not been reconciled.
    let err = sqlx::query("SELECT * FROM relay_hosted.claim_checkout_invoice($1)")
        .bind(f.merchant.binding)
        .execute(&pay)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("RH003")
    );
    assert_eq!(
        submit_next(&pay, &merchant).await,
        Err(RefundError::Storage)
    );
    assert_eq!(merchant.submissions(), 1);
    let early = f
        .merchant
        .sign("paid", "settled", "fund-route-test", "USD", CREDIT / 10_000);
    for callback in [&early, &delivery, &delivery] {
        assert_eq!(
            reconcile_paid(&pay, &f.merchant, callback).await,
            Err(CreditError::Unavailable)
        );
    }
    payment::assert_wallet_with_holds(&restore, f.space, CREDIT - reserved, reserved, 3).await;
    let obligations: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM relay_hosted.text_requests WHERE id=$1 AND execution='reserved' AND held=$2),
                EXISTS(SELECT FROM relay_hosted.payment_refunds WHERE id=$3 AND state='queued' AND claimed_at IS NULL),
                EXISTS(SELECT FROM relay_hosted.payment_intents WHERE id=$4 AND checkout_claimed_at IS NULL),
                EXISTS(SELECT FROM relay_hosted.payment_intents WHERE id=$5)",
    )
    .bind(held.id)
    .bind(held.amount)
    .bind(refund)
    .bind(queued_invoice)
    .bind(late_payment)
    .fetch_one(&restore)
    .await
    .unwrap();
    assert_eq!(obligations, (true, true, true, true));
    let reopening = sqlx::query(
        "UPDATE relay_hosted.service_control SET mode='qualification',qualification_scope_ref=$1",
    )
    .bind(f.scope)
    .execute(&restore)
    .await
    .unwrap_err();
    assert_eq!(
        reopening.as_database_error().unwrap().constraint(),
        Some("restore_stays_in_maintenance")
    );

    for pool in [&restore, &runtime, &worker, &vault_pool, &pay] {
        pool.close().await;
    }
    snapshot.stop();
    snapshot.start();
    let restore = boot().await.unwrap();
    let upgrade = db::upgrade_plan(&restore, ORIGIN).await.unwrap();
    assert!(upgrade.pending.is_empty());
    db::migrate(&restore, ORIGIN).await.unwrap();
    assert_eq!(fence_state(&restore).await, fenced);
    assert_eq!(
        db::closed_setup(&restore, ORIGIN).await,
        Err("installation restore is fenced")
    );
    assert_eq!(key_revocation(&restore, f.key).await, Some(revoked_at));
    assert_eq!(access_state(&restore, f.space).await, closed);
    if point.is_some() {
        let removed: (String, i64, i64) = sqlx::query_as(
            "SELECT v.action,v.revision,count(*) FROM relay_hosted.source_serving v
             JOIN relay_hosted.connection_secret_slots s
               ON (s.installation_id,s.connection_id)=(v.installation_id,v.source_id)
             WHERE v.source_id=$1 AND s.generation IS NULL AND s.manifest_digest IS NULL
             GROUP BY v.action,v.revision",
        )
        .bind(f.a.id)
        .fetch_one(&restore)
        .await
        .unwrap();
        assert_eq!(removed, ("remove".into(), 2, 2));
    }
    payment::assert_wallet_with_holds(&restore, f.space, CREDIT - reserved, reserved, 3).await;
}

pub(super) fn fixture_config_file(cluster: &Cluster) -> std::path::PathBuf {
    let path = cluster.temp.path().join("export.toml");
    fs::write(&path, include_str!("../../config.example.toml")).unwrap();
    path
}

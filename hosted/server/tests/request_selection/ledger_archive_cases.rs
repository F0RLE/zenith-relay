use super::*;
use std::path::{Path, PathBuf};
use zenith_relay_hosted::{
    ledger_archive::{Scope, Totals},
    payments::refunds::submit_next,
};

pub(super) fn archive_key(dir: &Path) -> PathBuf {
    let key = dir.join("ledger.key");
    fs::write(&key, [53; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    }
    key
}

async fn scope(f: &Fixture) -> Scope {
    Scope {
        installation: sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
            .fetch_one(&f.admin)
            .await
            .unwrap(),
        workspace: f.space,
        snapshot: Uuid::new_v4(),
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn partial_missing_or_corrupted_objects_never_authorize_cleanup() {
    let f = Fixture::new().await;
    let root = support::fixture_files::private_root();
    let key = archive_key(root.path());
    let dir = root.path().join("snapshot");
    let s = scope(&f).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    // More than one encrypted page. Use actual balanced journal postings.
    sqlx::query(
        "SELECT relay_hosted.post_referral_api_entry($1,'referral_transfer',1)
         FROM generate_series(1,512)",
    )
    .bind(f.space)
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(s.export(&f.worker, ORIGIN, &key, &dir).await.is_err());
    assert!(!dir.exists());
    let args = [
        "--installation".to_string(),
        s.installation.to_string(),
        "--workspace".to_string(),
        s.workspace.to_string(),
        "--snapshot".to_string(),
        s.snapshot.to_string(),
    ];
    let out = f
        ._cluster
        .cli(
            "fixture_boot",
            &restore_cases::fixture_config_file(&f._cluster),
        )
        .arg("archive-ledger")
        .args(&args)
        .arg("--key-file")
        .arg(&key)
        .arg("--archive-dir")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let expected = Totals {
        operations: 513,
        entries: 513,
        postings: 1026,
        credits: i128::from(CREDIT + 512),
        debits: 0,
    };
    assert_eq!(
        serde_json::from_slice::<Totals>(&out.stdout).unwrap(),
        expected
    );
    assert_eq!(s.verify(&key, &dir), Ok(expected));
    assert_eq!(s.lookup(&key, &dir, held.id), Ok(None));
    assert!(s.export(&f.admin, ORIGIN, &key, &dir).await.is_err());
    let wrong = Scope {
        snapshot: Uuid::new_v4(),
        ..s
    };
    assert!(wrong.verify(&key, &dir).is_err());
    assert!(s.verify(&key, &root.path().join("unavailable")).is_err());
    let partial = root.path().join("partial");
    fs::create_dir(&partial).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&partial, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let first = dir.join("00000000.zhv");
    let second = dir.join("00000001.zhv");
    fs::copy(&first, partial.join("00000000.zhv")).unwrap();
    assert!(s.verify(&key, &partial).is_err(), "no commit marker");
    fs::copy(dir.join("index.zhv"), partial.join("index.zhv")).unwrap();
    assert!(s.verify(&key, &partial).is_err(), "missing final page");
    let mut data = fs::read(&first).unwrap();
    assert!(data.starts_with(b"ZHV1"));
    assert!(!data.windows(14).any(|w| w == b"payment_credit"));
    data[50] ^= 1;
    fs::write(&first, &data).unwrap();
    assert!(s.verify(&key, &dir).is_err());
    data[50] ^= 1;
    fs::write(&first, data).unwrap();
    fs::copy(second, partial.join("00000001.zhv")).unwrap();
    // Deliberately run verification with no server configuration or database.
    let offline = std::process::Command::new(env!("CARGO_BIN_EXE_zenith-relay-hosted"))
        .env_remove("ZENITH_RELAY_HOSTED_CONFIG")
        .env_remove("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE")
        .arg("verify-ledger")
        .args(&args)
        .arg("--key-file")
        .arg(&key)
        .arg("--archive-dir")
        .arg(&partial)
        .output()
        .unwrap();
    assert!(offline.status.success());
    assert_eq!(offline.stdout, out.stdout);
    payment::assert_wallet_with_holds(
        &f.admin,
        f.space,
        CREDIT + 512 - held.amount,
        held.amount,
        514,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn late_credit_and_paid_refund_restore_without_mutating_the_first_snapshot() {
    let f = Fixture::setup(true).await;
    customer_reader::setup_reader(&f).await;
    refund_race::owner_session(&f.admin).await;
    let reader = customer_reader::Reader::new(&f, f.space, 24).await;
    let invoice =
        sqlx::query_scalar("SELECT id FROM relay_hosted.payment_intents WHERE workspace_id=$1")
            .bind(f.space)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let request = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    assert_eq!(request.reconcile(&f.worker, "deadline").await, "settled");
    let refund = refund_race::request(&reader, invoice, 100_000).await;
    assert_eq!(
        refund_race::review(&reader.pool, refund, Uuid::new_v4(), "approve", Some(1)).await,
        "applied"
    );
    let root = support::fixture_files::private_root();
    let key = archive_key(root.path());
    let before = root.path().join("before");
    let after = root.path().join("after");
    let first = scope(&f).await;
    let old = first.export(&f.admin, ORIGIN, &key, &before).await.unwrap();
    assert_eq!(
        (old.entries, old.debits, old.credits),
        (3, 500, i128::from(CREDIT))
    );
    assert_eq!(first.lookup(&key, &before, refund), Ok(None));

    let merchant =
        refund_race::fixture::Merchant::new(f.merchant.binding, "fund-route-test".into());
    assert_eq!(submit_next(&f.pay, &merchant).await, Ok(Some(refund)));
    assert!(
        request
            .capture(&f.worker, "incomplete", [Some(100), Some(0), Some(20)])
            .await
    );
    assert_eq!(request.reconcile(&f.worker, "deadline").await, "settled");
    let second = scope(&f).await;
    let new = second.export(&f.admin, ORIGIN, &key, &after).await.unwrap();
    assert_eq!(second.verify(&key, &after), Ok(new));
    assert_eq!(first.verify(&key, &before), Ok(old));
    assert_eq!(new.balance(), i128::from(CREDIT - 100_400));
    assert_eq!(
        (new.entries, new.debits, new.credits),
        (6, 100_500, i128::from(CREDIT + 100))
    );
    let lookup = |s: Scope, path: &Path, id| s.lookup(&key, path, id).unwrap().unwrap();
    assert_eq!(lookup(first, &before, request.request).balance(), -500);
    assert_eq!(lookup(second, &after, request.request).balance(), -400);
    assert_eq!(lookup(second, &after, refund).balance(), -100_000);
    assert_eq!(
        lookup(second, &after, invoice).balance(),
        i128::from(CREDIT)
    );
    payment::assert_wallet(&f.admin, f.space, CREDIT - 100_400, 6).await;
}

use super::super::Store;
use super::*;
use crate::{fixture_files::private_root, test_cluster::Cluster, test_wal};
use AccountCheckpoint::{Backup, OnlineBackup, Restore};
use std::{fs, time::Duration};

#[test]
fn publishing_keeps_each_receipt_and_advances_only_after_readback() {
    let archive = private_root();
    let channel = private_root();
    let dir = channel.path();
    let head = dir.join("latest-account-checkpoint.json");
    let binding = Binding {
        installation: Uuid::new_v4(),
        system_id: 17,
        version: env!("CARGO_PKG_VERSION").into(),
        schema: db::schema_version(),
        config: vec![0; 32],
        link: vec![1; 32],
        inventory: Uuid::new_v4(),
        frame: vec![2; 32],
    };
    let point = |name: &str, at| {
        let backup = vault::new_private_snapshot(&archive.path().join(name)).unwrap();
        let receipt = AccountPoint {
            point: Uuid::new_v4(),
            lsn: format!("0/{at:X}"),
            wal_segment: "000000010000000000000001".into(),
            captured_at: Some(at),
            backup_label: Some("20261122-110000F".into()),
            delivery: Some(readback::Delivery::new(&binding, &backup, vec![3; 32]).unwrap()),
        };
        let file = dir.join(format!("account-checkpoint-{}.json", receipt.point));
        (backup, receipt, file)
    };
    let (first, a, prior) = point("first", 100);
    let (second, mut b, next) = point("second", 340);
    let publish = || a.save_receipt(dir, &first);
    let other = super::super::lock_file(&dir.join("checkpoint.lock"), "busy").unwrap();
    assert!(publish().is_err());
    assert!(!head.exists() && !prior.exists());
    drop(other);
    publish().unwrap();
    let original = fs::read(&head).unwrap();
    assert_eq!(fs::read(&prior).unwrap(), original);
    assert!(b.save_receipt(dir, &first).is_err());
    b.captured_at = a.captured_at;
    assert!(b.save_receipt(dir, &second).is_err());
    assert!(!next.exists());
    b.captured_at = Some(340);
    write_new(&next, b"conflict").unwrap();
    assert!(b.save_receipt(dir, &second).is_err());
    assert_eq!(fs::read(&next).unwrap(), b"conflict");
    assert_eq!(fs::read(&head).unwrap(), original);
    // Simulate an interrupted publisher which completed only the point write.
    let latest = serde_json::to_vec(&b).unwrap();
    fs::write(&next, &latest).unwrap();
    b.save_receipt(dir, &second).unwrap();
    assert!(publish().is_err());
    assert_eq!(fs::read(&head).unwrap(), latest);
    assert_eq!(fs::read(&next).unwrap(), latest);
    assert_eq!(fs::read(&prior).unwrap(), original);
}

#[test]
fn offline_open_never_initializes_a_missing_key_or_rewrites_the_inventory() {
    let private = private_root();
    let web = private_root();
    let root = private.path();
    let origin = "https://relay.example";
    assert!(InventoryFiles::locked(origin, root, None).is_err());
    assert!(!root.join("accounts.key").exists());
    let store = Store::open(origin, root, web.path()).unwrap();
    assert!(InventoryFiles::locked(origin, root, None).is_err());
    let frame = read_frame(&store.files.path).unwrap();
    drop(store);
    let (offline, present, _guard) = InventoryFiles::locked(origin, root, None).unwrap();
    assert!(present);
    offline.read(&frame).unwrap();
    assert_eq!(read_frame(&offline.path).unwrap(), frame);
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL with basic_archive, pg_basebackup and pg_verifybackup"]
async fn only_the_matching_fenced_wal_point_accepts_the_account_revision() {
    let source = Cluster::new();
    let archive = private_root();
    source.stop();
    test_wal::archive(&source.data(), archive.path());
    source.start();
    let config = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.toml"))
        .replace("http://localhost:1443", "https://relay.example")
        .replace(
            "admin_rp_id = \"localhost\"",
            "admin_rp_id = \"relay.example\"",
        )
        .replace(
            "# account_supply_port = 14749",
            "account_supply_port = 14749",
        );
    let settings = config::Config::parse(&config).unwrap();
    let server = &settings.server;
    let origin = &server.public_origin;
    let admin = PgPool::connect(&source.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, origin).await.unwrap();
    db::enable_runtime_workspace(&admin, origin).await.unwrap();
    db::configure_account_supply(&admin, server).await.unwrap();
    let installation =
        sqlx::query_scalar("SELECT id FROM relay_hosted.installations WHERE singleton")
            .fetch_one(&admin)
            .await
            .unwrap();
    let root = private_root();
    let link = private_root();
    let web = private_root();
    let staging = private_root();
    let first = staging.path().join("first");
    let second = staging.path().join("second");
    let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    write_new(&link.path().join("server.der"), pair.cert.der()).unwrap();
    write_new(&link.path().join("dispatch.key"), &[42; 32]).unwrap();
    let tls_key = pair.signing_key.serialize_der();
    write_new(&root.path().join("server.pk8"), &tls_key).unwrap();
    let live = Workspace {
        installation,
        config: &config,
        accounts: root.path(),
        link: link.path(),
    };
    let store = Store::open(origin, live.accounts, web.path()).unwrap();
    store
        .bind_server(&admin, origin, &account_link::endpoint(14749))
        .await
        .unwrap();
    let key = store.files.key.clone();
    let original = read_frame(&store.files.path).unwrap();
    write_new(&store.sidecar(SUMMARY_FILE), b"{}").unwrap();
    assert!(live.run(&admin, server, &first, Backup).await.is_err());
    assert!(!first.exists());
    let copy = source.base_backup();
    let mut edit = admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.account_edits IN ROW EXCLUSIVE MODE")
        .execute(&mut *edit)
        .await
        .unwrap();
    let capture = || live.run(&admin, server, &first, OnlineBackup);
    assert!(capture().await.is_err());
    assert!(!first.exists());
    edit.rollback().await.unwrap();
    let repo_root = private_root();
    let repo =
        crate::backup_monitor::checkpoint_fixture(repo_root.path(), &admin, origin, installation)
            .await;
    let publish = || live.run(&admin, server, &first, AccountCheckpoint::Publish(&repo));
    let mut point = publish().await.unwrap();
    assert!(point.captured_at.is_some());
    assert_eq!(point.backup_label.as_deref(), Some("20261122-110000F"));
    assert!(Store::open(origin, live.accounts, web.path()).is_err());
    assert_eq!(fs::read_dir(&first).unwrap().count(), 2);
    assert_eq!(read_frame(&first.join("accounts.zhv")).unwrap(), original);
    assert!(!first.join("accounts.key").exists());
    assert!(capture().await.is_err());
    // The monitor reads a separate copy and a trusted, independently delivered
    // receipt. Neither location holds the operator key or the live workspace.
    let mirror = private_root();
    let out = vault::new_private_snapshot(&mirror.path().join("first")).unwrap();
    let channel = private_root();
    let receipt = channel.path().join("latest-account-checkpoint.json");
    assert!(point.save_receipt(staging.path(), &first).is_err());
    point.save_receipt(channel.path(), &first).unwrap();
    point.save_receipt(channel.path(), &first).unwrap();
    assert!(AccountReplica::new(&receipt, channel.path()).is_err());
    let replica = AccountReplica::new(&receipt, mirror.path()).unwrap();
    let observed =
        || crate::backup_monitor::check_accounts(&admin, origin, installation, &repo, &replica);
    assert_eq!(observed().await, None);
    let index = vault::read_private(&first.join(INDEX), INDEX_LIMIT + OVERHEAD).unwrap();
    write_new(&out.join(INDEX), &index).unwrap();
    assert_eq!(observed().await, None);
    let inventory = out.join("accounts.zhv");
    write_new(&inventory, &original).unwrap();
    assert_eq!(observed().await, point.captured_at);
    for file in [inventory, out.join(INDEX)] {
        let saved = fs::read(&file).unwrap();
        let mut changed = saved.clone();
        changed[0] ^= 1;
        fs::write(&file, changed).unwrap();
        assert_eq!(observed().await, None);
        fs::write(&file, saved).unwrap();
    }
    let record = serde_json::to_value(&point).unwrap();
    for (pointer, value) in [
        ("/delivery/installation", serde_json::json!(Uuid::new_v4())),
        ("/delivery/system_id", serde_json::json!(0)),
        ("/delivery/directory", serde_json::json!("../first")),
        ("/delivery/schema", serde_json::json!(-1)),
        ("/captured_at", serde_json::json!(u64::MAX)),
        ("/backup_label", serde_json::json!("other")),
        (
            "/wal_segment",
            serde_json::json!("0000000100000000000000FF"),
        ),
    ] {
        let mut bad = record.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        fs::write(&receipt, bad.to_string()).unwrap();
        assert_eq!(observed().await, None, "{pointer}");
    }
    fs::write(&receipt, record.to_string()).unwrap();
    assert_eq!(observed().await, point.captured_at);
    assert!(point.delivery.take().is_some());
    // The previous archive entry cannot vouch for the next named point.
    let missing = staging.path().join("without-archive");
    assert!(
        live.run(&admin, server, &missing, AccountCheckpoint::Publish(&repo))
            .await
            .is_err()
    );
    assert!(!missing.exists());
    let checkpoint = Checkpoint::open(&store.files, &first).unwrap();
    assert!(checkpoint.wal == point);
    let verify = || checkpoint.verify_source(&store.files, &original, origin, 14749, link.path());
    verify().unwrap();
    let sidecar = store.sidecar(SUMMARY_FILE);
    fs::rename(&sidecar, staging.path().join("old")).unwrap();
    assert!(verify().is_err());
    fs::rename(staging.path().join("old"), &sidecar).unwrap();
    store.save(&[]).unwrap();
    assert_ne!(read_frame(&store.files.path).unwrap(), original);
    assert!(verify().is_err());
    drop(store);
    assert!(live.run(&admin, server, &second, Backup).await.is_err());
    sqlx::query("UPDATE relay_hosted.service_control SET mode='maintenance'")
        .execute(&admin)
        .await
        .unwrap();
    let later = live.run(&admin, server, &second, Backup).await.unwrap();
    assert_ne!(later.lsn, point.lsn);
    tokio::time::timeout(Duration::from_secs(45), async {
        while !archive.path().join(&later.wal_segment).is_file() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert!(archive.path().join(&point.wal_segment).is_file());
    admin.close().await;
    source.stop();
    drop(root);

    test_wal::replay(
        &copy.data(),
        archive.path(),
        &format!("relay-{}", point.point),
    );
    test_wal::isolate(&copy.data());
    copy.start();
    let restored = test_wal::connect_at_point(&copy.dsn("fixture_boot"), &point.lsn).await;
    let destination = private_root();
    let target = destination.path();
    let recovery = Workspace {
        installation,
        config: &config,
        accounts: target,
        link: link.path(),
    };
    let restore = |dir, id| recovery.run(&restored, server, dir, Restore(id));
    write_new(&target.join("server.pk8"), &tls_key).unwrap();
    write_new(&target.join("accounts.key"), key.as_ref()).unwrap();
    assert!(restore(&first, point.point).await.is_err());
    db::fence_restore(&restored, origin, installation, Uuid::new_v4())
        .await
        .unwrap();
    for wrong in [
        Workspace {
            config: "changed",
            ..recovery
        },
        Workspace {
            installation: Uuid::new_v4(),
            ..recovery
        },
    ] {
        assert!(
            wrong
                .run(&restored, server, &first, Restore(point.point))
                .await
                .is_err()
        );
    }
    assert!(restore(&first, later.point).await.is_err());
    assert!(restore(&second, later.point).await.is_err());
    let filename = "accounts.zhv";
    let offline = staging.path().join("offline");
    fs::rename(first.join(filename), &offline).unwrap();
    assert!(restore(&first, point.point).await.is_err());
    fs::rename(second.join(filename), first.join(filename)).unwrap();
    assert!(restore(&first, point.point).await.is_err());
    fs::rename(first.join(filename), second.join(filename)).unwrap();
    fs::rename(&offline, first.join(filename)).unwrap();
    fs::rename(target.join("accounts.key"), &offline).unwrap();
    assert!(restore(&first, point.point).await.is_err());
    fs::rename(&offline, target.join("accounts.key")).unwrap();
    assert!(!target.join(filename).exists());
    assert!(!target.join(SUMMARY_FILE).exists());
    for _ in 0..2 {
        let result = restore(&first, point.point).await.unwrap();
        assert_eq!(result.lsn, point.lsn);
        assert_eq!(read_frame(&target.join(filename)).unwrap(), original);
        assert_eq!(fs::read(target.join(SUMMARY_FILE)).unwrap(), b"{}");
        assert!(db::check_installation(&restored, origin).await.is_err());
    }
    let rejected = staging.path().join("fenced");
    assert!(
        recovery
            .run(&restored, server, &rejected, OnlineBackup)
            .await
            .is_err()
    );
    assert!(!rejected.exists());
    fs::rename(target.join(filename), &offline).unwrap();
    fs::rename(second.join(filename), target.join(filename)).unwrap();
    assert!(restore(&first, point.point).await.is_err());
    assert_ne!(read_frame(&target.join(filename)).unwrap(), original);
    restored.close().await;
}

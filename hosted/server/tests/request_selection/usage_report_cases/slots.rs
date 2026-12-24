use super::*;

// Use distinct workspaces and sessions, but reuse a bounded SQL client pool.
async fn readers(db: &PgPool, scope: Uuid, count: i32) -> Vec<Reader> {
    let records: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "WITH customers AS (
            INSERT INTO relay_hosted.users(id) SELECT gen_random_uuid() FROM generate_series(1,$2) RETURNING *
         ), spaces AS (
            INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customers RETURNING *
         ), identities AS (
            INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id)
            SELECT c.provider_id,sha256(uuid_send(w.id)),w.owner_user_id
            FROM relay_hosted.configuration_revisions c,spaces w WHERE c.id=$1 RETURNING *
         ), subjects AS (
            INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest,workspace_id)
            SELECT $1,i.subject_digest,w.id FROM identities i JOIN spaces w ON w.owner_user_id=i.user_id RETURNING *
         )
         INSERT INTO relay_hosted.customer_sessions
         SELECT sha256(uuid_send(gen_random_uuid())),s.scope_id,i.provider_id,i.subject_digest,i.user_id,
            s.workspace_id,h.authorization_epoch,u.authorization_epoch,now(),now(),now()+interval '30 minutes'
         FROM subjects s JOIN identities i USING(subject_digest)
         JOIN customers u ON u.id=i.user_id CROSS JOIN relay_hosted.installations h
         RETURNING provider_id,verifier",
    )
    .bind(scope)
    .bind(count)
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(records.len(), count as usize);
    records
        .into_iter()
        .map(|(provider, tag)| Reader {
            origin: ORIGIN.into(),
            provider,
            tag: tag.try_into().unwrap(),
            pool: db.clone(),
        })
        .collect()
}

async fn live(reader: &Reader, hours: i32) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.start_usage_snapshot($1,$2,$3,$4,$5,false,true)")
        .bind(&reader.origin)
        .bind(reader.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(reader.tag.as_slice())
        .bind(hours)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

async fn pin(reader: &Reader, report: Uuid) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.pin_usage_report($1,$2,$3,$4,$5)")
        .bind(&reader.origin)
        .bind(reader.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(reader.tag.as_slice())
        .bind(report)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn rotating_views_no_longer_exhaust_fixed_slots_on_upgrade() {
    let cluster = Cluster::new();
    let admin = Fixture::database_at(&cluster, 143).await;
    let (scope, _, _, _) = Fixture::seed_workspace(&admin).await;
    let mut users = readers(&admin, scope, 49).await;
    let first = id(&live(&users[0], 24).await["report_id"]);
    let mut reports = HashSet::from([first]);
    for (index, user) in users[..48].iter().enumerate() {
        if index > 0 {
            assert!(reports.insert(id(&live(user, 24).await["report_id"])));
        }
        assert!(reports.insert(id(&live(user, 168).await["report_id"])));
    }
    assert_eq!(reports.len(), 96);
    assert_eq!(live(&users[48], 24).await["error"], "report_busy");
    assert_eq!(pin(&users[0], first).await["report_id"], json!(first));
    db::migrate(&admin, ORIGIN).await.unwrap();
    customer_reader::install_reader(&cluster, &admin).await;
    let pool = db::connect(&fixture_config(), &cluster.dsn("report_reader"))
        .await
        .unwrap();
    for reader in &mut users {
        reader.pool = pool.clone();
    }
    let last = id(&live(&users[48], 24).await["report_id"]);
    assert_eq!(pin(&users[0], last).await["error"], "report_not_found");
    let old = users[0].read(first, None, None, None, true).await.unwrap();
    assert_eq!(old["report_id"], json!(first));
    assert_eq!(pin(&users[48], last).await["report_id"], json!(last));
    let export = users[48]
        .select(last, Selection::default(), None, "export")
        .await
        .unwrap();
    assert_eq!(export["totals"], old["totals"]);
    assert_eq!(export["items"], json!([]));
    let pinned: i64 = sqlx::query_scalar("SELECT count(slot) FROM relay_hosted.usage_reports")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(pinned, 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_thousand_workspaces_rotate_views_even_when_fixed_reports_are_full() {
    use futures_util::{StreamExt, stream};

    let f = Fixture::new().await;
    setup_reader(&f).await;
    let pool = db::connect(&fixture_config(), &f._cluster.dsn("report_reader"))
        .await
        .unwrap();
    let mut users = readers(&f.admin, f.scope, 1000).await;
    for user in &mut users {
        user.pool = pool.clone();
    }
    // Fill the fixed pool independently of the live views.
    for user in &users[..6] {
        for _ in 0..16 {
            assert!(user.refresh(720).await["report_id"].is_string());
        }
    }
    let ids: Vec<_> = stream::iter(users.iter())
        .map(|reader| async move {
            let (day, week) = tokio::join!(live(reader, 24), live(reader, 168));
            let day = id(&day["report_id"]);
            let week = id(&week["report_id"]);
            assert_ne!(day, week);
            let overview = reader.read(day, None, None, None, true).await.unwrap();
            assert_eq!(overview["report_id"], json!(day));
            assert_eq!(overview["totals"]["requests"], 0);
            day
        })
        .buffered(8)
        .collect()
        .await;
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 1000);
    let last = &users[999];
    assert_eq!(pin(last, ids[999]).await["error"], "report_busy");
    assert_eq!(
        last.read(ids[998], None, None, None, false).await.unwrap()["error"],
        "report_not_found"
    );
    assert_eq!(
        last.read(ids[999], None, None, None, false).await.unwrap()["items"],
        json!([])
    );
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(slot),count(*) FILTER (WHERE rolling) FROM relay_hosted.usage_reports",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, (96, 2000));
    sqlx::query("UPDATE relay_hosted.usage_reports SET expires_at=now() WHERE slot=1 OR id=$1")
        .bind(ids[0])
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(pin(last, ids[999]).await["report_id"], json!(ids[999]));
    sqlx::query("SELECT relay_hosted.prune_usage_reports()")
        .execute(&f.admin)
        .await
        .unwrap();
    let removed: bool =
        sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM relay_hosted.usage_reports WHERE id=$1)")
            .bind(ids[0])
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert!(removed);
}

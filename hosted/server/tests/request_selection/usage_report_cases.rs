use super::customer_reader::{Reader, add_workspace, setup_reader};
use super::*;
use std::collections::HashSet;

mod chart;
#[cfg(feature = "statement-metrics-tests")]
mod monthly;
pub(super) mod periods;
mod slots;
mod under_load;
#[cfg(feature = "statement-metrics-tests")]
pub(super) use under_load::{export_during_traffic, export_readers};

#[derive(Default)]
struct Selection<'a> {
    model: Option<&'a str>,
    bucket: Option<i32>,
    key: Option<Uuid>,
    execution: Option<&'a str>,
    accounting: Option<&'a str>,
    protocol: Option<&'a str>,
    transport: Option<&'a str>,
    search: Option<&'a str>,
    today: Option<bool>,
}

impl Reader {
    pub(super) async fn model_usage(&self, model: &str, key: Uuid) -> Value {
        let report = id(&self.refresh(24).await["report_id"]);
        let filter = || Selection {
            model: Some(model),
            key: Some(key),
            ..Selection::default()
        };
        let page = self.select(report, filter(), None, "page").await.unwrap();
        let export = self.select(report, filter(), None, "export").await.unwrap();
        assert_eq!(page["totals"], export["totals"]);
        // Overview accepts only the model; this scenario has a single customer key.
        let overview = self
            .read(report, Some(model), None, None, true)
            .await
            .unwrap();
        assert_eq!(page["totals"], overview["totals"]);
        page
    }

    pub(super) async fn start(&self, hours: i32) -> Value {
        self.open_report(hours, false).await.unwrap()
    }

    async fn refresh(&self, hours: i32) -> Value {
        self.open_report(hours, true).await.unwrap()
    }

    pub(super) async fn download(&self, report: Uuid, execution: &str) -> Value {
        sqlx::query_scalar(
            "SELECT relay_hosted.customer_usage_export($1,$2,$3,$4,$5,
            ROW(NULL,NULL,NULL,$6,NULL,NULL,NULL,NULL,NULL)::relay_hosted.usage_filter)",
        )
        .bind(&self.origin)
        .bind(self.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(self.tag.as_slice())
        .bind(report)
        .bind(execution)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn open_report(&self, hours: i32, refresh: bool) -> Option<Value> {
        sqlx::query_scalar("SELECT relay_hosted.start_usage_report($1,$2,$3,$4,$5,$6)")
            .bind(&self.origin)
            .bind(self.provider)
            .bind(&[0x11_u8; 32][..])
            .bind(&self.tag[..])
            .bind(hours)
            .bind(refresh)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn read(
        &self,
        id: Uuid,
        model: Option<&str>,
        bucket: Option<i32>,
        before: Option<Uuid>,
        overview: bool,
    ) -> Option<Value> {
        self.select(
            id,
            Selection {
                model,
                bucket,
                ..Selection::default()
            },
            before,
            if overview { "overview" } else { "page" },
        )
        .await
    }

    async fn select(
        &self,
        id: Uuid,
        selection: Selection<'_>,
        before: Option<Uuid>,
        view: &str,
    ) -> Option<Value> {
        sqlx::query_scalar(
            "SELECT relay_hosted.read_usage_report($1,$2,$3,$4,$5,
                ROW($6::text,$7::integer,$8::uuid,$9::text,$10::text,$11::text,$12::text,$13::text,$14::boolean
                    )::relay_hosted.usage_filter,$15,NULL,$16)",
        )
        .bind(&self.origin)
        .bind(self.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(&self.tag[..])
        .bind(id)
        .bind(selection.model)
        .bind(selection.bucket)
        .bind(selection.key)
        .bind(selection.execution)
        .bind(selection.accounting)
        .bind(selection.protocol)
        .bind(selection.transport)
        .bind(selection.search)
        .bind(selection.today)
        .bind(before)
        .bind(view)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

fn id(v: &Value) -> Uuid {
    v.as_str().unwrap().parse().unwrap()
}

fn page_ids(page: &Value) -> Vec<Uuid> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| id(&row["request_id"]))
        .collect()
}

fn receipt_ids(download: &Value) -> Vec<Uuid> {
    download["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| id(&row["receipt"]["request_id"]))
        .collect()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn committed_usage_signals_and_rotating_exports_stay_in_the_workspace() {
    use sqlx::postgres::PgListener;

    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let (other_space, _) = add_workspace(&f).await;
    let b = Reader::new(&f, other_space, 2).await;
    let signal = |reader: &Reader| {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.customer_usage_signal($1,$2,$3,$4)")
            .bind(ORIGIN)
            .bind(reader.provider)
            .bind(&[0x11_u8; 32][..])
            .bind(reader.tag.to_vec())
    };
    let a_scope = signal(&a).fetch_one(&a.pool).await.unwrap();
    assert_ne!(a_scope, signal(&b).fetch_one(&b.pool).await.unwrap());
    let mut listener = PgListener::connect_with(&a.pool).await.unwrap();
    listener.listen("relay_usage_changed").await.unwrap();
    let insert = |rust_count: i32, execution: &'static str| {
        sqlx::query("INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
            input_bound,output_bound,held,started_at,claim_by,close_by,execution)
            SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,now()-interval '2 seconds',now()+interval '20 seconds',
                now()+interval '60 seconds',$4 FROM relay_hosted.customer_keys k CROSS JOIN generate_series(1,$3) WHERE k.id=$2")
            .bind(f.offer).bind(f.key).bind(rust_count).bind(execution)
    };
    let mut writer = f.admin.begin().await.unwrap();
    insert(41, "failed").execute(&mut *writer).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.recv())
            .await
            .is_err()
    );
    writer.commit().await.unwrap();
    let event = tokio::time::timeout(Duration::from_secs(3), listener.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(Some(event.payload()), a_scope.as_str());
    let mut writer = f.admin.begin().await.unwrap();
    insert(1, "failed").execute(&mut *writer).await.unwrap();
    writer.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.recv())
            .await
            .is_err()
    );
    drop(listener);

    let live = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.start_usage_snapshot($1,$2,$3,$4,24,false,true)",
        )
        .bind(ORIGIN)
        .bind(a.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(a.tag.to_vec())
    };
    let first = id(&live().fetch_one(&a.pool).await.unwrap()["report_id"]);
    assert_eq!(
        b.download(first, "failed").await["error"],
        "report_not_found"
    );
    let pinned: Value = sqlx::query_scalar("SELECT relay_hosted.pin_usage_report($1,$2,$3,$4,$5)")
        .bind(ORIGIN)
        .bind(a.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(a.tag.as_slice())
        .bind(first)
        .fetch_one(&a.pool)
        .await
        .unwrap();
    assert_eq!(pinned["report_id"], json!(first));
    insert(1025, "dispatched").execute(&f.admin).await.unwrap();
    let mut rolling_ids = Vec::new();
    for age in [1500_i32, 1000, 500] {
        let next = id(&live().fetch_one(&a.pool).await.unwrap()["report_id"]);
        rolling_ids.push(next);
        // Age the reuse point rather than sleeping between opens.
        sqlx::query(
            "UPDATE relay_hosted.usage_reports SET as_of=as_of-$2*interval '1 millisecond' WHERE id=$1",
        )
        .bind(next)
        .bind(age)
        .execute(&f.admin)
        .await
        .unwrap();
    }
    assert_eq!(
        a.download(rolling_ids[0], "failed").await["error"],
        "report_not_found"
    );
    let selected = a.download(first, "failed").await;
    assert_eq!(selected["items"].as_array().unwrap().len(), 41);
    assert!(
        selected["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["receipt"]["execution"] == "failed")
    );
    let failures = || Selection {
        execution: Some("failed"),
        ..Selection::default()
    };
    let csv = a.select(first, failures(), None, "export").await.unwrap();
    let mut visible = Vec::new();
    let mut before = None;
    for expected in [33, 9] {
        let page = a.select(first, failures(), before, "page").await.unwrap();
        assert_eq!(page["totals"], csv["totals"]);
        assert_eq!(page["totals"]["requests"], 41);
        let items = page["items"].as_array().unwrap();
        // Row 33 is the lookahead consumed by the HTTP cursor encoder.
        assert_eq!(items.len(), expected);
        visible.extend(page_ids(&page).into_iter().take(32));
        before = visible.last().copied();
    }
    let original: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM relay_hosted.text_requests WHERE workspace_id=$1 AND execution='failed'
         ORDER BY started_at DESC,id DESC",
    )
    .bind(f.space)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(visible, original);
    for field in ["from_ms", "to_ms", "as_of_ms"] {
        assert_eq!(csv[field], selected[field]);
    }
    assert_eq!(page_ids(&csv), original);
    assert_eq!(receipt_ids(&selected), original);
    assert_eq!(a.download(first, "dispatched").await["items"], json!([]));
    assert_eq!(
        a.download(rolling_ids[2], "dispatched").await["error"],
        "report_too_large"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn usage_bounds_are_utc_half_open_and_tenant_scoped() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let (space, b_key) = add_workspace(&f).await;
    let b = Reader::new(&f, space, 2).await;
    const ANCHOR: &str = "2024-03-01 00:30:00.123+00";
    sqlx::query(
        "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
             input_bound,output_bound,held,started_at,claim_by,close_by,input_tokens,cached_tokens,output_tokens)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,stamp,stamp+interval '1 hour',
             stamp+interval '2 hours',t.tokens,t.tokens,t.tokens
         FROM (VALUES ($3::uuid,'-720 hours -0.000001 seconds',0),($3,'-720 hours',0),
             ($3,'-168 hours -0.000001 seconds',0),($3,'-168 hours',0),
             ($3,'-24 hours -0.000001 seconds',NULL),($3,'-24 hours',0),
             ($3,'-23 hours -0.000001 seconds',0),($3,'-23 hours',0),($3,'-0.000001 seconds',NULL),
             ($3,'0 seconds',0),($3,'0.000001 seconds',0),($4::uuid,'-2 hours',0)) t(key,offset_time,tokens)
         JOIN relay_hosted.customer_keys k ON k.id=t.key
         CROSS JOIN LATERAL (SELECT $2::text::timestamptz+t.offset_time::interval AS stamp) m",
    ).bind(f.offer).bind(ANCHOR).bind(f.key).bind(b_key).execute(&f.admin).await.unwrap();
    for (hours, slot, count, n) in [(24, 1i16, 4, 24), (168, 2, 6, 7), (720, 3, 8, 30)] {
        let snapshot: Uuid = sqlx::query_scalar(
            "SELECT relay_hosted.save_usage_report($1,$2,$3,$4::text::timestamptz)",
        )
        .bind(f.space)
        .bind(slot)
        .bind(hours)
        .bind(ANCHOR)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let chart = a.read(snapshot, None, None, None, true).await.unwrap();
        assert_eq!(chart["totals"]["requests"], count);
        assert_eq!(chart["buckets"].as_array().unwrap().len(), n);
        assert_eq!(chart["as_of_ms"], 1_709_253_000_123_i64);
        assert_eq!(
            chart["as_of_ms"].as_i64().unwrap() - chart["from_ms"].as_i64().unwrap(),
            i64::from(hours) * 3_600_000
        );
        assert_eq!(
            b.read(snapshot, None, None, None, true).await.unwrap()["error"],
            "report_not_found"
        );
        assert_eq!(chart["keys"].as_array().unwrap().len(), 1);
        assert_eq!(chart["keys"][0]["id"], json!(f.key));
        if hours == 24 {
            let today = a
                .select(
                    snapshot,
                    Selection {
                        today: Some(true),
                        accounting: Some("held"),
                        transport: Some("http"),
                        ..Selection::default()
                    },
                    None,
                    "page",
                )
                .await
                .unwrap();
            // Midnight UTC, not the time zone on the test host.
            assert_eq!(today["from_ms"], 1_709_251_200_000_i64);
            assert_eq!(today["totals"]["requests"], 1);
            assert_eq!(today["totals"]["finished"], 0);
            let found = today["items"][0]["request_id"].as_str().unwrap();
            let upper = found.to_ascii_uppercase();
            let selection = Selection {
                search: Some(&upper[..12]),
                today: Some(true),
                ..Selection::default()
            };
            let exported = a.select(snapshot, selection, None, "export").await.unwrap();
            assert_eq!(exported["from_utc"], "2024-03-01T00:00:00.000Z");
            assert_eq!(exported["totals"], today["totals"]);
            assert_eq!(exported["items"][0]["request_id"], found);

            let rows = a
                .read(snapshot, Some(MODEL), Some(0), None, false)
                .await
                .unwrap();
            assert_eq!(rows["totals"], chart["buckets"][0]);
            assert_eq!(rows["items"].as_array().unwrap().len(), 2);
            assert_eq!(rows["items"][1]["started_at_ms"], rows["from_ms"]);
            assert_eq!(rows["totals"]["total_tokens"], "0");
            assert_eq!(rows["totals"]["activity"]["cache_read_tokens"], "0");
            assert_eq!(rows["totals"]["activity"]["cache_input_tokens"], "0");
            assert_eq!(
                rows["totals"]["activity"]["cache_write_tokens"],
                Value::Null
            );
            assert_eq!(chart["buckets"][1]["requests"], 1);
            assert_eq!(chart["buckets"][23]["requests"], 1);
            assert_eq!(chart["buckets"][23]["total_tokens"], Value::Null);
            assert_eq!(
                chart["buckets"][23]["activity"]["input_tokens"],
                Value::Null
            );
            assert_eq!(chart["buckets"][22]["total_tokens"], "0");
            let filtered = a
                .read(snapshot, Some("other-model"), None, None, true)
                .await
                .unwrap();
            assert_eq!(filtered["totals"]["requests"], 0);
            for choices in ["keys", "models", "protocols"] {
                assert_eq!(filtered[choices], chart[choices]);
            }
            assert_eq!(
                a.read(snapshot, None, Some(24), None, false).await.unwrap()["error"],
                "invalid_filter"
            );
            let foreign_key = a
                .select(
                    snapshot,
                    Selection {
                        key: Some(b_key),
                        ..Selection::default()
                    },
                    None,
                    "export",
                )
                .await
                .unwrap();
            assert_eq!(foreign_key["totals"]["requests"], 0);
            let denied = b
                .select(snapshot, Selection::default(), None, "export")
                .await;
            assert_eq!(denied.unwrap()["error"], "report_not_found");
            let all = a
                .select(snapshot, Selection::default(), None, "export")
                .await
                .unwrap();
            assert_eq!(all["from_utc"], "2024-02-29T00:30:00.123Z");
            assert_eq!(all["as_of_utc"], "2024-03-01T00:30:00.123Z");
            assert_eq!(all["items"][3]["started_at_utc"], all["from_utc"]);
            for n in 0..20 {
                let model = format!("other-model-{n}");
                let page = a
                    .read(snapshot, Some(&model), None, None, false)
                    .await
                    .unwrap();
                assert_eq!(page["totals"]["requests"], 0);
            }
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM relay_hosted.usage_report_totals WHERE report_id=$1",
                )
                .bind(snapshot)
                .fetch_one(&f.admin)
                .await
                .unwrap(),
                16
            );
            sqlx::query(
                "UPDATE relay_hosted.usage_reports SET expires_at=clock_timestamp() WHERE id=$1",
            )
            .bind(snapshot)
            .execute(&f.admin)
            .await
            .unwrap();
            let expired = a
                .select(snapshot, Selection::default(), None, "export")
                .await;
            assert_eq!(expired.unwrap()["error"], "report_not_found");
            sqlx::query("SELECT relay_hosted.prune_usage_reports()")
                .execute(&a.pool)
                .await
                .unwrap();
            assert!(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM relay_hosted.usage_report_receipts WHERE report_id=$1)")
                .bind(snapshot).fetch_one(&f.admin).await.unwrap());
        }
    }
    sqlx::query("DELETE FROM relay_hosted.customer_sessions WHERE verifier=$1")
        .bind(&a.tag[..])
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(
        a.select(Uuid::new_v4(), Selection::default(), None, "export")
            .await
            .is_none()
    );
    assert!(a.open_report(24, false).await.is_none());
    assert_eq!(b.start(48).await["error"], "invalid_filter");
    for sql in [
        "SELECT * FROM relay_hosted.usage_report_receipts",
        "SELECT * FROM relay_hosted.usage_report_rows(NULL,NULL)",
        "SELECT relay_hosted.usage_report_metrics(NULL,NULL)",
        "SELECT * FROM relay_hosted.usage_evidence",
        "SELECT * FROM relay_hosted.usage_report_matching(NULL,NULL,NULL,NULL)",
        "SELECT * FROM relay_hosted.usage_report_live(NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
        "SELECT * FROM relay_hosted.usage_report_frozen(NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
        "SELECT relay_hosted.usage_receipt_at(gen_random_uuid(),clock_timestamp())",
        "SELECT * FROM relay_hosted.usage_report_totals",
    ] {
        let denied = sqlx::query(sql).execute(&a.pool).await.unwrap_err();
        assert_eq!(
            denied.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{sql}"
        );
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn opening_reuses_fresh_usage_reports_even_with_concurrency() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let same_workspace = Reader::new(&f, f.space, 2).await;
    let (space, _) = add_workspace(&f).await;
    let other = Reader::new(&f, space, 3).await;
    let (one, two, three) = tokio::join!(a.start(168), same_workspace.start(168), a.start(168));
    let fresh = id(&one["report_id"]);
    assert_eq!(two["report_id"], json!(fresh));
    assert_eq!(three["report_id"], json!(fresh));
    assert!((1..=120_000).contains(&one["reuse_for_ms"].as_i64().unwrap()));

    let expiry = || {
        sqlx::query_scalar::<_, String>(
            "SELECT expires_at::text FROM relay_hosted.usage_reports WHERE id=$1",
        )
        .bind(fresh)
        .fetch_one(&f.admin)
    };
    let expires_at = expiry().await.unwrap();
    for _ in 0..20 {
        assert_eq!(a.start(168).await["report_id"], json!(fresh));
    }
    assert_eq!(expiry().await.unwrap(), expires_at);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.usage_reports")
            .fetch_one(&f.admin)
            .await
            .unwrap(),
        1
    );
    assert_ne!(id(&a.start(720).await["report_id"]), fresh);
    assert_ne!(id(&other.start(168).await["report_id"]), fresh);
    assert_eq!(
        other.read(fresh, None, None, None, true).await.unwrap()["error"],
        "report_not_found"
    );

    sqlx::query(
        "UPDATE relay_hosted.usage_reports SET as_of=clock_timestamp()-interval '121 seconds'
         WHERE workspace_id=(SELECT workspace_id FROM relay_hosted.usage_reports WHERE id=$1) AND hours=168",
    )
    .bind(fresh)
    .execute(&f.admin)
    .await
    .unwrap();
    let newer = id(&a.start(168).await["report_id"]);
    assert_ne!(newer, fresh);
    assert_eq!(
        a.read(fresh, None, None, None, true).await.unwrap()["hours"],
        168
    );

    sqlx::query("UPDATE relay_hosted.usage_reports SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(newer)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_ne!(id(&a.start(168).await["report_id"]), newer);
    assert_eq!(
        a.read(newer, None, None, None, true).await.unwrap()["error"],
        "report_not_found"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn usage_report_reuse_does_not_raise_the_slot_limit() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let first = id(&a.start(168).await["report_id"]);
    let mut reports = HashSet::from([first]);
    for _ in 1..16 {
        assert!(reports.insert(id(&a.refresh(168).await["report_id"])));
    }
    assert!(reports.contains(&id(&a.start(168).await["report_id"])));
    assert_eq!(a.refresh(168).await["error"], "report_busy");
    assert_eq!(a.start(720).await["error"], "report_busy");
    assert_eq!(
        a.read(first, None, None, None, true).await.unwrap()["totals"]["requests"],
        0
    );
    sqlx::query(
        "INSERT INTO relay_hosted.usage_reports(slot,workspace_id,as_of,hours,visibility,expires_at)
         SELECT s.slot,$1,now()-interval '20 minutes',168,pg_current_snapshot(),now()-interval '10 minutes'
         FROM relay_hosted.usage_report_slots s WHERE NOT EXISTS(SELECT FROM relay_hosted.usage_reports h WHERE h.slot=s.slot)",
    )
    .bind(f.space)
    .execute(&f.admin)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.usage_reports SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(first)
        .execute(&f.admin)
        .await
        .unwrap();
    let reclaimed = id(&a.refresh(168).await["report_id"]);
    assert!(!reports.contains(&reclaimed));
    assert_eq!(a.refresh(168).await["error"], "report_busy");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn usage_report_excludes_old_timestamps_that_commit_after_open() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let insert = || {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
                input_bound,output_bound,held,started_at,claim_by,close_by)
             SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,now()-interval '2 minutes',now(),now()+interval '1 hour'
             FROM relay_hosted.customer_keys k WHERE k.id=$2 RETURNING id",
        )
        .bind(f.offer)
        .bind(f.key)
    };
    let visible = insert().fetch_one(&f.admin).await.unwrap();
    let mut writer = f.admin.begin().await.unwrap();
    sqlx::query("SAVEPOINT fixture_subtransaction")
        .execute(&mut *writer)
        .await
        .unwrap();
    let not_visible = insert().fetch_one(&mut *writer).await.unwrap();
    sqlx::query("RELEASE SAVEPOINT fixture_subtransaction")
        .execute(&mut *writer)
        .await
        .unwrap();
    let old = id(&a.start(24).await["report_id"]);
    writer.commit().await.unwrap();

    // Nothing has read the old report yet, so this cannot pass from a cached total.
    let page = a.read(old, None, None, None, false).await.unwrap();
    assert_eq!(page["totals"]["requests"], 1);
    assert_eq!(page["items"][0]["request_id"], json!(visible));
    let new = id(&a.refresh(24).await["report_id"]);
    let csv = a
        .select(new, Selection::default(), None, "export")
        .await
        .unwrap();
    assert_eq!(csv["totals"]["requests"], 2);
    assert!(
        csv["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == json!(not_visible))
    );

    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.usage_report_receipts),
                (SELECT count(*) FROM relay_hosted.usage_report_totals)",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, (0, 2));
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn usage_report_open_waits_for_a_change_that_is_committing() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let request: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
            input_bound,output_bound,held,started_at,claim_by,close_by)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,3,3,0,now()-interval '2 minutes',now(),now()+interval '1 hour'
         FROM relay_hosted.customer_keys k WHERE k.id=$2 RETURNING id",
    )
    .bind(f.offer)
    .bind(f.key)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let old = id(&a.start(24).await["report_id"]);
    let mut writer = f.admin.begin().await.unwrap();
    sqlx::query(
        "UPDATE relay_hosted.text_requests SET input_tokens=3,output_tokens=2,execution='dispatched' WHERE id=$1",
    )
    .bind(request)
    .execute(&mut *writer)
    .await
    .unwrap();
    let opening = a.refresh(24);
    tokio::pin!(opening);
    tokio::select! {
        result = &mut opening => panic!("report skipped the pending change: {result}"),
        () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
    }
    writer.commit().await.unwrap();
    let new = id(&opening.await["report_id"]);
    let before = a.read(old, None, None, None, false).await.unwrap();
    let after = a.read(new, None, None, None, false).await.unwrap();
    assert_eq!(before["items"][0]["execution"], "reserved");
    assert!(before["totals"]["total_tokens"].is_null());
    assert_eq!(after["items"][0]["execution"], "dispatched");
    assert_eq!(after["totals"]["total_tokens"], "5");

    // Simulate a read that has pinned the header but has not fetched the page
    // when the expiry and a second write occur.
    sqlx::query(
        "UPDATE relay_hosted.usage_reports SET expires_at=clock_timestamp()+interval '100 milliseconds' WHERE id=$1",
    )
    .bind(new)
    .execute(&f.admin)
    .await
    .unwrap();
    let mut reading = f.admin.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM relay_hosted.usage_reports WHERE id=$1 FOR KEY SHARE")
        .bind(new)
        .fetch_one(&mut *reading)
        .await
        .unwrap();
    sqlx::query(
        "SELECT pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp())))
         FROM relay_hosted.usage_reports WHERE id=$1",
    )
    .bind(new)
    .execute(&mut *reading)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.text_requests SET output_tokens=3 WHERE id=$1")
        .bind(request)
        .execute(&f.admin)
        .await
        .unwrap();
    sqlx::query("SELECT relay_hosted.prune_usage_reports()")
        .execute(&a.pool)
        .await
        .unwrap();
    let finishing: Value = sqlx::query_scalar(
        "SELECT relay_hosted.usage_report_payload(h,NULL,NULL,NULL,'page')
         FROM relay_hosted.usage_reports h WHERE h.id=$1",
    )
    .bind(new)
    .fetch_one(&mut *reading)
    .await
    .unwrap();
    assert_eq!(finishing, after);
    assert_eq!(
        a.read(new, None, None, None, false).await.unwrap()["error"],
        "report_not_found"
    );
    reading.commit().await.unwrap();

    sqlx::query("UPDATE relay_hosted.usage_reports SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(old)
        .execute(&f.admin)
        .await
        .unwrap();
    sqlx::query("SELECT relay_hosted.prune_usage_reports()")
        .execute(&a.pool)
        .await
        .unwrap();
    let stored: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.usage_report_receipts WHERE report_id IN ($1,$2)),
                (SELECT count(*) FROM relay_hosted.usage_report_totals WHERE report_id IN ($1,$2))",
    )
    .bind(old)
    .bind(new)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(stored, (0, 0));
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_credit_between_pages_does_not_change_the_saved_report() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    assert_eq!(
        f.submit("one-logical-request", 5, 3)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        f.submit("one-logical-request", 5, 3)
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    let sends = f.sends();
    assert_eq!(sends.0 + sends.1, 1);
    let stamp: String = sqlx::query_scalar("SELECT (clock_timestamp()-interval '2 minutes')::text")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    let attempt = text_late_cases::expired(&f, &stamp).await;
    assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
    let (alternate, _) = issue(&f.admin, f.scope, f.space).await;
    let fill = |rows: i32| {
        sqlx::query(
            "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
                input_bound,output_bound,held,started_at,claim_by,close_by)
             SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,m.ts,m.ts+interval '1 hour',m.ts+interval '2 hours'
             FROM generate_series(1,$3) s(i) JOIN relay_hosted.customer_keys k
                 ON k.id=CASE WHEN s.i % 2=1 THEN $2 ELSE $4 END
             CROSS JOIN (SELECT clock_timestamp()-interval '10 seconds' ts) m",
        )
        .bind(f.offer)
        .bind(f.key)
        .bind(rows)
        .bind(alternate)
    };
    fill(34).execute(&f.admin).await.unwrap();
    periods::drain(&f.admin, &a.pool).await;
    let old = id(&a.start(24).await["report_id"]);
    let summary = a.read(old, Some(MODEL), None, None, true).await.unwrap();
    assert_eq!(summary["totals"]["requests"], 36);
    assert_eq!(summary["totals"]["token_samples"], 1);
    let first = a
        .read(old, Some(MODEL), Some(23), None, false)
        .await
        .unwrap();
    assert_eq!(first["totals"], summary["buckets"][23]);
    let before = id(&first["items"][31]["request_id"]);
    assert!(
        first["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["request_id"] != json!(attempt.request))
    );

    let filtered = |execution| Selection {
        key: Some(alternate),
        model: Some(MODEL),
        bucket: Some(23),
        execution: Some(execution),
        ..Selection::default()
    };
    let subset = a
        .select(old, filtered("reserved"), None, "export")
        .await
        .unwrap();
    assert_eq!(subset["totals"]["requests"], 17);
    assert_eq!(subset["items"].as_array().unwrap().len(), 17);
    assert_eq!(
        a.select(old, filtered("completed"), None, "page")
            .await
            .unwrap()["totals"]["requests"],
        0
    );
    assert!(
        subset["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| { r["key_id"] == json!(alternate) && r["execution"] == "reserved" })
    );
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(alternate)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(
        a.read(old, Some(MODEL), None, None, true).await.unwrap()["keys"],
        summary["keys"]
    );

    // The late evidence can exist before its wallet credit posts.
    let staged = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM (SELECT relay_hosted.record_late_text_usage(r,100,0,20,400)
         FROM relay_hosted.text_requests r WHERE id=$1 OFFSET 0) a",
    )
    .bind(attempt.request)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(staged, 1);
    periods::drain(&f.admin, &a.pool).await;
    let mid = id(&a.refresh(24).await["report_id"]);
    let unposted = a.read(mid, None, None, None, true).await.unwrap();
    assert_eq!(
        unposted["totals"]["spend_micro_usd"],
        summary["totals"]["spend_micro_usd"]
    );
    assert_eq!(unposted["totals"]["token_samples"], 2);
    sqlx::query(
        "SELECT relay_hosted.post_text_credit(r) FROM relay_hosted.text_requests r WHERE id=$1",
    )
    .bind(attempt.request)
    .execute(&f.admin)
    .await
    .unwrap();

    periods::drain(&f.admin, &a.pool).await;
    let frozen = a
        .read(old, Some(MODEL), Some(23), Some(before), false)
        .await
        .unwrap();
    assert_eq!(frozen["totals"], first["totals"]);
    assert_eq!(frozen["items"].as_array().unwrap().len(), 4);
    assert_eq!(frozen["items"][3]["request_id"], json!(attempt.request));
    assert_eq!(frozen["items"][3]["charge_micro_usd"], "500");
    assert!(frozen["items"][3]["credit"].is_null());
    assert_eq!(frozen["items"][3]["usage_quality"], "partial");
    let new = id(&a.refresh(24).await["report_id"]);
    let refreshed = a
        .read(new, None, Some(23), Some(before), false)
        .await
        .unwrap();
    assert_eq!(refreshed["items"][3]["credit"]["amount_micro_usd"], "100");
    assert_eq!(refreshed["items"][3]["total_tokens"], "120");
    assert_eq!(refreshed["totals"]["requests"], 36);
    let spend = |v: &Value| {
        v["totals"]["spend_micro_usd"]
            .as_str()
            .unwrap()
            .parse::<i64>()
            .unwrap()
    };
    assert_eq!(spend(&frozen) - spend(&refreshed), 100);
    let whole_old = a
        .select(old, Selection::default(), None, "export")
        .await
        .unwrap();
    assert_eq!(whole_old["totals"], summary["totals"]);
    assert_eq!(whole_old["items"].as_array().unwrap().len(), 36);
    assert!(whole_old["items"][35]["credit"].is_null());
    let settled = a
        .select(
            old,
            Selection {
                protocol: Some("responses"),
                accounting: Some("settled"),
                transport: Some("http"),
                ..Selection::default()
            },
            None,
            "page",
        )
        .await
        .unwrap();
    assert_eq!(settled["totals"]["requests"], 2);
    assert_eq!(settled["totals"]["completed"], 1);
    assert_eq!(settled["totals"]["finished"], 2);
    let settled_rows = settled["items"].as_array().unwrap();
    assert!(
        settled_rows
            .iter()
            .any(|r| r["request_id"] == json!(attempt.request))
    );
    assert!(settled_rows.iter().all(|r| {
        r["protocol"] == "responses" && r["accounting"] == "settled" && r["transport"] == "http"
    }));
    assert_eq!(f.sends(), sends);

    fill(8192).execute(&f.admin).await.unwrap();
    let large = id(&a.refresh(24).await["report_id"]);
    let large_chart = a.read(large, None, None, None, true).await.unwrap();
    assert_eq!(large_chart["totals"]["requests"], 8228);
    let large_page = a.read(large, None, None, None, false).await.unwrap();
    assert_eq!(large_page["totals"], large_chart["totals"]);
    assert_eq!(large_page["items"].as_array().unwrap().len(), 33);
    assert_eq!(
        a.select(large, Selection::default(), None, "export")
            .await
            .unwrap()["error"],
        "report_too_large"
    );
    let filtered_export = a
        .select(
            large,
            Selection {
                accounting: Some("settled"),
                ..Selection::default()
            },
            None,
            "export",
        )
        .await
        .unwrap();
    assert_eq!(filtered_export["totals"]["requests"], 2);
    assert_eq!(filtered_export["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.usage_report_receipts WHERE report_id=$1"
        )
        .bind(large)
        .fetch_one(&f.admin)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        a.read(old, Some(MODEL), None, None, true).await.unwrap(),
        summary
    );
}

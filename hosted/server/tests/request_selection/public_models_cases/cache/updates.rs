//! Baseline before incremental refresh. Only this fixture has a snapshot key;
//! the HTTP reader must see committed changes without any notification.
use super::*;
use statement_metrics::Reads;
use tokio::net::TcpListener;

mod upgrade;

struct Model {
    name: String,
    anchor: Uuid,
    revision: i64,
    input: i64,
}

async fn initial_prices(admin: &PgPool, origin: &str, scope: Uuid) -> Vec<Model> {
    let anchors: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT ON (model) model,item FROM relay_hosted.current_text_routes
         WHERE scope_id=$1 AND account AND admitted ORDER BY model,item",
    )
    .bind(scope)
    .fetch_all(admin)
    .await
    .unwrap();
    assert_eq!(anchors.len(), 10);
    let mut models: Vec<_> = anchors
        .into_iter()
        .map(|(name, anchor)| Model {
            name,
            anchor,
            revision: 0,
            input: 0,
        })
        .collect();
    reprice(admin, origin, &mut models, 3).await;
    models
}

// Publish a common retail rate for a batch, not the group's unpublished preview.
async fn reprice(admin: &PgPool, origin: &str, models: &mut [Model], input: i64) {
    let mut tx = admin.begin().await.unwrap();
    let mut offers = Vec::new();
    let price = input.to_string();
    for m in models {
        m.input = input;
        m.revision += 1;
        offers.push(publish_at(&mut *tx, m.anchor, m.revision, Some(&price), 1, None).await);
    }
    let recorded = sqlx::query(
        "INSERT INTO relay_hosted.text_publication_revisions(
            installation_id,model,revision,terms_offer_id,enabled,recorded_at)
         SELECT h.id,o.model,o.revision,o.id,true,o.created_at
         FROM relay_hosted.text_offers o CROSS JOIN relay_hosted.installations h
         WHERE h.public_origin=$1 AND o.id=ANY($2)",
    )
    .bind(origin)
    .bind(&offers)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(recorded.rows_affected(), offers.len() as u64);
    tx.commit().await.unwrap();
}

async fn withdraw(f: &Fixture, model: &Model) {
    let result = sqlx::query(
        "UPDATE relay_hosted.local_account_supply SET configured=false WHERE item=(
            SELECT item FROM relay_hosted.current_text_routes
            WHERE account AND admitted AND scope_id=$1 AND model=$2 AND item<>$3
            ORDER BY item LIMIT 1)",
    )
    .bind(f.scope)
    .bind(&model.name)
    .bind(model.anchor)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(result.rows_affected(), 1);
}

// The optional cache is direct-mapped. Count actual resident sets, not attempted
// fills. Rebuild every membership only in the independent control, outside HTTP.
async fn resident(f: &Fixture) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.text_model_rules r
         WHERE r.scope_id=$1 AND r.enabled AND r.model LIKE 'scale-%'
           AND (relay_hosted.current_text_supply_ref(r.last_offer,false)).snapshot IS NOT NULL",
    )
    .bind(f.scope)
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

async fn warm(f: &Fixture, links: i64) -> i64 {
    let sets: Vec<(String, i64)> = sqlx::query_as(
        "SELECT r.model,(relay_hosted.prepare_text_supply(o,false)).snapshot
         FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
         WHERE r.scope_id=$1 AND r.enabled AND r.model LIKE 'scale-%'",
    )
    .bind(f.scope)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(sets.len(), 10);
    let (models, snapshots): (Vec<_>, Vec<_>) = sets.into_iter().unzip();
    let same: bool = sqlx::query_scalar(
        "WITH actual AS (
            SELECT m.model COLLATE \"C\",unnest(s.items) AS item
            FROM unnest($1::text[],$2::bigint[]) m(model,snapshot)
            JOIN relay_hosted.text_supply_sets s ON s.id=m.snapshot
         ), expected AS (
            SELECT model,item FROM relay_hosted.current_text_routes
            WHERE scope_id=$3 AND account AND admitted
         ) SELECT (SELECT count(*) FROM actual)=$4 AND NOT EXISTS (
            (TABLE expected EXCEPT ALL TABLE actual) UNION ALL
            (TABLE actual EXCEPT ALL TABLE expected))",
    )
    .bind(&models)
    .bind(&snapshots)
    .bind(f.scope)
    .bind(links)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(same, "wrong set of account links per model");
    let hot = resident(f).await;
    assert!(hot > 0);
    hot
}

fn check_terms(models: &[Model], items: &[Value]) {
    let mut expected: Vec<_> = models.iter().collect();
    expected.sort_by_key(|m| (std::cmp::Reverse(m.input), &m.name));
    assert_eq!(items.len(), expected.len());
    for (m, row) in expected.into_iter().zip(items) {
        let price = format!("{}.000000000000", m.input);
        assert_eq!(row["model"], m.name);
        assert_eq!(row["revision"], m.revision.to_string());
        assert_eq!(row["protocol"], "responses");
        assert_eq!(row["rates"]["input"], price);
        assert_eq!(row["rates"]["output"], "5.000000000000");
        assert_eq!(
            row["terms"],
            json!({"input":price,"cached":"0.400000000000","output":"5.000000000000"})
        );
    }
}

async fn cost(f: &Fixture) -> (i64, i64, f64) {
    sqlx::query_as(
        "SELECT sum(shared_blks_hit)::bigint,sum(shared_blks_read)::bigint,sum(total_exec_time)
         FROM metrics.pg_stat_statements WHERE toplevel AND userid='report_reader'::regrole
           AND query LIKE '%relay_hosted.public_text_models%'",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn public_catalog_after_committed_changes() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (f, reader, _) = server_dispatch_cases::scale_install(
        Cluster::with_statement_metrics(),
        socket.local_addr().unwrap().port(),
    )
    .await;
    statement_metrics::enable_metrics(&f).await;
    let mut models = initial_prices(&f.admin, &f.origin, f.scope).await;
    let site = control_server_at(reader.pool.clone(), pricing("enabled=true"), &f.origin).await;
    let cache = Catalog {
        pool: &reader.pool,
        origin: &f.origin,
        local: RwLock::new(None),
    };
    let mut links = 10_000;
    let mut hot = warm(&f, links).await;
    let mut key = Uuid::new_v4();
    let mut previous = cache.load(Mode::Memory, key).await;
    assert_eq!(previous, reference(&f, &site, &reader.pool, 10).await);
    for phase in ["unchanged", "one", "shared", "withdraw", "missed", "resync"] {
        let counts = calls(&f.admin).await;
        let (hits, reads, ms) = cost(&f).await;
        match phase {
            "unchanged" => {}
            "one" => reprice(&f.admin, &f.origin, &mut models[..1], 6).await,
            "shared" => reprice(&f.admin, &f.origin, &mut models[1..4], 7).await,
            "withdraw" => {
                withdraw(&f, &models[4]).await;
                links -= 1;
            }
            "missed" => reprice(&f.admin, &f.origin, &mut models[5..8], 8).await,
            "resync" => reprice(&f.admin, &f.origin, &mut models[8..], 4).await,
            _ => unreachable!(),
        }
        let start = Instant::now();
        let (items, more) = read(&f, &site).await;
        let elapsed = start.elapsed();
        assert!(!more);
        check_terms(&models, &items);
        assert_eq!(calls(&f.admin).await, (counts.0 + 1, counts.1 + 1));
        let (end_hits, end_reads, end_ms) = cost(&f).await;
        let retained = resident(&f).await;

        // Same revision, no concurrent writes. The independent full projection
        // runs on a separate backend and does not contribute to the HTTP timer.
        let mut tx = f.admin.begin().await.unwrap();
        sqlx::query("SET LOCAL ROLE report_reader")
            .execute(&mut *tx)
            .await
            .unwrap();
        let before = Reads::snapshot(&mut tx).await;
        let full = published(&mut *tx, &f.origin).await;
        let visits = before.delta(&mut tx).await;
        tx.rollback().await.unwrap();
        assert!(visits["text_publication_revisions"] > 0);
        let entries = items.len();
        check_projection(items, &full);
        if matches!(phase, "unchanged" | "withdraw") {
            assert_eq!(full, previous);
        } else {
            assert_ne!(full, previous);
        }
        if phase == "missed" {
            assert_eq!(cache.load(Mode::Memory, key).await, previous);
        } else {
            if phase != "unchanged" {
                key = Uuid::new_v4();
            }
            previous = cache.load(Mode::Memory, key).await;
            assert_eq!(previous, full);
        }
        println!(
            "catalog_update phase={phase} links={links} http_us={} entries={entries} json_bytes={} \
             sql_ms={:.3} hits={} reads={} warm={hot} retained={retained} \
             probe_tuples={} inventory={} heads={} rules={} publications={}",
            elapsed.as_micros(),
            full.len(),
            end_ms - ms,
            end_hits - hits,
            end_reads - reads,
            visits.values().sum::<i64>(),
            visits["text_inventory"],
            visits["text_route_heads"],
            visits["text_model_rules"],
            visits["text_publication_revisions"],
        );
        hot = warm(&f, links).await;
    }
    assert_eq!(f.sends(), (0, 0));
}

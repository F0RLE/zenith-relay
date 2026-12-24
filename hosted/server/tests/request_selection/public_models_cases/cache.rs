//! Single-process read control, not a production cache. The fixture explicitly
//! delivers the snapshot key after commit; notification latency is not measured.
use super::*;
use crate::routing_histograms::percentiles;
use axum::body::Bytes;
use futures_util::future::join_all;
use std::{sync::RwLock, time::Instant};

mod updates;

const WARMUP: usize = 16;
const SAMPLE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Postgres,
    Memory,
}

struct Snapshot {
    key: Uuid,
    expires: Instant,
    rows: Bytes,
}

struct Catalog<'a> {
    pool: &'a PgPool,
    origin: &'a str,
    local: RwLock<Option<Snapshot>>,
}

// Compare the same public JSON bytes before typed decoding, reference prices,
// per-response metadata and HTTP. Never cache the installation/restore check.
async fn published<'e>(db: impl PgExecutor<'e>, origin: &str) -> Bytes {
    sqlx::query_scalar::<_, String>("SELECT relay_hosted.public_text_models($1)::text")
        .bind(origin)
        .fetch_one(db)
        .await
        .unwrap()
        .into()
}

impl Catalog<'_> {
    async fn load(&self, mode: Mode, key: Uuid) -> Bytes {
        if mode == Mode::Postgres {
            return published(self.pool, self.origin).await;
        }
        if let Some(hit) = self
            .local
            .read()
            .unwrap()
            .as_ref()
            .filter(|s| s.key == key && Instant::now() < s.expires)
        {
            return hit.rows.clone();
        }
        let rows = published(self.pool, self.origin).await;
        *self.local.write().unwrap() = Some(Snapshot {
            key,
            expires: Instant::now() + Duration::from_secs(120),
            rows: rows.clone(),
        });
        rows
    }

    async fn measure(&self, mode: Mode, key: Uuid, expected: &Bytes) -> (Duration, Duration) {
        let start = Instant::now();
        db::closed_setup(self.pool, self.origin).await.unwrap();
        let lookup = Instant::now();
        let rows = self.load(mode, key).await;
        let end = Instant::now();
        assert!(
            rows == *expected,
            "{mode:?} returned a different publication"
        );
        (end - start, end - lookup)
    }
}

async fn reference(f: &Fixture, site: &Listener, pool: &PgPool, count: usize) -> Bytes {
    let (items, more) = read(f, site).await;
    assert!(!more);
    assert_eq!(items.len(), count);
    let bytes = published(pool, &f.origin).await;
    check_projection(items, &bytes);
    bytes
}

fn check_projection(mut items: Vec<Value>, bytes: &Bytes) {
    for item in &mut items {
        // These synthetic model names have no local reference prices.
        assert_eq!(
            item.as_object_mut().unwrap().remove("official"),
            Some(Value::Null)
        );
    }
    assert_eq!(serde_json::from_slice::<Vec<Value>>(bytes).unwrap(), items);
}

async fn calls(admin: &PgPool) -> (i64, i64) {
    let (guards, catalogs, evicted): (i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(calls) FILTER (WHERE query LIKE '%relay_hosted.closed_installation%'),0)::bigint,
                coalesce(sum(calls) FILTER (WHERE query LIKE '%relay_hosted.public_text_models%'),0)::bigint,
                (SELECT dealloc FROM metrics.pg_stat_statements_info)
           FROM metrics.pg_stat_statements
          WHERE toplevel AND userid='report_reader'::regrole",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    assert_eq!(evicted, 0, "incomplete statement counters");
    (guards, catalogs)
}

async fn series(admin: &PgPool, catalog: &Catalog<'_>, mode: Mode, n: usize, rows: &Bytes) {
    let key = Uuid::new_v4();
    let before = calls(admin).await;
    let cold = catalog.measure(mode, key, rows).await;
    for _ in 0..WARMUP / n {
        join_all((0..n).map(|_| catalog.measure(mode, key, rows))).await;
    }
    let warm = calls(admin).await;
    assert_eq!(warm.0 - before.0, 1 + WARMUP as i64);
    let uncached = i64::from(mode == Mode::Postgres);
    assert_eq!(warm.1 - before.1, 1 + uncached * WARMUP as i64);
    let samples = join_all((0..n).map(|_| async move {
        let mut samples = Vec::with_capacity(SAMPLE / n);
        for _ in 0..SAMPLE / n {
            samples.push(catalog.measure(mode, key, rows).await);
        }
        samples
    }))
    .await;
    let after = calls(admin).await;
    let (total, lookup): (Vec<_>, Vec<_>) = samples.into_iter().flatten().unzip();
    let sql = (after.0 - warm.0, after.1 - warm.1);
    assert_eq!(total.len(), SAMPLE);
    assert_eq!(sql.0, SAMPLE as i64);
    assert_eq!(sql.1, uncached * SAMPLE as i64);
    println!(
        "catalog mode={mode:?} readers={n} bytes={} first_us={} warm={SAMPLE} \
         total_us={:?} lookup_ns={:?} guards_catalogs={sql:?}",
        rows.len(),
        cold.0.as_micros(),
        percentiles(total).map(|d| d.as_micros()),
        percentiles(lookup).map(|d| d.as_nanos()),
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements; run alone"]
async fn single_host_catalog() {
    let f = statement_metrics::measured_fixture(1000).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let pool = Reader::new(&f, f.space, 44).await.pool;
    db::check_runtime(&pool, ORIGIN).await.unwrap();
    let site = control_server(pool.clone(), pricing("enabled=true")).await;
    let catalog = Catalog {
        pool: &pool,
        origin: &f.origin,
        local: RwLock::new(None),
    };
    let mut modes = [Mode::Postgres, Mode::Memory];
    let first = Uuid::new_v4();
    for i in 0..32 {
        let model = format!("fixture-cache-{i}");
        let item = if i == 0 { first } else { Uuid::new_v4() };
        stock(
            &f.admin,
            f.scope,
            &f.a,
            item,
            &model,
            30,
            ["0.01", "0.02", "1"],
        )
        .await;
        save_price(&pool, item, 0, "3.000000000000").await;
        assert_eq!(set_access(&pool, &model, 0, true).await["enabled"], true);
        if i != 0 && i != 31 {
            continue;
        }
        let rows = reference(&f, &site, &pool, i + 1).await;
        for n in [1, 4] {
            for round in 1..=3 {
                println!("catalog models={} readers={n} round={round}", i + 1);
                for mode in modes {
                    series(&f.admin, &catalog, mode, n, &rows).await;
                }
                modes.rotate_left(1);
            }
        }
    }
    // After each committed change, test a miss and then a hit against HTTP.
    save_price(&pool, first, 2, "2.000000000000").await;
    for count in [32, 31] {
        if count == 31 {
            assert_eq!(
                set_access(&pool, "fixture-cache-0", 1, false).await["enabled"],
                false
            );
        }
        let rows = reference(&f, &site, &pool, count).await;
        let data: Vec<Value> = serde_json::from_slice(&rows).unwrap();
        let changed = data.iter().find(|item| item["model"] == "fixture-cache-0");
        if count == 32 {
            assert_eq!(changed.unwrap()["rates"]["input"], "2.000000000000");
        } else {
            assert!(changed.is_none());
        }
        let key = Uuid::new_v4();
        for _ in 0..2 {
            catalog.measure(Mode::Memory, key, &rows).await;
        }
    }
    assert_eq!(f.sends(), (0, 0));
}

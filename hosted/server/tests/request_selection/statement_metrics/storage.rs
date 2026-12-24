use super::*;

mod periods;

// Sum leaf tables, their own indexes and their TOAST including TOAST indexes
// exactly once. The remainder includes heap, free space and visibility maps.
pub(super) struct Footprint {
    pub total: i64,
    pub indexes: i64,
    pub toast: i64,
    pub wal: i64,
}

impl Footprint {
    pub(super) async fn read(db: &PgPool) -> Self {
        Self::measure(db, None).await
    }

    async fn measure<'e>(db: impl PgExecutor<'e>, parent: Option<&str>) -> Self {
        let (total, indexes, toast, wal) = sqlx::query_as(
            "SELECT sum(pg_total_relation_size(oid))::bigint,sum(pg_indexes_size(oid))::bigint,
                    sum(CASE WHEN reltoastrelid=0 THEN 0 ELSE pg_total_relation_size(reltoastrelid) END)::bigint,
                    pg_wal_lsn_diff(pg_current_wal_insert_lsn(),'0/0')::bigint
             FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','m')
               AND ($1::text IS NULL OR oid IN (
                   SELECT relid FROM pg_partition_tree($1::text::regclass) WHERE isleaf))",
        )
        .bind(parent)
        .fetch_one(db)
        .await
        .unwrap();
        Self {
            total,
            indexes,
            toast,
            wal,
        }
    }
}

impl std::ops::Sub for Footprint {
    type Output = Self;

    fn sub(self, before: Self) -> Self {
        Self {
            total: self.total - before.total,
            indexes: self.indexes - before.indexes,
            toast: self.toast - before.toast,
            wal: self.wal - before.wal,
        }
    }
}

fn verified_backup_size(cluster: &Cluster) -> u64 {
    let copy = cluster.base_backup();
    let manifest = fs::read(copy.data().join("backup_manifest")).unwrap();
    let files: Value = serde_json::from_slice(&manifest).unwrap();
    let bytes: u64 = files["Files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["Size"].as_u64().unwrap())
        .sum();
    assert!(bytes > 0);
    bytes
}

const WIDTH: usize = 16;
const COUNT: i64 = 64;

async fn supply(db: &PgPool, scope: Uuid, model: &str, included: bool) -> (Uuid, Uuid) {
    let sources: Vec<_> = (0..WIDTH).map(|_| Uuid::new_v4()).collect();
    sqlx::query(include_str!("../../support/synthetic_provider_slots.sql"))
        .bind(&sources)
        .execute(db)
        .await
        .unwrap();
    let anchor = Uuid::new_v4();
    for (i, source) in sources.iter().enumerate() {
        let item = if i == 0 { anchor } else { Uuid::new_v4() };
        text_fixture_store::stock(
            db,
            scope,
            (*source, "http://127.0.0.1:18443"),
            item,
            model,
            (1000, 100),
            if included {
                ["0"; 3]
            } else {
                ["1.10", ".25", "5"]
            },
        )
        .await;
    }
    if included {
        sqlx::query(
            "WITH local AS (
                INSERT INTO relay_hosted.local_account_sources(installation_id,source_id,model,endpoint)
                SELECT c.installation_id,i.source_id,i.model,i.base_url FROM relay_hosted.text_inventory i
                JOIN relay_hosted.service_control c ON c.qualification_scope_ref=i.scope_id
                WHERE i.model=$1 RETURNING installation_id,source_id,model
             ) INSERT INTO relay_hosted.local_account_supply(item,installation_id,source_id,ready_until,initial_terms)
                SELECT i.id,l.installation_id,l.source_id,now()+interval '1 hour','{}'
                FROM local l JOIN relay_hosted.text_inventory i USING(source_id,model)",
        )
        .bind(model)
        .execute(db)
        .await
        .unwrap();
    }
    publish(db, anchor, 1, None).await;
    (sources[0], anchor)
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL 16, pg_basebackup and pg_verifybackup; run alone"]
async fn compare_array_and_reference_storage_by_outcome() {
    let cluster = Cluster::new();
    let db = Fixture::database_at(&cluster, 131).await;
    crate::held_request::install_pre_upgrade_worker(&cluster, &db).await;
    let worker = db::connect(&fixture_config(), &cluster.dsn("route_worker"))
        .await
        .unwrap();
    let (scope, space, key, bearer) = Fixture::seed_workspace(&db).await;
    let merchant = payment::Adapter::new(&db, "sandbox", payment::Adapter::signing_key()).await;
    payment::invoice(&db, space, merchant.binding, "storage", CREDIT).await;
    reconcile_paid(&db, &merchant, &merchant.paid("storage-paid", "storage"))
        .await
        .unwrap();
    let paid = supply(&db, scope, MODEL, false).await;
    let included = supply(&db, scope, OTHER_MODEL, true).await;
    let (mut balance, mut receipts) = (CREDIT, 1);
    for format in ["array", "reference"] {
        if format == "reference" {
            db::migrate(&db, ORIGIN).await.unwrap();
            text_fixture_store::apply_inference_grants(&db).await;
            zenith_relay_hosted::inference::check_worker(&worker, ORIGIN)
                .await
                .unwrap();
        }
        let initial = verified_backup_size(&cluster);
        for (model, (source, item), account) in
            [(MODEL, paid, false), (OTHER_MODEL, included, true)]
        {
            for completed in [true, false] {
                let before = Footprint::read(&db).await;
                let mut ids = Vec::new();
                for _ in 0..COUNT {
                    let hold =
                        Held::reserve_using(&worker, &db, ORIGIN, key, &bearer, model, space).await;
                    ids.push(hold.id);
                    if completed {
                        assert_eq!(
                            hold.claim_on(&worker, space, source, item, 1).await,
                            "claimed"
                        );
                        assert_eq!(hold.finish(&worker, "completed").await, "settled");
                        balance -= 3500;
                    } else {
                        assert_eq!(hold.finish(&worker, "not_sent").await, "released");
                    }
                    receipts += 2;
                }
                let growth = Footprint::read(&db).await - before;
                assert!(growth.wal > 0);
                payment::assert_wallet(&db, space, balance, receipts).await;
                let (rows, mean, attempts, cost): (i64, i64, i64, i64) = sqlx::query_as(
                    "SELECT count(*),avg(pg_column_size(r))::bigint,count(p.item),
                            coalesce(sum(v.valued_micro_usd),0)::bigint
                     FROM relay_hosted.text_requests r LEFT JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
                     LEFT JOIN relay_hosted.text_purchase_results v USING(attempt_id)
                     WHERE r.id=ANY($1) AND r.account_only=$2 AND r.closed_at IS NOT NULL
                        AND (r.supply_items IS NULL)=$3 AND r.charged=$4",
                )
                .bind(&ids)
                .bind(account)
                .bind(format == "reference")
                .bind(if completed { 3500_i64 } else { 0 })
                .fetch_one(&db)
                .await
                .unwrap();
                assert_eq!(rows, COUNT);
                assert_eq!(attempts, if completed { COUNT } else { 0 });
                assert_eq!(cost, if account { 0 } else { 1600 * attempts });
                println!(
                    "storage mode=sql_fixture format={format} account={account} completed={completed} n={COUNT} \
                     tuple={mean} heap_and_maps={} indexes={} toast={} total={} wal={}",
                    growth.total - growth.indexes - growth.toast,
                    growth.indexes,
                    growth.toast,
                    growth.total,
                    growth.wal,
                );
            }
        }
        let size = verified_backup_size(&cluster);
        println!(
            "storage mode=sql_fixture format={format} verified_manifest_before={initial} after={size}"
        );
    }
    let totals: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(supply_items),count(supply_set_id),count(DISTINCT supply_set_id)
         FROM relay_hosted.text_requests r WHERE cardinality(relay_hosted.text_supply_items(r))=$1",
    )
    .bind(WIDTH as i32)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(totals, (COUNT * 4, COUNT * 4, 2));
    let dir = support::fixture_files::private_root();
    let key = ledger_archive_cases::archive_key(dir.path());
    let snapshot = dir.path().join("closed-ledger");
    let scope = zenith_relay_hosted::ledger_archive::Scope {
        installation: sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
            .fetch_one(&db)
            .await
            .unwrap(),
        workspace: space,
        snapshot: Uuid::new_v4(),
    };
    let ledger = scope.export(&db, ORIGIN, &key, &snapshot).await.unwrap();
    assert_eq!(ledger.balance(), i128::from(balance));
    assert_eq!(ledger.operations, 513); // 512 requests and one credit
    assert_eq!(ledger.entries, receipts as u64);
    assert_eq!(scope.verify(&key, &snapshot), Ok(ledger));
    // Don't extrapolate the final one-operation page or the manifest at
    // the same rate as full pages. Measure the encrypted v1 files on disk.
    let size = |name: &str| fs::metadata(snapshot.join(name)).unwrap().len();
    let full = size("00000000.zhv");
    let tail = size("00000001.zhv");
    let index = size("index.zhv");
    let bytes = fs::read_dir(&snapshot)
        .unwrap()
        .map(|file| file.unwrap().metadata().unwrap().len())
        .sum::<u64>();
    assert_eq!(bytes, full + tail + index);
    assert!(full > tail && tail > 0 && index > 0);
    println!(
        "closed_ledger mode=sql_fixture operations={} entries={} postings={} encrypted_bytes={bytes} \
         full_512_bytes={full} tail_1_bytes={tail} index_bytes={index}",
        ledger.operations, ledger.entries, ledger.postings
    );
}

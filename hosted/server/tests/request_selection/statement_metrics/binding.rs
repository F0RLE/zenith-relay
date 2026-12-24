//! Measure the common read behind a cold pool scan and a targeted lookup.
use super::*;
use std::collections::BTreeMap;

pub(crate) struct Reads(Vec<(String, i64, i64)>);

impl Reads {
    // A pooled backend may still have pending counters from earlier work.
    // Sample on both sides of the operation in the same transaction.
    pub(crate) async fn snapshot(conn: &mut sqlx::PgConnection) -> Self {
        let tables = sqlx::query_as(
            "SELECT relname::text,seq_tup_read,idx_tup_fetch FROM pg_stat_xact_user_tables
             WHERE schemaname='relay_hosted' ORDER BY relname",
        )
        .fetch_all(conn)
        .await
        .unwrap();
        assert!(!tables.is_empty());
        Self(tables)
    }

    pub(crate) async fn delta(self, conn: &mut sqlx::PgConnection) -> BTreeMap<String, i64> {
        let after = Self::snapshot(conn).await;
        assert_eq!(self.0.len(), after.0.len());
        let mut result = BTreeMap::new();
        for ((table, seq, idx), (name, end_seq, end_idx)) in self.0.into_iter().zip(after.0) {
            assert_eq!(table, name);
            assert!(end_seq >= seq && end_idx >= idx, "counter reset: {table}");
            result.insert(table, (end_seq - seq) + (end_idx - idx));
        }
        result
    }

    pub(super) async fn check(self, conn: &mut sqlx::PgConnection, phase: &str) {
        let delta = self.delta(conn).await;
        for table in ["text_inventory", "text_route_heads"] {
            let fetched = delta[table];
            eprintln!("binding phase={phase} table={table} reads={fetched}");
            assert!(
                (1..1000).contains(&fetched),
                "{phase}: {fetched} {table} reads"
            );
        }
    }
}

pub(super) async fn check_target(f: &Fixture, source: Uuid, item: Uuid) {
    // Distinguish the live envelope lookup from other reads in the claim.
    // Discard each backend so a trial cannot reuse the previous trial's plan.
    for mode in ["auto", "force_generic_plan", "force_custom_plan"] {
        let mut conn = f.admin.acquire().await.unwrap();
        conn.close_on_drop();
        let mut tx = conn.begin().await.unwrap();
        sqlx::query("SELECT set_config('plan_cache_mode',$1,true)")
            .bind(mode)
            .execute(&mut *tx)
            .await
            .unwrap();
        let before = Reads::snapshot(&mut tx).await;
        let items: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM relay_hosted.text_compatible_supply(
                 $1,'scale-1',1048576,16384,1,4096,65,true,'responses',$2)",
        )
        .bind(f.scope)
        .bind(source)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(items, [item]);
        before.check(&mut tx, mode).await;
        let restored: String = sqlx::query_scalar("SHOW plan_cache_mode")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(restored, mode);
        tx.rollback().await.unwrap();
    }
}

pub(super) async fn profile(f: &Fixture, source: Uuid) {
    for (target, rows) in [(None, 1000), (Some(source), 1)] {
        // Explain the input to newest-envelope selection, not a function
        // scan hiding its joins or a separate lookup of the protocol.
        // The fixture owner can read it; workers still cannot.
        let plan: Value = sqlx::query_scalar(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)
             SELECT b.* FROM relay_hosted.text_route_evidence b
             WHERE b.admitted AND b.inventory_wire='responses'
               AND b.scope_id=$1 AND b.model COLLATE \"C\"='scale-1'
               AND ($2::uuid IS NULL OR b.source_id=$2)",
        )
        .bind(f.scope)
        .bind(target)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let root = &plan[0]["Plan"];
        assert_eq!(root["Actual Rows"], rows);
        eprintln!(
            "binding rows={rows} shared_hits={} reads={} exec_ms={}",
            root["Shared Hit Blocks"], root["Shared Read Blocks"], plan[0]["Execution Time"]
        );
        // Only structural counters: no plan literals, paths or identifiers.
        let mut nodes = vec![root];
        let mut roster_probes = 0;
        while let Some(node) = nodes.pop() {
            if let Some(table) = node["Relation Name"].as_str() {
                if matches!(table, "local_account_supply" | "local_account_sources") {
                    roster_probes += node["Actual Loops"].as_u64().unwrap();
                }
                eprintln!(
                    "binding rows={rows} table={table} loops={} shared_hits={} reads={}",
                    node["Actual Loops"], node["Shared Hit Blocks"], node["Shared Read Blocks"]
                );
            }
            if let Some(children) = node["Plans"].as_array() {
                nodes.extend(children);
            }
        }
        // Allow a scan or an index lookup. A targeted claim must not issue
        // a separate account lookup for every other member of the model.
        if target.is_some() {
            assert!(
                roster_probes < 1000,
                "{roster_probes} roster probes for one source"
            );
        }
        // The fixture has one envelope per source. Compare all 22 binding
        // fields, including inventory and scope expiry, in both directions.
        let same: bool = sqlx::query_scalar(
            "WITH expected AS (
                SELECT b.* FROM relay_hosted.text_supply_binding b
                WHERE b.scope_id=$1 AND b.model='scale-1' AND ($2::uuid IS NULL OR b.source_id=$2)
             ), actual AS (
                SELECT * FROM relay_hosted.text_compatible_supply(
                    $1,'scale-1',1048576,16384,1,4096,65,true,'responses',$2)
             )
             SELECT (SELECT count(*) FROM actual)=$3 AND NOT EXISTS (
                (TABLE actual EXCEPT ALL TABLE expected) UNION ALL
                (TABLE expected EXCEPT ALL TABLE actual))",
        )
        .bind(f.scope)
        .bind(target)
        .bind(i64::from(rows))
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert!(same, "binding mismatch for {rows} sources");
    }
}

use super::super::{Result, db_error, usage::CANDIDATE_USAGE_KEYS_SQL};
use rusqlite::{Connection, TransactionBehavior};
use zenith_relay_core::usage::USAGE_PRICE_CLASS_SQL;

// Freeze the pre-050 grouping used by this migration. 050 splits exact
// boundaries only after the cache-write counters have been reconstructed.
const USAGE_CONTEXT_BAND_SQL: &str = "CASE
    WHEN input_tokens > 512000 THEN 'above_512k'
    WHEN input_tokens > 272000 THEN 'above_272k'
    WHEN input_tokens > 200000 THEN 'above_200k'
    WHEN input_tokens > 128000 THEN 'above_128k'
    WHEN input_tokens > 100000 THEN 'above_100k'
    ELSE 'base' END";

// Only retained, already aggregated sends can be moved out of the old unknown
// bucket. Archived sends and mixed windows no longer have exact TTL evidence.
pub(super) fn migrate_049(connection: &mut Connection) -> Result<()> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let installed: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('usage_candidate_rollups')
            WHERE name='cache_write_30m_tokens')",
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if !installed {
        tx.execute_batch(&format!(
            "ALTER TABLE usage_candidate_rollups ADD COLUMN cache_write_30m_tokens INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE usage_candidate_rollups ADD COLUMN cache_write_12h_tokens INTEGER NOT NULL DEFAULT 0;
             WITH retained(kind, id, name, tier, band, short, long) AS (
                 SELECT {CANDIDATE_USAGE_KEYS_SQL}, {USAGE_PRICE_CLASS_SQL}, {USAGE_CONTEXT_BAND_SQL},
                     SUM(CASE WHEN cache_write_ttl='30m' THEN cache_write_input_tokens ELSE 0 END),
                     SUM(CASE WHEN cache_write_ttl='12h' THEN cache_write_input_tokens ELSE 0 END)
                 FROM usage_sends WHERE usage_aggregate_recorded=1
                     AND cache_write_input_tokens>0 AND cache_write_ttl IN ('30m','12h')
                 GROUP BY 1,2,3,4,5
             )
             UPDATE usage_candidate_rollups SET cache_write_30m_tokens=short, cache_write_12h_tokens=long,
                 unknown_cache_write_tokens=unknown_cache_write_tokens-short-long
             FROM retained WHERE (candidate_kind,candidate_id,model,price_class,context_band)=(kind,id,name,tier,band)
                 AND unknown_cache_write_tokens>=short+long;"
        )).map_err(db_error)?;
    }
    tx.pragma_update(None, "user_version", 49)
        .map_err(db_error)?;
    tx.commit().map_err(db_error)
}

use super::CatalogPriceResolver;
use super::db_error;
use crate::local_pool::error::Result;
use rusqlite::{Connection, params_from_iter, types::Value as SqlValue};
use std::collections::HashMap;
use zenith_relay_core::protocol::{UsageQuery, UsageTotals};
use zenith_relay_core::usage::{
    API_EQUIVALENT_AGGREGATE_SQL, API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL,
    PRICED_AGGREGATE_TOTAL_SAMPLES, USAGE_CONTEXT_BAND_SQL, USAGE_PRICE_CLASS_SQL,
};

mod buckets;
mod equivalents;
mod filters;
mod report;
mod rows;
mod sends;
mod totals;

pub(super) use equivalents::candidate_rollup_equivalents;
pub(super) use filters::{UsageFilter, usage_filter};
pub(super) use report::{ReportSummary, scoped_report_summary};
use rows::usage_totals_from_row;
pub(super) use rows::{rust_u64, sql_u64, usage_log_from_row};
pub(super) use sends::{send_page_keys_sql, send_projection, send_projection_with_columns};
pub(super) use totals::{
    RollupTokenSample, UsageTotalsSample, apply_usage_totals_delta, combine_totals,
};

const USAGE_REQUEST_COLUMNS: &str = zenith_relay_core::usage_total_columns_sql!(logical);
const USAGE_CONSUMPTION_COLUMNS: &str = zenith_relay_core::usage_total_columns_sql!(physical);
pub(super) const PRICED_AGGREGATE_WIDTH: usize = PRICED_AGGREGATE_TOTAL_SAMPLES + 1;

pub(super) const CANDIDATE_USAGE_KEYS_SQL: &str =
    "CASE WHEN account_id IS NULL THEN 'source' ELSE 'account' END,
     COALESCE(account_id, source_id), COALESCE(resolved_model, requested_model, '')";

pub(super) fn unrecorded_candidate_rollups_sql(filter_suffix: &str) -> String {
    format!(
        "SELECT {CANDIDATE_USAGE_KEYS_SQL}, {USAGE_PRICE_CLASS_SQL}, {USAGE_CONTEXT_BAND_SQL},
                {API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL}
         FROM usage_sends WHERE usage_aggregate_recorded = 0{filter_suffix}
         GROUP BY 1, 2, 3, 4, 5"
    )
}

// Project before the UNION, so SQLite does not carry diagnostic JSON through
// report GROUP BYs. Filters still run on the original rows in both branches.
const USAGE_CONSUMPTION_INPUT_COLUMNS: &str = "input_tokens, cached_input_tokens,
     cache_write_input_tokens, reasoning_tokens, output_tokens, total_tokens";
const USAGE_PRICING_INPUT_COLUMNS: &str =
    "account_id, source_id, requested_model, resolved_model, applied_service_tier,
     input_tokens, cached_input_tokens, cache_write_input_tokens, cache_write_ttl,
     output_tokens, total_tokens";

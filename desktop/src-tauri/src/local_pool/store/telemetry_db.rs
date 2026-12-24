use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use rusqlite::{Connection, params, params_from_iter, types::Value as SqlValue};
use serde::Serialize;
#[cfg(test)]
use std::collections::BTreeMap;
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Mutex, atomic::AtomicU64},
    time::Instant,
};
use zenith_relay_core::{
    ApiEquivalentSummary, DefaultServiceTier, ErrorOrigin, ObservedServiceTier, RoutingDiagnostics,
    ToolUseDiagnostics, UsageEvent,
    pricing::PricingMetadata,
    protocol::{UsageBucket, UsageGroup, UsageQuery, UsageTotals},
};
#[cfg(test)]
use zenith_relay_core::{ApiModelPriceOverride, ResponseAffinityBinding};

mod affinity;
mod diagnostics;
mod image_pricing;
mod lifecycle;
mod maintenance;
mod migrations;
mod performance;
mod queries;
mod reader;
mod record;
mod state;
mod support;
mod usage;
mod weekly_capacity;
mod writer;

#[cfg(test)]
pub(in crate::local_pool) use tests::record_test_weekly_send;
pub(crate) use weekly_capacity::{CapacityObservation, WeeklyCapacityQuery, WeeklyCapacityReport};

use migrations::*;
pub(crate) use performance::PerformanceSample;
use usage::{ReportSummary, apply_usage_totals_delta, sql_u64, usage_filter, usage_log_from_row};

#[cfg(test)]
type SourcePriceOverrides = BTreeMap<String, BTreeMap<String, ApiModelPriceOverride>>;

pub struct TelemetryDb {
    connection: Mutex<Connection>,
    active_writer: std::sync::atomic::AtomicU8,
    report_connection: Option<Mutex<Connection>>,
    usage_revision: AtomicU64,
    api_equivalent_cache: Mutex<Option<CachedUsageEquivalents>>,
    usage_filter_options_cache: Mutex<Option<CachedUsageFilterOptions>>,
    #[cfg(test)]
    usage_filter_option_reads: AtomicU64,
    usage_totals_cache: Mutex<Option<UsageTotals>>,
    usage_report_cache: Mutex<UsageReportCache>,
    #[cfg(test)]
    usage_report_builds: AtomicU64,
    open_duration_ms: f64,
    capacity_seen: Mutex<HashMap<String, (u64, String, String, String)>>,
    capacity_revision: AtomicU64,
}

struct CachedUsageReport {
    query_key: String,
    usage_revision: u64,
    pricing_revision: String,
    bytes: usize,
    summary: ReportSummary,
}

const MAX_USAGE_REPORT_CACHE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHED_USAGE_REPORTS: usize = 4;

impl CachedUsageReport {
    fn matches(&self, query_key: &str, usage_revision: u64, pricing_revision: &str) -> bool {
        self.query_key == query_key
            && self.usage_revision == usage_revision
            && self.pricing_revision == pricing_revision
    }

    fn retained_bytes(query_key: &str, pricing_revision: &str, summary: &ReportSummary) -> usize {
        // Bound the extra retained copy, not the report returned to the caller.
        // Cloning these vectors allocates their length, not spare capacity.
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(query_key.len())
            .saturating_add(pricing_revision.len())
            .saturating_add(
                summary
                    .buckets
                    .len()
                    .saturating_mul(std::mem::size_of::<UsageBucket>()),
            );
        for group in summary.models.iter().chain(&summary.members) {
            bytes = bytes
                .saturating_add(std::mem::size_of::<UsageGroup>())
                .saturating_add(group.key.len())
                .saturating_add(group.label.as_ref().map_or(0, String::len));
            if bytes > MAX_USAGE_REPORT_CACHE_BYTES {
                break;
            }
        }
        bytes
    }
}

#[derive(Default)]
struct UsageReportCache {
    entries: VecDeque<CachedUsageReport>,
}

impl UsageReportCache {
    fn get(
        &mut self,
        query_key: &str,
        usage_revision: u64,
        pricing_revision: &str,
    ) -> Option<ReportSummary> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.matches(query_key, usage_revision, pricing_revision))?;
        let entry = self.entries.remove(index)?;
        let summary = entry.summary.clone();
        self.entries.push_back(entry);
        Some(summary)
    }

    fn remember(
        &mut self,
        query_key: String,
        usage_revision: u64,
        pricing_revision: String,
        summary: &ReportSummary,
    ) {
        let bytes = CachedUsageReport::retained_bytes(&query_key, &pricing_revision, summary);
        if bytes > MAX_USAGE_REPORT_CACHE_BYTES {
            return;
        }
        self.entries
            .retain(|entry| !entry.matches(&query_key, usage_revision, &pricing_revision));
        let mut total = bytes + self.entries.iter().map(|entry| entry.bytes).sum::<usize>();
        while (self.entries.len() >= MAX_CACHED_USAGE_REPORTS
            || total > MAX_USAGE_REPORT_CACHE_BYTES)
            && let Some(evicted) = self.entries.pop_front()
        {
            total -= evicted.bytes;
        }
        self.entries.push_back(CachedUsageReport {
            query_key,
            usage_revision,
            pricing_revision,
            bytes,
            summary: summary.clone(),
        });
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Clone)]
struct CachedUsageFilterOptions {
    usage_revision: u64,
    from_ms: Option<u64>,
    to_ms: Option<u64>,
    options: UsageFilterOptions,
}

#[derive(Clone)]
struct CachedUsageEquivalents {
    usage_revision: u64,
    pricing_revision: String,
    equivalents: UsageEquivalents,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLog {
    pub id: i64,
    pub created_at: String,
    pub request_id: String,
    pub attempt: u16,
    pub source_id: String,
    pub candidate_id: Option<String>,
    pub account_id: Option<String>,
    pub client_context_id: Option<String>,
    pub routing: Option<RoutingDiagnostics>,
    pub requested_model: Option<String>,
    pub resolved_model: Option<String>,
    pub requested_reasoning_effort: Option<String>,
    pub effective_reasoning_effort: Option<String>,
    pub wire_api: String,
    pub transport: String,
    pub service_tier: DefaultServiceTier,
    pub applied_service_tier: Option<ObservedServiceTier>,
    pub success: bool,
    pub http_status: u16,
    pub error_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_recovery: Option<zenith_relay_core::usage::RequestRecovery>,
    pub error_origin: Option<ErrorOrigin>,
    pub upstream_error: Option<zenith_relay_core::usage::UpstreamErrorDetails>,
    pub image_usage: Option<zenith_relay_core::usage::ImageUsage>,
    pub tool_use: Option<ToolUseDiagnostics>,
    pub latency_ms: u64,
    pub ttft_ms: Option<u64>,
    pub generation_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_output_speed: Option<f64>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub cache_write_ttl: Option<String>,
    pub reasoning_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub api_equivalent: ApiEquivalentSummary,
    pub api_equivalent_breakdown: zenith_relay_core::usage::ApiEquivalentBreakdown,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CacheSession {
    pub client_context_id: String,
    pub candidate_kind: String,
    pub candidate_id: String,
    pub started_at: String,
    pub touched_at: String,
    pub model: Option<String>,
    pub cache_write_ttl: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheSessionScope {
    pub client_context_id: String,
    pub candidate_kind: CacheSessionCandidateKind,
    pub candidate_id: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheSessionCandidateKind {
    Account,
    Source,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFilterOptions {
    pub models: Vec<String>,
    pub pool_members: Vec<String>,
    pub wire_apis: Vec<String>,
    pub transports: Vec<String>,
    pub error_categories: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUsagePage {
    pub events: Vec<UsageLog>,
    /// Present only for a bounded sends-only read. Summary totals are not
    /// computed; total/page counts are lower bounds, never exact report counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workload: Option<zenith_relay_core::protocol::UsageWorkload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_options: Option<UsageFilterOptions>,
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
    pub total_pages: u32,
    pub totals: UsageTotals,
    pub models: Vec<UsageGroup>,
    pub pool_members: Vec<UsageGroup>,
    pub buckets: Vec<UsageBucket>,
    #[serde(default)]
    pub pricing: PricingMetadata,
}

#[derive(Clone, Default)]
pub struct UsageEquivalents {
    pub accounts: HashMap<String, ApiEquivalentSummary>,
    pub sources: HashMap<String, ApiEquivalentSummary>,
}

pub(crate) use zenith_relay_core::CatalogPriceResolver;
pub(crate) use zenith_relay_core::pricing::{PricingCatalog, PricingContext};

#[cfg(test)]
fn test_pricing_catalog() -> PricingCatalog {
    PricingCatalog::from_litellm_json(include_str!(
        "../../../../../crates/relay-core/tests/fixtures/litellm-prices.json"
    ))
    .expect("pricing fixture must be valid")
}

#[cfg(test)]
fn test_pricing_context(
    price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
    source_price_overrides: &SourcePriceOverrides,
) -> PricingContext {
    let mut context = PricingContext::from_global_manual_prices(price_overrides);
    let no_discovered_prices = BTreeMap::new();
    for (source_id, manual_prices) in source_price_overrides {
        context.insert_source_model_prices(source_id.clone(), &no_discovered_prices, manual_prices);
    }
    context
}

fn valid_performance_name(metric_name: &str) -> bool {
    matches!(
        metric_name,
        "native_startup"
            | "vault"
            | "sqlite"
            | "window"
            | "first_frame"
            | "interactive"
            | "full_snapshot"
            | "full_snapshot_native"
            | "snapshot_stage"
            | "snapshot_lock_wait"
            | "mode_switch"
            | "page_open"
            | "command_save"
            | "command_switch"
            | "command_refresh"
    )
}

impl TelemetryDb {
    fn lock_connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| LocalPoolError::new(ErrorCode::Io, "usage database lock poisoned"))
    }
}

fn lock_error<T>(_: std::sync::PoisonError<T>) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Io, "local database lock poisoned")
}

fn db_error(error: rusqlite::Error) -> LocalPoolError {
    let mut local = LocalPoolError::new(ErrorCode::Io, format!("local database error: {error}"));
    local.sqlite_code = error.sqlite_error().map(|error| error.extended_code);
    local
}

fn io_error(error: std::io::Error) -> LocalPoolError {
    LocalPoolError::io(error)
}

#[cfg(test)]
mod tests;

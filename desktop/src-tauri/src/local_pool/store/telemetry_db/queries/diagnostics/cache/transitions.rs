use super::{AttemptOutcome, Counts, Groups, UsageLog, is_discovery_step, quota_refusal};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use zenith_relay_core::scheduler::rotation::{CacheAffinityHealthFilter, CacheAffinityReason};
use zenith_relay_core::usage::SocketCacheBaseline;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewSessions {
    #[serde(flatten)]
    counts: Counts,
    affinity_reasons: BTreeMap<CacheAffinityReason, u64>,
    health_filters: BTreeMap<CacheAffinityHealthFilter, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warm_ranking: Option<WarmTotals>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct WarmTotals {
    observed_sends: u64,
    measured: u64,
    removed_by_failure: u64,
    removed_by_latency: u64,
    passed_with_margin: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    latency_overrides: Option<u64>,
    removed_by_load: u64,
    removed_by_resources: u64,
}

impl NewSessions {
    pub(super) fn observe(&mut self, row: &UsageLog) {
        self.counts.add(row, false);
        if let Some(affinity) = row.routing.as_ref().and_then(|r| r.cache_affinity.as_ref()) {
            *self.affinity_reasons.entry(affinity.reason).or_default() += 1;
            if affinity.reason == CacheAffinityReason::Health
                && let Some(filter) = affinity.health_filter
            {
                *self.health_filters.entry(filter).or_default() += 1;
            }
            if let Some(stats) = affinity.warm_ranking {
                let totals = self.warm_ranking.get_or_insert_default();
                totals.observed_sends += 1;
                totals.measured += u64::from(stats.measured);
                totals.removed_by_failure += u64::from(stats.removed_by_failure);
                totals.removed_by_latency += u64::from(stats.removed_by_latency);
                totals.passed_with_margin += u64::from(stats.passed_with_margin);
                if let Some(overrides) = stats.latency_overrides {
                    *totals.latency_overrides.get_or_insert_default() += u64::from(overrides);
                }
                totals.removed_by_load += u64::from(stats.removed_by_load);
                totals.removed_by_resources += u64::from(stats.removed_by_resources);
            }
        }
    }
}

/// A change since the last completed request and a previous attempt within
/// this request are independent observations. Neither proves socket eviction.
pub(super) fn predecessor(row: &UsageLog, previous: Option<&UsageLog>) -> &'static str {
    if row.attempt == 1 {
        return "first_attempt";
    }
    let Some(send) = previous.filter(|p| {
        p.request_id == row.request_id
            && p.attempt.checked_add(1) == Some(row.attempt)
            && p.routing.as_ref().and_then(|r| r.endpoint_kind.as_deref()) == Some("chatgpt_siwc")
    }) else {
        return "unobserved";
    };
    if quota_refusal(send)
        && send.routing.as_ref().and_then(|r| r.attempt_outcome)
            == Some(AttemptOutcome::RetrySelection)
    {
        "after_quota_refusal"
    } else if is_discovery_step(send) {
        "after_discovery"
    } else {
        "after_other"
    }
}

/// One bucket per comparable public delta: wire controls, omitted traces,
/// then parent cache band. The parent's counters are never current usage.
#[derive(Default, Serialize)]
pub(super) struct ContinuationPairs(Groups<Groups<Groups<PairCounts>>>);

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PairCounts {
    parent: Parent,
    current: Counts,
    prefix_mismatch: Groups<u64>,
}

#[derive(Clone, Default, Serialize)]
#[serde(into = "Value")]
struct Parent {
    input: u128,
    cached: u128,
}

impl From<Parent> for Value {
    fn from(parent: Parent) -> Self {
        json!({
            "inputTokens": u64::try_from(parent.input).ok(),
            "cachedInputTokens": u64::try_from(parent.cached).ok(),
            "cacheHitBps": super::cache_hit_bps(parent.cached, parent.input),
        })
    }
}

impl ContinuationPairs {
    pub(super) fn observe(
        &mut self,
        row: &UsageLog,
        parent: &SocketCacheBaseline,
        prior: Option<u32>,
        controls: &'static str,
        trend: &'static str,
    ) {
        // Older builds reported only the prior-input count, and only when
        // checking a non-exact prefix or removing the catalog.
        let markers = match (prior, parent.output_turn_omissions) {
            (Some(0), Some(0)) => "none",
            (Some(_), Some(0)) => "prior_only",
            (Some(0), Some(_)) => "output_only",
            (Some(_), Some(_)) => "both",
            (Some(0), None) => "no_prior_omissions_output_unknown",
            (Some(_), None) => "prior_omissions_output_unknown",
            (None, _) => "unobserved",
        };
        let input = u128::from(parent.previous_input_tokens);
        let cached = u128::from(parent.previous_cached_input_tokens);
        let band = if cached * 10 >= input * 9 {
            "at_least_90pct"
        } else {
            "below_90pct"
        };
        let pair = self
            .0
            .entry(controls)
            .or_default()
            .entry(markers)
            .or_default()
            .entry(band)
            .or_default();
        pair.parent.input += input;
        pair.parent.cached += cached;
        pair.current.add(row, false);
        *pair.prefix_mismatch.entry(trend).or_default() += 1;
    }
}

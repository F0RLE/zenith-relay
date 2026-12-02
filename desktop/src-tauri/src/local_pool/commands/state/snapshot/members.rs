use std::collections::BTreeMap;

use crate::local_pool::accounts::proxy::ProxyPool;
use crate::local_pool::error::LocalPoolError;
use crate::local_pool::runtime::account_quota_limit_references;
use crate::local_pool::state::{DesktopState, SnapshotInputs};
use crate::local_pool::store::telemetry_db::{TelemetryDb, UsageEquivalents};
use crate::local_pool::weekly_capacity::WeeklyCapacityInputs;
use zenith_relay_core::QUOTA_STALE_AFTER_MS;
use zenith_relay_core::pricing::{PricingCatalog, PricingContext};
use zenith_relay_core::protocol::{
    AccountSummary, QuotaWindowUsage, RuntimeMemberAvailability, SourceSummary,
    WeeklyCapacityCoverageSummary,
};
use zenith_relay_core::quota::LinkedAccountQuotaEvidence;

use super::super::super::{
    account_pricing_context, account_pricing_families, insert_source_pricing,
};
use super::summary::{LocalAccountSummaryContext, account_runtime_warning, local_account_summary};

pub(super) struct WeeklyCapacityProjection {
    usages: BTreeMap<String, QuotaWindowUsage>,
    coverage: BTreeMap<String, WeeklyCapacityCoverageSummary>,
}

pub(super) fn project_weekly_capacity(
    inputs: &SnapshotInputs,
    telemetry: &TelemetryDb,
    catalog: &PricingCatalog,
    now_ms: u64,
) -> Result<WeeklyCapacityProjection, LocalPoolError> {
    let capacity = WeeklyCapacityInputs::new(
        &inputs.accounts,
        &inputs.gateway.account_routes,
        &inputs.account_facts,
        &inputs.gateway.weekly_capacity_coverage,
        catalog,
        now_ms,
    );
    let usages =
        telemetry.weekly_value_projections(&capacity.observations().collect::<Vec<_>>())?;
    let coverage = capacity.into_coverage_by_account();
    Ok(WeeklyCapacityProjection { usages, coverage })
}

pub(super) fn project_sources_with_pricing(
    inputs: &SnapshotInputs,
    runtime_members: &RuntimeMemberAvailability<'_>,
    reference_catalog: &zenith_relay_core::model_metadata::ModelMetadataCatalog,
) -> (Vec<SourceSummary>, PricingContext) {
    let mut pricing = account_pricing_context(
        &inputs.gateway.model_price_overrides,
        account_pricing_families(&inputs.accounts),
    );
    let sources = inputs
        .sources
        .iter()
        .map(|source_record| {
            let observation = inputs.source_refresh.get(&source_record.id);
            let mut summary = SourceSummary::from_stored_source(
                source_record,
                inputs
                    .source_secret_available
                    .get(&source_record.id)
                    .copied()
                    .unwrap_or(false),
                (inputs.running && source_record.enabled)
                    .then(|| runtime_members.source_available(&source_record.id)),
                Default::default(),
                source_record.last_error.clone(),
                observation.map(|refresh_observation| refresh_observation.revision),
                Some(reference_catalog),
            );
            insert_source_pricing(
                &mut pricing,
                source_record,
                summary
                    .resolved_protocol_bindings
                    .as_deref()
                    .unwrap_or_default(),
            );
            summary.provider_stats = summary
                .secret_available
                .then(|| {
                    observation.and_then(|refresh_observation| refresh_observation.stats.clone())
                })
                .flatten();
            summary.refresh_state = observation
                .map(|refresh_observation| refresh_observation.state)
                .unwrap_or_default();
            summary
        })
        .collect();
    (sources, pricing)
}

pub(super) struct AccountProjectionContext<'a> {
    pub(super) state: &'a DesktopState,
    pub(super) inputs: &'a SnapshotInputs,
    pub(super) runtime_members: &'a RuntimeMemberAvailability<'a>,
    pub(super) equivalents: &'a UsageEquivalents,
    pub(super) weekly_capacity: &'a WeeklyCapacityProjection,
    pub(super) proxy_pool: &'a ProxyPool,
    pub(super) common_proxy_available: bool,
    pub(super) snapshot_at_ms: u64,
}

pub(super) fn project_account_summaries(
    context: AccountProjectionContext<'_>,
    warnings: &mut Vec<String>,
) -> Result<Vec<AccountSummary>, LocalPoolError> {
    let AccountProjectionContext {
        state,
        inputs,
        runtime_members,
        equivalents,
        weekly_capacity,
        proxy_pool,
        common_proxy_available,
        snapshot_at_ms,
    } = context;
    let linked_quota_limits = account_quota_limit_references(
        &inputs.gateway,
        &inputs.accounts,
        &inputs.account_facts,
        snapshot_at_ms,
    );
    let mut summaries = inputs
        .accounts
        .iter()
        .map(|account_record| {
            let account = &account_record.account;
            let credentials = inputs.account_facts.get(&account.id).copied().flatten();
            let runtime = runtime_members.account(&account.id);
            if inputs.running
                && account.enabled
                && account.in_pool
                && !account.draining
                && runtime.is_none()
            {
                warnings.push(account_runtime_warning(
                    account_record,
                    &inputs.gateway,
                    credentials,
                    common_proxy_available,
                ));
            }
            let mut summary = local_account_summary(
                account_record,
                LocalAccountSummaryContext {
                    settings: &inputs.gateway,
                    proxy_id: proxy_pool.proxy_id_for_account(&account.id),
                    credentials,
                    linked_quota_limit: linked_quota_limits.get(&account.id).and_then(|readers| {
                        LinkedAccountQuotaEvidence::preferred(
                            readers,
                            snapshot_at_ms,
                            QUOTA_STALE_AFTER_MS,
                        )
                    }),
                    common_proxy_available,
                    api_equivalent: equivalents
                        .accounts
                        .get(&account.id)
                        .copied()
                        .unwrap_or_default(),
                    quota_window_usage: weekly_capacity.usages.get(&account.id).cloned(),
                    now_ms: snapshot_at_ms,
                    refreshing: state.quota_refresh_in_flight(&account.id)?,
                    runtime_quota_wait: runtime.is_some_and(|status| status.quota_wait),
                    runtime_available: (inputs.running && account.in_pool)
                        .then_some(runtime.is_some_and(|status| status.operational)),
                },
            );
            summary.weekly_capacity_coverage = weekly_capacity.coverage.get(&account.id).cloned();
            summary.refresh_state = inputs
                .account_refresh
                .get(&account.id)
                .copied()
                .unwrap_or_default();
            Ok(summary)
        })
        .collect::<Result<Vec<_>, LocalPoolError>>()?;
    zenith_relay_core::protocol::project_account_economics(&mut summaries);
    Ok(summaries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::commands::pricing_context;
    use crate::local_pool::models::synthetic_responses_source;
    use zenith_relay_core::{ApiModelPriceOverride, WireApi, model_metadata::ModelMetadataCatalog};

    #[test]
    fn snapshot_and_usage_use_the_same_resolved_routes_for_cache_write_pricing() {
        let mut messages = synthetic_responses_source();
        messages.protocol_config.endpoint_hint = Some(WireApi::Messages);
        messages.detected_model_prices.insert(
            "MODEL-A".into(),
            ApiModelPriceOverride {
                input_micro_usd_per_million: 1_000_000,
                output_micro_usd_per_million: 2_000_000,
                cache_write_5m_micro_usd_per_million: Some(0),
                cache_write_micro_usd_per_million: Some(250_000),
                ..Default::default()
            },
        );
        let mut denied = messages.clone();
        denied.id = "denied".into();
        denied.protocol_config.capabilities = vec![
            serde_json::from_value(serde_json::json!({
                "modelId": "model-a", "upstreamWireApi": "messages", "status": "unsupported",
                "origin": "manual", "checkedAtMs": 1
            }))
            .unwrap(),
        ];
        let inputs = SnapshotInputs {
            sources: vec![messages, denied],
            running: false,
            store_lock_wait: Default::default(),
            weekly_capacity_revision: 1,
            gateway: Default::default(),
            accounts: Vec::new(),
            automations: Default::default(),
            warnings: Vec::new(),
            source_secret_available: BTreeMap::new(),
            source_refresh: BTreeMap::new(),
            account_refresh: BTreeMap::new(),
            account_facts: Default::default(),
        };
        let reference = ModelMetadataCatalog::empty();
        let (mut summaries, context) =
            project_sources_with_pricing(&inputs, &RuntimeMemberAvailability::new(&[]), &reference);
        assert_eq!(
            context,
            pricing_context(&BTreeMap::new(), &inputs.sources, [], &reference)
        );
        assert_eq!(
            summaries[1].resolved_protocol_bindings.as_deref(),
            Some(&[][..])
        );
        let catalog = PricingCatalog::empty();
        for (source, expected) in summaries.iter_mut().zip([Some(0), None]) {
            source.resolve_model_prices(&catalog, &context);
            let quote = source.resolved_model_prices["model-a"].quote.unwrap();
            assert_eq!(quote.cache_write_5m, expected);
            assert_eq!(quote.cache_write, Some(250_000));
        }
    }
}

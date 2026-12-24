use std::collections::BTreeMap;

use crate::local_pool::accounts::proxy::ProxyPool;
use crate::local_pool::error::LocalPoolError;
use crate::local_pool::runtime::account_quota_limit_references;
use crate::local_pool::state::{DesktopState, SnapshotInputs};
use crate::local_pool::store::telemetry_db::{TelemetryDb, UsageEquivalents};
use crate::local_pool::weekly_capacity::WeeklyCapacityInputs;
use zenith_relay_core::pricing::{PricingCatalog, PricingContext};
use zenith_relay_core::protocol::{
    AccountSummary, QuotaWindowUsage, RuntimeMemberIndex, SourceSummary,
    WeeklyCapacityCoverageSummary,
};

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
    runtime_members: &RuntimeMemberIndex<'_>,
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
            let issue = source_record.effective_catalog_issue();
            let mut summary = SourceSummary::from_stored_source(
                source_record,
                inputs
                    .source_secret_available
                    .get(&source_record.id)
                    .copied()
                    .unwrap_or(false),
                (inputs.host.runtime.is_some() && source_record.enabled)
                    .then(|| runtime_members.source_available(&source_record.id)),
                Default::default(),
                // The stored last_error also mirrors a failed catalog binding.
                // Keep that diagnostic, but don't promote it to the whole source.
                match &issue {
                    Some(issue) if issue.partial => None,
                    Some(issue) => Some(issue.code.clone()),
                    None => source_record.last_error.clone(),
                },
                observation.map(|refresh_observation| refresh_observation.revision),
                Some(reference_catalog),
            );
            summary.catalog_issue = issue;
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
    pub(super) runtime_members: &'a RuntimeMemberIndex<'a>,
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
    let authority = state.token_authority();
    let mut summaries = inputs
        .accounts
        .iter()
        .map(|account_record| {
            let account = &account_record.account;
            let credentials = inputs.account_facts.get(&account.id).copied().flatten();
            let runtime = runtime_members.account(&account.id);
            if inputs.host.runtime.is_some()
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
                    quota_readers: linked_quota_limits
                        .get(&account.id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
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
                    runtime_available: (inputs.host.runtime.is_some() && account.in_pool)
                        .then_some(runtime.is_some_and(|status| status.operational)),
                },
            );
            if let Some(diagnostics) = &mut summary.credential_diagnostics
                && !account.auth_state.requires_fresh_login()
                && authority.renewing_generation(&account.id) == Some(account.token_generation)
            {
                diagnostics.status = zenith_relay_core::protocol::CredentialStatus::Pending;
            }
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
    use crate::local_pool::models::{ProviderSourceRecord, synthetic_responses_source};
    use zenith_relay_core::protocol::pool_model_projection_with_pricing;
    use zenith_relay_core::{ApiModelPriceOverride, WireApi, model_metadata::ModelMetadataCatalog};

    fn snapshot_inputs(sources: Vec<ProviderSourceRecord>) -> SnapshotInputs {
        SnapshotInputs {
            sources,
            host: crate::local_pool::host::GatewaySnapshot {
                lifecycle: zenith_relay_core::protocol::GatewayLifecycle::Stopped,
                runtime: None,
            },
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
        }
    }

    #[test]
    fn partial_catalog_diagnostics_never_become_whole_source_payment_errors() {
        let mut source = synthetic_responses_source();
        source.last_error = Some("upstream_insufficient_balance".into());
        source.catalog_issue = Some(zenith_relay_core::SourceCatalogIssue {
            code: source.last_error.clone().unwrap(),
            status: Some(429),
            protocol: Some(WireApi::Messages),
            partial: true,
        });
        let mut full = source.clone();
        full.id = "full".into();
        full.catalog_issue.as_mut().unwrap().partial = false;
        let mut blocked = source.clone();
        blocked.id = "blocked".into();
        blocked.last_error = Some(zenith_relay_core::error_codes::SOURCE_RUNTIME_INVALID.into());
        let mut inputs = snapshot_inputs(vec![source, full, blocked]);
        inputs
            .source_secret_available
            .insert(inputs.sources[0].id.clone(), true);
        let (summaries, _) = project_sources_with_pricing(
            &inputs,
            &RuntimeMemberIndex::new(&[], 0),
            &ModelMetadataCatalog::empty(),
        );
        assert_eq!(summaries[0].catalog_issue, inputs.sources[0].catalog_issue);
        assert!(summaries[0].last_error_code.is_none());
        assert_eq!(
            summaries[0].operational_status,
            zenith_relay_core::protocol::OperationalStatus::Rotation
        );
        assert_eq!(summaries[1].last_error_code, inputs.sources[1].last_error);
        assert!(summaries[2].catalog_issue.is_none());
        assert_eq!(summaries[2].last_error_code, inputs.sources[2].last_error);
    }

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
        let inputs = snapshot_inputs(vec![messages, denied]);
        let reference = ModelMetadataCatalog::empty();
        let (mut summaries, context) =
            project_sources_with_pricing(&inputs, &RuntimeMemberIndex::new(&[], 0), &reference);
        assert_eq!(
            context,
            pricing_context(&BTreeMap::new(), &inputs.sources, [], &reference)
        );
        assert_eq!(
            summaries[1].resolved_protocol_bindings.as_deref(),
            Some(&[][..])
        );
        let catalog = PricingCatalog::empty();
        let projection =
            pool_model_projection_with_pricing(&mut summaries, &[], &[], &catalog, &context);
        assert_eq!(projection.models.len(), 1);
        assert_eq!(
            projection.models[0].cache_write_5m_micro_usd_per_million,
            Some(0)
        );
        for (source, expected) in summaries.iter().zip([Some(0), None]) {
            let quote = source.resolved_model_prices["model-a"].quote.unwrap();
            assert_eq!(quote.cache_write_5m, expected);
            assert_eq!(quote.cache_write, Some(250_000));
        }
    }
}

use crate::local_pool::{
    accounts::proxy::{ProxyPool, common_proxy_summary},
    error::CommandError,
    state::{DesktopState, SnapshotInputs},
};
use crate::platform;
use zenith_relay_core::protocol::{
    DesktopCapabilities, GatewaySummary, ModelDisplayProjection, PoolModelConfigurationInput,
    PoolModelProjection, RuntimeMemberIndex, RuntimeStateSnapshot,
    apply_pool_model_configuration_with_context, pool_candidate_count,
    pool_model_projection_with_pricing,
};
use zenith_relay_core::{PricingMetadata, unix_time_ms};

mod members;
#[cfg(test)]
mod performance_tests;
mod summary;
mod timing;
mod worker;
use members::{
    AccountProjectionContext, project_account_summaries, project_sources_with_pricing,
    project_weekly_capacity,
};

/// Build the prepared runtime projection shared by the UI and integration
/// generators such as OpenCode.
pub(crate) async fn build_local_runtime_state(
    state: &DesktopState,
) -> Result<RuntimeStateSnapshot, CommandError> {
    build_runtime_state(state, false).await
}

pub(crate) async fn build_streaming_client_state(
    state: &DesktopState,
) -> Result<RuntimeStateSnapshot, CommandError> {
    build_runtime_state(state, true).await
}

async fn build_runtime_state(
    state: &DesktopState,
    streaming: bool,
) -> Result<RuntimeStateSnapshot, CommandError> {
    let collect_timings = crate::diagnostics::is_debug_enabled();
    #[cfg(test)]
    let collect_timings =
        collect_timings || std::env::var_os("RELAY_MEASURE_SNAPSHOT_STAGES").is_some();
    let mut timing = timing::SnapshotTiming::new(collect_timings);
    // Bound preparation per state before reading inputs. Waiting callers must
    // project fresh inputs, not queue stale inventories or blocking workers.
    let permit = state.runtime_snapshot_permit().await?;
    timing.mark("worker_queue");
    let state = state.clone();
    worker::run(permit, move || {
        timing.mark("worker_dispatch");
        // Store/credential mutex waits belong to the same bounded worker as
        // projection, not the async command executor.
        let inputs = tauri::async_runtime::block_on(
            state.snapshot_inputs_with_stages(timing.input_stages()),
        )?;
        timing.mark("inputs");
        timing.record_store_lock_wait(inputs.store_lock_wait);
        project_local_runtime_state(&state, inputs, timing, streaming)
    })
    .await
}

fn project_local_runtime_state(
    state: &DesktopState,
    mut inputs: SnapshotInputs,
    mut timing: timing::SnapshotTiming,
    streaming: bool,
) -> Result<RuntimeStateSnapshot, CommandError> {
    let runtime = inputs.host.runtime.as_deref();
    let (routing_order, queued) = super::rotation_activity(runtime);
    let snapshot_at_ms = unix_time_ms();
    let runtime_members = RuntimeMemberIndex::new(&routing_order, snapshot_at_ms);
    timing.mark("routing");
    let catalog = state.pricing_catalog();
    let model_metadata = state.model_metadata_catalog();
    let (mut source_summaries, pricing) =
        project_sources_with_pricing(&inputs, &runtime_members, &model_metadata);
    timing.mark("source_summaries");
    let equivalents = state
        .telemetry
        .api_equivalents_with_pricing(&catalog, &pricing)?;
    timing.mark("usage_totals");
    let weekly_capacity =
        project_weekly_capacity(&inputs, &state.telemetry, &catalog, snapshot_at_ms)?;
    timing.mark("quota_windows");
    // The pool stores the stable proxy identity separately from account credentials.
    // Use it only for UI provenance; request dispatch still resolves the effective URL.
    let proxy_pool = ProxyPool::load().unwrap_or_default();
    let (common_proxy_available, common_proxy_id) =
        common_proxy_summary(&inputs.gateway, &proxy_pool);
    for source in &mut source_summaries {
        source.api_equivalent = equivalents
            .sources
            .get(&source.id)
            .copied()
            .unwrap_or_default();
    }
    timing.mark("member_context");
    let mut warnings = std::mem::take(&mut inputs.warnings);
    let mut account_summaries = project_account_summaries(
        AccountProjectionContext {
            state,
            inputs: &inputs,
            runtime_members: &runtime_members,
            equivalents: &equivalents,
            weekly_capacity: &weekly_capacity,
            proxy_pool: &proxy_pool,
            common_proxy_available,
            snapshot_at_ms,
        },
        &mut warnings,
    )?;
    timing.mark("account_summaries");
    let PoolModelProjection {
        mut models,
        pricing_source,
    } = pool_model_projection_with_pricing(
        &mut source_summaries,
        &account_summaries,
        &inputs.gateway.hidden_models,
        &catalog,
        &pricing,
    );
    timing.mark("model_prices");
    let mut display_projection = ModelDisplayProjection::new(&model_metadata);
    display_projection.apply_metadata(&mut models);
    apply_pool_model_configuration_with_context(
        &mut models,
        PoolModelConfigurationInput {
            sources: &source_summaries,
            accounts: &account_summaries,
            model_price_overrides: &inputs.gateway.model_price_overrides,
            model_reasoning_allowed_levels: &inputs.gateway.model_reasoning_allowed_levels,
            model_context_policies: &inputs.gateway.model_context_policies,
            profiles: Some((&inputs.gateway.model_profiles, &model_metadata)),
            model_service_tier_overrides: &inputs.gateway.model_service_tier_overrides,
            runtime,
            streaming_only: streaming,
        },
    );
    timing.mark("model_configuration");
    display_projection.apply_model_order(&mut models, &inputs.gateway.model_display_order);
    timing.mark("display_order");
    display_projection.apply_member_order(
        &mut source_summaries,
        &mut account_summaries,
        &inputs.gateway.model_display_order,
    );
    let visible_model_ids = models
        .iter()
        .filter(|model| model.enabled && !model.protocol_routes.is_empty())
        .map(|model| model.id.clone())
        .collect();
    let candidate_count = pool_candidate_count(&source_summaries, &account_summaries);
    let base_url = inputs.gateway.client_base_url();
    let pricing_metadata = PricingMetadata::for_catalog_with_status(
        &catalog,
        state.pricing_status(),
        pricing_source,
        equivalents
            .accounts
            .values()
            .chain(equivalents.sources.values())
            .map(|equivalent_usage| equivalent_usage.unpriced_tokens)
            .sum(),
    );
    let pool_routing = inputs
        .gateway
        .pool_routing_for(&inputs.sources, &inputs.accounts);
    let projection = zenith_relay_core::protocol::PoolRotationProjection::new(
        &pool_routing,
        &source_summaries,
        &account_summaries,
    );
    let mut pool_rotation = projection.view(&runtime_members);
    pool_rotation.queued_requests = queued;
    {
        let mut cached = state.pool_rotation_projection.lock().map_err(|_| {
            crate::local_pool::error::LocalPoolError::invalid_state(
                "pool rotation projection lock poisoned",
            )
        })?;
        pool_rotation.inventory_revision = cached.as_ref().map_or(1, |(revision, previous)| {
            if previous == &projection {
                *revision
            } else {
                revision.saturating_add(1)
            }
        });
        *cached = Some((pool_rotation.inventory_revision, projection));
    }
    let response = RuntimeStateSnapshot {
        schema_version: crate::local_pool::models::CURRENT_SCHEMA_VERSION,
        weekly_capacity_revision: inputs.weekly_capacity_revision,
        gateway: GatewaySummary {
            tool_policy: inputs.gateway.tool_policy.clone(),
            pool_routing: Some(pool_routing),
            pool_rotation,
            running: runtime.is_some(),
            lifecycle: Some(inputs.host.lifecycle),
            base_url,
            candidate_count,
            visible_model_ids,
            max_retry_candidates: inputs.gateway.max_retry_candidates,
            default_service_tier: inputs.gateway.default_service_tier,
            models,
            model_catalog: display_projection.member_catalog(
                &source_summaries,
                &account_summaries,
                &inputs.gateway.model_display_order,
            ),
            account_sale_discounts: inputs.gateway.account_sale_discounts.clone(),
            common_proxy_configured: inputs.gateway.common_proxy_configured,
            common_proxy_available,
            common_proxy_id,
            account_proxy_required: inputs.gateway.account_proxy_required,
            quota_request_timeout_seconds: inputs.gateway.quota_request_timeout_seconds,
            request_policy: inputs.gateway.request_policy,
            chatgpt_retry_until_available: inputs.gateway.chatgpt_retry_until_available,
            codex_text_models_enabled: inputs.gateway.codex_text_models_enabled,
            routing_order,
        },
        platform: platform::platform_name().to_string(),
        capabilities: DesktopCapabilities::current(),
        sources: source_summaries,
        accounts: account_summaries,
        automations: inputs.automations.tasks,
        wake_history: inputs.automations.state.history().iter().cloned().collect(),
        warnings,
        pricing: pricing_metadata,
    };
    timing.mark("catalog_projection");
    timing.finish(state);
    Ok(response)
}

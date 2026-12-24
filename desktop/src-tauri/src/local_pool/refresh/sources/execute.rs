use super::{DesktopState, RefreshRead, RefreshReadResult, SourceCatalogRefresh};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    runtime::{fence_runtime_candidates, queue_active_client_catalog_refresh, restart_or_rollback},
    source_connection,
    store::SourceRefreshFence,
};
use zenith_relay_core::{
    ProviderSource,
    scheduler::refresh::{RefreshKind, SourceStatsObservation, provider_quota_verification_delay},
    source_catalog_changed,
};

pub(super) async fn execute(
    state: &DesktopState,
    fence: &SourceRefreshFence,
    kind: RefreshKind,
    manual: bool,
) -> RefreshReadResult {
    let (before, provider_source) = {
        let _mutation = state.setup_guard().await;
        let store = state.store()?;
        let before = store.source_at_refresh_fence(fence)?;
        if !manual && !super::can_refresh_automatically(state, before, kind) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source monitoring changed",
            ));
        }
        let before = before.clone();
        drop(store);
        let provider_source = source_connection::load_for_probe(state, &before)?;
        (before, provider_source)
    };
    update_activity(state, fence).await?;
    let lock_after_read = async |retry_after_ms| -> Result<_> {
        if let Some(delay) = retry_after_ms {
            state
                .refresh
                .respect_retry_after(&fence.identity(), kind, delay);
        }
        let mutation = state.setup_guard().await;
        validate(state, fence, &provider_source)?;
        update_activity(state, fence).await?;
        Ok(mutation)
    };
    match kind {
        RefreshKind::Models => {
            let source_read = zenith_relay_core::read_source_models_with_scope(
                &provider_source,
                &before.protocol_bindings,
                &before.protocol_config,
                source_http_scope(state, fence),
            )
            .await;
            let _mutation = lock_after_read(source_read.retry_after_ms).await?;
            // Discovery may replace endpoint/protocol/model evidence. A
            // pending lease on the old executor must not dispatch while the
            // durable observation is being applied and its runtime replaced.
            let _dispatch_fences = if source_read.read_value.is_ok() {
                let runtime = state.gateway.runtime().await;
                fence_runtime_candidates(
                    runtime.as_deref(),
                    &[],
                    std::slice::from_ref(&fence.source_id),
                )
            } else {
                Vec::new()
            };
            let applied = state
                .store()?
                .apply_source_refresh(fence, |source_record| match source_read.read_value {
                    Ok(discovery) => source_record
                        .apply_discovered_catalog(&discovery)
                        .map_err(LocalPoolError::invalid_state),
                    Err(error) => Ok(source_record.record_catalog_failure(&error)),
                })?;
            if applied.previous_source.base_url != applied.source.base_url {
                state
                    .refresh
                    .remove_kind(&fence.identity(), RefreshKind::Balance);
                state.store()?.notify_refresh_changed();
            }
            let changed = source_catalog_changed(&applied.previous_source, &applied.source);
            if changed {
                restart_or_rollback(state, || {
                    state.store()?.rollback_source_refresh(&applied).map(|_| ())
                })
                .await?;
            }
            drop(_dispatch_fences);
            if changed || manual {
                queue_active_client_catalog_refresh(state);
            }
            Ok(RefreshRead::SourceModels(SourceCatalogRefresh::new(
                &applied.previous_source.models,
                &applied.source,
                applied.refresh_result,
            )))
        }
        RefreshKind::Balance => {
            let subscription = before.key_access.filter(|a| a.connector.subscription());
            let scope = source_http_scope(state, fence);
            let read_started_ms = super::super::current_time_ms();
            let stats_read = match subscription {
                Some(access) => {
                    zenith_relay_core::read_subscription_stats(access, &provider_source, scope)
                        .await
                }
                None => {
                    zenith_relay_core::read_source_provider_stats_with_scope_and_proxy(
                        &provider_source.base_url,
                        &provider_source.api_key,
                        provider_source.proxy_url.as_deref(),
                        scope,
                    )
                    .await
                }
            };
            let _mutation = lock_after_read(stats_read.retry_after_ms).await?;
            if let Some(access) = subscription
                && stats_read.read_value.is_err()
                && let Some(runtime) = state.gateway.runtime().await
            {
                runtime.invalidate_provider_quota(&before.id, access.connector, read_started_ms);
            }
            let provider_stats = stats_read
                .read_value
                .map_err(|message| LocalPoolError::new(ErrorCode::GatewayUnavailable, message))?;
            let cached = state.refresh.cached(&fence.identity(), kind);
            let previous_source_stats = cached.as_ref().and_then(|read| match read.as_ref() {
                Ok(RefreshRead::SourceStats(observation)) => {
                    observation.current(&provider_source.base_url)
                }
                _ => None,
            });
            let now = super::super::current_time_ms();
            let saved = if subscription.is_some() && previous_source_stats.is_none() {
                state.store()?.saved_plan_blocks(fence, now).map(|quota| {
                    let mut stats = zenith_relay_core::SourceProviderStats::empty(
                        provider_stats.provider,
                        zenith_relay_core::SourceStatsStatus::Available,
                    );
                    stats.balance_kind = zenith_relay_core::SourceBalanceKind::Subscription;
                    stats.as_of_ms = Some(quota.observed_at_ms);
                    stats.quota_windows = quota.windows;
                    stats.stale = true;
                    stats
                })
            } else {
                None
            };
            let stats = provider_stats.observed(previous_source_stats.or(saved.as_ref()), now);
            if let Some(access) = subscription
                && !stats.stale
                && let Some(quota) = stats.subscription_quota()
            {
                let saved = state.store()?.save_plan_blocks(fence, &quota);
                if let Some(delay) = provider_quota_verification_delay(&before.id, &quota, now) {
                    state.refresh.schedule_after(&fence.identity(), kind, delay);
                }
                if let Some(runtime) = state.gateway.runtime().await {
                    if saved.is_err() {
                        // The denial still applies, but no positive balance or
                        // permission to pay may escape a failed checkpoint.
                        runtime.reject_provider_quota_checkpoint(
                            &before.id,
                            access.connector,
                            quota,
                        );
                    } else {
                        runtime.update_provider_quota(&before.id, access.connector, quota);
                    }
                }
                saved?;
            } else if let Some(access) = subscription
                && let Some(runtime) = state.gateway.runtime().await
            {
                runtime.invalidate_provider_quota(&before.id, access.connector, read_started_ms);
            }
            Ok(RefreshRead::SourceStats(SourceStatsObservation::new(
                provider_source.base_url,
                stats,
            )))
        }
        _ => Err(LocalPoolError::invalid_state(
            "unsupported source refresh kind",
        )),
    }
}

fn source_http_scope(
    state: &DesktopState,
    fence: &SourceRefreshFence,
) -> zenith_relay_core::scheduler::refresh::http::ManagementHttpScope {
    let desktop_state = state.clone();
    let refresh_fence = fence.clone();
    zenith_relay_core::scheduler::refresh::http::ManagementHttpScope::checked(move || {
        desktop_state.store().is_ok_and(|store| {
            store
                .source_at_refresh_fence(&refresh_fence)
                .is_ok_and(|source| {
                    source
                        .key_access
                        .and_then(|a| a.grant_expires_at_ms)
                        .is_none_or(|at| at > zenith_relay_core::unix_time_ms())
                })
        })
    })
}

async fn update_activity(state: &DesktopState, fence: &SourceRefreshFence) -> Result<()> {
    let activity = super::super::active_members(state).await;
    let store = state.store()?;
    let source_record = store.source_at_refresh_fence(fence)?;
    state.refresh.set_active(
        &fence.identity(),
        super::is_active(source_record, &activity),
    );
    Ok(())
}
fn validate(
    state: &DesktopState,
    fence: &SourceRefreshFence,
    checked: &ProviderSource,
) -> Result<()> {
    let store = state.store()?;
    let stored_source = store.source_at_refresh_endpoint(fence, &checked.base_url)?;
    if source_connection::stored_key(stored_source)?.as_deref() != Some(checked.api_key.as_str()) {
        return Err(SourceRefreshFence::conflict());
    }
    Ok(())
}

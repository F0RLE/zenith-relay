use super::{
    DesktopState, RefreshRead, RefreshReadResult, SourceCatalogRefreshStatus, SourceModelRefresh,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    runtime::{
        core_error, fence_runtime_candidates, queue_active_client_catalog_refresh,
        restart_or_rollback,
    },
    source_connection,
    store::{SourceRefreshFence, secret_store},
};
use zenith_relay_core::{
    ProviderSource,
    scheduler::refresh::{RefreshKind, SourceStatsObservation},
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
                .apply_source_refresh(fence, |source_record| {
                    let (status, failure) = match source_read.read_value {
                        Ok(discovery) => {
                            discovery.apply_catalog(
                                &mut source_record.base_url,
                                &mut source_record.models,
                                &mut source_record.protocol_bindings,
                                &mut source_record.protocol_config,
                                &mut source_record.detected_model_prices,
                            );
                            let failure = discovery.failure_summary();
                            let status = if failure.is_some() {
                                SourceCatalogRefreshStatus::Partial
                            } else {
                                SourceCatalogRefreshStatus::Complete
                            };
                            source_record.normalize();
                            source_record
                                .validate_protocol_bindings()
                                .map_err(LocalPoolError::invalid_state)?;
                            (status, failure)
                        }
                        Err(error) => (
                            SourceCatalogRefreshStatus::Failed,
                            Some(core_error(error).message),
                        ),
                    };
                    source_record.last_test_status =
                        Some(if failure.is_some() { "error" } else { "ok" }.into());
                    source_record.last_error = failure;
                    source_record.last_test_at = Some(chrono::Utc::now().to_rfc3339());
                    Ok(status)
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
            Ok(RefreshRead::SourceModels(Box::new(
                SourceModelRefresh::new(
                    &applied.previous_source.models,
                    applied.source,
                    applied.refresh_result,
                ),
            )))
        }
        RefreshKind::Balance => {
            let stats_read = zenith_relay_core::read_source_provider_stats_with_scope_and_proxy(
                &provider_source.base_url,
                &provider_source.api_key,
                provider_source.proxy_url.as_deref(),
                source_http_scope(state, fence),
            )
            .await;
            let _mutation = lock_after_read(stats_read.retry_after_ms).await?;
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
            Ok(RefreshRead::SourceStats(SourceStatsObservation::new(
                provider_source.base_url,
                provider_stats.observed(previous_source_stats, super::super::current_time_ms()),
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
        desktop_state
            .store()
            .is_ok_and(|store| store.ensure_source_refresh_current(&refresh_fence).is_ok())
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
    let stored_source = store.source_at_refresh_fence(fence)?;
    if stored_source.base_url != checked.base_url
        || secret_store::load(&stored_source.secret_ref)?.as_deref()
            != Some(checked.api_key.as_str())
    {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "source changed during refresh",
        ));
    }
    Ok(())
}

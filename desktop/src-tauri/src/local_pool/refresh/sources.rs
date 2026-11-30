//! API-source model/balance jobs share account traffic limits and lifecycle.
mod execute;

#[cfg(test)]
mod tests;

use super::{DesktopState, RefreshRead, RefreshReadResult, wait_error};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
    store::{LocalPoolStore, SourceRefreshFence},
};
use std::{collections::BTreeSet, sync::atomic::Ordering};
use zenith_relay_core::{
    SourceProviderStats,
    scheduler::{
        refresh::{
            RefreshIdentity, RefreshKind, RefreshOutcome, SourceStatsObservation,
            service::{RefreshRegistration, RefreshResult},
            source_stats_outcome,
        },
        source_member_key,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCatalogRefreshStatus {
    Complete,
    Partial,
    Failed,
    Manual,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCatalogRefresh {
    pub source_id: String,
    pub status: SourceCatalogRefreshStatus,
    pub added_models: usize,
    pub removed_models: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct SourceModelRefresh {
    pub source: ProviderSourceRecord,
    pub summary: SourceCatalogRefresh,
}

impl SourceModelRefresh {
    fn new(
        previous: &[String],
        source: ProviderSourceRecord,
        status: SourceCatalogRefreshStatus,
    ) -> Self {
        let (added_models, removed_models) = if previous == source.models.as_slice() {
            (0, 0)
        } else {
            let before: BTreeSet<_> = previous
                .iter()
                .map(|model| zenith_relay_core::model_id_key(model))
                .collect();
            let after: BTreeSet<_> = source
                .models
                .iter()
                .map(|model| zenith_relay_core::model_id_key(model))
                .collect();
            (
                after.difference(&before).count(),
                before.difference(&after).count(),
            )
        };
        Self {
            summary: SourceCatalogRefresh {
                source_id: source.id.clone(),
                status,
                added_models,
                removed_models,
            },
            source,
        }
    }
}

pub(super) fn reconcile(
    state: &DesktopState,
    store: &LocalPoolStore,
    activity: &BTreeSet<String>,
    active_refresh_ids: &mut BTreeSet<RefreshIdentity>,
) -> Result<()> {
    for source in store.sources() {
        let fence = store.source_refresh_fence(&source.id)?;
        active_refresh_ids.insert(fence.identity());
        for kind in [RefreshKind::Models, RefreshKind::Balance] {
            register(state, source, fence.clone(), kind, true, activity)?;
        }
    }
    Ok(())
}

fn register(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    fence: SourceRefreshFence,
    kind: RefreshKind,
    due_now: bool,
    activity: &BTreeSet<String>,
) -> Result<()> {
    let active = is_active(source, activity);
    let origin = url::Url::parse(source.base_url.trim())
        .map_err(|_| LocalPoolError::invalid_state("invalid source address"))?
        .origin()
        .ascii_serialization();
    let automatic = state.refresh_started.load(Ordering::Acquire)
        && can_refresh_automatically(state, source, kind);
    state.register_refresh_job(
        RefreshRegistration {
            identity: fence.identity(),
            kind,
            origin,
            active,
            automatic,
            due_now,
        },
        move |state, job| async move {
            let refresh_read = execute::execute(&state, &fence, job.kind, job.manual).await;
            let outcome = match &refresh_read {
                Ok(RefreshRead::SourceModels(source))
                    if source.summary.status == SourceCatalogRefreshStatus::Complete =>
                {
                    RefreshOutcome::Success
                }
                Ok(RefreshRead::SourceStats(source_stats)) => {
                    source_stats_outcome(&source_stats.stats, state.refresh.now_ms())
                }
                _ => RefreshOutcome::retry_after(state.refresh.now_ms(), None),
            };
            RefreshResult {
                refresh_value: refresh_read,
                outcome,
            }
        },
    )
}

fn can_refresh_automatically(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    kind: RefreshKind,
) -> bool {
    source.enabled
        && state.background_session_active()
        && (kind != RefreshKind::Models || !source.has_manual_catalog())
}

fn is_active(source: &ProviderSourceRecord, activity: &BTreeSet<String>) -> bool {
    source
        .last_used_at
        .as_deref()
        .and_then(zenith_relay_core::unix_time_ms_from_rfc3339)
        .is_some_and(|at| super::recently_used(Some(at)))
        || activity.contains(&source_member_key(&source.id))
}

async fn scope(
    state: &DesktopState,
    id: &str,
    kind: RefreshKind,
) -> Result<(SourceRefreshFence, String)> {
    let _mutation = state.setup_guard().await;
    let activity = super::active_members(state).await;
    let store = state.store()?;
    let (source, fence) = store.source_refresh_scope(id)?;
    register(state, source, fence.clone(), kind, false, &activity)?;
    Ok((fence, source.base_url.clone()))
}

pub(crate) async fn request_models(
    state: &DesktopState,
    id: &str,
    replace_manual: bool,
) -> Result<ProviderSourceRecord> {
    request_model_refresh(state, id, replace_manual)
        .await
        .map(|refresh| refresh.source)
}

pub(crate) async fn request_model_refresh(
    state: &DesktopState,
    id: &str,
    replace_manual: bool,
) -> Result<SourceModelRefresh> {
    let fence = {
        let _mutation = state.setup_guard().await;
        let activity = super::active_members(state).await;
        let store = state.store()?;
        let (source, fence) = store.source_refresh_scope(id)?;
        if !replace_manual && source.has_manual_catalog() {
            return Ok(SourceModelRefresh::new(
                &source.models,
                source.clone(),
                SourceCatalogRefreshStatus::Manual,
            ));
        }
        register(
            state,
            source,
            fence.clone(),
            RefreshKind::Models,
            false,
            &activity,
        )?;
        fence
    };
    let models_refresh_result = state
        .refresh
        .request(&fence.identity(), RefreshKind::Models)
        .await
        .map_err(wait_error)?;
    let _mutation = state.setup_guard().await;
    state.store()?.ensure_source_refresh_current(&fence)?;
    match models_refresh_result.as_ref().clone()? {
        RefreshRead::SourceModels(source) => Ok(*source),
        _ => Err(LocalPoolError::invalid_state(
            "unexpected source models result",
        )),
    }
}

pub(crate) async fn request_stats(
    state: &DesktopState,
    id: &str,
    force: bool,
) -> Result<SourceProviderStats> {
    let (fence, base_url) = scope(state, id, RefreshKind::Balance).await?;
    let identity = fence.identity();
    if !force {
        let _mutation = state.setup_guard().await;
        ensure_stats_current(state, &fence, &base_url)?;
        if let Some(stats) = cached_stats(state, &identity, &base_url) {
            return Ok(stats);
        }
    }
    let stats_refresh_result = state
        .refresh
        .request(&identity, RefreshKind::Balance)
        .await
        .map_err(wait_error)?;
    let _mutation = state.setup_guard().await;
    ensure_stats_current(state, &fence, &base_url)?;
    match stats_refresh_result.as_ref().clone()? {
        RefreshRead::SourceStats(observation) => {
            observation.current(&base_url).cloned().ok_or_else(|| {
                LocalPoolError::new(ErrorCode::Conflict, "source changed during refresh")
            })
        }
        _ => Err(LocalPoolError::invalid_state(
            "unexpected source stats result",
        )),
    }
}

/// Read-only snapshot projection: never schedules provider HTTP.
pub(crate) fn cached_stats(
    state: &DesktopState,
    identity: &RefreshIdentity,
    base_url: &str,
) -> Option<SourceProviderStats> {
    SourceStatsObservation::read_cached(
        state
            .refresh
            .cached_observation(identity, RefreshKind::Balance),
        base_url,
    )
}

fn ensure_stats_current(
    state: &DesktopState,
    fence: &SourceRefreshFence,
    base_url: &str,
) -> Result<()> {
    let store = state.store()?;
    if store.source_at_refresh_fence(fence)?.base_url != base_url {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "source changed during refresh",
        ));
    }
    Ok(())
}

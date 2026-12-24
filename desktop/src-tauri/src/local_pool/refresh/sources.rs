//! API-source model/balance jobs share account traffic limits and lifecycle.
mod authorization;
mod execute;
pub(in crate::local_pool) use authorization::reject_muse;

#[cfg(test)]
mod tests;

use super::{DesktopState, RefreshRead, RefreshReadResult, wait_error};
use crate::local_pool::{
    error::{LocalPoolError, Result},
    models::{ProviderSourceRecord, SourceCatalogStatus},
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

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCatalogRefresh {
    pub source_id: String,
    pub status: SourceCatalogStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_issue: Option<zenith_relay_core::SourceCatalogIssue>,
    pub added_models: usize,
    pub removed_models: usize,
}

impl SourceCatalogRefresh {
    fn new(
        previous: &[String],
        source: &ProviderSourceRecord,
        status: SourceCatalogStatus,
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
            source_id: source.id.clone(),
            status,
            catalog_issue: source.effective_catalog_issue(),
            added_models,
            removed_models,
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
        if !crate::local_pool::source_connection::grant_enabled(source) {
            continue;
        }
        let fence = store.source_refresh_fence(&source.id)?;
        active_refresh_ids.insert(fence.identity());
        authorization::register(state, source, &fence)?;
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
        None,
        move |state, job| async move {
            let refresh_read = execute::execute(&state, &fence, job.kind, job.manual).await;
            let outcome = match &refresh_read {
                Ok(RefreshRead::SourceModels(summary))
                    if summary.status == SourceCatalogStatus::Complete =>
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
    use zenith_relay_core::providers::keys::KeyConnector;
    if !crate::local_pool::source_connection::grant_enabled(source)
        || (kind != RefreshKind::Auth && authorization::waiting_for_key(source))
    {
        return false;
    }
    if let Some(access) = source.key_access
        && let KeyConnector::Partner(_) = access.connector
        && kind == RefreshKind::Balance
        && access.connector.plan_counter().is_none()
    {
        return false;
    }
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

#[derive(Clone, Copy)]
enum SourceRequest {
    Catalog { replace_manual: bool },
    Balance { force: bool },
}

pub(crate) async fn request_model_refresh(
    state: &DesktopState,
    id: &str,
    replace_manual: bool,
) -> Result<SourceCatalogRefresh> {
    authorization::prepare_catalog(state, id).await?;
    match request_source(state, id, SourceRequest::Catalog { replace_manual }).await? {
        RefreshRead::SourceModels(summary) => Ok(summary),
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
    match request_source(state, id, SourceRequest::Balance { force }).await? {
        RefreshRead::SourceStats(observation) => Ok(observation.stats),
        _ => Err(LocalPoolError::invalid_state(
            "unexpected source stats result",
        )),
    }
}

async fn request_source(
    state: &DesktopState,
    id: &str,
    request: SourceRequest,
) -> RefreshReadResult {
    let kind = match request {
        SourceRequest::Catalog { .. } => RefreshKind::Models,
        SourceRequest::Balance { .. } => RefreshKind::Balance,
    };
    let (fence, balance_endpoint) = {
        let _mutation = state.setup_guard().await;
        let activity = super::active_members(state).await;
        let store = state.store()?;
        let (source, fence) = store.source_refresh_scope(id)?;
        if !crate::local_pool::source_connection::grant_enabled(source) {
            return Err(LocalPoolError::invalid_state("sign-in method disabled"));
        }
        if matches!(
            request,
            SourceRequest::Catalog {
                replace_manual: false
            }
        ) && source.has_manual_catalog()
        {
            return Ok(RefreshRead::SourceModels(SourceCatalogRefresh::new(
                &source.models,
                source,
                SourceCatalogStatus::Manual,
            )));
        }
        register(state, source, fence.clone(), kind, false, &activity)?;
        // A catalog read may update its endpoint; a balance belongs to the one it read.
        let balance_endpoint = (kind == RefreshKind::Balance).then(|| source.base_url.clone());
        (fence, balance_endpoint)
    };
    let identity = fence.identity();
    if let (SourceRequest::Balance { force: false }, Some(base_url)) = (request, &balance_endpoint)
    {
        let _mutation = state.setup_guard().await;
        state
            .store()?
            .source_at_refresh_endpoint(&fence, base_url)?;
        if let Some(stats) = cached_stats(state, &identity, base_url) {
            return Ok(RefreshRead::SourceStats(SourceStatsObservation::new(
                base_url.clone(),
                stats,
            )));
        }
    }

    let read = state
        .refresh
        .request(&identity, kind)
        .await
        .map_err(wait_error)?;
    let _mutation = state.setup_guard().await;
    if let Some(base_url) = balance_endpoint {
        state
            .store()?
            .source_at_refresh_endpoint(&fence, &base_url)?;
        if let Ok(RefreshRead::SourceStats(observation)) = read.as_ref()
            && observation.current(&base_url).is_none()
        {
            return Err(SourceRefreshFence::conflict());
        }
    } else {
        state.store()?.ensure_source_refresh_current(&fence)?;
    }
    read.as_ref().clone()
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

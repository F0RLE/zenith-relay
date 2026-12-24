#[cfg(test)]
use super::{
    accounts::{NativeSecretBackend, credentials::CredentialStore},
    commands::pool,
    models::LocalGatewayKeyRecord,
    store::secret_store,
};
use super::{
    error::{LocalPoolError, Result},
    models::{LocalAccountRecord, ProviderSourceRecord},
    profiles,
    state::DesktopState,
    store::gateway_keys::ManagedGatewayKey,
};
use std::collections::BTreeSet;
use zenith_relay_core::{
    CandidateScope, ExecutionFence, GatewayRuntime, QUOTA_STALE_AFTER_MS, RuntimeCandidatePolicy,
    accounts::AccountRecord,
    changed_runtime_source_policy_updates,
    protocol::{
        AccountOperationalInput, AccountOperationalState, account_candidate_enabled,
        account_operational_state,
    },
};
#[cfg(test)]
use zenith_relay_core::{WireApi, protocol::AccountRoutingBlockReason};

pub(in crate::local_pool) use zenith_relay_core::unix_time_ms as current_time_ms;

mod account_resources;
mod assemble;
mod quota_references;
pub(in crate::local_pool) use quota_references::{
    account_quota_limit_references, linked_quota_limit_readers,
};
mod spending;
mod sync;

#[cfg(test)]
use assemble::timestamp_ms;

pub(in crate::local_pool) use account_resources::sync_account_scheduling_resources;
pub(in crate::local_pool) use assemble::runtime_from_store;
pub(in crate::local_pool) use spending::refresh_spending_policy;
pub(in crate::local_pool) use sync::{
    core_error, fail_closed, publish_saved_account_move, queue_active_client_catalog_refresh,
    refresh_active_codex_catalog_in_background, restart_after_secret_change, restart_or_rollback,
    sync_gateway_or_rollback, sync_refreshed_account_or_rollback, sync_running_account_states,
    sync_runtime_account_state,
};

pub(in crate::local_pool) fn record_catalog_refresh_result(
    state: &DesktopState,
    refresh_status_result: &std::result::Result<
        profiles::CodexCatalogRefreshStatus,
        LocalPoolError,
    >,
) {
    match refresh_status_result {
        Ok(profiles::CodexCatalogRefreshStatus::Deferred) => {
            state.record_catalog_refresh_deferred()
        }
        Ok(_) => state.record_catalog_refresh_result(None),
        Err(error) => state.record_catalog_refresh_result(Some(error)),
    }
}

pub(in crate::local_pool) fn runtime_account_operational_state(
    account: &AccountRecord,
    now_ms: u64,
) -> AccountOperationalState {
    account_operational_state(AccountOperationalInput::from_source(
        account,
        true,
        true,
        now_ms,
        QUOTA_STALE_AFTER_MS,
    ))
}

pub(in crate::local_pool) async fn apply_source_policies_if_running(
    state: &DesktopState,
    previous_sources: &[ProviderSourceRecord],
    sources: &[ProviderSourceRecord],
) -> bool {
    let Some(runtime) = state.gateway.runtime().await else {
        return true;
    };
    let updates = changed_runtime_source_policy_updates(previous_sources, sources);
    updates.is_empty() || runtime.update_source_policies(&updates)
}

fn managed_pool_source_id(
    source: &ProviderSourceRecord,
    has_route: impl FnOnce() -> bool,
) -> Option<String> {
    (source.in_pool && (source.personal_subscription() || has_route())).then(|| source.id.clone())
}

/// Key scope follows saved membership. Credential permission and live
/// availability belong to the candidate, not to the managed key.
fn managed_pool_scope(
    source_ids: BTreeSet<String>,
    accounts: &[LocalAccountRecord],
) -> CandidateScope {
    CandidateScope {
        source_ids: Some(source_ids),
        account_ids: Some(
            accounts
                .iter()
                .filter(|account| account.account.in_pool && account.recovery.is_none())
                .map(|account| account.account.id.clone())
                .collect(),
        ),
        model_rules: Default::default(),
    }
}

pub(in crate::local_pool) fn apply_local_gateway_key_scope(
    state: &DesktopState,
    runtime: &GatewayRuntime,
) -> Result<bool> {
    let (routing, max_retry_candidates, key_scopes) = {
        let store = state.store()?;
        // Publish unavailable account routes before a newly expanded key can
        // see their API peers. Removing a member clears its guard as well.
        sync_account_scheduling_resources(state, runtime, &store)?;
        let settings = store.gateway();
        let sources = store.sources();
        let accounts = store.accounts();
        let scope = managed_pool_scope(
            sources
                .iter()
                .filter_map(|source| {
                    managed_pool_source_id(source, || {
                        runtime.has_configured_source_route(&source.id)
                    })
                })
                .collect(),
            accounts,
        );
        let Some(key_scopes) = ManagedGatewayKey::for_bind_scope(settings.bind_scope)
            .map(|kind| {
                kind.record(store.keys())
                    .map(|key| (key.id.clone(), scope.clone()))
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };
        (
            settings.pool_routing_for(sources, accounts),
            settings.max_retry_candidates,
            key_scopes,
        )
    };
    runtime
        .set_pool_routing_policy_with_key_scopes(routing, max_retry_candidates, &key_scopes)
        .map_err(core_error)
}

/// Keep pending final dispatches on the old physical routes closed while a
/// desktop command persists and publishes changed permissions or transport.
/// The returned guards must outlive the save, hot apply and any rollback.
pub(in crate::local_pool) fn fence_runtime_candidates(
    runtime: Option<&GatewayRuntime>,
    account_ids: &[String],
    source_ids: &[String],
) -> Vec<ExecutionFence> {
    let Some(runtime) = runtime else {
        return Vec::new();
    };
    let mut fences = account_ids
        .iter()
        .filter_map(|account_id| runtime.fence_candidate_dispatch(account_id))
        .collect::<Vec<_>>();
    for source_id in source_ids {
        fences.extend(runtime.fence_source_dispatch(source_id));
    }
    fences
}

pub(in crate::local_pool) fn routes_have_active_requests(
    ids: &[String],
    active: &BTreeSet<String>,
) -> bool {
    ids.iter()
        .any(|id| active.contains(&zenith_relay_core::scheduler::account_member_key(id)))
}

/// Refreshes the managed local key's candidate scope without replacing the
/// listener or any source/account executor. Source membership is represented
/// by this scope, so a policy-only source edit that also changes `in_pool`
/// does not need a gateway restart.
pub(in crate::local_pool) async fn refresh_local_gateway_key_scope_if_running(
    state: &DesktopState,
) -> Result<bool> {
    let Some(runtime) = state.gateway.runtime().await else {
        return Ok(true);
    };
    apply_local_gateway_key_scope(state, &runtime)
}

#[cfg(test)]
pub(in crate::local_pool) async fn apply_account_policy_if_running(
    state: &DesktopState,
    account: &LocalAccountRecord,
) -> bool {
    let Some(runtime) = state.gateway.runtime().await else {
        return true;
    };
    runtime.update_account_policy(
        &account.account.id,
        runtime_account_policy(state, account, current_time_ms()),
    )
}

/// Refresh authentication health and quota from the current durable record.
/// Policy edits use a separate path so changing a label or priority cannot
/// clear a scheduler failure observed during an in-flight request.
pub(in crate::local_pool) async fn sync_account_state_if_running(
    state: &DesktopState,
    account_id: &str,
) -> bool {
    let Some(runtime) = state.gateway.runtime().await else {
        return true;
    };
    let Ok(store) = state.store() else {
        return false;
    };
    if sync_account_scheduling_resources(state, &runtime, &store).is_err() {
        return false;
    }
    store.account(account_id).is_some_and(|account| {
        !store.gateway().account_route_is_selected(account_id)
            || sync_runtime_account_state(&runtime, account, current_time_ms())
    })
}

/// Maps a validated account edit to live policy without replacing its executor.
pub(in crate::local_pool) fn runtime_account_policy(
    state: &DesktopState,
    account: &LocalAccountRecord,
    now_ms: u64,
) -> RuntimeCandidatePolicy {
    let operational = runtime_account_operational_state(&account.account, now_ms);
    project_runtime_account_policy(account, operational, || {
        state
            .account_credential_facts(&account.account.id)
            .is_ok_and(|facts| {
                facts.is_some_and(|facts| facts.permits_pool(account.image_pool_enabled))
            })
    })
}

fn project_runtime_account_policy(
    account: &LocalAccountRecord,
    operational: AccountOperationalState,
    permits_pool: impl FnOnce() -> bool,
) -> RuntimeCandidatePolicy {
    RuntimeCandidatePolicy {
        enabled: runtime_account_enabled(account, operational, permits_pool),
        draining: account.account.draining,
        priority: account.priority,
        weight: account.weight,
        allowed_models: account.allowed_models.clone(),
        excluded_models: account.excluded_models.clone(),
    }
}

fn runtime_account_enabled(
    account: &LocalAccountRecord,
    operational: AccountOperationalState,
    permits_pool: impl FnOnce() -> bool,
) -> bool {
    account_candidate_enabled(
        account.account.enabled && account.recovery.is_none(),
        operational.routing_block_reason,
    ) && permits_pool()
}

#[cfg(test)]
mod tests;

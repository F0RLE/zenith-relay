use super::{
    AccountAuthMode, DesktopState, LocalAccountRecord, OAuthClientKind, StoredCodexCredentials,
};
use crate::local_pool::runtime::{
    current_time_ms, queue_active_client_catalog_refresh, sync_account_scheduling_resources,
    sync_runtime_account_state,
};
use std::sync::Arc;
use zenith_relay_core::{GatewayRuntime, accounts::AccountRouteGroup};

/// The authority owns token rotation. Reuse an executor only when the rest of
/// its construction inputs and the managed key's scope are unchanged.
pub(super) fn same_route(
    previous: &LocalAccountRecord,
    next: &LocalAccountRecord,
    saved: &StoredCodexCredentials,
    committed: &StoredCodexCredentials,
) -> bool {
    let old = &previous.account;
    let new = &next.account;
    if old.id != new.id
        || old.id != saved.local_account_id()
        || new.id != committed.local_account_id()
        || previous.recovery.is_some()
        || next.recovery.is_some()
        || old.source_id != new.source_id
        || old.identity.identity_hash != new.identity.identity_hash
        || old.auth_mode != AccountAuthMode::OAuth
        || new.auth_mode != AccountAuthMode::OAuth
        || old.in_pool != new.in_pool
        || old.enabled != new.enabled
        || old.draining != new.draining
        || previous.image_pool_enabled != next.image_pool_enabled
        || previous.wire_api != next.wire_api
        || previous.priority != next.priority
        || previous.weight != next.weight
        || previous.allowed_models != next.allowed_models
        || previous.excluded_models != next.excluded_models
        || !saved.has_oauth()
        || !committed.has_oauth()
        || new.token_version() != committed.token_version()
        || committed.generation() <= saved.generation()
        || saved.oauth_client_kind() != committed.oauth_client_kind()
        || previous.oauth_client_kind != Some(saved.oauth_client_kind())
        || next.oauth_client_kind != Some(committed.oauth_client_kind())
        || saved.provider_account_id().is_none()
        || saved.provider_account_id() != committed.provider_account_id()
        || saved.provider_user_id().is_none()
        || saved.provider_user_id() != committed.provider_user_id()
        || saved.proxy_url() != committed.proxy_url()
        || saved.bypass_common_proxy() != committed.bypass_common_proxy()
        || saved.agent_identity().is_some()
        || committed.agent_identity().is_some()
    {
        return false;
    }
    match committed.oauth_client_kind() {
        OAuthClientKind::Siwc => saved
            .siwc_registration()
            .zip(committed.siwc_registration())
            .is_some_and(|(a, b)| {
                a.plan_use_enabled()
                    && b.plan_use_enabled()
                    && a.client_id == b.client_id
                    && a.subject == b.subject
                    && a.host_id == b.host_id
                    && a.issuer == b.issuer
                    && a.scopes == b.scopes
            }),
        // Only an unselected reader can take this path (checked below).
        OAuthClientKind::ExcelBps => true,
        OAuthClientKind::Codex => false,
    }
}

/// Called inside the setup guard, after registration and before releasing
/// the dispatch fence. On any ambiguity publish a new graph from storage.
pub(super) async fn publish(
    state: &DesktopState,
    runtime: &Arc<GatewayRuntime>,
    committed: &LocalAccountRecord,
    previous_group: Option<&AccountRouteGroup>,
    fenced: bool,
) -> Option<&'static str> {
    if !Arc::ptr_eq(runtime, &state.gateway.runtime().await?) {
        return None;
    }
    let id = &committed.account.id;
    let store = state.store().ok()?;
    let current = store.account(id)?;
    let selected = store.gateway().account_route_is_selected(id);
    if !current.matches_rollback_snapshot(committed)
        || store.gateway().account_route_group(id) != previous_group
        || selected != fenced
        || selected && current.oauth_client_kind != Some(OAuthClientKind::Siwc)
    {
        return None;
    }
    sync_account_scheduling_resources(state, runtime, &store).ok()?;
    if selected
        && (!runtime.update_account_models(id, current.effective_models())
            || !sync_runtime_account_state(runtime, current, current_time_ms()))
    {
        return None;
    }
    drop(store);
    queue_active_client_catalog_refresh(state);
    Some(if selected {
        "existing_route"
    } else {
        "linked_reader"
    })
}

#[cfg(test)]
mod tests;

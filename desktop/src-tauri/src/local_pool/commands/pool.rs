use super::{fence_runtime_candidates, restart_or_rollback, runtime_account_policy};
use crate::{
    local_pool::{
        error::{CommandError, ErrorCode, LocalPoolError},
        profiles::codex,
        state::DesktopState,
    },
    platform::default_codex_home,
};
use serde::Deserialize;
use tauri::{AppHandle, State};
use zenith_relay_core::DefaultServiceTier;

mod model_policy;
mod model_settings;
use zenith_relay_core::model_metadata::rules::ModelProfile;

#[tauri::command]
pub fn get_local_model_profile(
    model_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<serde_json::Value> {
    let catalog = state.model_metadata_catalog();
    let store = state.store()?;
    let canonical = model_policy::canonical_configured_model(&store, &model_id)?;
    Ok(model_settings::profile_editor(&store, canonical, &catalog))
}

#[tauri::command]
pub fn search_local_model_references(
    model_id: String,
    query: String,
    state: State<'_, DesktopState>,
) -> CommandResult<serde_json::Value> {
    let catalog = state.model_metadata_catalog();
    Ok(serde_json::json!(
        catalog.search_references(&model_id, &query)
    ))
}

#[tauri::command]
pub async fn set_local_model_profile(
    model_id: String,
    profile: ModelProfile,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_profile(model_id, profile, state).await
}

use crate::local_pool::store::gateway_keys;
pub(in crate::local_pool) use model_policy::canonical_pool_model;
mod membership;
pub(in crate::local_pool) use membership::apply_local_pool_membership;

pub(in crate::local_pool) use gateway_keys::SYSTEM_GATEWAY_KEY_ID;

type CommandResult<T> = std::result::Result<T, CommandError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRoutingInput {
    pool_routing: Option<zenith_relay_core::PoolRoutingPolicy>,
    expected_pool_routing: Option<zenith_relay_core::PoolRoutingPolicy>,
    pool_routing_edits: Option<Vec<zenith_relay_core::PoolRoutingEdit>>,
    #[serde(default, rename = "basisPointsEnabled")]
    _legacy_basis_points_enabled: Option<serde::de::IgnoredAny>,
    max_retry_candidates: Option<u8>,
    #[serde(default)]
    default_service_tier: Option<DefaultServiceTier>,
}

pub(crate) use zenith_relay_core::protocol::PoolMembershipInput;

use model_settings::{
    SetModelContextInput, SetModelDisplayOrderInput, SetModelEnabledInput, SetModelReasoningInput,
    SetModelServiceTierInput,
};

#[tauri::command]
pub async fn set_local_model_enabled(
    input: SetModelEnabledInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_enabled(input, state).await
}

#[tauri::command]
pub async fn set_local_model_reasoning(
    input: SetModelReasoningInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_reasoning(input, state).await
}

#[tauri::command]
pub async fn set_local_model_service_tier(
    input: SetModelServiceTierInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_service_tier(input, state).await
}

#[tauri::command]
pub async fn set_local_model_context(
    input: SetModelContextInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_context(input, state).await
}

#[tauri::command]
pub async fn set_local_model_display_order(
    input: SetModelDisplayOrderInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    model_settings::set_local_model_display_order(input, state).await
}

#[tauri::command]
pub async fn set_local_pool_membership(
    input: PoolMembershipInput,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let update = {
        let _mutation = state.setup_guard().await;
        apply_local_pool_membership(input, &state).await?
    };
    if update.updated_in_place {
        super::runtime::queue_active_client_catalog_refresh(&state);
    }
    crate::local_pool::background::refresh_account_models_in_background(
        app,
        update.model_refresh_account_ids,
    );
    Ok(())
}

#[tauri::command]
pub async fn update_local_routing(
    input: UpdateRoutingInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    update_local_routing_at(input, &state, &default_codex_home()).await
}

async fn update_local_routing_at(
    input: UpdateRoutingInput,
    state: &DesktopState,
    codex_home: &std::path::Path,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    let (old_gateway, current_pool) = {
        let store = state.store()?;
        // The UI reads the policy reconciled with inventory, including before
        // the first save. Compare that same policy, not the stale stored list.
        (
            store.gateway().clone(),
            store
                .gateway()
                .pool_routing_for(store.sources(), store.accounts()),
        )
    };
    let mut gateway = old_gateway.clone();
    if let Some(max_retry_candidates) = input.max_retry_candidates {
        gateway.max_retry_candidates = max_retry_candidates;
    }
    gateway.pool_routing = Some(current_pool.clone());
    if input.pool_routing.is_some() && input.pool_routing_edits.is_some() {
        return Err(
            LocalPoolError::invalid_state("provide either a pool routing policy or edits").into(),
        );
    }
    let edited = input
        .pool_routing_edits
        .as_ref()
        .map(|edits| {
            current_pool
                .apply_edits(edits)
                .map_err(LocalPoolError::invalid_state)
        })
        .transpose()?;
    if let Some(policy) = edited.or(input.pool_routing) {
        policy
            .validate_update(&current_pool, input.expected_pool_routing.as_ref())
            .map_err(|message| LocalPoolError::new(ErrorCode::Conflict, message))?;
        gateway.pool_routing = Some(policy);
    }
    if let Some(default_service_tier) = input.default_service_tier {
        gateway.default_service_tier = default_service_tier;
    }
    if gateway == old_gateway {
        codex::sync_default_service_tier(codex_home, gateway.default_service_tier)?;
        return Ok(());
    }
    let default_service_tier = gateway.default_service_tier;
    state.store()?.replace_gateway(gateway.clone())?;
    let runtime = state.gateway.runtime().await;
    if let Some(runtime) = &runtime {
        if let Err(error) = runtime.set_pool_routing_policy(
            gateway
                .pool_routing
                .clone()
                .unwrap_or_else(|| current_pool.clone()),
            gateway.max_retry_candidates,
        ) {
            state.store()?.replace_gateway(old_gateway)?;
            return Err(LocalPoolError::invalid_state(error).into());
        }
        runtime.set_default_service_tier(default_service_tier);
    }
    if let Err(error) = codex::sync_default_service_tier(codex_home, default_service_tier) {
        state.store()?.replace_gateway(old_gateway.clone())?;
        if let Some(runtime) = runtime {
            runtime
                .set_pool_routing_policy(current_pool, old_gateway.max_retry_candidates)
                .map_err(LocalPoolError::invalid_state)?;
            runtime.set_default_service_tier(old_gateway.default_service_tier);
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

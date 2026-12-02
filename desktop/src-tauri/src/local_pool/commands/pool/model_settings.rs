use super::CommandResult;
use super::model_policy::{canonical_configured_model, model_policy_error, store_model_ids};
use crate::local_pool::{
    error::{LocalPoolError, Result as LocalResult},
    models::GatewaySettings,
    state::DesktopState,
    store::LocalPoolStore,
};
use tauri::{AppHandle, State};
use zenith_relay_core::{
    DefaultServiceTier, GatewayRuntime, model_id_key,
    protocol::{complete_model_display_order, update_model_reasoning_policy},
};

pub(super) use zenith_relay_core::protocol::{
    SetModelContextInput, SetModelEnabledInput, SetModelOrderInput as SetModelDisplayOrderInput,
    SetModelReasoningInput, SetModelServiceTierInput,
};

// Callers hold the setup guard through validation and publication.
async fn update_model_settings(
    state: &DesktopState,
    edit: impl FnOnce(&LocalPoolStore, &mut GatewaySettings) -> LocalResult<()>,
    apply: impl FnOnce(&GatewayRuntime, &GatewaySettings) -> zenith_relay_core::Result<()>,
) -> CommandResult<()> {
    let runtime = state.gateway.runtime().await;
    let mut store = state.store()?;
    save_model_settings(&mut store, edit, |gateway| match runtime.as_deref() {
        Some(runtime) => apply(runtime, gateway),
        None => Ok(()),
    })?;
    Ok(())
}

fn save_model_settings(
    store: &mut LocalPoolStore,
    edit: impl FnOnce(&LocalPoolStore, &mut GatewaySettings) -> LocalResult<()>,
    apply: impl FnOnce(&GatewaySettings) -> zenith_relay_core::Result<()>,
) -> LocalResult<()> {
    let mut gateway = store.gateway().clone();
    edit(store, &mut gateway)?;
    if &gateway == store.gateway() {
        return Ok(());
    }

    // Keep the store guard through the synchronous apply and rollback so a
    // background catalog update cannot be overwritten by the rollback.
    let previous = store.gateway().clone();
    store.replace_gateway(gateway)?;
    if let Err(error) = apply(store.gateway()) {
        store.replace_gateway(previous)?;
        return Err(LocalPoolError::invalid_state(error));
    }
    Ok(())
}

pub(super) async fn set_local_model_enabled(
    input: SetModelEnabledInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    update_model_settings(
        &state,
        |store, gateway| {
            let canonical = canonical_configured_model(store, &input.model_id)?;
            let is_model = |model: &String| model.eq_ignore_ascii_case(canonical);
            if input.enabled {
                gateway.hidden_models.retain(|model| !is_model(model));
            } else if !gateway.hidden_models.iter().any(is_model) {
                gateway.hidden_models.push(canonical.to_owned());
            }
            Ok(())
        },
        |runtime, gateway| {
            runtime.set_hidden_models(gateway.hidden_models.clone());
            Ok(())
        },
    )
    .await
}

pub(super) async fn set_local_model_reasoning(
    input: SetModelReasoningInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    update_model_settings(
        &state,
        |store, gateway| {
            let canonical = canonical_configured_model(store, &input.model_id)?;
            update_model_reasoning_policy(
                &mut gateway.model_reasoning_allowed_levels,
                canonical,
                input.allowed_levels,
            )
            .map_err(LocalPoolError::invalid_state)
        },
        |runtime, gateway| {
            runtime
                .set_model_reasoning_allowed_levels(gateway.model_reasoning_allowed_levels.clone())
        },
    )
    .await
}

pub(super) async fn set_local_model_service_tier(
    input: SetModelServiceTierInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    let canonical = super::canonical_pool_model(&state, &input.model_id)?;
    if input.service_tier != DefaultServiceTier::Standard
        && !super::super::state::build_local_runtime_state(&state)
            .await?
            .gateway
            .models
            .iter()
            .any(|model| {
                model.id.eq_ignore_ascii_case(&canonical)
                    && model.speed_tiers.contains(&input.service_tier)
            })
    {
        return Err(LocalPoolError::invalid_state(
            "requested service tier is not supported by the model and configured routes",
        )
        .into());
    }
    update_model_settings(
        &state,
        |_, gateway| {
            gateway
                .model_service_tier_overrides
                .insert(model_id_key(&canonical), input.service_tier);
            Ok(())
        },
        |runtime, gateway| {
            runtime.set_model_service_tier_overrides(gateway.model_service_tier_overrides.clone())
        },
    )
    .await
}

pub(super) async fn set_local_model_context(
    input: SetModelContextInput,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    input
        .context_policy
        .validate()
        .map_err(LocalPoolError::invalid_state)?;
    let _mutation = state.setup_guard().await;
    update_model_settings(
        &state,
        |store, gateway| {
            let canonical = canonical_configured_model(store, &input.model_id)?;
            gateway
                .model_context_policies
                .insert(model_id_key(canonical), input.context_policy);
            Ok(())
        },
        |runtime, gateway| {
            runtime.set_model_context_policies(gateway.model_context_policies.clone())
        },
    )
    .await?;
    drop(_mutation);

    // Catalog-backed clients read context fields from their managed model list.
    // Refresh that projection after the runtime accepts the new policy.
    super::super::runtime::refresh_active_codex_catalog_in_background(app);
    Ok(())
}

pub(super) async fn set_local_model_display_order(
    input: SetModelDisplayOrderInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    update_model_settings(
        &state,
        |store, gateway| {
            gateway.model_display_order = complete_model_display_order(
                store_model_ids(store),
                &input.model_ids,
                &gateway.model_display_order,
            )
            .map_err(model_policy_error)?;
            Ok(())
        },
        |runtime, gateway| {
            runtime.set_model_display_order(gateway.model_display_order.clone());
            Ok(())
        },
    )
    .await
}

#[cfg(test)]
mod tests;

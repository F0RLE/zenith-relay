use super::CommandResult;
use super::model_policy::{canonical_configured_model, model_policy_error, store_model_ids};
use crate::local_pool::{
    error::{LocalPoolError, Result as LocalResult},
    models::GatewaySettings,
    state::DesktopState,
    store::LocalPoolStore,
};
use tauri::State;
use zenith_relay_core::{
    DefaultServiceTier, GatewayRuntime, SourceProtocolResolution, model_id_key,
    model_metadata::rules::{BudgetOptions, RouteProfile},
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
    let changed = save_model_settings(&mut store, edit, |gateway| match runtime.as_deref() {
        Some(runtime) => apply(runtime, gateway),
        None => Ok(()),
    })?;
    drop(store);
    if changed {
        super::super::runtime::queue_active_client_catalog_refresh(state);
    }
    Ok(())
}

fn save_model_settings(
    store: &mut LocalPoolStore,
    edit: impl FnOnce(&LocalPoolStore, &mut GatewaySettings) -> LocalResult<()>,
    apply: impl FnOnce(&GatewaySettings) -> zenith_relay_core::Result<()>,
) -> LocalResult<bool> {
    let mut gateway = store.gateway().clone();
    edit(store, &mut gateway)?;
    if &gateway == store.gateway() {
        return Ok(false);
    }

    // Keep the store guard through the synchronous apply and rollback so a
    // background catalog update cannot be overwritten by the rollback.
    let previous = store.gateway().clone();
    store.replace_gateway(gateway)?;
    if let Err(error) = apply(store.gateway()) {
        store.replace_gateway(previous)?;
        return Err(LocalPoolError::invalid_state(error));
    }
    Ok(true)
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

pub(super) fn profile_editor(
    store: &LocalPoolStore,
    model: &str,
    catalog: &zenith_relay_core::model_metadata::ModelMetadataCatalog,
) -> serde_json::Value {
    use serde_json::json;
    use zenith_relay_core::protocol::configured_source_model_ids;

    let gateway = store.gateway();
    let profile = gateway
        .model_profiles
        .get(&model_id_key(model))
        .cloned()
        .unwrap_or_default();
    let mut scopes = Vec::new();
    for source in store.sources().iter().filter(|s| s.in_pool) {
        if !configured_source_model_ids(&source.models, &source.protocol_bindings)
            .any(|id| id.eq_ignore_ascii_case(model))
        {
            continue;
        }
        let snapshot = source.resolved_protocol_snapshot(Some(catalog));
        let official = url::Url::parse(source.protocol_base_url())
            .is_ok_and(|url| url.host_str() == Some("api.deepseek.com"));
        let (wire, max) = BudgetOptions::route(&snapshot, model, official).unzip();
        scopes.push(json!({"value":source.id,"label":source.name,
            "wire":wire,"max":max.flatten()}));
    }
    let hints = if scopes.is_empty() {
        Vec::new()
    } else {
        catalog.search_references(model, "")
    };
    json!({
        "profile": profile, "scopes": scopes, "hints": hints,
        "budget": RouteProfile::default().budget_options(catalog, model)
    })
}

pub(super) async fn set_local_model_profile(
    model_id: String,
    profile: zenith_relay_core::model_metadata::rules::ModelProfile,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    profile.validate().map_err(LocalPoolError::invalid_state)?;
    let catalog = state.model_metadata_catalog();
    update_model_settings(&state, |store, gateway| {
        let canonical = canonical_configured_model(store, &model_id)?;
        let key = model_id_key(canonical);
        let previous = gateway.model_profiles.get(&key);
        for (id, rule) in &profile.sources {
            if previous.and_then(|p| p.sources.get(id)) == Some(rule) { continue; }
            if !store.sources().iter().any(|s| s.in_pool && s.id == *id &&
                zenith_relay_core::protocol::configured_source_model_ids(&s.models, &s.protocol_bindings)
                    .any(|model| model.eq_ignore_ascii_case(canonical))) {
                return Err(LocalPoolError::invalid_state("source does not own this model"));
            }
        }
        for source in store.sources().iter().filter(|source| source.in_pool) {
            let rule = profile.sources.get(&source.id).unwrap_or(&profile.api);
            if (rule.reasoning.is_none() && rule.budget_tokens.is_none())
                || previous.is_some_and(|p| p.sources.get(&source.id).unwrap_or(&p.api) == rule)
                || !zenith_relay_core::protocol::configured_source_model_ids(
                    &source.models, &source.protocol_bindings,
                ).any(|model| model.eq_ignore_ascii_case(canonical))
            {
                continue;
            }
            let official = url::Url::parse(source.protocol_base_url())
                .is_ok_and(|url| url.host_str() == Some("api.deepseek.com"));
            let snapshot = source.resolved_protocol_snapshot(Some(&catalog));
            if rule.budget_tokens.is_some() || !rule.budgets.is_empty() {
                let options = rule.budget_options(&catalog, canonical);
                if !BudgetOptions::route(&snapshot, canonical, official).is_some_and(|(wire, max)| {
                    rule.budget_tokens.iter().chain(rule.budgets.values())
                        .all(|n| options.allows(wire, *n) && max.is_none_or(|m| *n <= m))
                }) {
                    return Err(LocalPoolError::invalid_state("unsupported reasoning budget for this model and source"));
                }
            }
            let bindings = snapshot.bindings.map_err(LocalPoolError::invalid_state)?;
            if !bindings.iter().any(|binding| {
                binding.model_ids.iter().any(|model| model.eq_ignore_ascii_case(canonical))
                    && rule.supports_wire(binding.adapter.upstream_protocol(binding.wire_api).wire_api(), official)
            }) {
                return Err(LocalPoolError::invalid_state(
                    "reasoning mode or token budget is incompatible with the model's API source",
                ));
            }
        }
        for rule in std::iter::once(&profile.api).chain(profile.sources.values()) {
            if let Some(id) = &rule.reference && !catalog.has_exact_reference(id) {
                return Err(LocalPoolError::invalid_state("reference is no longer in the catalog"));
            }
        }
        if profile == Default::default() {
            gateway.model_profiles.remove(&key);
        } else {
            gateway.model_profiles.insert(key, profile);
        }
        Ok(())
    }, |runtime, gateway| runtime.set_model_profiles(gateway.model_profiles.clone())).await
}

pub(super) async fn set_local_model_context(
    input: SetModelContextInput,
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
    .await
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

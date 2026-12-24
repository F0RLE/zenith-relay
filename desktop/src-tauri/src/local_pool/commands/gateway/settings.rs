use super::super::{fence_runtime_candidates, restart_or_rollback};
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, credential_invalid_state_error},
        proxy::COMMON_PROXY_SECRET_REF,
    },
    error::{CommandError, ErrorCode, LocalPoolError},
    models::GatewaySettings,
    profiles::codex,
    state::DesktopState,
    store::secret_store,
};
use serde::Deserialize;
use tauri::State;
use zenith_relay_core::{CodexMemoryStage, GatewayRuntime};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetCommonProxyInput {
    proxy_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetGatewayFlagInput {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetCodexMemoryModelInput {
    stage: CodexMemoryStage,
    model: Option<String>,
    expected_model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetCodexMemoryEnabledInput {
    stage: CodexMemoryStage,
    enabled: bool,
}

#[tauri::command]
pub async fn set_local_codex_memory_enabled(
    input: SetCodexMemoryEnabledInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    apply_codex_memory_enabled(input, state.inner()).await
}

async fn apply_codex_memory_enabled(
    input: SetCodexMemoryEnabledInput,
    state: &DesktopState,
) -> Result<(), CommandError> {
    save_gateway_setting(
        state,
        input.enabled,
        |gateway| gateway.request_policy.codex_memory_flag_mut(input.stage),
        |runtime, enabled| runtime.set_codex_memory_enabled(input.stage, enabled),
    )
    .await
}

#[tauri::command]
pub async fn get_local_codex_memory_model(
    stage: CodexMemoryStage,
) -> Result<Option<String>, CommandError> {
    super::super::run_blocking(move || {
        crate::local_pool::profiles::codex::memory_model(
            &crate::platform::default_codex_home(),
            stage,
        )
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn set_local_codex_memory_model(
    input: SetCodexMemoryModelInput,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, CommandError> {
    let _mutation = state.setup_guard().await;
    let model = input
        .model
        .as_deref()
        .map(|model| super::super::pool::canonical_pool_model(&state, model))
        .transpose()?;
    if let Some(model) = model.as_deref() {
        let snapshot = super::super::state::build_local_runtime_state(&state).await?;
        if !snapshot
            .gateway
            .models
            .iter()
            .any(|candidate| candidate.id == model && candidate.enabled && candidate.codex_visible)
        {
            return Err(LocalPoolError::invalid_state(
                "Memory model must support ChatGPT Responses in the local pool",
            )
            .into());
        }
    }
    crate::local_pool::profiles::codex::set_memory_model(
        &crate::platform::default_codex_home(),
        &state.profile_backup_root(),
        input.stage,
        model.as_deref(),
        input.expected_model.as_deref(),
    )
    .map_err(Into::into)
}

#[tauri::command]
pub async fn set_local_common_proxy(
    input: SetCommonProxyInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let proxy_update = input;
    let _mutation = state.setup_guard().await;
    let next_secret = proxy_update
        .proxy_url
        .map(|proxy_url| zenith_relay_core::normalize_proxy_url(&proxy_url))
        .transpose()
        .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
    let old_gateway = state.store()?.gateway().clone();
    let old_secret = secret_store::load(COMMON_PROXY_SECRET_REF)?;
    if old_gateway.common_proxy_configured == next_secret.is_some()
        && old_secret.as_deref() == next_secret.as_deref()
    {
        return Ok(());
    }
    let affected_accounts = accounts_inheriting_common_proxy(&state)?;
    let runtime = state.gateway.runtime().await;
    let _dispatch_fences = fence_runtime_candidates(runtime.as_deref(), &affected_accounts, &[]);
    state.store()?.invalidate_refresh_configuration()?;
    save_optional_proxy(next_secret.as_deref())?;
    let mut next_gateway = old_gateway.clone();
    next_gateway.common_proxy_configured = next_secret.is_some();
    if let Err(error) = state.store()?.replace_gateway(next_gateway) {
        restore_common_proxy(old_secret.as_deref())?;
        return Err(error.into());
    }
    restart_or_rollback(&state, || {
        restore_common_proxy(old_secret.as_deref())?;
        state.store()?.replace_gateway(old_gateway)
    })
    .await?;
    state
        .application_proxies
        .revoke(|id| id == crate::launcher::settings::COMMON_PROXY);
    Ok(())
}

#[tauri::command]
pub async fn set_local_codex_background_tasks(
    input: SetGatewayFlagInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    save_gateway_setting(
        state.inner(),
        input.enabled,
        |gateway| &mut gateway.request_policy.codex_background_tasks_enabled,
        GatewayRuntime::set_codex_background_tasks_enabled,
    )
    .await
}

/// Updates route recovery for text API requests without rebuilding the gateway.
/// Existing candidate rotation, cooldowns, health state, and affinity remain
/// owned by the running runtime and are observed by new and waiting requests.
#[tauri::command]
pub async fn set_local_chatgpt_retry_until_available(
    input: SetGatewayFlagInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    save_gateway_setting(
        state.inner(),
        input.enabled,
        |gateway| &mut gateway.chatgpt_retry_until_available,
        GatewayRuntime::set_route_recovery_enabled,
    )
    .await
}

#[tauri::command]
pub async fn set_local_codex_websockets(
    input: SetGatewayFlagInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let enabled = input.enabled;
    let _mutation = state.setup_guard().await;
    let mut gateway = state.store()?.gateway().clone();
    let profile_dir = crate::platform::default_codex_home();
    let backup_root = state.profile_backup_root();
    let bindings = codex::profile_bindings(&profile_dir, &backup_root)?;
    let local_binding = {
        let store = state.store()?;
        bindings.into_iter().find(|binding| {
            binding.active
                && binding.credential_kind == codex::ProfileCredentialKind::LocalGateway
                && store
                    .keys()
                    .iter()
                    .any(|key| key.system && key.id == binding.credential_id)
        })
    };
    let previous_profile = if let Some(binding) = local_binding {
        codex::set_local_gateway_websockets_with_previous(
            &profile_dir,
            &backup_root,
            enabled,
            Some(&binding.credential_id),
        )?
        .map(|previous| (binding.credential_id, previous))
    } else {
        None
    };
    gateway.request_policy.codex_websockets_enabled = enabled;
    if let Err(error) = state
        .store()
        .and_then(|mut store| store.replace_gateway(gateway))
    {
        if let Some((credential_id, previous)) = previous_profile
            && codex::set_local_gateway_websockets_with_previous(
                &profile_dir,
                &backup_root,
                previous,
                Some(&credential_id),
            )
            .is_err()
        {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!("WebSocket setting failed and profile rollback was incomplete: {error}"),
            )
            .into());
        }
        return Err(error.into());
    }
    if let Some(runtime) = state.gateway.runtime().await {
        runtime.set_codex_websockets_enabled(enabled);
    }
    Ok(())
}

async fn save_gateway_setting(
    state: &DesktopState,
    value: bool,
    field: impl FnOnce(&mut GatewaySettings) -> &mut bool,
    apply: impl FnOnce(&GatewayRuntime, bool),
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let runtime = state.gateway.runtime().await;
    let mut gateway = state.store()?.gateway().clone();
    let setting = field(&mut gateway);
    if *setting == value {
        return Ok(());
    }
    *setting = value;
    state.store()?.replace_gateway(gateway)?;
    if let Some(runtime) = runtime {
        apply(runtime.as_ref(), value);
    }
    Ok(())
}

fn save_optional_proxy(proxy_url: Option<&str>) -> crate::local_pool::error::Result<()> {
    match proxy_url {
        Some(proxy_url) => secret_store::save(COMMON_PROXY_SECRET_REF, proxy_url),
        None => secret_store::delete(COMMON_PROXY_SECRET_REF),
    }
}

fn restore_common_proxy(proxy_url: Option<&str>) -> crate::local_pool::error::Result<()> {
    save_optional_proxy(proxy_url)
}

/// Explicit and bypassed routes are unaffected by a common-proxy change.
pub(in crate::local_pool::commands) fn accounts_inheriting_common_proxy(
    state: &DesktopState,
) -> crate::local_pool::error::Result<Vec<String>> {
    let account_ids = state
        .store()?
        .accounts()
        .iter()
        .map(|account| account.account.id.clone())
        .collect::<Vec<_>>();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let mut affected = Vec::new();
    for account_id in account_ids {
        let Some(credential) = credentials
            .load(&account_id)
            .map_err(credential_invalid_state_error)?
        else {
            continue;
        };
        if credential.proxy_url().is_none() && !credential.bypass_common_proxy() {
            affected.push(account_id);
        }
    }
    Ok(affected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::runtime::runtime_from_store;
    use serde_json::{from_value, json};
    use std::sync::Arc;
    use zenith_relay_core::GatewayRequestPolicy;

    #[test]
    fn gateway_flag_commands_keep_the_strict_enabled_input() {
        for enabled in [true, false] {
            let input = from_value::<SetGatewayFlagInput>(json!({"enabled": enabled})).unwrap();
            assert_eq!(input.enabled, enabled);
        }
        for invalid in [
            json!({}),
            json!({"enabled": "false"}),
            json!({"enabled": false, "stage": "extraction"}),
        ] {
            assert!(from_value::<SetGatewayFlagInput>(invalid).is_err());
        }
    }

    #[test]
    fn saved_gateway_settings_drop_the_retired_siwc_transport_only() {
        let settings = GatewaySettings {
            enabled: true,
            codex_text_models_enabled: true,
            request_policy: GatewayRequestPolicy {
                codex_websockets_enabled: false,
                ..GatewayRequestPolicy::default()
            },
            ..GatewaySettings::default()
        };
        let current = serde_json::to_value(&settings).unwrap();
        let mut legacy = current.clone();
        legacy["siwcTransport"] = json!("app_server");
        let loaded: GatewaySettings = from_value(legacy).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(serde_json::to_value(loaded).unwrap(), current);
    }

    #[test]
    fn memory_stage_inputs_preserve_the_contract() {
        for stage in ["extraction", "consolidation"] {
            assert!(
                from_value::<SetCodexMemoryModelInput>(json!({
                    "stage": stage, "model": "synthetic-model", "expectedModel": null
                }))
                .is_ok()
            );
            assert!(
                from_value::<SetCodexMemoryEnabledInput>(json!({"stage": stage, "enabled": false}))
                    .is_ok()
            );
        }
        for invalid in [
            json!({"stage": "other", "enabled": false}),
            json!({"stage": "extraction", "enabled": "false"}),
            json!({"stage": "consolidation", "enabled": false, "model": "synthetic"}),
        ] {
            assert!(from_value::<SetCodexMemoryEnabledInput>(invalid).is_err());
        }
    }

    #[tokio::test]
    async fn saved_request_policy_applies_at_startup_and_memory_updates_keep_the_listener() {
        let root = crate::files::test_temp_root("gateway-request-policy");
        {
            let mut store = crate::local_pool::store::LocalPoolStore::open(root.clone()).unwrap();
            let mut gateway = store.gateway().clone();
            gateway.request_policy = GatewayRequestPolicy {
                codex_background_tasks_enabled: false,
                codex_memory_extraction_enabled: false,
                codex_memory_consolidation_enabled: true,
                codex_websockets_enabled: false,
                block_degraded_routes_enabled: false,
            };
            gateway.chatgpt_retry_until_available = true;
            store.replace_gateway(gateway).unwrap();
        }
        let state = DesktopState::open(root.clone()).unwrap();
        let runtime = runtime_from_store(&state).await.unwrap();
        assert!(!runtime.codex_background_tasks_enabled());
        assert!(!runtime.codex_memory_enabled(CodexMemoryStage::Extraction));
        assert!(runtime.codex_memory_enabled(CodexMemoryStage::Consolidation));
        assert!(!runtime.codex_websockets_enabled());
        assert!(runtime.block_degraded_routes_enabled());
        assert!(runtime.route_recovery_enabled());

        state.gateway.start(runtime.clone(), 0).await.unwrap();
        let address = state.gateway.address().await.unwrap();
        for (stage, enabled) in [
            (CodexMemoryStage::Consolidation, false),
            (CodexMemoryStage::Extraction, true),
        ] {
            apply_codex_memory_enabled(SetCodexMemoryEnabledInput { stage, enabled }, &state)
                .await
                .unwrap();
        }
        assert!(Arc::ptr_eq(
            &runtime,
            &state.gateway.runtime().await.unwrap()
        ));
        assert_eq!(state.gateway.address().await.unwrap(), address);
        assert!(runtime.codex_memory_enabled(CodexMemoryStage::Extraction));
        assert!(!runtime.codex_memory_enabled(CodexMemoryStage::Consolidation));
        assert!(!runtime.codex_background_tasks_enabled());
        let saved = state.store().unwrap().gateway().request_policy;
        assert!(saved.block_degraded_routes_enabled);
        assert!(saved.codex_memory_extraction_enabled);
        assert!(!saved.codex_memory_consolidation_enabled);
        assert!(!saved.codex_websockets_enabled);

        state.gateway.stop().await;
        for key in state.store().unwrap().keys() {
            secret_store::delete(&key.secret_ref).unwrap();
        }
        drop(runtime);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}

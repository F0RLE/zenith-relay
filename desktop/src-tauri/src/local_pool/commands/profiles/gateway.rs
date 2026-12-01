use super::*;
use crate::launcher::settings::Application;
use crate::local_pool::store::gateway_keys::{LoadedGatewayKey, ManagedGatewayKey};

mod oauth_binding;
use oauth_binding::resolve_gateway_oauth_binding;

#[tauri::command]
pub async fn update_chatgpt_interface_quota_reserve(
    input: UpdateChatgptQuotaReserveInput,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let profile_dir = default_codex_home();
    let protected_account_id =
        if codex::credential_kind(&profile_dir, &state.profile_backup_root())?
            == Some(codex::ProfileCredentialKind::LocalGateway)
        {
            codex::active_managed_account_id(&profile_dir, &state.profile_backup_root())?
        } else {
            None
        };
    let old_gateway = state.store()?.gateway().clone();
    if old_gateway.chatgpt_interface_quota_reserve_basis_points == input.reserve_basis_points {
        return Ok(());
    }
    let mut gateway = old_gateway;
    gateway.chatgpt_interface_quota_reserve_basis_points = input.reserve_basis_points;
    gateway
        .validate()
        .map_err(|error| LocalPoolError::new(ErrorCode::InvalidState, error))?;
    state.store()?.replace_gateway(gateway)?;
    set_runtime_pool_interface_reserve(
        &state,
        protected_account_id.as_deref(),
        input.reserve_basis_points,
    )
    .await;
    Ok(())
}

#[tauri::command]
pub async fn attach_codex_to_local_gateway(
    bound_oauth_account_id: Option<String>,
    disable_oauth_binding: Option<bool>,
    state: State<'_, DesktopState>,
) -> Result<ProfileActivation, CommandError> {
    let _mutation = state.setup_guard().await;
    let address = state
        .gateway
        .address()
        .await
        .ok_or_else(crate::local_pool::profiles::pool_not_running)?;
    let LoadedGatewayKey { record, secret } =
        ManagedGatewayKey::Application(Application::Chatgpt).ensure(&state)?;
    if !record.enabled {
        return Err(crate::local_pool::profiles::pool_key_unavailable().into());
    }
    let key_id = record.id;
    let (reserve_basis_points, supports_websockets) = {
        let store = state.store()?;
        (
            store.gateway().chatgpt_interface_quota_reserve_basis_points,
            store.gateway().codex_websockets_enabled,
        )
    };
    let profile_dir = default_codex_home();
    // Validate the selection and obtain the catalog before stopping the client.
    let binding_request = gateway_oauth_binding_request(
        disable_oauth_binding.unwrap_or(false),
        bound_oauth_account_id.as_deref(),
    )?;
    let base_url = format!("http://{address}/v1");
    let catalog =
        prepare_pool_catalog(&state, &base_url, &secret, CodexCatalogPurpose::Attach).await?;
    let stopped = stop_codex_and_sync_account(&state).await?;
    let activation_result: Result<ProfileActivation, CommandError> = async {
        let bound_oauth = resolve_gateway_oauth_binding(&state, binding_request).await?;
        let binding = attach_codex_gateway_with_history(
            &state,
            &profile_dir,
            &key_id,
            &base_url,
            &secret,
            codex::GatewayAttachOptions {
                catalog,
                bound_oauth: bound_oauth.as_ref().map(|(account_id, prepared)| {
                    codex::BoundOAuthProfile {
                        account_id,
                        tokens: prepared.tokens(),
                        provider_account_id: prepared.provider_account_id(),
                    }
                }),
                supports_websockets,
            },
        )?;
        set_runtime_pool_interface_reserve(
            &state,
            binding.bound_oauth_account_id.as_deref(),
            reserve_basis_points,
        )
        .await;
        state.record_catalog_refresh_result(None);
        Ok(ProfileActivation { binding })
    }
    .await;
    restart_codex_after_failed_change(stopped, activation_result, launch_codex_with_profile)
}

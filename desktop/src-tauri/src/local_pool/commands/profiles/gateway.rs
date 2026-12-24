use super::*;
use crate::launcher::settings::Application;
use crate::local_pool::store::gateway_keys::{LoadedGatewayKey, ManagedGatewayKey};

mod oauth_binding;
use oauth_binding::resolve_gateway_oauth_binding;

#[tauri::command]
pub async fn codex_login_matches_import(
    account_id: String,
    state: State<'_, DesktopState>,
) -> Result<bool, CommandError> {
    let _guard = state.setup_guard().await;
    Ok(
        codex::current_login(&default_codex_home(), &state.profile_backup_root())
            .is_ok_and(|login| oauth_binding::matches_import(&state, &login, &account_id)),
    )
}

#[tauri::command]
pub async fn attach_codex_to_local_gateway(
    bound_oauth_account_id: Option<String>,
    disable_oauth_binding: Option<bool>,
    preserve_current_login: Option<bool>,
    matching_import_id: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<ProfileActivation, CommandError> {
    let _mutation = state.setup_guard().await;
    let address = state
        .gateway
        .address()
        .await
        .ok_or_else(crate::local_pool::profiles::pool_not_running)?;
    let request = gateway_oauth_binding_request(
        disable_oauth_binding.unwrap_or(false),
        preserve_current_login.unwrap_or(false),
        bound_oauth_account_id.as_deref(),
    )?;
    let profile_dir = default_codex_home();
    let mut current_login = (request == GatewayOAuthBindingRequest::Current)
        .then(|| codex::current_login(&profile_dir, &state.profile_backup_root()))
        .transpose()?;
    if let Some(id) = matching_import_id {
        let login = current_login
            .as_mut()
            .filter(|login| oauth_binding::matches_import(&state, login, &id))
            .ok_or_else(|| {
                LocalPoolError::new(
                    ErrorCode::Conflict,
                    "Codex sign-in no longer matches the selected account",
                )
            })?;
        login.matching_import_id = Some(id);
    }
    // An existing Relay projection must retain its credential owner and renewal fence.
    let request = current_login
        .as_ref()
        .and_then(|login| login.managed_account_id.as_deref())
        .map(GatewayOAuthBindingRequest::Account)
        .unwrap_or(request);
    let profile = resolve_gateway_oauth_binding(&state, request).await?;
    let LoadedGatewayKey { record, secret } =
        ManagedGatewayKey::Application(Application::Chatgpt).ensure(&state)?;
    if !record.enabled {
        return Err(crate::local_pool::profiles::pool_key_unavailable().into());
    }
    let key_id = record.id;
    let supports_websockets = state
        .store()?
        .gateway()
        .request_policy
        .codex_websockets_enabled;
    let base_url = format!("http://{address}/v1");
    let catalog =
        prepare_pool_catalog(&state, &base_url, &secret, CodexCatalogPurpose::Attach).await?;
    if let Some(profile) = &profile {
        profile.validate(&state)?;
    }
    let stopped = stop_codex_and_sync_account(&state).await?;
    let attach = |bound_oauth: Option<codex::BoundOAuthProfile<'_>>| {
        if let Some(login) = &current_login
            && let Some(id) = &login.matching_import_id
            && !oauth_binding::matches_import(&state, login, id)
        {
            return Err(
                LocalPoolError::new(ErrorCode::Conflict, "Selected account changed").into(),
            );
        }
        let binding = attach_codex_gateway_with_history(
            &state,
            &profile_dir,
            &key_id,
            &base_url,
            &secret,
            codex::GatewayAttachOptions {
                catalog,
                bound_oauth,
                current_login: current_login.as_ref(),
                supports_websockets,
            },
        )?;
        state.record_catalog_refresh_result(None);
        Ok(ProfileActivation { binding })
    };
    let activation_result = match profile {
        Some(profile) => {
            profile
                .attach(&state, |account_id, prepared| {
                    attach(Some(codex::BoundOAuthProfile {
                        account_id,
                        tokens: prepared.tokens(),
                        provider_account_id: prepared.provider_account_id(),
                    }))
                })
                .await
        }
        None => attach(None),
    };
    restart_codex_after_failed_change(stopped, activation_result, || {
        launch_codex_with_profile(&state)
    })
}

use super::checkpoint::{DeviceBinding, OAuthCompletionCheckpoint, encode_completion_checkpoint};
use super::*;
use zenith_relay_core::providers::chatgpt::connector::{
    oauth::DeviceChallenge, oauth_flow::new_device_attempt,
};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStart {
    login_id: String,
    #[serde(flatten)]
    challenge: DeviceChallenge,
}

fn route(
    state: &DesktopState,
    target: Option<&str>,
    proxy: Option<&str>,
) -> Result<Option<String>, LocalPoolError> {
    Ok(SignInRoute::resolve(state, target, proxy)?
        .url()
        .map(str::to_owned))
}

#[tauri::command]
pub async fn start_codex_device_login(
    account_id: Option<String>,
    proxy_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<DeviceStart> {
    use zenith_relay_core::providers::connectors::AccountSignInFlow;
    let manager = state.oauth_flow();
    let _start = manager
        .claim_device_start()
        .ok_or_else(|| LocalPoolError::invalid_state("Device sign-in is already starting"))?;
    let mutation = state.setup_guard().await;
    let target = validate_oauth_target(&state, account_id.as_deref())?;
    let kind = authorized_client_kind(
        target.as_deref(),
        Some(OAuthClientKind::Codex),
        Some(AccountSignInFlow::DeviceAuthorization),
    )?;
    let fence = if let Some(id) = target.as_deref() {
        let store = state.store()?;
        let (record, fence) = store.account_refresh_scope(id)?;
        if record.oauth_client_kind.is_some_and(|saved| saved != kind) {
            return Err(LocalPoolError::invalid_state("Wrong sign-in method").into());
        }
        Some(fence)
    } else {
        None
    };
    let proxy_id = normalized_proxy_id(proxy_id.as_deref())?;
    let url = route(&state, target.as_deref(), proxy_id.as_deref())?;
    let proxy = parsed_proxy(url.as_deref())?;
    ensure_account_proxy(state.store()?.gateway(), proxy.as_ref())?;
    let client =
        CodexOAuthClient::new_with_proxy_for_kind(kind, proxy.as_ref()).map_err(oauth_error)?;
    let login_id = uuid::Uuid::new_v4().to_string();
    let binding = DeviceBinding::new(
        fence.clone(),
        proxy.as_ref(),
        super::super::current_time_ms(),
    );
    drop(mutation);
    let (snapshot, login, challenge) = new_device_attempt(
        &client,
        login_id.clone(),
        target.as_deref(),
        proxy_id.as_deref(),
    )
    .await
    .map_err(flow_error)?;
    let _mutation = state.setup_guard().await;
    if let Some(expected) = &fence {
        state.store()?.ensure_account_refresh_current(expected)?;
    }
    if route(&state, target.as_deref(), proxy_id.as_deref())? != url {
        return Err(LocalPoolError::invalid_state("Proxy changed during device sign-in").into());
    }
    ensure_account_proxy(state.store()?.gateway(), proxy.as_ref())?;
    let id = login_id.clone();
    let current = state.inner().clone();
    // Never acquire setup_guard in the worker: cancellation joins it while
    // holding that guard. Only complete_codex_oauth commits the account.
    manager
        .start_device_poll(snapshot, async move {
            let tokens = login.wait().await.ok()?;
            if let Some(fence) = fence {
                current
                    .store()
                    .ok()?
                    .ensure_account_refresh_current(&fence)
                    .ok()?;
            }
            if route(&current, target.as_deref(), proxy_id.as_deref()).ok()? != url {
                return None;
            }
            let mut checkpoint = OAuthCompletionCheckpoint::from_tokens(
                &id,
                kind,
                tokens,
                super::super::current_time_ms(),
            )
            .ok()?;
            checkpoint.device_binding = Some(binding);
            encode_completion_checkpoint(&checkpoint).ok()
        })
        .await
        .map_err(flow_error)?;
    Ok(DeviceStart {
        login_id,
        challenge,
    })
}

#[tauri::command]
pub fn codex_device_login_status(
    login_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<OAuthFlowStatus> {
    Ok(state
        .oauth_flow()
        .device_status(&login_id)
        .map_err(flow_error)?)
}

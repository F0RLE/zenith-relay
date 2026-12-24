use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, credential_local_error},
        oauth::{CodexOAuthClient, OAuthClientKind},
        oauth_flow::{OAuthFlowStart, OAuthFlowStatus, SignInScope},
        proxy::{
            ProxyPool, common_proxy_url, effective_proxy_url, ensure_account_proxy, is_proxy_id,
        },
    },
    error::{CommandError, LocalPoolError},
    models::{LocalAccountRecord, SignInNetwork},
    state::DesktopState,
};

use tauri::{AppHandle, Manager, State};
use zenith_relay_core::{
    ProxyConfig,
    providers::connectors::{AccountConnector, AuthAttempt, AuthDecision, AuthPurpose, AuthTarget},
};

mod account;
mod checkpoint;
mod completion;
pub(crate) mod device;
mod flow;
mod route;
#[cfg(windows)]
pub(crate) mod window;
#[cfg(not(windows))]
mod window;

pub(crate) use window::{ApplicationBridge, ConnectionCheck};

#[cfg(windows)]
pub(crate) use window::{PrivateSignInPane, private_sign_in_supported, public_sign_in_page};

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use completion::commit_synthetic_card_login;
use completion::complete_oauth;
use flow::{flow_error, oauth_error, validate_oauth_target, validated_authorization_url};
use route::SignInRoute;

type CommandResult<T> = std::result::Result<T, CommandError>;

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AutomaticLoginRequest {
    Enabled(bool),
    Route {
        #[serde(rename = "notesAccountId")]
        notes_account_id: String,
    },
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignInPresentationRequest {
    embedded: bool,
    open_window: bool,
}

impl SignInPresentationRequest {
    fn should_open_page(&self, automatic_ready: bool) -> bool {
        self.open_window || automatic_ready
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum SignInPageState {
    Closed,
    Opened,
    Failed,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStartResponse {
    #[serde(flatten)]
    flow: OAuthFlowStart,
    embedded: bool,
    page_state: SignInPageState,
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in_network: Option<SignInNetwork>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SignInRequest {
    presentation: Option<SignInPresentationRequest>,
    account_id: Option<String>,
    proxy_id: Option<String>,
    client_kind: Option<OAuthClientKind>,
    automatic_login: Option<AutomaticLoginRequest>,
    route_account_id: Option<String>,
    quota_owner: Option<String>,
}

#[tauri::command]
pub async fn start_codex_oauth(
    app: AppHandle,
    request: tauri::ipc::Request<'_>,
) -> CommandResult<OAuthStartResponse> {
    // Keep the flat IPC contract, but reject unknown routing fields rather
    // than silently starting an unscoped sign-in.
    let invalid = || LocalPoolError::invalid_state("Invalid sign-in request");
    let tauri::ipc::InvokeBody::Json(body) = request.body() else {
        return Err(invalid().into());
    };
    let SignInRequest {
        presentation,
        account_id,
        proxy_id,
        client_kind,
        automatic_login,
        route_account_id,
        quota_owner,
    } = serde::Deserialize::deserialize(body).map_err(|_| invalid())?;
    let state = app
        .try_state::<DesktopState>()
        .ok_or_else(|| LocalPoolError::invalid_state("Account storage is not ready"))?;
    let _mutation = state.setup_guard().await;
    let requested = presentation.unwrap_or(SignInPresentationRequest {
        embedded: false,
        open_window: true,
    });
    let presentation = window::Presentation::requested(requested.embedded);
    crate::diagnostics::breadcrumb(
        "oauth",
        "start",
        &[(
            "account",
            account_id
                .as_deref()
                .map(crate::diagnostics::hash_identifier)
                .unwrap_or_else(|| "none".to_string()),
        )],
    );
    let requested_proxy_id = normalized_proxy_id(proxy_id.as_deref())?;
    let (automatic_requested, source) = route::sign_in_source(automatic_login, route_account_id)?;
    let target_account_id = validate_oauth_target(&state, account_id.as_deref())?;
    let notes_account_id = validate_oauth_target(&state, source.as_deref())?;
    let sign_in_network = if let Some(account_id) = target_account_id.as_deref() {
        state
            .store()?
            .account(account_id)
            .and_then(|account| account.sign_in_network.clone())
    } else {
        None
    };
    if target_account_id.is_some() && notes_account_id.is_some() {
        return Err(LocalPoolError::new(
            crate::local_pool::error::ErrorCode::InvalidState,
            "A sign-in source cannot replace a reauthentication target",
        )
        .into());
    }
    let client_kind = oauth_client_kind(target_account_id.as_deref(), client_kind)?;
    if target_account_id.is_some() && requested_proxy_id.is_some() {
        return Err(LocalPoolError::invalid_state(
            "Reauthentication uses the saved connection route",
        )
        .into());
    }
    let automatic_login = automatic_requested
        .then(|| {
            window::automatic_login::LoginNotes::load(
                target_account_id.as_deref().or(notes_account_id.as_deref()),
                client_kind,
                &state,
                notes_account_id.is_some(),
            )
        })
        .transpose()?
        .flatten();
    let route = SignInRoute::resolve(
        &state,
        target_account_id.as_deref().or(notes_account_id.as_deref()),
        requested_proxy_id.as_deref(),
    )?;
    let binding = route.binding(
        &state,
        client_kind,
        target_account_id.as_deref(),
        notes_account_id.as_deref(),
        quota_owner.as_deref(),
        None,
    )?;
    let device_profile_id = route::device_profile_id(
        &state,
        target_account_id.as_deref(),
        notes_account_id.as_deref(),
    )?
    .unwrap_or_else(|| format!("account_{}", uuid::Uuid::new_v4().simple()));
    let mut oauth = CodexOAuthClient::new_with_proxy_for_kind(client_kind, route.proxy.as_ref())
        .map_err(oauth_error)?;
    if client_kind == OAuthClientKind::Siwc {
        let credentials = target_account_id
            .as_deref()
            .map(|id| CredentialStore::from_backend(NativeSecretBackend).load(id))
            .transpose()
            .map_err(credential_local_error)?
            .flatten();
        let registration = credentials.as_ref().and_then(|c| c.siwc_registration());
        let host_id = siwc_host_id(&device_profile_id);
        oauth = oauth
            .with_siwc_registration(host_id, registration)
            .and_then(|oauth| {
                oauth.with_siwc_login_hint(credentials.as_ref().and_then(|c| c.email()))
            })
            .map_err(oauth_error)?;
    }
    let flow = state.oauth_flow();
    let mut start = flow
        .start_scoped(
            &oauth,
            SignInScope {
                target_account_id: target_account_id.as_deref(),
                sign_in_proxy_id: requested_proxy_id.as_deref(),
                notes_account_id: notes_account_id.as_deref(),
                route_digest: binding,
                quota_owner: quota_owner.as_deref(),
                device_profile_id: Some(&device_profile_id),
            },
        )
        .await
        .map_err(flow_error)?;
    if automatic_requested {
        start.automatic_login = Some(automatic_login.is_some());
    }
    let authorization_url = validated_authorization_url(&start)?;
    let page_state = if start.status == OAuthFlowStatus::Pending
        && requested.should_open_page(automatic_login.is_some())
    {
        let route = match SignInRoute::for_attempt(&state, &start) {
            Ok(route) => route,
            Err(error) => {
                let _ = flow.cancel(&start.login_id).await;
                return Err(error.into());
            }
        };
        match window::open_sign_in_window(
            &app,
            &authorization_url,
            &start,
            route.url(),
            automatic_login,
            presentation,
        )
        .await
        {
            Ok(()) => SignInPageState::Opened,
            Err(error) => {
                let callback_received = flow
                    .status(&start.login_id)
                    .is_ok_and(|current| current.status == OAuthFlowStatus::CallbackReceived);
                if !presentation.is_embedded() && !callback_received {
                    let _ = flow.cancel(&start.login_id).await;
                    return Err(error.into());
                }
                // Retry in the private window only.
                start.automatic_login = Some(false);
                SignInPageState::Failed
            }
        }
    } else {
        SignInPageState::Closed
    };
    Ok(OAuthStartResponse {
        flow: start,
        embedded: presentation.is_embedded(),
        page_state,
        sign_in_network,
    })
}

#[tauri::command]
pub async fn resume_codex_oauth(
    app: AppHandle,
    login_id: String,
    embedded: Option<bool>,
    state: State<'_, DesktopState>,
) -> CommandResult<OAuthFlowStart> {
    let _mutation = state.setup_guard().await;
    crate::diagnostics::breadcrumb(
        "oauth",
        "resume",
        &[("login", crate::diagnostics::hash_identifier(&login_id))],
    );
    let flow = state.oauth_flow();
    let saved = flow.status(&login_id).map_err(flow_error)?;
    oauth_client_kind(saved.target_account_id.as_deref(), Some(saved.client_kind))?;
    let start = flow.resume(&login_id).await.map_err(flow_error)?;
    let authorization_url = validated_authorization_url(&start)?;
    if start.status == OAuthFlowStatus::Pending {
        let route = SignInRoute::for_attempt(&state, &start)?;
        let presentation = window::Presentation::requested(embedded.unwrap_or(false));
        if window::continue_automatic_login_manually(&app, &login_id)
            || (presentation.is_embedded() && window::focus_embedded_sign_in(&login_id))
        {
            return Ok(start);
        }
        window::open_sign_in_window(
            &app,
            &authorization_url,
            &start,
            route.url(),
            None,
            presentation,
        )
        .await?;
    }
    Ok(start)
}

fn oauth_client_kind(
    account_id: Option<&str>,
    requested: Option<OAuthClientKind>,
) -> Result<OAuthClientKind, LocalPoolError> {
    authorized_client_kind(account_id, requested, None)
}

fn authorized_client_kind(
    account_id: Option<&str>,
    requested: Option<OAuthClientKind>,
    flow: Option<zenith_relay_core::providers::connectors::AccountSignInFlow>,
) -> Result<OAuthClientKind, LocalPoolError> {
    let stored = account_id
        .map(|account_id| CredentialStore::from_backend(NativeSecretBackend).load(account_id))
        .transpose()
        .map_err(credential_local_error)?
        .flatten();
    let kind = if let Some(stored) = stored {
        let kind = stored.oauth_client_kind();
        if requested.is_some_and(|requested| requested != kind) {
            return Err(LocalPoolError::new(
                crate::local_pool::error::ErrorCode::Conflict,
                "Reauthenticate with the original OAuth client. Add another connection to use a different client.",
            ));
        }
        kind
    } else {
        requested.unwrap_or(OAuthClientKind::Codex)
    };
    use zenith_relay_core::providers::connectors::{AccountConnector, account_sign_in};
    if !zenith_relay_core::providers::access::AuthSwitches::desktop_account(kind)
        || account_sign_in(kind.connector_id(), flow).is_none()
        || (flow.is_none() && !kind.descriptor().supports_private_sign_in())
    {
        return Err(LocalPoolError::invalid_state("sign-in method disabled"));
    }
    Ok(kind)
}

pub(in crate::local_pool) fn siwc_host_id(device_profile_id: &str) -> String {
    zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(device_profile_id)
        .siwc_host_id()
}

fn normalized_proxy_id(proxy_id: Option<&str>) -> Result<Option<String>, LocalPoolError> {
    let Some(proxy_id) = proxy_id
        .map(str::trim)
        .filter(|proxy_id_text| !proxy_id_text.is_empty())
    else {
        return Ok(None);
    };
    if !is_proxy_id(proxy_id) {
        return Err(LocalPoolError::new(
            crate::local_pool::error::ErrorCode::InvalidState,
            "stored proxy id is invalid",
        ));
    }
    Ok(Some(proxy_id.to_string()))
}

pub(super) fn sign_in_proxy_url(proxy_id: &str) -> Result<String, LocalPoolError> {
    if !is_proxy_id(proxy_id) {
        return Err(LocalPoolError::new(
            crate::local_pool::error::ErrorCode::InvalidState,
            "stored proxy id is invalid",
        ));
    }
    // Route::new validates the stored endpoint for all three route modes.
    ProxyPool::load()?.stored_url(proxy_id)
}

fn parsed_proxy(proxy_url: Option<&str>) -> Result<Option<ProxyConfig>, LocalPoolError> {
    proxy_url
        .map(|proxy_url_text| {
            ProxyConfig::parse(proxy_url_text).map_err(|_| {
                LocalPoolError::new(
                    crate::local_pool::error::ErrorCode::InvalidState,
                    "stored proxy URL is invalid",
                )
            })
        })
        .transpose()
}

pub(crate) fn close_sign_in_window(login_id: &str) {
    window::close_sign_in_window(login_id);
}

pub(crate) fn has_sign_in_window() -> bool {
    window::has_sign_in_window()
}

#[cfg(windows)]
pub(crate) fn close_embedded_sign_in() {
    window::close_embedded_sign_in();
}

#[cfg(windows)]
pub use window::SignInBounds;
#[cfg(windows)]
#[tauri::command]
pub async fn update_codex_oauth_view(
    window: tauri::WebviewWindow,
    login_id: String,
    revision: u64,
    bounds: Option<SignInBounds>,
) -> CommandResult<bool> {
    if !crate::tray::is_main_window_label(window.label()) {
        return Err(LocalPoolError::new(
            crate::local_pool::error::ErrorCode::InvalidState,
            "The embedded sign-in page belongs to the main window.",
        )
        .into());
    }
    window::place_embedded_sign_in(&login_id, revision, bounds)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn cancel_codex_oauth(
    login_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    window::close_sign_in_window(&login_id);
    crate::diagnostics::breadcrumb(
        "oauth",
        "cancel",
        &[("login", crate::diagnostics::hash_identifier(&login_id))],
    );
    state
        .oauth_flow()
        .cancel(&login_id)
        .await
        .map_err(flow_error)?;
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthCompletionResponse {
    #[serde(flatten)]
    record: LocalAccountRecord,
    notes_save_failed: bool,
}

#[tauri::command]
pub async fn complete_codex_oauth(
    login_id: String,
    draft_revision: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<OAuthCompletionResponse> {
    let _mutation = state.setup_guard().await;
    crate::diagnostics::breadcrumb(
        "oauth",
        "complete",
        &[("login", crate::diagnostics::hash_identifier(&login_id))],
    );
    // Completion consumes the native attempt. Check its scope beforehand,
    // but never consume a draft for a failed or rolled-back account write.
    let attach = draft_revision.is_some()
        && state
            .oauth_flow()
            .allows_login_draft(&login_id)
            .map_err(flow_error)?;
    let record = complete_oauth(&login_id, &state).await?;
    let notes_save_failed = if let Some(revision) = draft_revision.filter(|_| attach) {
        crate::local_pool::accounts::login::draft::attach(&record.account.id, &revision, &state)
            .await
            .is_err()
    } else {
        false
    };
    Ok(OAuthCompletionResponse {
        record,
        notes_save_failed,
    })
}

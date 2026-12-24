use super::*;
use crate::local_pool::source_connection::{
    SourceKeyChange,
    grant::{Credential, LoginTarget, existing_login},
    save_source_key,
};
use std::io::Read;
use tauri_plugin_dialog::DialogExt;
use zenith_relay_core::providers::{
    keys::{KeyAccess, KeyConnector},
    vertex::{MAX_DOCUMENT_BYTES, ServiceAccount},
};
use zeroize::Zeroizing;

fn invalid() -> LocalPoolError {
    LocalPoolError::invalid_state("Invalid Vertex service account or model selection")
}

// The path and JSON are selected natively, never supplied or read by the WebView.
fn pick(app: &tauri::AppHandle) -> LocalResult<Option<ServiceAccount>> {
    let Some(path) = app
        .dialog()
        .file()
        .add_filter("Service account", &["json"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let file =
        std::fs::File::open(path.into_path().map_err(|_| invalid())?).map_err(|_| invalid())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(invalid());
    }
    let mut document = Zeroizing::new(Vec::with_capacity(MAX_DOCUMENT_BYTES + 1));
    file.take((MAX_DOCUMENT_BYTES + 1) as u64)
        .read_to_end(&mut document)
        .map_err(|_| invalid())?;
    ServiceAccount::parse(&document)
        .map(Some)
        .map_err(|_| invalid())
}

#[tauri::command]
pub async fn connect_vertex_service_account(
    app: tauri::AppHandle,
    location: String,
    models: Vec<String>,
    proxy_id: Option<String>,
    source_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<ProviderSourceRecord>> {
    require_sign_in(KeyConnector::Vertex)?;
    let mut proxy_id = source_connection::normalize_proxy_id(proxy_id)?;
    let (id, target) = if let Some(id) = source_id {
        let store = state.store()?;
        let (record, fence) = store.source_refresh_scope(&id)?;
        if record
            .key_access
            .is_none_or(|a| a.connector != KeyConnector::Vertex)
            || (proxy_id.is_some() && proxy_id != record.proxy_id)
            || !models.is_empty()
        {
            return Err(invalid().into());
        }
        proxy_id.clone_from(&record.proxy_id);
        (id, Some(fence))
    } else {
        if models.len() > 128
            || !models.iter().all(|model| {
                zenith_relay_core::is_valid_model_id(model)
                    && model
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            })
        {
            return Err(invalid().into());
        }
        (format!("source_{}", Uuid::new_v4().simple()), None)
    };
    let login = LoginTarget::capture(&state, KeyConnector::Vertex, target)?;
    let Some(account) = tauri::async_runtime::spawn_blocking(move || pick(&app))
        .await
        .map_err(|_| invalid())??
    else {
        return Ok(None);
    };
    let proxy = source_connection::proxy_url(proxy_id.as_deref())?;
    let mut grant = account
        .authorize(id.clone(), location, proxy.as_deref())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    let target = login.resolve(&grant.claim())?;
    let prepared = if target.is_none() {
        edit::check_proxy(&proxy_id, &proxy)?;
        let mut record = ProviderSourceRecord::new(
            id.clone(),
            "Vertex AI".into(),
            grant.root().ok_or_else(invalid)?,
            WireApi::Gemini,
        );
        record.models = models;
        record.proxy_id.clone_from(&proxy_id);
        record.key_access = Some(KeyAccess {
            connector: KeyConnector::Vertex,
            grant_expires_at_ms: Some(grant.expires_at_ms()),
            extra_usage_disabled: false,
            reserve_basis_points: 0,
        });
        let token = grant.token(&id).ok_or_else(invalid)?;
        Some(edit::prepare_new(&state, record, token, proxy.clone()).await?)
    } else {
        None
    };
    let _mutation = state.setup_guard().await;
    edit::check_proxy(&proxy_id, &proxy)?;
    let (record, change) = if let Some(fence) = target {
        let (record, Credential::Vertex(old)) =
            existing_login(&state, fence, &proxy_id, grant.expires_at_ms())?
        else {
            return Err(invalid().into());
        };
        if matches!(login, LoginTarget::Discover(_)) {
            grant
                .reuse_source(&old)
                .map_err(|_| LocalPoolError::new(ErrorCode::Conflict, "service account changed"))?;
        }
        (record, SourceKeyChange::GrantRenew)
    } else {
        (prepared.ok_or_else(invalid)?, SourceKeyChange::GrantCreate)
    };
    let secret = grant.encode().map_err(LocalPoolError::invalid_state)?;
    save_source_key(&state, &record, &secret, change)
        .await
        .map_err(LocalPoolError::from)?;
    Ok(Some(record))
}

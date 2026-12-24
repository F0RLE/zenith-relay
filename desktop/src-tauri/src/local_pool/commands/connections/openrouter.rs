use super::*;
use crate::local_pool::store::SourceRefreshFence;
use zenith_relay_core::providers::{
    attempts::{Attempts, LoginScope},
    keys::{KeyAccess, KeyConnector},
    openrouter::{API_ROOT, Challenge, Pending},
};
use zeroize::Zeroizing;

pub(in crate::local_pool) type SignIns = Attempts<(Pending, Option<SourceRefreshFence>)>;

#[tauri::command]
pub async fn begin_openrouter_sign_in(
    source_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<Challenge> {
    require_sign_in(KeyConnector::Openrouter)?;
    let target = if let Some(id) = source_id {
        let store = state.store()?;
        let (source, fence) = store.source_refresh_scope(&id)?;
        if !source.key_access.is_some_and(|access| {
            access.connector == KeyConnector::Openrouter
                && access.grant_expires_at_ms.is_none()
                && access.endpoint(&source.base_url).is_ok()
        }) {
            return Err(LocalPoolError::invalid_state("Not an OpenRouter key source").into());
        }
        Some(fence)
    } else {
        None
    };
    let start = state
        .openrouter
        .start(LoginScope::openrouter(target.is_some()))
        .ok_or_else(too_many_attempts)?;
    let (pending, challenge) = Pending::begin();
    let deadline = pending.deadline();
    if !start.publish(&challenge.attempt_id, (pending, target), deadline) {
        return Err(device::expired().into());
    }
    Ok(challenge)
}

#[tauri::command]
pub async fn cancel_openrouter_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<bool> {
    Ok(state.openrouter.cancel(None, &attempt_id))
}

#[tauri::command]
pub async fn finish_openrouter_sign_in(
    attempt_id: String,
    code: String,
    proxy_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<ProviderSourceRecord> {
    let code = Zeroizing::new(code);
    let (mut claim, (pending, target), _) = state
        .openrouter
        .take(None, &attempt_id)
        .map_err(|_| LocalPoolError::invalid_state("OpenRouter authorization expired"))?;
    let mut proxy_id = source_connection::normalize_proxy_id(proxy_id)?;
    if let Some(fence) = target.as_ref() {
        let store = state.store()?;
        let source = store.source_at_refresh_fence(fence)?;
        if proxy_id.is_some() && proxy_id != source.proxy_id {
            return Err(LocalPoolError::invalid_state("OpenRouter proxy changed").into());
        }
        proxy_id.clone_from(&source.proxy_id);
    }
    let proxy_url = source_connection::proxy_url(proxy_id.as_deref())?;
    let key = pending
        .exchange(code.trim(), proxy_url.as_deref())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    if !claim.current() {
        return Err(LocalPoolError::invalid_state("OpenRouter authorization expired").into());
    }
    if let Some(fence) = target {
        let _mutation = state.setup_guard().await;
        edit::check_proxy(&proxy_id, &proxy_url)?;
        let source = state.store()?.source_at_refresh_fence(&fence)?.clone();
        if !claim.accept_reply(None) {
            return Err(LocalPoolError::invalid_state("OpenRouter authorization expired").into());
        }
        return edit::rotate_source_key(&state, source, &key).await;
    }
    edit::check_proxy(&proxy_id, &proxy_url)?;
    let mut source = ProviderSourceRecord::new(
        format!("source_{}", Uuid::new_v4().simple()),
        "OpenRouter".into(),
        API_ROOT.into(),
        WireApi::Responses,
    );
    source.proxy_id = proxy_id;
    source.key_access = Some(KeyAccess {
        connector: KeyConnector::Openrouter,
        grant_expires_at_ms: None,
        extra_usage_disabled: false,
        reserve_basis_points: 0,
    });
    let prepared = edit::prepare_new(&state, source, &key, proxy_url.clone()).await;
    let _mutation = state.setup_guard().await;
    if !claim.accept_reply(None) {
        return Err(LocalPoolError::invalid_state("OpenRouter authorization expired").into());
    }
    let prepared = prepared?;
    edit::check_proxy(&prepared.proxy_id, &proxy_url)?;
    edit::save_new(&state, prepared, &key).await
}

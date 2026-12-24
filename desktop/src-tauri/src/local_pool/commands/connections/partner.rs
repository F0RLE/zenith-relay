//! The renderer can choose a provider and confirm spending policy, never
//! supply the application, callback, destinations or credentials.
use super::device::{ProxySnapshot, expired};
use super::*;
use crate::local_pool::{
    accounts::oauth_flow::partner_listener,
    source_connection::{
        SourceKeyChange,
        grant::{Credential, LoginTarget, existing_login},
        save_source_key,
    },
};
use serde::Serialize;
use zenith_relay_core::providers::{
    attempts::{Attempts, ClaimError, LoginScope},
    keys::{KeyAccess, KeyConnector},
    partner::{self, Access, Application, Challenge, Login, Progress, Provider},
};
use zeroize::Zeroizing;

#[cfg(test)]
mod lifecycle;

pub(in crate::local_pool) type SignIns = Attempts<Pending>;

fn authorization_error(message: &'static str) -> LocalPoolError {
    let code = partner::AuthorizationFailure::classify(message).code();
    LocalPoolError::invalid_state(message).with_diagnostic(
        crate::local_pool::error::ErrorDiagnostics {
            reason: Some(code.into()),
            retryable: Some(false),
            ..Default::default()
        },
    )
}

pub(in crate::local_pool) struct Pending {
    login: Login,
    callback: Option<tokio::sync::oneshot::Receiver<Zeroizing<String>>>,
    proxy: ProxySnapshot,
    target: LoginTarget,
    copilot_rebind_to: Option<String>,
}

#[tauri::command]
pub fn local_partner_connectors() -> CommandResult<Vec<partner::ConnectorInfo>> {
    Ok(Application::desktop_list()
        .map_err(authorization_error)?
        .into_iter()
        .filter_map(|app| app.connector_info(Access::Desktop))
        .collect())
}

#[tauri::command]
pub async fn begin_partner_sign_in(
    provider: Provider,
    proxy_id: Option<String>,
    source_id: Option<String>,
    extra_usage_disabled: Option<bool>,
    copilot_rebind_to: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<Challenge> {
    let app = Application::desktop_login(provider, extra_usage_disabled.unwrap_or(true))
        .map_err(authorization_error)?;
    let mut proxy = source_connection::normalize_proxy_id(proxy_id)?;
    if let Some(root) = &copilot_rebind_to
        && (source_id.is_none()
            || provider != Provider::Copilot
            || !provider.routes().any(|route| route.base_url == root))
    {
        return Err(LocalPoolError::invalid_state("invalid Copilot rebind target").into());
    }
    let (source, target) = if let Some(id) = source_id {
        let store = state.store()?;
        let (saved, fence) = store.source_refresh_scope(&id)?;
        if app.access != Access::Desktop
            || !saved.expiring_grant()
            || saved
                .key_access
                .is_none_or(|a| a.connector != KeyConnector::Partner(provider))
            || (proxy.is_some() && proxy != saved.proxy_id)
            || copilot_rebind_to
                .as_deref()
                .is_some_and(|root| saved.in_pool || root == saved.base_url.trim_end_matches('/'))
        {
            return Err(expired().into());
        }
        proxy.clone_from(&saved.proxy_id);
        (id, Some(fence))
    } else {
        (format!("source_{}", Uuid::new_v4().simple()), None)
    };
    let scope = LoginScope::partner(provider, target.is_some());
    let target = if app.access == Access::SignIn {
        LoginTarget::Discover(Default::default())
    } else {
        LoginTarget::capture(&state, KeyConnector::Partner(provider), target)?
    };
    let proxy = ProxySnapshot::capture(proxy)?;
    let client = partner::http_client(proxy.url()).map_err(authorization_error)?;
    let start = state.partner.start(scope).ok_or_else(too_many_attempts)?;
    let (login, challenge) = Login::start(app, Access::Desktop, &source, &client)
        .await
        .map_err(authorization_error)?;
    let callback = match login.browser_callback() {
        Some((check, deadline)) => Some(
            partner_listener(check, deadline)
                .await
                .map_err(|_| LocalPoolError::invalid_state("OAuth callback port unavailable"))?,
        ),
        None => None,
    };
    proxy.check()?;
    let id = login.id().to_owned();
    let deadline = login.deadline();
    if !start.publish(
        &id,
        Pending {
            login,
            callback,
            proxy,
            target,
            copilot_rebind_to,
        },
        deadline,
    ) {
        return Err(expired().into());
    }
    Ok(challenge)
}

#[tauri::command]
pub fn cancel_partner_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<bool> {
    Ok(state.partner.cancel(None, &attempt_id))
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Receipt {
    Pending {
        poll_after_seconds: u64,
    },
    Verified,
    Connected {
        source_id: String,
        grant_info: partner::GrantInfo,
    },
}

fn new_source(
    app: &Application,
    id: String,
    proxy: Option<String>,
    expires: u64,
) -> LocalResult<ProviderSourceRecord> {
    if app.access != Access::Desktop || app.validate(Access::Desktop).is_err() {
        return Err(expired());
    }
    let route = app.provider.route().ok_or_else(expired)?;
    let mut source = ProviderSourceRecord::new(
        id,
        app.provider.name().into(),
        route.base_url.into(),
        route.upstream[0],
    );
    source.proxy_id = proxy;
    let access = KeyAccess {
        connector: route.connector,
        grant_expires_at_ms: Some(expires),
        extra_usage_disabled: app.extra_usage_disabled,
        reserve_basis_points: 0,
    };
    access
        .bind_protocol(&source.base_url, &mut source.protocol_config)
        .map_err(core_error)?;
    source.key_access = Some(access);
    Ok(source)
}

#[tauri::command]
pub async fn advance_partner_sign_in(
    attempt_id: String,
    callback: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<Receipt> {
    let (mut poll, mut pending, _) = match state.partner.take(None, &attempt_id) {
        Ok(claim) => claim,
        Err(ClaimError::Busy) => {
            return Ok(Receipt::Pending {
                poll_after_seconds: 1,
            });
        }
        Err(ClaimError::Expired) => return Err(expired().into()),
    };
    let mut callback = callback.map(Zeroizing::new);
    let original = pending.login.application();
    let app = Application::desktop_login(original.provider, original.extra_usage_disabled)
        .map_err(authorization_error)?;
    pending.proxy.check()?;
    if !pending.login.active(&attempt_id) || pending.login.application() != &app {
        return Err(expired().into());
    }
    if callback.is_none()
        && let Some(listener) = pending.callback.as_mut()
    {
        use tokio::sync::oneshot::error::TryRecvError;
        match listener.try_recv() {
            Ok(url) => callback = Some(url),
            Err(TryRecvError::Empty) => {
                if !poll.accept_reply(Some(pending)) {
                    return Err(expired().into());
                }
                return Ok(Receipt::Pending {
                    poll_after_seconds: 1,
                });
            }
            Err(TryRecvError::Closed) => return Err(expired().into()),
        }
    }
    // Manual returns and automatic returns use one exchange and consume one attempt.
    pending.callback = None;
    let client = partner::http_client(pending.proxy.url()).map_err(authorization_error)?;
    let result = pending
        .login
        .advance(
            &attempt_id,
            &app,
            callback.as_deref().map(String::as_str),
            &client,
        )
        .await
        .map_err(authorization_error)?;
    pending.proxy.check()?;
    if !poll.current() || !pending.login.active(&attempt_id) {
        return Err(expired().into());
    }
    let mut grant = match result {
        Progress::Wait(poll_after_seconds) => {
            if !poll.accept_reply(Some(pending)) {
                return Err(expired().into());
            }
            return Ok(Receipt::Pending { poll_after_seconds });
        }
        Progress::Verified if poll.accept_reply(None) => return Ok(Receipt::Verified),
        Progress::Verified => return Err(expired().into()),
        Progress::Authorized(grant) => grant,
    };
    let target = pending.target.resolve(&grant.claim())?;
    if pending.copilot_rebind_to.is_some() && target.is_none() {
        return Err(expired().into());
    }
    let new_source = if target.is_none() {
        let mut source = new_source(
            &app,
            pending.login.source().to_owned(),
            pending.proxy.id.clone(),
            grant.expires_at_ms(),
        )?;
        source.base_url = grant.route().ok_or_else(expired)?.base_url.into();
        Some(if grant.can_store_pending(&source.id, &app) {
            source.normalize();
            source
        } else {
            let token = grant.token(&source.id, &app).ok_or_else(expired)?;
            edit::prepare_new(
                &state,
                source,
                token,
                pending.proxy.url().map(str::to_owned),
            )
            .await?
        })
    } else {
        None
    };
    let _mutation = state.setup_guard().await;
    let (source, change) = if let Some(fence) = target {
        let (mut source, Credential::Partner(old)) =
            existing_login(&state, fence, &pending.proxy.id, grant.expires_at_ms())?
        else {
            return Err(expired().into());
        };
        if matches!(pending.target, LoginTarget::Discover(_)) {
            grant.reuse_desktop_source(&old).map_err(|_| {
                LocalPoolError::new(ErrorCode::Conflict, "provider application changed")
            })?;
        }
        let change = if let Some(root) = pending.copilot_rebind_to.as_deref() {
            if !matches!(pending.target, LoginTarget::Exact(_))
                || source.in_pool
                || !grant.rebinds_copilot(&old, &app, root)
            {
                return Err(LocalPoolError::new(
                    ErrorCode::Conflict,
                    "Copilot account or approved endpoint changed",
                )
                .into());
            }
            source.base_url = root.to_owned();
            SourceKeyChange::CopilotRebind
        } else if matches!(pending.target, LoginTarget::Exact(_))
            && !source.in_pool
            && grant.replaces_muse(&old, &app)
        {
            SourceKeyChange::MuseReplace
        } else {
            SourceKeyChange::GrantRenew
        };
        (source, change)
    } else {
        (
            new_source.ok_or_else(expired)?,
            SourceKeyChange::GrantCreate,
        )
    };
    let sealed = grant.encode().map_err(LocalPoolError::invalid_state)?;
    pending.proxy.check()?;
    if !pending.login.active(&attempt_id) || !poll.accept_reply(None) {
        return Err(expired().into());
    }
    save_source_key(&state, &source, &sealed, change)
        .await
        .map_err(LocalPoolError::from)?;
    Ok(Receipt::Connected {
        source_id: source.id,
        grant_info: grant.info(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenith_relay_core::providers::connectors::AccountConnector;

    #[tokio::test]
    async fn approved_applications_create_bound_connections_outside_the_pool() {
        let root = crate::files::test_temp_root("partner-source");
        let state = DesktopState::open(root.clone()).unwrap();
        let expires = zenith_relay_core::unix_time_ms() + 600_000;
        for provider in [
            Provider::Claude,
            Provider::Antigravity,
            Provider::Devin,
            Provider::GoogleUltra,
            Provider::KimiCom,
            Provider::KimiAi,
            Provider::GrokBuild,
            Provider::MuseCode,
            Provider::Copilot,
        ] {
            let mut app: Application = serde_json::from_value(serde_json::json!({
                "provider": provider,
                "client_id": if provider == Provider::Devin { "" } else { "fixture" },
                "access": "sign_in",
                "extra_usage_disabled": true,
                "redirect_uri": provider.browser().then_some("http://127.0.0.1:53218/callback"),
            }))
            .unwrap();
            let id = format!("source_{}", Uuid::new_v4().simple());
            assert!(new_source(&app, id.clone(), None, expires).is_err());
            app.access = Access::Desktop;
            let mut record = new_source(&app, id, None, expires).unwrap();
            record.models = vec!["fixture-model".into()];
            let project = if provider == Provider::Antigravity {
                "test-project:"
            } else {
                ""
            };
            let key = format!(
                "relay-grant-v1:{}:{project}synthetic",
                provider.connector_id()
            );
            let record = edit::prepare_new(&state, record, &key, None).await.unwrap();
            assert!(!record.in_pool && record.expiring_grant() && record.personal_subscription());
            assert!(source_connection::validate_key_access(&record, "static").is_err());
            let route = provider.route().unwrap();
            assert_eq!(record.base_url, route.base_url);
            assert_eq!(record.wire_api, route.upstream[0]);
            if provider == Provider::MuseCode {
                use zenith_relay_core::{SourceAdapter, WireApi};
                let bindings = record.effective_protocol_bindings().unwrap();
                for wire in [
                    WireApi::ChatCompletions,
                    WireApi::Responses,
                    WireApi::Messages,
                ] {
                    assert_eq!(
                        bindings
                            .iter()
                            .any(|b| b.adapter == SourceAdapter::Native && b.wire_api == wire),
                        wire != WireApi::Messages
                    );
                }
            }
            if matches!(provider, Provider::KimiCom | Provider::KimiAi) {
                use zenith_relay_core::{SourceAdapter, WireApi};
                record.validate_protocol_bindings().unwrap();
                let bindings = record.effective_protocol_bindings().unwrap();
                for wire in [
                    WireApi::ChatCompletions,
                    WireApi::Responses,
                    WireApi::Messages,
                ] {
                    assert!(bindings.iter().any(|binding| {
                        binding.wire_api == wire && binding.adapter == SourceAdapter::Native
                    }));
                }
            }
            assert!(
                save_source_key(&state, &record, &key, SourceKeyChange::Import)
                    .await
                    .is_err()
            );
            assert!(state.store().unwrap().sources().is_empty());
        }
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}

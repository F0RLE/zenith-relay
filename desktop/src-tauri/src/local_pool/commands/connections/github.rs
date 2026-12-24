//! A local user's GitHub identity, separate from inference sources and
//! from the relay operator's login. Only the public OAuth client ID is configured.
use super::device::{ProxySnapshot, expired};
use super::*;
use crate::local_pool::accounts::{
    NativeSecretBackend,
    authority::{ProcessAccountGuard, ProcessAccountLocks, ProcessLockConfig},
};
use serde::Serialize;
use tokio::sync::Mutex as AsyncMutex;
use zenith_relay_core::providers::{
    access::{Readiness, desktop_github_client},
    attempts::{Attempts, ClaimError, LoginScope},
    connectors::{AccountConnectorDescriptor, personal_connector},
    device::{
        Challenge,
        github::{Binding, Connection, GitHub, Profile, SavedProfile, SignIn},
    },
};

pub(crate) mod copilot;

#[derive(Default)]
pub(in crate::local_pool) struct Personal {
    attempts: Attempts<Pending>,
    connection: AsyncMutex<Connection>,
    inventory: AsyncMutex<Option<copilot::Cached>>,
}

struct Pending {
    app: String,
    sign_in: SignIn,
    proxy: ProxySnapshot,
    target: Binding,
    targeted: bool,
}

impl Personal {
    fn invalidate_inventory(&self) {
        if let Ok(mut cache) = self.inventory.try_lock() {
            *cache = None;
        }
    }
}

fn application() -> LocalResult<String> {
    desktop_github_client().map_err(|reason| {
        LocalPoolError::invalid_state(match reason {
            Readiness::Disabled => "sign-in method disabled",
            Readiness::ClientIdRequired => "GitHub OAuth client ID required",
            _ => "invalid GitHub OAuth configuration",
        })
    })
}

#[tauri::command]
pub fn local_personal_connectors() -> Vec<&'static AccountConnectorDescriptor> {
    application()
        .ok()
        .and_then(|_| personal_connector("github.device"))
        .into_iter()
        .collect()
}

async fn exclusive(state: &DesktopState) -> LocalResult<ProcessAccountGuard> {
    let busy = |_| LocalPoolError::new(ErrorCode::Conflict, "GitHub connection is busy");
    ProcessAccountLocks::with_config(state.root.clone(), ProcessLockConfig::default())
        .map_err(busy)?
        .acquire("personal_github_device_v1")
        .await
        .map_err(busy)
}

fn selected_proxy(binding: &Binding, requested: Option<String>) -> LocalResult<ProxySnapshot> {
    let id = source_connection::normalize_proxy_id(requested)?;
    if binding.connected() && id.is_some() && id != binding.proxy_id {
        return Err(LocalPoolError::invalid_state(
            "GitHub connection proxy changed",
        ));
    }
    ProxySnapshot::capture(id.or_else(|| binding.proxy_id.clone()))
}

#[tauri::command]
pub async fn begin_github_sign_in(
    proxy_id: Option<String>,
    profile_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<Challenge> {
    if personal_connector("github.device").is_none() {
        return Err(LocalPoolError::invalid_state("sign-in method disabled").into());
    }
    let app = application()?;
    let (target, proxy, start) = {
        let _owner = exclusive(&state).await?;
        let target = Connection::binding(&NativeSecretBackend, &app)
            .map_err(LocalPoolError::invalid_state)?;
        let proxy = if let Some(id) = profile_id.as_deref() {
            let selected = state
                .github
                .connection
                .lock()
                .await
                .profile(&NativeSecretBackend, &app)
                .map_err(LocalPoolError::invalid_state)?;
            if !selected.is_some_and(|profile| profile.profile_id == id) {
                return Err(
                    LocalPoolError::new(ErrorCode::Conflict, "GitHub selection changed").into(),
                );
            }
            selected_proxy(&target, proxy_id)?
        } else {
            // A different account must not silently inherit the current proxy.
            ProxySnapshot::capture(source_connection::normalize_proxy_id(proxy_id)?)?
        };
        let start = state
            .github
            .attempts
            .start(LoginScope::personal(GitHub, profile_id.is_some()))
            .ok_or_else(too_many_attempts)?;
        (target, proxy, start)
    };
    let (sign_in, challenge) = SignIn::begin(app.clone(), proxy.url())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    proxy.check()?;
    let deadline = sign_in.deadline();
    let pending = Pending {
        app,
        sign_in,
        proxy,
        target,
        targeted: profile_id.is_some(),
    };
    if !start.publish(&challenge.attempt_id, pending, deadline) {
        return Err(expired().into());
    }
    Ok(challenge)
}

#[tauri::command]
pub fn cancel_github_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<bool> {
    Ok(state.github.attempts.cancel(None, &attempt_id))
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Progress {
    Pending { poll_after_seconds: u64 },
    Connected { profile: Profile },
}

#[tauri::command]
pub async fn poll_github_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<Progress> {
    let (mut poll, mut pending, _) = match state.github.attempts.take(None, &attempt_id) {
        Ok(claim) => claim,
        Err(ClaimError::Busy) => {
            return Ok(Progress::Pending {
                poll_after_seconds: 1,
            });
        }
        Err(ClaimError::Expired) => return Err(expired().into()),
    };
    pending.proxy.check()?;
    let result = pending
        .sign_in
        .poll(&attempt_id, pending.proxy.url())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    let grant = match result {
        Err(poll_after_seconds) => {
            if !poll.accept_reply(Some(pending)) {
                return Err(expired().into());
            }
            return Ok(Progress::Pending { poll_after_seconds });
        }
        Ok(grant) => grant,
    };
    let _owner = exclusive(&state).await?;
    let mut connection = state.github.connection.lock().await;
    pending.proxy.check()?;
    if application()? != pending.app
        || !pending.sign_in.active(&attempt_id)
        || !poll.accept_reply(None)
    {
        return Err(expired().into());
    }
    let profile = if pending.targeted {
        connection.finish(
            &NativeSecretBackend,
            &pending.app,
            &pending.target,
            pending.proxy.id,
            grant,
        )
    } else {
        connection.enroll(
            &NativeSecretBackend,
            &pending.app,
            &pending.target,
            pending.proxy.id,
            grant,
        )
    }
    .map_err(LocalPoolError::invalid_state)?;
    state.github.invalidate_inventory();
    Ok(Progress::Connected { profile })
}

#[tauri::command]
pub async fn github_profiles(state: State<'_, DesktopState>) -> CommandResult<Vec<SavedProfile>> {
    let _owner = exclusive(&state).await?;
    Ok(Connection::profiles(&NativeSecretBackend, &application()?)
        .map_err(LocalPoolError::invalid_state)?)
}

#[tauri::command]
pub async fn select_github_profile(
    profile_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<Profile> {
    let _owner = exclusive(&state).await?;
    let mut connection = state.github.connection.lock().await;
    let profile = connection
        .select(&NativeSecretBackend, &application()?, &profile_id)
        .map_err(LocalPoolError::invalid_state)?;
    state.github.attempts.clear();
    state.github.invalidate_inventory();
    Ok(profile)
}

#[tauri::command]
pub async fn github_profile(
    refresh: bool,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<Profile>> {
    let app = application()?;
    let _owner = exclusive(&state).await?;
    let mut connection = state.github.connection.lock().await;
    let target =
        Connection::binding(&NativeSecretBackend, &app).map_err(LocalPoolError::invalid_state)?;
    if !refresh || !target.connected() {
        return Ok(connection
            .profile(&NativeSecretBackend, &app)
            .map_err(LocalPoolError::invalid_state)?);
    }
    let proxy = selected_proxy(&target, None)?;
    let profile = connection
        .refresh(&NativeSecretBackend, &app, proxy.url())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    proxy.check()?;
    Ok(Some(profile))
}

#[tauri::command]
pub async fn disconnect_github(
    profile_id: Option<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _owner = exclusive(&state).await?;
    state.github.attempts.clear();
    state
        .github
        .connection
        .lock()
        .await
        .disconnect_selected(&NativeSecretBackend, profile_id.as_deref())
        .map_err(LocalPoolError::invalid_state)?;
    state.github.invalidate_inventory();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_does_not_expose_a_device_credential() {
        let progress = serde_json::to_value(Progress::Pending {
            poll_after_seconds: 12,
        })
        .unwrap();
        assert_eq!(
            progress,
            serde_json::json!({"status":"pending","pollAfterSeconds":12})
        );
    }
}

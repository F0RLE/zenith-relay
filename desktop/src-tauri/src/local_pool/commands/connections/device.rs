use super::*;
use crate::local_pool::source_connection::{
    SourceKeyChange,
    grant::{LoginTarget, existing_login},
    save_source_key,
};
use serde::Serialize;
use zenith_relay_core::providers::{
    attempts::{Attempts, ClaimError, LoginScope},
    device::{API_ROOT, Attempt, Challenge, HuggingFace, Profile, Step},
    keys::{KeyAccess, KeyConnector},
};
use zeroize::Zeroizing;

pub(in crate::local_pool) type SignIns = Attempts<Pending>;

pub(in crate::local_pool) struct Pending {
    attempt: Attempt,
    proxy: ProxySnapshot,
    target: LoginTarget,
}

#[derive(Clone)]
pub(super) struct ProxySnapshot {
    pub(super) id: Option<String>,
    url: Option<Zeroizing<String>>,
}

impl ProxySnapshot {
    pub(super) fn capture(id: Option<String>) -> LocalResult<Self> {
        let url = source_connection::proxy_url(id.as_deref())?.map(Zeroizing::new);
        Ok(Self { id, url })
    }

    pub(super) fn check(&self) -> LocalResult<()> {
        let current = source_connection::proxy_url(self.id.as_deref())?.map(Zeroizing::new);
        if current != self.url {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "proxy changed during sign-in",
            ));
        }
        Ok(())
    }

    pub(super) fn url(&self) -> Option<&str> {
        self.url.as_deref().map(String::as_str)
    }
}

pub(super) fn expired() -> LocalPoolError {
    LocalPoolError::invalid_state("device authorization expired or cancelled")
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Progress {
    Pending {
        poll_after_seconds: u64,
    },
    Connected {
        source: Box<ProviderSourceRecord>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile: Option<Profile>,
    },
}

#[tauri::command]
pub async fn begin_huggingface_sign_in(
    client_id: String,
    proxy_id: Option<String>,
    source_id: Option<String>,
    include_profile: Option<bool>,
    state: State<'_, DesktopState>,
) -> CommandResult<Challenge> {
    require_sign_in(KeyConnector::Huggingface)?;
    let mut id = source_connection::normalize_proxy_id(proxy_id)?;
    let target = if let Some(source_id) = source_id {
        let store = state.store()?;
        let (source, fence) = store.source_refresh_scope(&source_id)?;
        if !source.expiring_grant()
            || source
                .key_access
                .is_none_or(|a| a.connector != KeyConnector::Huggingface)
            || (id.is_some() && id != source.proxy_id)
        {
            return Err(LocalPoolError::invalid_state("incompatible device sign-in target").into());
        }
        id.clone_from(&source.proxy_id);
        Some(fence)
    } else {
        None
    };
    let scope = LoginScope::source(HuggingFace, target.is_some());
    let target = LoginTarget::capture(&state, KeyConnector::Huggingface, target)?;
    let proxy = ProxySnapshot::capture(id)?;
    let start = state
        .huggingface
        .start(scope)
        .ok_or_else(too_many_attempts)?;
    let (attempt, challenge) =
        Attempt::begin(client_id, proxy.url(), include_profile.unwrap_or(false))
            .await
            .map_err(LocalPoolError::invalid_state)?;
    proxy.check()?;
    let deadline = attempt.deadline();
    if !start.publish(
        &challenge.attempt_id,
        Pending {
            attempt,
            proxy,
            target,
        },
        deadline,
    ) {
        return Err(expired().into());
    }
    Ok(challenge)
}

#[tauri::command]
pub async fn cancel_huggingface_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<bool> {
    Ok(state.huggingface.cancel(None, &attempt_id))
}

#[tauri::command]
pub async fn poll_huggingface_sign_in(
    attempt_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<Progress> {
    let id = attempt_id.as_str();
    let (mut claim, mut pending, _) = match state.huggingface.take(None, id) {
        Ok(claim) => claim,
        Err(ClaimError::Busy) => {
            return Ok(Progress::Pending {
                poll_after_seconds: 1,
            });
        }
        Err(ClaimError::Expired) => return Err(expired().into()),
    };
    let next = match pending
        .attempt
        .claim(id)
        .map_err(LocalPoolError::invalid_state)?
    {
        Step::Wait(seconds) => Err(seconds),
        Step::Send(poll) => {
            pending.proxy.check()?;
            let reply = poll.exchange(pending.proxy.url()).await;
            pending.proxy.check()?;
            pending
                .attempt
                .accept(reply)
                .map_err(LocalPoolError::invalid_state)?
        }
    };
    let grant = match next {
        Ok(grant) if claim.current() => grant,
        Ok(_) => return Err(expired().into()),
        Err(poll_after_seconds) => {
            if !claim.accept_reply(Some(pending)) {
                return Err(expired().into());
            }
            return Ok(Progress::Pending { poll_after_seconds });
        }
    };
    let proxy = &pending.proxy;
    let client = pending.attempt.client_id();
    let identity = grant
        .identity(proxy.url())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    if !claim.current() || !pending.attempt.can_commit(id, &grant) {
        return Err(expired().into());
    }
    let target = pending.target.resolve(&identity.claim(client))?;
    proxy.check()?;
    let new_source = if target.is_none() {
        let source = device_source(proxy.id.clone(), grant.expires_at_ms);
        Some(edit::prepare_new(&state, source, &grant.token, proxy.url().map(str::to_owned)).await?)
    } else {
        None
    };
    let _mutation = state.setup_guard().await;
    proxy.check()?;
    let (prepared, change) = if let Some(fence) = target {
        let (saved, _) = existing_login(&state, fence, &proxy.id, grant.expires_at_ms)?;
        (saved, SourceKeyChange::GrantRenew)
    } else {
        (
            new_source.ok_or_else(expired)?,
            SourceKeyChange::GrantCreate,
        )
    };
    let secret = identity.encode(&prepared.id, client).ok_or_else(expired)?;
    if !pending.attempt.can_commit(id, &grant) || !claim.accept_reply(None) {
        return Err(expired().into());
    }
    save_source_key(&state, &prepared, &secret, change)
        .await
        .map_err(LocalPoolError::from)?;
    Ok(Progress::Connected {
        source: Box::new(prepared),
        profile: identity.profile,
    })
}

fn device_source(proxy_id: Option<String>, expires: u64) -> ProviderSourceRecord {
    let mut source = ProviderSourceRecord::new(
        format!("source_{}", Uuid::new_v4().simple()),
        "Hugging Face".into(),
        API_ROOT.into(),
        WireApi::ChatCompletions,
    );
    source.proxy_id = proxy_id;
    source.key_access = Some(KeyAccess {
        connector: KeyConnector::Huggingface,
        grant_expires_at_ms: Some(expires),
        extra_usage_disabled: false,
        reserve_basis_points: 0,
    });
    source
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::source_connection::grant::Credential;
    use crate::local_pool::store::secret_store;

    #[tokio::test]
    async fn first_verified_renewal_of_an_old_slot_cannot_duplicate_a_new_owner() {
        let root = crate::files::test_temp_root("device-grant-upgrade");
        let state = DesktopState::open(root.clone()).unwrap();
        let guard = state.setup_guard().await;
        let expires = zenith_relay_core::unix_time_ms() + 600_000;
        let mut old = device_source(None, expires);
        old.models = vec!["fixture/model".into()];
        old.priority = 7;
        old.name = "Existing device".into();
        let old = edit::prepare_new(&state, old, "hf_oauth_old", None)
            .await
            .unwrap();
        let original = Credential::encode(&old, "app", "owner", "hf_oauth_old").unwrap();
        let mut legacy: serde_json::Value = serde_json::from_str(&original).unwrap();
        legacy.as_object_mut().unwrap().remove("capacity").unwrap();
        let legacy = legacy.to_string();
        secret_store::save(&old.secret_ref, &legacy).unwrap();
        state.store().unwrap().upsert_source(old.clone()).unwrap();

        let mut other = device_source(None, expires);
        other.models.clone_from(&old.models);
        let other = edit::prepare_new(&state, other, "hf_oauth_other", None)
            .await
            .unwrap();
        let second = Credential::encode(&other, "app", "owner", "hf_oauth_other").unwrap();
        save_source_key(&state, &other, &second, SourceKeyChange::GrantCreate)
            .await
            .unwrap();
        let both = [old.id.clone(), other.id.clone()].into_iter().collect();
        let error =
            source_connection::grant::check_membership(&state.store().unwrap(), &both).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        let fence = state
            .store()
            .unwrap()
            .source_refresh_fence(&old.id)
            .unwrap();
        let mut renewed = old.clone();
        renewed.key_access.as_mut().unwrap().grant_expires_at_ms = Some(expires + 100_000);
        let next = Credential::encode(&renewed, "app", "owner", "hf_oauth_next").unwrap();
        let error = save_source_key(&state, &renewed, &next, SourceKeyChange::GrantRenew)
            .await
            .unwrap_err();
        assert_eq!(LocalPoolError::from(error).code, ErrorCode::Conflict);
        assert!(secret_store::load(&old.secret_ref).unwrap().as_deref() == Some(&legacy));
        assert!(secret_store::load(&other.secret_ref).unwrap().as_deref() == Some(second.as_str()));
        state
            .store()
            .unwrap()
            .ensure_source_refresh_current(&fence)
            .unwrap();

        source_connection::delete_source(&state, &other.id)
            .await
            .unwrap();
        save_source_key(&state, &renewed, &next, SourceKeyChange::GrantRenew)
            .await
            .unwrap();
        assert_eq!(
            state.store().unwrap().sources(),
            std::slice::from_ref(&renewed)
        );
        assert!(secret_store::load(&old.secret_ref).unwrap().as_deref() == Some(next.as_str()));
        source_connection::delete_source(&state, &old.id)
            .await
            .unwrap();
        drop(guard);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn device_login_keeps_the_grant_private_and_rejects_static_replacement() {
        let root = crate::files::test_temp_root("device-grant");
        let state = DesktopState::open(root.clone()).unwrap();
        let guard = state.setup_guard().await;
        let mut source = device_source(None, zenith_relay_core::unix_time_ms() + 120_000);
        source.models = vec!["fixture/model".into()];
        let token = "hf_oauth_synthetic";
        let source = edit::prepare_new(&state, source, token, None)
            .await
            .unwrap();
        assert!(!source.in_pool && source.expiring_grant() && !source.personal_subscription());
        let saved = source;
        let secret = Credential::encode(&saved, "app", "owner", token).unwrap();
        save_source_key(&state, &saved, &secret, SourceKeyChange::GrantCreate)
            .await
            .unwrap();
        let progress = serde_json::to_string(&Progress::Connected {
            source: Box::new(saved.clone()),
            profile: None,
        })
        .unwrap();
        assert!(!progress.contains(token));
        assert!(!progress.contains("owner"));
        assert!(progress.contains("grantExpiresAtMs"));
        assert!(source_connection::load_for_probe(&state, &saved).is_ok());
        let login = LoginTarget::capture(&state, KeyConnector::Huggingface, None).unwrap();
        let duplicate = device_source(None, zenith_relay_core::unix_time_ms() + 180_000);
        let other_key = Credential::encode(&duplicate, "app", "owner", "hf_oauth_other").unwrap();
        let expires = duplicate.key_access.unwrap().grant_expires_at_ms.unwrap();
        let incoming = zenith_relay_core::providers::device::StoredGrant::read(
            &duplicate.id,
            expires,
            &other_key,
        )
        .unwrap();
        let target = login.resolve(&incoming.claim().unwrap()).unwrap().unwrap();
        let (matched, _) = existing_login(&state, target, &None, expires).unwrap();
        assert_eq!(matched.id, saved.id);
        assert_eq!(matched.models, saved.models);
        let conflict =
            save_source_key(&state, &duplicate, &other_key, SourceKeyChange::GrantCreate)
                .await
                .unwrap_err();
        assert_eq!(LocalPoolError::from(conflict).code, ErrorCode::Conflict);
        assert!(secret_store::load(&duplicate.secret_ref).unwrap().is_none());
        assert!(state.store().unwrap().source(&duplicate.id).is_none());
        for change in [SourceKeyChange::Rotate, SourceKeyChange::Import] {
            assert!(
                save_source_key(&state, &saved, "replacement", change)
                    .await
                    .is_err()
            );
        }
        let fence = state
            .store()
            .unwrap()
            .source_refresh_fence(&saved.id)
            .unwrap();
        let mut renewed = saved.clone();
        renewed.key_access.as_mut().unwrap().grant_expires_at_ms =
            Some(zenith_relay_core::unix_time_ms() + 240_000);
        for (app, owner) in [("other", "owner"), ("app", "other")] {
            let wrong = Credential::encode(&renewed, app, owner, "wrong").unwrap();
            assert!(
                save_source_key(&state, &renewed, &wrong, SourceKeyChange::GrantRenew)
                    .await
                    .is_err()
            );
            assert!(source_connection::stored_key(&saved).unwrap().as_deref() == Some(token));
            state
                .store()
                .unwrap()
                .ensure_source_refresh_current(&fence)
                .unwrap();
        }
        let next = Credential::encode(&renewed, "app", "owner", "hf_oauth_next").unwrap();
        save_source_key(&state, &renewed, &next, SourceKeyChange::GrantRenew)
            .await
            .unwrap();
        assert!(existing_login(&state, target, &None, expires).is_err());
        assert!(
            state
                .store()
                .unwrap()
                .ensure_source_refresh_current(&fence)
                .is_err()
        );
        assert!(
            source_connection::stored_key(&renewed).unwrap().as_deref() == Some("hf_oauth_next")
        );
        assert!(source_connection::stored_key(&saved).unwrap().is_none());
        assert_eq!(
            state.store().unwrap().sources(),
            std::slice::from_ref(&renewed)
        );
        let mut expired = saved.clone();
        expired.key_access.as_mut().unwrap().grant_expires_at_ms = Some(1);
        assert!(source_connection::load_for_probe(&state, &expired).is_err());
        secret_store::delete(&saved.secret_ref).unwrap();
        drop(guard);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}

use super::*;
use crate::providers::chatgpt::connector::oauth::{CodexDeviceLogin, DeviceChallenge};

/// Only non-secret attempt metadata is persisted. A restart before the code
/// is exchanged requires a new challenge; a completed exchange is recoverable.
pub async fn new_device_attempt(
    client: &CodexOAuthClient,
    login_id: String,
    target: Option<&str>,
    proxy: Option<&str>,
) -> Result<(PendingSnapshot, CodexDeviceLogin, DeviceChallenge), OAuthFlowError> {
    let (login, challenge) = client.begin_device_login().await.map_err(|_| {
        OAuthFlowError::new(
            OAuthFlowErrorCode::ListenerUnavailable,
            "Device sign-in unavailable",
        )
    })?;
    let snapshot = PendingSnapshot {
        version: SNAPSHOT_VERSION,
        callback_secret_ref: callback_secret_ref(&login_id),
        login_id,
        authorization_url: challenge.verification_uri.into(),
        pending: OAuthPendingSession::device(login.started_at_ms()),
        status: OAuthFlowStatus::Pending,
        exchange_started: false,
        target_account_id: target.map(str::to_owned),
        notes_account_id: None,
        device_profile_id: None,
        sign_in_proxy_id: proxy.map(str::to_owned),
        sign_in_route_digest: None,
        quota_owner: None,
        callback_proxy_hint: None,
    };
    Ok((snapshot, login, challenge))
}

/// Completed device flows join the existing single-use exchange checkpoint.
/// They never pass a made-up callback through the browser path.
pub fn claim_device_completion(
    host: &impl AttemptHost,
    login_id: &str,
    now_ms: u64,
) -> Result<(), OAuthFlowError> {
    let _guard = host.lock();
    host.write(&device_completion(host, login_id, now_ms)?)
}

/// A Desktop completion may be resumed after a restart. Publish it only after
/// the protected store has acknowledged the exact checkpoint, never before.
pub fn store_device_checkpoint(
    host: &impl AttemptHost,
    login_id: &str,
    encoded: &str,
    now_ms: u64,
) -> Result<(), OAuthFlowError> {
    let _guard = host.lock();
    let snapshot = device_completion(host, login_id, now_ms)?;
    let key = &snapshot.callback_secret_ref;
    let result = (|| {
        host.save_secret(key, encoded)?;
        if host.load_secret(key)?.as_deref() != Some(encoded) {
            return Err(OAuthFlowError::new(
                OAuthFlowErrorCode::RecoveryRequired,
                "Device sign-in checkpoint could not be verified",
            ));
        }
        host.write(&snapshot)
    })();
    if result.is_err() {
        host.delete_secret(key)?;
    }
    result?;
    host.emit(OAuthFlowEvent {
        login_id: login_id.into(),
        status: snapshot.status,
        diagnostic: None,
    });
    Ok(())
}

fn device_completion(
    host: &impl AttemptHost,
    login_id: &str,
    now_ms: u64,
) -> Result<PendingSnapshot, OAuthFlowError> {
    let mut snapshot = host.read(login_id)?;
    if !snapshot.pending.is_device()
        || snapshot.login_id != login_id
        || snapshot.callback_secret_ref != callback_secret_ref(login_id)
        || snapshot.exchange_started
        || snapshot.status != OAuthFlowStatus::Pending
        || snapshot.pending.expires_at_ms() <= now_ms
    {
        return Err(OAuthFlowError::new(
            OAuthFlowErrorCode::Expired,
            "Device sign-in inactive",
        ));
    }
    snapshot.status = OAuthFlowStatus::CallbackReceived;
    snapshot.exchange_started = true;
    Ok(snapshot)
}

//! Poll by owner-approved operation and public attempt ID. No database
//! transaction spans provider I/O and no device code survives restart.
use super::*;
use std::time::Instant;
use zenith_relay_core::providers::{attempts::ClaimError, device::Step};

pub(super) async fn step(w: &Worker, id: Uuid, upload: &WebUpload, reply: &[u8]) -> Response {
    let Some((app, client, include_profile)) = w.vault.device_issuer() else {
        return intake_denied();
    };
    let now = Instant::now();
    let Ok(target) = w.vault.grant_target(&w.origin, id, upload).await else {
        return intake_denied();
    };
    let deadline = now + Duration::from_secs(target.ttl);
    if reply.is_empty() {
        let scope = LoginScope::source(HuggingFace, false);
        let Some(reservation) = w.device.reserve(scope, Some(id), deadline) else {
            return unavailable();
        };
        let Ok((attempt, mut challenge)) =
            Attempt::begin_with_client(app.into(), client, include_profile).await
        else {
            return unavailable();
        };
        if w.vault.grant_target(&w.origin, id, upload).await.is_err() {
            return intake_denied();
        }
        let expires = attempt.deadline().min(deadline);
        challenge.expires_in_seconds = expires.saturating_duration_since(Instant::now()).as_secs();
        if challenge.expires_in_seconds <= challenge.poll_after_seconds
            || !reservation.publish(&challenge.attempt_id, attempt, expires)
        {
            return intake_denied();
        }
        return http::success(json!({
            "state":"pending", "operation_id":id, "authorization":challenge
        }));
    }
    let Ok(attempt_id) = std::str::from_utf8(reply) else {
        return intake_invalid();
    };
    if let Some(attempt_id) = attempt_id.strip_suffix("\ncancel") {
        if !w.device.cancel(Some(id), attempt_id) {
            return intake_denied();
        }
        return http::success(json!({"state":"cancelled","operation_id":id}));
    }
    let (mut reservation, mut attempt, deadline) = match w.device.take(Some(id), attempt_id) {
        Ok(claim) => claim,
        Err(ClaimError::Busy) => return unavailable(),
        Err(ClaimError::Expired) => return intake_denied(),
    };
    let result = match attempt.claim(attempt_id) {
        Ok(Step::Wait(seconds)) => Ok(Err(seconds)),
        Ok(Step::Send(poll)) => attempt.accept(poll.exchange_with_client(client).await),
        Err(_) => return intake_denied(),
    };
    let grant = match result {
        Ok(Ok(grant)) => grant,
        Ok(Err(seconds)) if Instant::now() + Duration::from_secs(seconds) < deadline => {
            if !reservation.accept_reply(Some(attempt)) {
                return intake_denied();
            }
            return http::success(json!({
                "state":"pending", "operation_id":id, "poll_after_seconds":seconds
            }));
        }
        _ => return intake_denied(),
    };
    if !reservation.current() || w.vault.grant_target(&w.origin, id, upload).await.is_err() {
        return intake_denied();
    }
    let Ok(identity) = grant.identity_with_client(client).await else {
        return unavailable();
    };
    if !attempt.can_commit(attempt_id, &grant) || !reservation.accept_reply(None) {
        return intake_denied();
    }
    let Some(encoded) = identity.encode(&target.source.to_string(), app) else {
        return intake_invalid();
    };
    match w
        .vault
        .commit_grant(&w.origin, id, upload, grant.expires_at_ms, &encoded)
        .await
    {
        Ok(Some(source)) => {
            let mut receipt = saved_grant(id, source, identity.info());
            if let Some(profile) = identity.profile {
                receipt["profile"] = json!(profile);
            }
            http::success(receipt)
        }
        Err(Error::Conflict) => intake_conflict(),
        Err(Error::Database | Error::Storage) => unavailable(),
        _ => intake_denied(),
    }
}

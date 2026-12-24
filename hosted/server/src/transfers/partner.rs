//! Owner-approved partner flow. Only the vault worker handles the callback;
//! a receipt never contains a provider token, subject, or refresh material.
use super::*;
use std::time::Instant;
use zenith_relay_core::providers::partner::{Access, AuthorizationFailure, Challenge, Progress};

fn authorization_error(message: &'static str) -> Response {
    let reason = AuthorizationFailure::classify(message);
    let status = match reason {
        AuthorizationFailure::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        AuthorizationFailure::Expired | AuthorizationFailure::Denied => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_REQUEST,
    };
    http::error(status, reason.code(), "Provider authorization failed.")
}

pub(super) async fn step(w: &Worker, id: Uuid, upload: &WebUpload, reply: &[u8]) -> Response {
    let start = Instant::now();
    let Ok(target) = w.vault.grant_target(&w.origin, id, upload).await else {
        return intake_denied();
    };
    let Some((app, http)) = w.vault.partner_issuer(&target.endpoint, upload) else {
        return intake_denied();
    };
    let source = target.source.to_string();
    let deadline = start + Duration::from_secs(target.ttl);
    if reply.is_empty() {
        let scope = LoginScope::partner(app.provider, false);
        let Some(reservation) = w.partner.reserve(scope, Some(id), deadline) else {
            return unavailable();
        };
        let (login, mut auth) = match Login::start(app.clone(), Access::Hosted, &source, http).await
        {
            Ok(result) => result,
            Err(message) => return authorization_error(message),
        };
        if w.vault.grant_target(&w.origin, id, upload).await.is_err() {
            return intake_denied();
        }
        let (ttl, interval) = match &mut auth {
            Challenge::Browser {
                expires_in_seconds, ..
            }
            | Challenge::Headless {
                expires_in_seconds, ..
            } => (expires_in_seconds, 0),
            Challenge::Device { challenge } => (
                &mut challenge.expires_in_seconds,
                challenge.poll_after_seconds,
            ),
        };
        *ttl = (*ttl).min(deadline.saturating_duration_since(Instant::now()).as_secs());
        if *ttl <= interval {
            return intake_denied();
        }
        let attempt = login.id().to_owned();
        let expires = login.deadline();
        if !reservation.publish(&attempt, login, expires) {
            return intake_denied();
        }
        return http::success(json!({"state":"pending","operation_id":id,"authorization":auth}));
    }
    let Ok(reply) = std::str::from_utf8(reply) else {
        return intake_invalid();
    };
    let (attempt, callback) = reply
        .split_once('\n')
        .map_or((reply, None), |(id, url)| (id, Some(url)));
    if callback == Some("cancel") {
        if !w.partner.cancel(Some(id), attempt) {
            return intake_denied();
        }
        return http::success(json!({"state":"cancelled","operation_id":id}));
    }
    let Ok((mut reservation, mut login, deadline)) = w.partner.take(Some(id), attempt) else {
        return intake_denied();
    };
    if login.source() != source || login.application() != app {
        return intake_denied();
    }
    let result = match login.advance(attempt, app, callback, http).await {
        Ok(progress) => progress,
        Err(message) => return authorization_error(message),
    };
    if Instant::now() >= deadline {
        return intake_denied();
    }
    match result {
        Progress::Wait(seconds) if Instant::now() + Duration::from_secs(seconds) < deadline => {
            if !reservation.accept_reply(Some(login)) {
                return intake_denied();
            }
            http::success(json!({
                "state":"pending","operation_id":id,"poll_after_seconds":seconds
            }))
        }
        Progress::Verified if app.access == Access::SignIn && reservation.accept_reply(None) => {
            match w.vault.finish_verification(&w.origin, id, upload).await {
                Ok(()) => http::success(json!({"state":"verified","operation_id":id})),
                Err(_) => intake_denied(),
            }
        }
        Progress::Authorized(grant)
            if app.access == Access::Hosted && reservation.accept_reply(None) =>
        {
            let Ok(encoded) = grant.encode() else {
                return intake_invalid();
            };
            match w
                .vault
                .commit_grant(&w.origin, id, upload, grant.expires_at_ms(), &encoded)
                .await
            {
                Ok(Some(saved)) => http::success(saved_grant(id, saved, grant.info())),
                Err(Error::Conflict) => intake_conflict(),
                Err(Error::Database | Error::Storage) => unavailable(),
                _ => intake_denied(),
            }
        }
        _ => intake_denied(),
    }
}

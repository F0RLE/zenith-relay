//! Normal owner key management never grants local recovery authority.
use super::*;
use axum::extract::Path;
use confirmation::Context;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use std::time::Instant;
use webauthn_rs::prelude::{
    CredentialID, Passkey, PasskeyAuthentication, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, Uuid,
};

const KEY_LIMIT: usize = 8;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Intent {
    Add { label: Option<String> },
    Revoke { passkey_id: Uuid },
}

pub(super) enum Step {
    Create(Option<String>, PasskeyRegistration),
    Confirm(Option<String>, Box<Passkey>, PasskeyAuthentication),
}

fn passkey_error(status: StatusCode, code: &'static str) -> Response {
    let message = match code {
        "invalid_passkey_change" => "Invalid passkey change.",
        "invalid_credential" => "Passkey verification failed.",
        "last_passkey" => "Keep at least one owner passkey.",
        "passkey_limit" => "Owner passkey limit reached.",
        "passkey_changed" => "Passkeys changed. Try again.",
        "different_passkey_required" => {
            "Sign in with a different passkey before removing this one."
        }
        "passkey_rate_limited" => "Too many passkey attempts.",
        _ => "Passkey ceremony expired or already used.",
    };
    http::error(status, code, message)
}

fn expired() -> Response {
    passkey_error(StatusCode::CONFLICT, "passkey_ceremony_expired")
}

fn invalid() -> Response {
    passkey_error(StatusCode::BAD_REQUEST, "invalid_credential")
}

fn status_error(code: &'static str) -> Response {
    passkey_error(StatusCode::CONFLICT, code)
}

#[derive(Serialize)]
struct Challenge<T> {
    ceremony_id: Uuid,
    step: &'static str,
    options: T,
}

fn challenge<T: Serialize>(admin: &Admin, ctx: Context, pending: Step, options: T) -> Response {
    let step = match pending {
        Step::Create(..) => "create",
        Step::Confirm(..) => "confirm",
    };
    let ceremony_id = admin.passkeys.issue(ctx, pending);
    http::success(Challenge {
        ceremony_id,
        step,
        options,
    })
}

pub(super) async fn list(State(s): State<App>, headers: HeaderMap) -> Response {
    owner_projection(
        &s,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_passkeys($1,$4)"),
        None,
    )
    .await
}

#[derive(sqlx::FromRow)]
struct EnrollmentContext {
    owner_id: Uuid,
    deadline_ms: i64,
    sign_in_key: Option<Uuid>,
    active_ids: Vec<Uuid>,
    credentials: Vec<Vec<u8>>,
}

pub(super) async fn start(State(s): State<App>, req: Request) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, req.headers()) {
        Ok(proof) => proof,
        Err(e) => return e.response(),
    };
    let Some(intent) = crate::setup::credential::<Intent>(req).await else {
        return passkey_error(StatusCode::BAD_REQUEST, "invalid_passkey_change");
    };
    let now = Instant::now();
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let keys = sqlx::query_as::<_, EnrollmentContext>(
        "SELECT * FROM relay_hosted.owner_passkey_context($1,$2)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .fetch_optional(&s.pool)
    .await;
    let keys = match keys {
        Ok(Some(keys)) => keys,
        Ok(None) => return denied(),
        Err(_) => return unavailable(),
    };
    let Some(current) = keys.sign_in_key else {
        return confirmation::sign_in_required();
    };
    let ctx = Context::session(tag, keys.owner_id, keys.deadline_ms, now);
    match intent {
        Intent::Add { label } => {
            if label.as_ref().is_some_and(|v| {
                v.is_empty()
                    || v.trim() != v
                    || v.chars().count() > 48
                    || v.chars().any(char::is_control)
            }) {
                return passkey_error(StatusCode::BAD_REQUEST, "invalid_passkey_change");
            }
            if keys.active_ids.len() >= KEY_LIMIT {
                return status_error("passkey_limit");
            }
            if !admin.passkeys.reserve(now) {
                return passkey_error(StatusCode::TOO_MANY_REQUESTS, "passkey_rate_limited");
            }
            let exclude = keys
                .credentials
                .into_iter()
                .map(CredentialID::from)
                .collect();
            let Some((mut options, state)) =
                enrollment::options(&admin.webauthn, ctx.owner, Some(exclude))
            else {
                return unavailable();
            };
            let Some(timeout) = ctx.timeout() else {
                return expired();
            };
            options.public_key.timeout = Some(timeout);
            challenge(admin, ctx, Step::Create(label, state), options)
        }
        Intent::Revoke { passkey_id } => {
            if !keys.active_ids.contains(&passkey_id) {
                return status_error("passkey_changed");
            }
            if keys.active_ids.len() < 2 {
                return status_error("last_passkey");
            }
            if current == passkey_id {
                return status_error("different_passkey_required");
            }
            change(&s, ctx, Change::Revoke(passkey_id)).await
        }
    }
}

pub(super) async fn advance(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, req.headers()) {
        Ok(proof) => proof,
        Err(e) => return e.response(),
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return expired();
    };
    let pending = admin.passkeys.take(id, &tag, Instant::now());
    let Some((ctx, step)) = pending else {
        return expired();
    };
    if let Err(response) = projection::required(projection::refresh_mode(&s, &tag).await) {
        return response.into_response();
    }
    match step {
        Step::Create(label, state) => {
            let Some(registration) =
                crate::setup::credential::<RegisterPublicKeyCredential>(req).await
            else {
                return invalid();
            };
            let Some((mut options, proof, key)) =
                enrollment::register(&admin.webauthn, &state, &registration)
            else {
                return invalid();
            };
            let Some(timeout) = ctx.timeout() else {
                return expired();
            };
            options.public_key.timeout = Some(timeout);
            challenge(
                admin,
                ctx,
                Step::Confirm(label, Box::new(key), proof),
                options,
            )
        }
        Step::Confirm(label, key, state) => {
            let Some(assertion) = crate::setup::credential::<PublicKeyCredential>(req).await else {
                return invalid();
            };
            let Some(key) = enrollment::prove(&admin.webauthn, ctx.owner, &state, *key, &assertion)
            else {
                return invalid();
            };
            change(&s, ctx, Change::Add(&key, label.as_deref())).await
        }
    }
}

enum Change<'a> {
    Add(&'a Passkey, Option<&'a str>),
    Revoke(Uuid),
}

async fn change(s: &App, ctx: Context, change: Change<'_>) -> Response {
    if ctx.timeout().is_none() {
        return expired();
    }
    let (revoke, key, label) = match change {
        Change::Add(key, label) => (None, Some(key), label),
        Change::Revoke(id) => (Some(id), None, None),
    };
    let result = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.change_owner_passkey($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&s.origin)
    .bind(ctx.tag.as_ref())
    .bind(ctx.owner)
    .bind(ctx.deadline_ms)
    .bind(revoke)
    .bind(key.map(|k| k.cred_id().as_slice()))
    .bind(key.map(Json))
    .bind(label)
    .fetch_one(&s.pool)
    .await;
    match result.as_deref() {
        Ok("applied") => http::success(json!({
            "step": if revoke.is_some() { "revoked" } else { "added" }, "session_ended": false
        })),
        Ok("denied") => denied(),
        Ok("expired") => expired(),
        Ok("sign_in_required") => confirmation::sign_in_required(),
        Ok("different_passkey_required") => status_error("different_passkey_required"),
        Ok("last_passkey") => status_error("last_passkey"),
        Ok("passkey_limit") => status_error("passkey_limit"),
        Ok("changed") => status_error("passkey_changed"),
        _ => unavailable(),
    }
}

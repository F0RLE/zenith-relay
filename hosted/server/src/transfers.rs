//! Separate loopback worker behind the HTTPS edge; management handles approval metadata only.
use crate::{
    auth::browser,
    http,
    probes::{self, Stores},
    vault::{Error, ProxyImport, Vault, WebUpload},
};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;
use zenith_relay_core::providers::{
    access::GrantInfo,
    attempts::{Attempts, LoginScope},
    device::{Attempt, HuggingFace},
    partner::Login,
};
use zenith_relay_hosted_device::{
    COPY_COMMIT_PATH, COPY_STATUS_PATH, CopyProof, CopyState, MAX_SOURCE_UPLOAD_BYTES,
    split_source_upload,
};

const MAX_PROXY_UPLOAD_BYTES: usize = 64 * 1024;

mod device;
mod openrouter;
mod partner;

struct Worker {
    origin: String,
    vault: Vault,
    accepting: Semaphore,
    openrouter: Option<openrouter::SignIn>,
    device: Attempts<Attempt>,
    partner: Attempts<Login>,
}

pub async fn router(origin: &str, vault: Vault) -> Result<Router, &'static str> {
    configured_router(origin, vault, None).await
}

pub async fn configured_router(
    origin: &str,
    vault: Vault,
    openrouter_auth_ipv4: Option<std::net::Ipv4Addr>,
) -> Result<Router, &'static str> {
    vault.check_copy_worker(origin).await?;
    let openrouter = openrouter_auth_ipv4
        .map(openrouter::SignIn::new)
        .transpose()?;
    Ok(worker_routes(origin, vault, openrouter))
}

#[cfg(test)]
pub(crate) async fn fixture_openrouter(
    origin: &str,
    vault: Vault,
    issuer: reqwest::Client,
) -> Router {
    vault.check_copy_worker(origin).await.unwrap();
    worker_routes(origin, vault, Some(openrouter::SignIn::fixture(issuer)))
}

fn worker_routes(origin: &str, vault: Vault, openrouter: Option<openrouter::SignIn>) -> Router {
    Router::new()
        .merge(probes::routes(origin, Stores::Transfers(vault.clone())))
        .route(COPY_STATUS_PATH, get(status))
        .route(COPY_COMMIT_PATH, post(commit))
        .route("/api/hosted/v1/transfer/intake/{id}", post(web_source))
        .route("/api/hosted/v1/transfer/proxies/{id}", post(proxies))
        .fallback(http::not_found)
        .method_not_allowed_fallback(http::wrong_method)
        .with_state(Arc::new(Worker {
            origin: origin.to_owned(),
            vault,
            accepting: Semaphore::new(4),
            openrouter,
            device: Attempts::default(),
            partner: Attempts::default(),
        }))
        .layer(middleware::from_fn(http::response_headers))
}

fn proof(h: &HeaderMap) -> Option<CopyProof> {
    if h.contains_key(header::COOKIE) || h.contains_key(header::ORIGIN) {
        return None;
    }
    let value = browser::one(h, "authorization")?.strip_prefix("Bearer ")?;
    CopyProof::presented(value)
}

fn denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "copy_not_authorized",
        "Source copy authorization required.",
    )
}

fn unavailable() -> Response {
    http::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "copy_result_unconfirmed",
        "Source copy result unavailable.",
    )
}

fn reply(proof: &CopyProof, result: Result<Option<(CopyState, bool)>, Error>) -> Response {
    let (state, reuse_proxy) = match result {
        Ok(Some(v)) => v,
        Ok(None) => return denied(),
        Err(Error::Conflict | Error::Stale) => (CopyState::Conflict, false),
        Err(Error::Invalid) => return invalid(),
        Err(_) => return unavailable(),
    };
    let mut data = json!({
        "installation_id":proof.installation_id, "device_id":proof.device_id,
        "operation_id":proof.operation_id, "state":state,
    });
    if reuse_proxy {
        data["reuse_proxy"] = json!(true);
    }
    http::success(data)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_copy",
        "Invalid source copy.",
    )
}

async fn status(State(w): State<Arc<Worker>>, h: HeaderMap) -> Response {
    let Some(proof) = proof(&h) else {
        return denied();
    };
    reply(&proof, w.vault.copy_status(&w.origin, &proof).await)
}

async fn payload(req: Request, max: usize) -> Option<axum::body::Bytes> {
    tokio::time::timeout(Duration::from_secs(5), to_bytes(req.into_body(), max))
        .await
        .ok()?
        .ok()
}

fn binary_upload(headers: &HeaderMap) -> bool {
    browser::one(headers, "content-type") == Some("application/octet-stream")
}

async fn commit(State(w): State<Arc<Worker>>, req: Request) -> Response {
    let Some(proof) = proof(req.headers()) else {
        return denied();
    };
    if !binary_upload(req.headers()) {
        return invalid();
    }
    let Ok(_slot) = w.accepting.try_acquire() else {
        return unavailable();
    };
    match w.vault.copy_status(&w.origin, &proof).await {
        Ok(Some((CopyState::Approved, _))) => (),
        Ok(Some((CopyState::AwaitingApproval, _))) => return denied(),
        other => return reply(&proof, other),
    }
    let Some(body) = payload(req, MAX_SOURCE_UPLOAD_BYTES).await else {
        return invalid();
    };
    let Some((provider, proxy)) = split_source_upload(&body) else {
        return invalid();
    };
    reply(
        &proof,
        w.vault
            .commit_source_copy(&w.origin, &proof, provider, proxy)
            .await
            .map(|state| state.map(|s| (s, false))),
    )
}

fn intake_proof(origin: &str, id: Uuid, headers: &HeaderMap) -> Option<browser::Token> {
    if id.is_nil() || headers.contains_key(header::COOKIE) || !browser::same_origin(headers, origin)
    {
        return None;
    }
    browser::one(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(browser::decode)
}

#[derive(Debug, PartialEq, Eq)]
enum UploadError {
    Denied,
    Invalid,
    Busy,
}

impl UploadError {
    fn response(
        self,
        denied: impl FnOnce() -> Response,
        invalid: impl FnOnce() -> Response,
    ) -> Response {
        match self {
            Self::Denied => denied(),
            Self::Invalid => invalid(),
            Self::Busy => unavailable(),
        }
    }
}

async fn web_upload<'a>(
    origin: &str,
    accepting: &'a Semaphore,
    id: Uuid,
    req: Request,
    max: usize,
) -> Result<(WebUpload, SemaphorePermit<'a>), UploadError> {
    let verifier = intake_proof(origin, id, req.headers()).ok_or(UploadError::Denied)?;
    if !binary_upload(req.headers()) {
        return Err(UploadError::Invalid);
    }
    let slot = accepting.try_acquire().map_err(|_| UploadError::Busy)?;
    let body = payload(req, max).await.ok_or(UploadError::Invalid)?;
    Ok((WebUpload::new(verifier, body), slot))
}

async fn web_source(
    State(w): State<Arc<Worker>>,
    http::PathId(id): http::PathId,
    req: Request,
) -> Response {
    let vertex = browser::one(req.headers(), "x-relay-authorization") == Some("vertex");
    let limit = if vertex {
        zenith_relay_core::providers::vertex::MAX_DOCUMENT_BYTES + WebUpload::VERTEX.len()
    } else {
        MAX_SOURCE_UPLOAD_BYTES
    };
    let (mut upload, _slot) = match web_upload(&w.origin, &w.accepting, id, req, limit).await {
        Ok(upload) => upload,
        Err(error) => return error.response(intake_denied, intake_invalid),
    };
    if !upload.valid_source_size() || vertex != upload.vertex_document().is_some() {
        return intake_invalid();
    }
    if upload.grant_status() {
        return match w.vault.grant_status(&w.origin, id, &upload).await {
            Ok((source, info)) => http::success(json!({
                "state":"inspected","operation_id":id,"source_id":source,"grant_info":info
            })),
            Err(Error::Storage | Error::Database) => unavailable(),
            Err(_) => intake_denied(),
        };
    }
    if upload.requires_external_login() {
        match w.vault.allow_external_login(&w.origin, id).await {
            Ok(()) => {}
            Err(Error::Stale) => return intake_denied(),
            Err(_) => return unavailable(),
        }
    }
    let stored = if upload.vertex_document().is_some() {
        match w.vault.vertex_upload(&w.origin, id, &upload).await {
            Ok(Some((source, info))) => return http::success(saved_grant(id, source, info)),
            Ok(None) => return intake_denied(),
            Err(error) => Err(error),
        }
    } else if upload.subscription().is_some() {
        w.vault
            .commit_subscription_key(&w.origin, id, &upload)
            .await
    } else if let Some(reply) = upload.partner_reply() {
        return partner::step(&w, id, &upload, &reply).await;
    } else if let Some(reply) = upload.device_reply() {
        return device::step(&w, id, &upload, &reply).await;
    } else if let Some(reply) = upload.openrouter_reply() {
        let Some(login) = &w.openrouter else {
            return intake_denied();
        };
        if reply.is_empty() {
            return login.begin(&w, id, &upload).await;
        }
        login.finish(&w, id, &upload, &reply).await
    } else {
        w.vault.commit_web_source(&w.origin, id, &upload).await
    };
    match stored {
        Ok(Some(source)) => {
            http::success(json!({"state":"saved","operation_id":id,"source_id":source}))
        }
        Ok(None) => intake_denied(),
        Err(Error::Invalid) => intake_invalid(),
        Err(Error::Conflict | Error::Stale) => intake_conflict(),
        Err(_) => unavailable(),
    }
}

async fn proxies(
    State(w): State<Arc<Worker>>,
    http::PathId(id): http::PathId,
    req: Request,
) -> Response {
    let (upload, _slot) =
        match web_upload(&w.origin, &w.accepting, id, req, MAX_PROXY_UPLOAD_BYTES).await {
            Ok(upload) => upload,
            Err(error) => return error.response(proxy_denied, || proxy_invalid(Vec::new())),
        };
    match w.vault.import_proxies(&w.origin, id, &upload).await {
        Ok(Some(ProxyImport::Saved { added, duplicates })) => {
            http::success(json!({"added": added, "duplicates": duplicates}))
        }
        Ok(Some(ProxyImport::Invalid { lines })) => proxy_invalid(lines),
        Ok(Some(ProxyImport::Full)) => http::error(
            StatusCode::CONFLICT,
            "proxy_inventory_full",
            "Proxy storage is full.",
        ),
        Ok(None) | Err(Error::Conflict) => proxy_denied(),
        Err(_) => unavailable(),
    }
}

fn proxy_denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "proxy_import_not_authorized",
        "Proxy import authorization required.",
    )
}

fn proxy_invalid(lines: Vec<usize>) -> Response {
    http::error_details(
        StatusCode::BAD_REQUEST,
        "invalid_proxy_list",
        "Invalid proxy list.",
        Some(json!({"lines": lines})),
    )
}

fn saved_grant(operation: Uuid, source: Uuid, info: GrantInfo) -> serde_json::Value {
    json!({"state":"saved","operation_id":operation,"source_id":source,"grant_info":info})
}

fn intake_conflict() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "source_intake_conflict",
        "Source does not match the approved operation.",
    )
}

fn intake_denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "source_intake_not_authorized",
        "Source approval required.",
    )
}

fn intake_invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_intake_secret",
        "Invalid provider key or proxy.",
    )
}

#[cfg(test)]
mod tests;

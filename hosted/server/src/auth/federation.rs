mod providers;
#[cfg(test)]
pub(super) mod tests;
pub use providers::OwnerOidcSettings;

use super::*;
use crate::identity::{
    attempts,
    oidc::{self, Nonce},
};
use axum::extract::{Path, RawQuery};
use confirmation::Approval;
use providers::{Method, Provider};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashMap, path::Path as FilePath, sync::Mutex, time::Instant};
use uuid::Uuid;

const OIDC: &str = "__Host-relay_owner_oidc";
const FINISH: &str = "__Host-relay_owner_oidc_finish";
const FINISH_LIFE: Duration = Duration::from_secs(45);

#[derive(Default)]
pub(super) struct Federation {
    providers: Vec<Provider>,
    attempts: attempts::Attempts<Flow>,
    changes: confirmation::CommandAttempts<Change>,
    verified: Mutex<HashMap<[u8; 32], Verified>>,
}

struct Flow {
    method: Method,
    intent: Intent,
}

enum Intent {
    SignIn(Login, String),
    Link(Box<Approval>),
}

struct Verified {
    flow: Flow,
    subject: [u8; 32],
    fence: attempts::Fence,
}

#[derive(sqlx::FromRow)]
struct Login {
    owner_id: Uuid,
    link_id: Uuid,
    #[sqlx(flatten)]
    epochs: signin::Epochs,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    provider: Method,
    action: Action,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("owner_identity", None)
    }
}

impl confirmation::StoredAction for Change {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.federation.changes
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Link,
    Unlink,
}

impl Federation {
    pub(super) fn configured(c: &Config, web: Option<&FilePath>) -> Result<Self, &'static str> {
        Ok(Self {
            providers: providers::configured(c, web)?,
            ..Default::default()
        })
    }

    fn provider(&self, method: Method) -> Option<&Provider> {
        self.providers.iter().find(|p| p.method == method)
    }

    fn start_attempt(
        &self,
        headers: &HeaderMap,
    ) -> http::ResponseResult<(attempts::Start<'_, Flow>, Token)> {
        let (fresh, state) = browser::random()
            .zip(browser::random())
            .ok_or_else(unavailable)?;
        let start = self
            .attempts
            .start(browser::cookie(headers, OIDC), fresh, Instant::now)
            .map_err(|_| busy())?;
        Ok((start, state))
    }

    pub(super) fn cancel_attempt(&self, h: &HeaderMap) -> bool {
        if let Some(token) = browser::cookie(h, OIDC) {
            self.attempts.cancel(&token);
            true
        } else {
            false
        }
    }

    pub(super) fn cancel(&self, h: &HeaderMap, r: &mut Response) {
        if self.cancel_attempt(h) {
            browser::set_policy(r, OIDC, None, 0, "Lax");
        }
        self.clear(h, r);
    }

    pub(super) fn clear(&self, h: &HeaderMap, r: &mut Response) {
        if let Some(token) = browser::cookie(h, FINISH) {
            self.verified.lock().unwrap().remove(&*token);
            browser::set(r, FINISH, None, 0);
        }
    }

    fn take_verified(&self, token: &Token) -> Option<Verified> {
        self.verified
            .lock()
            .unwrap()
            .remove(&**token)
            .filter(|v| v.fence.live_at(Instant::now()))
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/auth/admin/{id}/begin", post(begin))
        .route(
            "/api/hosted/v1/auth/admin/{id}/callback",
            get(callback).head(http::wrong_method),
        )
        .route("/api/hosted/v1/auth/admin/identity/finish", post(finish))
        .route("/api/hosted/v1/admin/identity-links", get(settings))
        .route("/api/hosted/v1/admin/identity-links/options", post(options))
        .route(
            "/api/hosted/v1/admin/identity-links/{id}/verify",
            post(verify),
        )
}

async fn login_context(s: &App, p: &Provider) -> Result<Option<Login>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM relay_hosted.owner_identity_login_context($1,$2,$3)")
        .bind(&s.origin)
        .bind(p.method.name())
        .bind(p.binding.as_slice())
        .fetch_optional(&s.pool)
        .await
}

pub(super) async fn methods(State(s): State<App>) -> Response {
    let mut methods = Vec::new();
    if let Some(admin) = &s.auth
        && admin.totp.is_some()
        && !admin.federation.providers.is_empty()
    {
        if db::closed_setup(&s.pool, &s.origin).await.is_err() {
            return unavailable();
        }
        for p in &admin.federation.providers {
            match login_context(&s, p).await {
                Ok(Some(_)) => methods.push(p.method),
                Ok(None) => (),
                Err(_) => return unavailable(),
            }
        }
    }
    http::success(json!({"methods":methods}))
}

fn busy() -> Response {
    http::error(
        StatusCode::TOO_MANY_REQUESTS,
        "admin_rate_limited",
        "Too many sign-in attempts.",
    )
}

fn changed() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "owner_identity_changed",
        "Sign-in methods changed. Start again.",
    )
}

async fn begin(
    State(s): State<App>,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    if !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    let Some(admin) = &s.auth else {
        return unavailable();
    };
    let Some(p) = Method::parse(&raw).and_then(|m| admin.federation.provider(m)) else {
        return http::not_found().await;
    };
    if admin.totp.is_none() {
        return denied();
    }
    let (start, state) = match admin.federation.start_attempt(&headers) {
        Ok(attempt) => attempt,
        Err(response) => return response.into_response(),
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let login = match login_context(&s, p).await {
        Ok(Some(login)) => login,
        Ok(None) => return denied(),
        Err(_) => return unavailable(),
    };
    let target = query
        .as_deref()
        .and_then(usage::after_sign_in)
        .unwrap_or_else(|| "/admin/overview".into());
    authorize(
        admin,
        p,
        &headers,
        start,
        state,
        Intent::SignIn(login, target),
    )
}

fn authorize(
    admin: &Admin,
    p: &Provider,
    headers: &HeaderMap,
    start: attempts::Start<'_, Flow>,
    state: Token,
    intent: Intent,
) -> Response {
    let nonce = p.method.nonce();
    let (url, verifier) = p
        .wire
        .authorize(&hex::encode(state.as_ref()), nonce.as_ref());
    if !start.issue(
        Instant::now,
        state,
        attempts::OidcExchange {
            nonce: nonce.unwrap_or_else(Nonce::new_random),
            verifier,
        },
        Flow {
            method: p.method,
            intent,
        },
        false,
    ) {
        return unavailable();
    }
    let mut r = http::success(json!({"authorization_url":url.as_str()}));
    admin.attempts.cancel(headers);
    browser::set(&mut r, ATTEMPT, None, 0);
    admin.federation.clear(headers, &mut r);
    browser::set_policy(
        &mut r,
        OIDC,
        Some(&start.cookie),
        attempts::LIFE.as_secs() as u32,
        "Lax",
    );
    r
}

async fn callback(
    State(s): State<App>,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let failure = || Redirect::to("/admin/login?identity=failed").into_response();
    let Some(admin) = &s.auth else {
        return failure();
    };
    let Some(p) = Method::parse(&raw).and_then(|m| admin.federation.provider(m)) else {
        return failure();
    };
    let (Some(cookie), Some((state, code))) = (
        browser::cookie(&headers, OIDC),
        oidc::callback_fields(query.as_deref(), &p.wire.registration.issuer),
    ) else {
        return failure();
    };
    let Ok((mut pending, _permit)) = admin.federation.attempts.claim_matching(
        &cookie,
        &state,
        code.is_some(),
        |flow| flow.method == p.method,
        Instant::now,
    ) else {
        return failure();
    };
    let Some(code) = code else {
        return failure();
    };
    let nonce = p.method.uses_nonce().then_some(pending.proof.nonce);
    let Some(Ok(subject)) = pending
        .fence
        .run(p.wire.subject(&code, pending.proof.verifier, nonce))
        .await
    else {
        return failure();
    };
    let Some(ticket) = browser::random() else {
        return failure();
    };
    let now = Instant::now();
    pending.fence.until = pending.fence.until.min(now + FINISH_LIFE);
    let mut verified = admin.federation.verified.lock().unwrap();
    verified.retain(|_, v| v.fence.live_at(now));
    if !pending.fence.live_at(now) || verified.len() >= 64 {
        return failure();
    }
    verified.insert(
        *ticket,
        Verified {
            flow: pending.context,
            subject: p.subject_tag(&subject),
            fence: pending.fence,
        },
    );
    let page = match &verified[&*ticket].flow.intent {
        Intent::SignIn(..) => "/admin/login?identity=finish",
        Intent::Link(..) => "/admin/login?identity=link",
    };
    let mut r = Redirect::to(page).into_response();
    browser::set(&mut r, FINISH, Some(&ticket), FINISH_LIFE.as_secs() as u32);
    r
}

async fn links(s: &App, tag: &hmac::Tag) -> Result<Vec<(String, Vec<u8>)>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM relay_hosted.owner_identity_links_for_session($1,$2)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .fetch_all(&s.pool)
        .await
}

async fn settings(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let enrolled = totp::settings(&s, owner.tag()).await?.is_some();
    let saved = links(&s, owner.tag()).await.map_err(|_| unavailable())?;
    let methods: Vec<_> = [Method::Google, Method::Telegram]
        .into_iter()
        .filter_map(|method| {
            let configured = owner.admin.federation.provider(method);
            let link = saved.iter().find(|(name, _)| name == method.name());
            let status = match (configured, link) {
                (Some(p), Some((_, binding)))
                    if binding.as_slice() == p.binding && owner.admin.totp.is_some() =>
                {
                    if enrolled { "linked" } else { "totp_required" }
                }
                (_, Some(_)) => "unavailable",
                (Some(_), None) => "unlinked",
                (None, None) => return None,
            };
            Some(json!({"provider":method,"status":status}))
        })
        .collect();
    Ok(http::success(json!({"methods":methods})))
}

async fn options(State(s): State<App>, req: Request) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, req.headers()) {
        Ok(proof) => proof,
        Err(error) => return error.response(),
    };
    let Some(command) = crate::setup::credential::<Change>(req).await else {
        return changed();
    };
    if command.action == Action::Link && admin.federation.provider(command.provider).is_none() {
        return changed();
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let Ok(saved) = links(&s, &tag).await else {
        return unavailable();
    };
    if saved
        .iter()
        .any(|(name, _)| name == command.provider.name())
        != (command.action == Action::Unlink)
    {
        return changed();
    }
    confirmation::start(&s, tag, command).await
}

async fn verify(State(s): State<App>, Path(id): Path<String>, req: Request) -> Response {
    let Some(admin) = &s.auth else {
        return unavailable();
    };
    let headers = req.headers().clone();
    let (command, approval) = match confirmation::verify::<Change>(&s, &id, req).await {
        Ok(result) => result,
        Err(err) => return err.into_response(),
    };
    if command.action == Action::Unlink {
        let mut r = apply(&s, command.provider, approval, None).await;
        admin.federation.cancel(&headers, &mut r);
        return r;
    }
    let Some(p) = admin.federation.provider(command.provider) else {
        return changed();
    };
    let (start, state) = match admin.federation.start_attempt(&headers) {
        Ok(attempt) => attempt,
        Err(response) => return response.into_response(),
    };
    authorize(
        admin,
        p,
        &headers,
        start,
        state,
        Intent::Link(Box::new(approval)),
    )
}

async fn finish(State(s): State<App>, headers: HeaderMap) -> Response {
    if !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    let Some(admin) = &s.auth else {
        return unavailable();
    };
    let Some(cookie) = browser::cookie(&headers, FINISH) else {
        return denied();
    };
    let Some(v) = admin.federation.take_verified(&cookie) else {
        return denied();
    };
    let Some(p) = admin.federation.provider(v.flow.method) else {
        return denied();
    };
    match v.fence.run(db::closed_setup(&s.pool, &s.origin)).await {
        Some(Ok(())) => (),
        Some(Err(_)) => return unavailable(),
        None => return denied(),
    }
    let mut r = match v.flow.intent {
        Intent::Link(proof) => match owner_mutation(&s, &headers) {
            Ok(tag) if proof.matches_session(&tag) => v
                .fence
                .run(apply(&s, p.method, *proof, Some((&p.binding, &v.subject))))
                .await
                .unwrap_or_else(denied),
            Ok(_) => denied(),
            Err(e) => e.response(),
        },
        Intent::SignIn(..) if admin.totp.is_none() => denied(),
        Intent::SignIn(login, destination) => {
            let check = sqlx::query_as::<_, (Uuid, i64)>(
                "SELECT * FROM relay_hosted.complete_owner_identity_login($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(&s.origin)
            .bind(login.owner_id)
            .bind(login.link_id)
            .bind(p.binding.as_slice())
            .bind(v.subject.as_slice())
            .bind(login.epochs.installation_epoch)
            .bind(login.epochs.user_epoch)
            .bind(login.epochs.login_revision)
            .bind(login.epochs.deadline_ms)
            .fetch_optional(&s.pool);
            match v.fence.run(check).await {
                Some(Ok(Some((factor, deadline_ms)))) => signin::require_second_factor(
                    admin,
                    login.owner_id,
                    signin::Source::Identity(login.link_id),
                    login.epochs,
                    factor,
                    deadline_ms,
                    Some(&destination),
                ),
                Some(Err(_)) => unavailable(),
                _ => denied(),
            }
        }
    };
    browser::set(&mut r, FINISH, None, 0);
    r
}

async fn apply(
    s: &App,
    method: Method,
    proof: Approval,
    link: Option<(&[u8; 32], &[u8; 32])>,
) -> Response {
    let ctx = proof.context();
    let result = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.change_owner_identity_link($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&s.origin)
    .bind(ctx.tag.as_ref())
    .bind(ctx.owner)
    .bind(method.name())
    .bind(link.map(|(b, _)| b.as_slice()))
    .bind(link.map(|(_, sub)| sub.as_slice()))
    .bind(proof.id())
    .bind(ctx.deadline_ms)
    .fetch_one(&s.pool)
    .await;
    match result.as_deref() {
        Ok("applied") => {
            let mut r = http::success(json!({"applied":true}));
            browser::set(&mut r, SESSION, None, 0);
            browser::set(&mut r, ATTEMPT, None, 0);
            r
        }
        Ok("denied") => denied(),
        Ok("changed") => changed(),
        Ok(code) => confirmation::error(code).unwrap_or_else(unavailable),
        Err(_) => unavailable(),
    }
}

//! Customer federation is a separate realm from owner passkeys and inference keys.
mod account;
pub(crate) mod attempts;
mod credential;
mod linking;
pub(crate) mod oidc;
mod profile;
mod providers;
mod sessions;
#[cfg(test)]
mod tests;
mod totp;
pub(crate) use credential::{
    CustomerCredential, credential, credential_in_closed_setup, fetch_payload, read_collection,
};
pub use oidc::OidcSettings;
pub use providers::CustomerFederationSettings;

use crate::{
    auth::{BrowserSessionKeys, browser},
    config::Config,
    db, http,
};
use attempts::{Attempts, ClaimError, Fence, LIFE, Pending};
use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use oidc::{Failure, Nonce, PkceCodeVerifier};
use providers::{ProofMethod, Provider, Realm};
use ring::{hmac, rand::SystemRandom};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub(crate) const SESSION: &str = "__Host-relay_customer";
const ATTEMPT: &str = "__Host-relay_customer_attempt";
type App = Arc<http::StateData>;

pub struct Customer {
    realm: Realm,
    providers: Vec<Provider>,
    key: hmac::Key,
    challenge_key: hmac::Key,
    browser_instance: Uuid,
    attempts: Attempts<LoginAttempt>,
    links: linking::Links,
    referral_bps: i32,
    totp_key: totp::Key,
}

#[derive(sqlx::FromRow)]
struct LoginContext {
    revision: i64,
    deadline_ms: i64,
}

struct LoginAttempt {
    provider: String,
    context: LoginContext,
    purpose: Purpose,
}

struct VerifiedLogin {
    method: ProofMethod,
    context: LoginContext,
    review_only: bool,
    invite: Option<Uuid>,
    target: LoginTarget,
    subject: [u8; 32],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LoginTarget {
    #[default]
    Overview,
    Keys,
}

impl LoginTarget {
    fn cabinet(self) -> &'static str {
        match self {
            Self::Overview => "/app/overview",
            Self::Keys => "/app/keys",
        }
    }
}

enum Purpose {
    SignIn {
        invite: Option<Uuid>,
        target: LoginTarget,
    },
    Link {
        session: hmac::Tag,
        method: ProofMethod,
        email_since: Option<u64>,
    },
}

impl Purpose {
    fn problem(&self, review_only: bool, reason: &str) -> Response {
        match self {
            Self::SignIn { target, .. } => login_redirect(review_only, *target, reason),
            Self::Link { .. } => linking::redirect(reason),
        }
    }
}

impl Customer {
    async fn login_context(
        &self,
        s: &http::StateData,
        attempt: Option<&LoginContext>,
        review_only: bool,
    ) -> Result<Option<LoginContext>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM relay_hosted.customer_login_context($1,$2,$3,$4,$5,$6)")
            .bind(&s.origin)
            .bind(self.provider_id())
            .bind(self.binding())
            .bind(attempt.map(|p| p.revision))
            .bind(attempt.map(|p| p.deadline_ms))
            .bind(review_only)
            .fetch_optional(&s.pool)
            .await
    }

    pub async fn configured(
        c: &Config,
        pool: &sqlx::PgPool,
        dist: Option<&std::path::Path>,
    ) -> Result<Option<Self>, &'static str> {
        Self::configured_with_sessions(c, pool, dist, None).await
    }

    pub async fn configured_with_sessions(
        c: &Config,
        pool: &sqlx::PgPool,
        dist: Option<&std::path::Path>,
        sessions: Option<&BrowserSessionKeys>,
    ) -> Result<Option<Self>, &'static str> {
        if c.customer_oidc.is_none() && c.customer_federation.is_none() {
            return Ok(None);
        }
        let file = std::env::var_os("ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE")
            .ok_or("customer identity digest key file required")?;
        let path = std::path::Path::new(&file);
        if let Some(dir) = dist
            && path
                .canonicalize()
                .map_err(|_| "digest key unavailable")?
                .starts_with(dir.canonicalize().map_err(|_| "website unavailable")?)
        {
            return Err("customer digest key must be outside the website");
        }
        let key = crate::vault::read_operator_key(path)
            .map_err(|_| "invalid private customer identity digest key file")?;
        let (realm, providers) = providers::configured(c, pool, dist, &key).await?;
        Ok(Some(Self {
            realm,
            providers,
            key: match sessions {
                Some(sessions) => sessions.customer(),
                None => hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
                    .map_err(|_| "system randomness unavailable")?,
            },
            challenge_key: hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
                .map_err(|_| "system randomness unavailable")?,
            browser_instance: sessions
                .map(BrowserSessionKeys::customer_namespace)
                .unwrap_or_else(Uuid::new_v4),
            attempts: Attempts::default(),
            links: linking::Links::default(),
            referral_bps: profile::referral_rate()?,
            totp_key: totp::Key::derive(key.as_ref()),
        }))
    }

    pub(crate) fn provider_id(&self) -> Uuid {
        self.realm.id
    }

    pub(crate) fn binding(&self) -> &[u8] {
        &self.realm.binding
    }

    pub(crate) fn login_methods(&self) -> impl Iterator<Item = String> + '_ {
        self.providers.iter().map(Provider::route)
    }

    pub(crate) fn email_login_method(&self) -> Option<Uuid> {
        self.providers.iter().find_map(Provider::email_login_method)
    }

    fn password_reset_url(&self, login_method: Option<&str>) -> Option<&str> {
        if login_method != Some("oidc") {
            return None;
        }
        self.providers.iter().find_map(Provider::password_reset_url)
    }

    pub(crate) fn referrals_enabled(&self) -> bool {
        self.referral_bps > 0
    }

    fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.route() == id)
    }

    fn tag(&self, purpose: &[u8], token: &browser::Token) -> hmac::Tag {
        let mut ctx = hmac::Context::with_key(&self.key);
        ctx.update(purpose);
        ctx.update(token.as_ref());
        ctx.sign()
    }

    fn totp_challenge_tag(&self, token: &browser::Token) -> hmac::Tag {
        hmac::sign(&self.challenge_key, token.as_ref())
    }

    fn csrf_matches(&self, headers: &HeaderMap, token: &browser::Token) -> bool {
        browser::one(headers, "x-relay-csrf")
            .and_then(browser::decode)
            .is_some_and(|v| {
                bool::from(
                    self.tag(b"customer-csrf-v1", token)
                        .as_ref()
                        .ct_eq(v.as_ref()),
                )
            })
    }

    fn cancel_attempt(&self, headers: &HeaderMap) {
        if let Some(attempt) = browser::cookie(headers, ATTEMPT) {
            self.attempts.cancel(&attempt);
        }
    }
}

pub(crate) fn unavailable() -> Response {
    http::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "customer_unavailable",
        "Customer access unavailable.",
    )
}

pub(crate) fn denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "customer_unauthorized",
        "Customer sign-in required.",
    )
}

pub(crate) fn service_paused() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "service_paused",
        "Service is paused for maintenance.",
    )
}

fn forbidden() -> Response {
    http::error(
        StatusCode::FORBIDDEN,
        "customer_forbidden",
        "Request not authorized.",
    )
}

fn rate_limited(wait: Duration) -> Response {
    let mut response = http::error(
        StatusCode::TOO_MANY_REQUESTS,
        "customer_rate_limited",
        "Too many sign-in attempts.",
    );
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() != 0);
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/auth/customer/{id}/begin", post(begin))
        .route(
            "/api/hosted/v1/auth/customer/{id}/callback",
            get(callback).head(http::wrong_method),
        )
        .route("/api/hosted/v1/auth/customer/logout", post(logout))
        .merge(account::routes())
        .merge(sessions::routes())
        .merge(profile::routes())
        .merge(linking::routes())
        .merge(totp::routes())
}

async fn begin(
    State(s): State<App>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Some((c, provider)) = s
        .customer
        .as_ref()
        .and_then(|c| Some((c, c.provider(&id)?)))
    else {
        return http::not_found().await;
    };
    if !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    let link_method = (query.as_deref() == Some("purpose=link"))
        .then(|| provider.link_method())
        .flatten();
    let profile::LoginQuery {
        review_only,
        invite,
        target,
    } = match profile::login_query(query.as_deref()) {
        Some(intent) => intent,
        None if link_method.is_some() => profile::LoginQuery::default(),
        None => {
            return http::error(
                StatusCode::BAD_REQUEST,
                "invalid_purpose",
                "Invalid sign-in purpose.",
            );
        }
    };
    let authorized_link = if let Some(method) = link_method {
        match credential(&s, &headers, true) {
            Ok(credential) => Some((credential, method)),
            Err(error) => return error.response(),
        }
    } else {
        None
    };
    let Some(fresh) = browser::random() else {
        return unavailable();
    };
    let start = match c
        .attempts
        .start(browser::cookie(&headers, ATTEMPT), fresh, Instant::now)
    {
        Ok(start) => start,
        Err(wait) => return rate_limited(wait),
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let Ok(Some(context)) = c.login_context(&s, None, review_only).await else {
        return unavailable();
    };
    let purpose = match authorized_link {
        Some((auth, method)) => {
            if let Err(error) = linking::check_begin(&s, &auth, method).await {
                return error.response();
            }
            let email_since = if method == ProofMethod::Oidc {
                let Ok(now) = UNIX_EPOCH.elapsed() else {
                    return unavailable();
                };
                Some(now.as_secs())
            } else {
                None
            };
            Purpose::Link {
                session: *auth.session_tag(),
                method,
                email_since,
            }
        }
        None => Purpose::SignIn {
            invite: invite.filter(|_| c.referrals_enabled()),
            target,
        },
    };
    let Some(state) = browser::random() else {
        return unavailable();
    };
    let nonce = Nonce::new_random();
    let email_link = matches!(
        purpose,
        Purpose::Link {
            email_since: Some(_),
            ..
        }
    );
    let (url, verifier) = provider.authorize(&hex::encode(state.as_ref()), &nonce, email_link);
    let attempt = LoginAttempt {
        provider: id,
        context,
        purpose,
    };
    if !start.issue(Instant::now, state, nonce, verifier, attempt, review_only) {
        return unavailable();
    }
    let mut response = http::success(json!({"authorization_url":url.as_str()}));
    c.links.clear(&headers, &mut response);
    browser::set(&mut response, totp::CHALLENGE, None, 0);
    browser::set_policy(
        &mut response,
        ATTEMPT,
        Some(&start.cookie),
        LIFE.as_secs() as u32,
        "Lax",
    );
    response
}

fn login_redirect(review_only: bool, target: LoginTarget, fragment: &str) -> Response {
    let page = match (review_only, target) {
        (true, _) => "/login?review=1",
        (false, LoginTarget::Overview) => "/login",
        (false, LoginTarget::Keys) => "/login?next=keys",
    };
    Redirect::to(&format!("{page}#{fragment}")).into_response()
}

async fn callback(
    State(s): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Some((c, provider)) = s
        .customer
        .as_ref()
        .and_then(|c| Some((c, c.provider(&id)?)))
    else {
        return http::not_found().await;
    };
    let failure = || login_redirect(false, LoginTarget::Overview, "denied");
    let (Some(key), Some((state, code))) = (
        browser::cookie(&headers, ATTEMPT),
        oidc::callback_fields(query.as_deref(), provider.issuer()),
    ) else {
        return failure();
    };
    let mut sign_in_target = None;
    let (p, _permit) = match c.attempts.claim_matching(
        &key,
        &state,
        code.is_some(),
        |attempt| {
            if let Purpose::SignIn { target, .. } = attempt.purpose {
                sign_in_target = Some(target);
            }
            attempt.provider == id
        },
        Instant::now,
    ) {
        Ok(claim) => claim,
        Err(ClaimError::Denied) => return failure(),
        Err(ClaimError::Busy { review_only }) => {
            return http::retry_soon(match sign_in_target {
                Some(target) => login_redirect(review_only, target, "busy"),
                None => linking::redirect("busy"),
            });
        }
    };
    // The proof is gone; keep the short-lived cookie for the browser budget.
    match code {
        Some(code) => finish(&s, c, provider, p, &code).await,
        None => p.context.purpose.problem(p.review_only, "denied"),
    }
}

async fn finish(
    s: &App,
    c: &Customer,
    provider: &Provider,
    p: Pending<LoginAttempt>,
    code: &str,
) -> Response {
    let LoginAttempt {
        context, purpose, ..
    } = p.context;
    let problem = |reason: &str| purpose.problem(p.review_only, reason);
    let authorized = p
        .fence
        .run(async {
            db::closed_setup(&s.pool, &s.origin).await.map_err(|_| ())?;
            c.login_context(s, Some(&context), p.review_only)
                .await
                .map_err(|_| ())
        })
        .await;
    match authorized {
        Some(Ok(Some(_))) => (),
        Some(Err(())) => return problem("unavailable"),
        _ => return problem("denied"),
    }
    let email_since = match &purpose {
        Purpose::Link { email_since, .. } => *email_since,
        Purpose::SignIn { .. } => None,
    };
    let proof = provider.subject(code, p.verifier, p.nonce, &c.realm.binding, email_since);
    let subject = match p.fence.run(proof).await {
        Some(Ok(subject)) => subject,
        Some(Err(Failure::Unavailable)) => return problem("unavailable"),
        _ => return problem("denied"),
    };
    let (invite, target) = match purpose {
        Purpose::Link {
            session, method, ..
        } => {
            return c
                .links
                .verified(method, session, context, p.fence.until, subject);
        }
        Purpose::SignIn { invite, target } => (invite, target),
    };
    finish_login(
        s,
        c,
        VerifiedLogin {
            method: provider.method(),
            context,
            review_only: p.review_only,
            invite,
            target,
            subject,
        },
        &p.fence,
    )
    .await
}

async fn finish_login(s: &App, c: &Customer, login: VerifiedLogin, fence: &Fence) -> Response {
    let VerifiedLogin {
        method,
        context,
        review_only,
        invite,
        target,
        subject,
    } = login;
    let Some(token) = browser::random() else {
        return login_redirect(review_only, target, "unavailable");
    };
    let session = c.tag(b"customer-session-v1", &token);
    let challenge = c.totp_challenge_tag(&token);
    let result = fence
        .write(&s.pool, async |tx| {
            sqlx::query_as::<_, (String, Option<Uuid>)>(
                "SELECT * FROM relay_hosted.complete_customer_proof($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            )
            .bind(&s.origin)
            .bind(c.provider_id())
            .bind(&c.realm.issuer)
            .bind(&c.realm.client_id)
            .bind(c.binding())
            .bind(subject.as_slice())
            .bind(method.name())
            .bind(context.revision)
            .bind(context.deadline_ms)
            .bind(session.as_ref())
            .bind(c.browser_instance)
            .bind(review_only)
            .bind(invite)
            .bind(c.referral_bps)
            .bind(challenge.as_ref())
            .fetch_optional(tx)
            .await
        })
        .await;
    match result {
        Some(Ok(Some((kind, Some(id))))) if kind == "review" => match invite {
            Some(code) if !review_only => {
                let next = if target == LoginTarget::Keys {
                    "&next=keys"
                } else {
                    ""
                };
                Redirect::to(&format!("/login?ref={code}{next}#review={id}")).into_response()
            }
            _ => login_redirect(review_only, target, &format!("review={id}")),
        },
        Some(Ok(Some((kind, None)))) if kind == "signed_in" && !review_only => {
            let mut r = Redirect::to(target.cabinet()).into_response();
            browser::set(&mut r, SESSION, Some(&token), 8 * 3600);
            r
        }
        Some(Ok(Some((kind, None)))) if kind == "totp" && !review_only => {
            let mut r = login_redirect(false, target, "totp");
            browser::set(&mut r, SESSION, None, 0);
            browser::set(&mut r, totp::CHALLENGE, Some(&token), 180);
            r
        }
        Some(Err(_)) => login_redirect(review_only, target, "unavailable"),
        _ => login_redirect(review_only, target, "denied"),
    }
}

async fn logout(State(s): State<App>, headers: HeaderMap) -> Response {
    let (Some(c), Some(token)) = (&s.customer, browser::cookie(&headers, SESSION)) else {
        return denied();
    };
    if !browser::same_origin(&headers, &s.origin) || !c.csrf_matches(&headers, &token) {
        return forbidden();
    }
    c.cancel_attempt(&headers);
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let ended = sqlx::query_scalar::<_, bool>("SELECT relay_hosted.end_customer_session($1)")
        .bind(c.tag(b"customer-session-v1", &token).as_ref())
        .fetch_one(&s.pool)
        .await;
    match ended {
        Ok(ok) => clear_browser_session(
            &s,
            &headers,
            if ok {
                http::success(json!({"signed_out":true}))
            } else {
                denied()
            },
        ),
        Err(_) => unavailable(),
    }
}

fn clear_browser_session(
    s: &http::StateData,
    headers: &HeaderMap,
    mut response: Response,
) -> Response {
    browser::set(&mut response, SESSION, None, 0);
    browser::set(&mut response, totp::CHALLENGE, None, 0);
    browser::set_policy(&mut response, ATTEMPT, None, 0, "Lax");
    if let Some(c) = &s.customer {
        c.links.clear(headers, &mut response);
        c.cancel_attempt(headers);
    }
    response
}

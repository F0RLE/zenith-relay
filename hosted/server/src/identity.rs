//! Customer federation is a separate realm from owner passkeys and inference keys.
mod account;
pub(crate) mod attempts;
mod confirmation;
mod credential;
mod email;
mod intent;
mod linking;
#[cfg(feature = "local-account-workspace")]
mod local;
pub(crate) mod oidc;
pub(crate) mod owner_profile;
mod profile;
mod providers;
#[cfg(test)]
mod tests;
mod totp;
pub(crate) use credential::{
    CustomerCredential, credential, credential_in_closed_setup, fetch_payload, read_collection,
};
pub use oidc::OidcSettings;
pub use providers::CustomerFederationSettings;

use crate::{
    auth::{BrowserSessionKeys, SessionDevice, browser},
    config::Config,
    db, http,
};
use attempts::{Attempts, ClaimError, Fence, LIFE, OidcExchange, Pending, Start};
use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use confirmation::{Action, Confirmations};
use intent::LoginIntent;
use oidc::{CallbackError, Failure, Nonce, PkceCodeVerifier};
use providers::{ProofMethod, Provider, Realm, VerifiedProof};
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
    #[cfg(feature = "local-account-workspace")]
    local_subject: Option<[u8; 32]>,
    key: hmac::Key,
    challenge_key: hmac::Key,
    browser_instance: Uuid,
    attempts: Attempts<LoginAttempt, Exchange>,
    email: Option<email::Email>,
    confirmations: Confirmations,
    referral_bps: i32,
    referral_payouts: crate::config::PayoutMethods,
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
    device: SessionDevice,
}

enum Exchange {
    Oidc(OidcExchange),
    Email(VerifiedProof),
}

type PendingLogin = Pending<LoginAttempt, Exchange>;

struct PreparedLogin<'a> {
    start: Start<'a, LoginAttempt, Exchange>,
    state: browser::Token,
    attempt: LoginAttempt,
    review_only: bool,
}

impl<'a> PreparedLogin<'a> {
    fn new(
        start: Start<'a, LoginAttempt, Exchange>,
        provider: String,
        context: LoginContext,
        purpose: Purpose,
        review_only: bool,
        headers: &HeaderMap,
    ) -> http::ResponseResult<Self> {
        Ok(Self {
            start,
            state: browser::random().ok_or_else(unavailable)?,
            attempt: LoginAttempt {
                provider,
                context,
                purpose,
                device: SessionDevice::read(headers),
            },
            review_only,
        })
    }

    fn issue(
        self,
        c: &Customer,
        headers: &HeaderMap,
        proof: Exchange,
        mut response: Response,
    ) -> Response {
        if !self.start.issue(
            Instant::now,
            self.state,
            proof,
            self.attempt,
            self.review_only,
        ) {
            return unavailable();
        }
        c.confirmations.clear(headers, &mut response);
        browser::set(&mut response, totp::CHALLENGE, None, 0);
        browser::set_policy(
            &mut response,
            ATTEMPT,
            Some(&self.start.cookie),
            LIFE.as_secs() as u32,
            "Lax",
        );
        response
    }

    fn authorize(self, c: &Customer, headers: &HeaderMap, provider: &Provider) -> Response {
        let nonce = Nonce::new_random();
        let purpose = &self.attempt.purpose;
        let email_link = matches!(
            purpose,
            Purpose::Link {
                email_since: Some(_),
                ..
            }
        );
        let (url, verifier) = provider.authorize(
            &purpose.encode_state(&self.state),
            &nonce,
            email_link,
            !self.review_only
                && matches!(
                    purpose,
                    Purpose::SignIn(_) | Purpose::OwnerSignIn | Purpose::OwnerLink { .. }
                ),
        );
        self.issue(
            c,
            headers,
            Exchange::Oidc(OidcExchange { nonce, verifier }),
            http::success(json!({"authorization_url":url.as_str()})),
        )
    }
}

struct VerifiedLogin {
    method: ProofMethod,
    context: LoginContext,
    review_only: bool,
    intent: LoginIntent,
    proof: VerifiedProof,
    device: SessionDevice,
}

#[derive(Clone, Copy)]
enum Purpose {
    SignIn(LoginIntent),
    OwnerSignIn,
    OwnerLink {
        session: hmac::Tag,
        method: ProofMethod,
    },
    Link {
        session: hmac::Tag,
        method: ProofMethod,
        email_since: Option<u64>,
    },
    Totp {
        session: hmac::Tag,
    },
}

const TOTP_STATE: &str = "totp.";

fn decode_state(raw: &str) -> Option<(browser::Token, bool)> {
    let (token, totp) = raw
        .strip_prefix(TOTP_STATE)
        .map_or((raw, false), |v| (v, true));
    Some((browser::decode(token)?, totp))
}

impl Purpose {
    fn is_totp(self) -> bool {
        matches!(self, Self::Totp { .. })
    }

    fn encode_state(self, token: &browser::Token) -> String {
        let token = hex::encode(token.as_ref());
        if self.is_totp() {
            format!("{TOTP_STATE}{token}")
        } else {
            token
        }
    }

    fn problem(&self, review_only: bool, reason: &str) -> Response {
        // Profile confirmations have their own, narrower set of return codes.
        let confirmation = match reason {
            "busy" | "unavailable" => reason,
            "provider-unavailable" => "unavailable",
            _ => "denied",
        };
        match self {
            Self::SignIn(intent) => intent.redirect(review_only, reason),
            Self::OwnerSignIn => owner_profile::problem(),
            Self::OwnerLink { .. } => Action::OwnerLink.redirect(confirmation, None),
            Self::Link { .. } => Action::Link.redirect(confirmation, None),
            Self::Totp { .. } => Action::Totp.redirect(confirmation, None),
        }
    }
}

impl Customer {
    pub(crate) async fn registration_open(&self, s: &http::StateData) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT relay_hosted.customer_registration_open($1,$2,$3)")
            .bind(&s.origin)
            .bind(self.provider_id())
            .bind(self.binding())
            .fetch_one(&s.pool)
            .await
    }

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
        let key = digest_key(dist)?;
        let (realm, providers) = providers::configured(c, pool, dist, &key).await?;
        let mut customer = Self::new(realm, providers, &key, sessions)?;
        customer.referral_payouts = c.referral_payouts.clone();
        if let Some(settings) = c
            .customer_federation
            .as_ref()
            .and_then(|f| f.email.as_ref())
        {
            customer.email = Some(email::Email::configured(
                settings,
                dist,
                &key,
                customer.binding(),
            )?);
        }
        Ok(Some(customer))
    }

    fn new(
        realm: Realm,
        providers: Vec<Provider>,
        key: &[u8; 32],
        sessions: Option<&BrowserSessionKeys>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            realm,
            providers,
            #[cfg(feature = "local-account-workspace")]
            local_subject: None,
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
            email: None,
            confirmations: Confirmations::default(),
            referral_bps: profile::referral_rate()?,
            referral_payouts: crate::config::PayoutMethods::default(),
            totp_key: totp::Key::derive(key),
        })
    }

    pub(crate) fn local_cabinet(&self) -> bool {
        #[cfg(feature = "local-account-workspace")]
        {
            self.local_subject.is_some()
        }
        #[cfg(not(feature = "local-account-workspace"))]
        {
            false
        }
    }

    pub(crate) fn provider_id(&self) -> Uuid {
        self.realm.id
    }

    pub(crate) fn binding(&self) -> &[u8] {
        &self.realm.binding
    }

    pub(crate) fn login_methods(&self) -> impl Iterator<Item = String> + '_ {
        self.providers
            .iter()
            .map(Provider::route)
            .chain(self.email.iter().map(|_| email::METHOD.into()))
    }

    pub(crate) fn email_login_method(&self) -> Option<Uuid> {
        self.providers.iter().find_map(Provider::email_login_method)
    }

    pub(crate) fn email_preview(&self) -> bool {
        self.email.as_ref().is_some_and(email::Email::is_preview)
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

fn digest_key(
    dist: Option<&std::path::Path>,
) -> Result<zeroize::Zeroizing<[u8; 32]>, &'static str> {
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
    crate::vault::read_operator_key(path)
        .map_err(|_| "invalid private customer identity digest key file")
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
        .merge(email::routes())
        .merge(account::routes())
        .merge(profile::routes())
        .merge(owner_profile::routes())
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
    let prepared = match prepare_login(
        &s,
        c,
        &headers,
        query.as_deref(),
        id,
        provider.link_method(),
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(error) => return error.into_response(),
    };
    prepared.authorize(c, &headers, provider)
}

fn start_attempt<'a>(
    c: &'a Customer,
    headers: &HeaderMap,
) -> http::ResponseResult<Start<'a, LoginAttempt, Exchange>> {
    let fresh = browser::random().ok_or_else(unavailable)?;
    c.attempts
        .start(browser::cookie(headers, ATTEMPT), fresh, Instant::now)
        .map_err(|wait| rate_limited(wait).into())
}

async fn open_login(
    s: &App,
    c: &Customer,
    review_only: bool,
) -> http::ResponseResult<LoginContext> {
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| unavailable())?;
    c.login_context(s, None, review_only)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| unavailable().into())
}

async fn prepare_login<'a>(
    s: &App,
    c: &'a Customer,
    headers: &HeaderMap,
    query: Option<&str>,
    provider: String,
    link_method: Option<ProofMethod>,
) -> http::ResponseResult<PreparedLogin<'a>> {
    if matches!(query, Some("purpose=owner-link" | "purpose=owner-sign-in")) {
        let start = start_attempt(c, headers)?;
        let purpose = if query == Some("purpose=owner-link") {
            let method = link_method.ok_or_else(denied)?;
            let session = owner_profile::check_link(s, headers, method).await?;
            Purpose::OwnerLink { session, method }
        } else {
            owner_profile::check_sign_in(s, c, &provider).await?;
            Purpose::OwnerSignIn
        };
        let context = open_login(s, c, false).await?;
        return PreparedLogin::new(start, provider, context, purpose, false, headers);
    }
    let link_method = link_method.filter(|_| query == Some("purpose=link"));
    let (mut intent, review_only) = match intent::login_query(query) {
        Some(intent) => intent,
        None if link_method.is_some() => (LoginIntent::default(), false),
        None => {
            return Err(http::error(
                StatusCode::BAD_REQUEST,
                "invalid_purpose",
                "Invalid sign-in purpose.",
            )
            .into());
        }
    };
    let authorized_link = if let Some(method) = link_method {
        match credential(s, headers, true) {
            Ok(credential) => Some((credential, method)),
            Err(error) => return Err(error.response().into()),
        }
    } else {
        None
    };
    let start = start_attempt(c, headers)?;
    let context = open_login(s, c, review_only).await?;
    let purpose = match authorized_link {
        Some((auth, method)) => {
            linking::check_begin(s, &auth, method)
                .await
                .map_err(linking::LinkError::response)?;
            let email_since = if method == ProofMethod::Oidc {
                let Ok(now) = UNIX_EPOCH.elapsed() else {
                    return Err(unavailable().into());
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
        None => {
            intent.invite = intent.invite.filter(|_| c.referrals_enabled());
            Purpose::SignIn(intent)
        }
    };
    PreparedLogin::new(start, provider, context, purpose, review_only, headers)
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
    let Some(((state, totp), code)) =
        oidc::callback_fields_with(query.as_deref(), provider.issuer(), decode_state)
    else {
        return LoginIntent::default().redirect(false, "denied");
    };
    let missing_attempt = |reason: &str| {
        if totp {
            Action::Totp.redirect("expired", None)
        } else {
            LoginIntent::default().redirect(false, reason)
        }
    };
    let Some(key) = browser::cookie(&headers, ATTEMPT) else {
        return missing_attempt("browser");
    };
    let mut purpose = None;
    let (p, _permit) = match c.attempts.claim_matching(
        &key,
        &state,
        code.is_ok(),
        |attempt| {
            if attempt.provider != id || attempt.purpose.is_totp() != totp {
                return false;
            }
            purpose = Some(attempt.purpose);
            true
        },
        Instant::now,
    ) {
        Ok(claim) => claim,
        Err(ClaimError::Denied) => return missing_attempt("expired"),
        Err(ClaimError::Busy { review_only }) => {
            return http::retry_soon(
                purpose
                    .expect("matching attempt")
                    .problem(review_only, "busy"),
            );
        }
    };
    // The proof is gone; keep the short-lived cookie for the browser budget.
    match code {
        Ok(code) => finish(&s, c, provider, p, &code).await,
        Err(error) => p.context.purpose.problem(
            p.review_only,
            match error {
                CallbackError::Cancelled => "cancelled",
                CallbackError::Unavailable => "provider-unavailable",
                CallbackError::Invalid => "denied",
            },
        ),
    }
}

async fn finish(
    s: &App,
    c: &Customer,
    provider: &Provider,
    p: PendingLogin,
    code: &str,
) -> Response {
    let problem = |reason: &str| p.context.purpose.problem(p.review_only, reason);
    if let Err(reason) = authorize_finish(s, c, &p).await {
        return problem(reason);
    }
    let email_since = match &p.context.purpose {
        Purpose::Link { email_since, .. } => *email_since,
        _ => None,
    };
    let Exchange::Oidc(exchange) = p.proof else {
        return problem("denied");
    };
    let proof = provider.subject(
        code,
        exchange.verifier,
        exchange.nonce,
        &c.realm.binding,
        email_since,
    );
    let proof = match p.fence.run(proof).await {
        Some(Ok(proof)) => proof,
        Some(Err(Failure::Unavailable)) => return problem("provider-unavailable"),
        Some(Err(Failure::Denied)) => return problem("verification-failed"),
        None => return problem("expired"),
    };
    complete(
        s,
        c,
        provider.method(),
        p.context,
        p.review_only,
        proof,
        p.fence,
    )
    .await
}

async fn authorize_finish(s: &App, c: &Customer, p: &PendingLogin) -> Result<(), &'static str> {
    match p
        .fence
        .run(async {
            db::closed_setup(&s.pool, &s.origin).await.map_err(|_| ())?;
            c.login_context(s, Some(&p.context.context), p.review_only)
                .await
                .map_err(|_| ())
        })
        .await
    {
        Some(Ok(Some(_))) => Ok(()),
        Some(Err(_)) => Err("unavailable"),
        _ => Err("expired"),
    }
}

async fn complete(
    s: &App,
    c: &Customer,
    method: ProofMethod,
    attempt: LoginAttempt,
    review_only: bool,
    proof: VerifiedProof,
    fence: Fence,
) -> Response {
    let intent = match attempt.purpose {
        Purpose::OwnerSignIn => return owner_profile::sign_in(s, c, method, proof, fence).await,
        Purpose::OwnerLink { session, method } => {
            return c.confirmations.verified(
                Action::OwnerLink,
                session,
                method,
                attempt.context,
                fence,
                proof,
            );
        }
        Purpose::Link {
            session, method, ..
        } => {
            return c.confirmations.verified(
                Action::Link,
                session,
                method,
                attempt.context,
                fence,
                proof,
            );
        }
        Purpose::Totp { session } => {
            return c.confirmations.verified(
                Action::Totp,
                session,
                method,
                attempt.context,
                fence,
                proof,
            );
        }
        Purpose::SignIn(intent) => intent,
    };
    finish_login(
        s,
        c,
        VerifiedLogin {
            method,
            context: attempt.context,
            review_only,
            intent,
            proof,
            device: attempt.device,
        },
        &fence,
    )
    .await
}

async fn finish_login(s: &App, c: &Customer, login: VerifiedLogin, fence: &Fence) -> Response {
    let VerifiedLogin {
        method,
        context,
        review_only,
        intent,
        proof,
        device,
    } = login;
    let Some(token) = browser::random() else {
        return intent.redirect(review_only, "unavailable");
    };
    let session = c.tag(b"customer-session-v1", &token);
    let challenge = c.totp_challenge_tag(&token);
    let result = fence
        .write(&s.pool, async |tx| {
            let outcome = sqlx::query_as::<_, (String, Option<Uuid>)>(
                "SELECT * FROM relay_hosted.complete_customer_proof($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
            )
            .bind(&s.origin)
            .bind(c.provider_id())
            .bind(&c.realm.issuer)
            .bind(&c.realm.client_id)
            .bind(c.binding())
            .bind(proof.digest.as_slice())
            .bind(method.name())
            .bind(context.revision)
            .bind(context.deadline_ms)
            .bind(session.as_ref())
            .bind(c.browser_instance)
            .bind(review_only)
            .bind(intent.invite)
            .bind(c.referral_bps)
            .bind(challenge.as_ref())
            .bind(proof.email_name.as_deref())
            .bind(proof.display_name.as_deref())
            .fetch_optional(&mut *tx)
            .await?;
            if matches!(&outcome, Some((kind, _)) if kind == "signed_in" || kind == "totp") {
                email::remember(tx, c.provider_id(), &proof).await?;
            }
            Ok(outcome)
        })
        .await;
    match result {
        Some(Ok(Some((kind, Some(id))))) if kind == "review" => {
            intent.redirect(review_only, &format!("review={id}"))
        }
        Some(Ok(Some((kind, None)))) if kind == "signed_in" && !review_only => {
            device.record(&s.pool, &session, false).await;
            let mut r = Redirect::to(intent.target.cabinet()).into_response();
            browser::set(&mut r, SESSION, Some(&token), 8 * 3600);
            r
        }
        Some(Ok(Some((kind, None)))) if kind == "totp" && !review_only => {
            let mut r = LoginIntent {
                target: intent.target,
                ..LoginIntent::default()
            }
            .redirect(false, "totp");
            browser::set(&mut r, SESSION, None, 0);
            browser::set(&mut r, totp::CHALLENGE, Some(&token), 180);
            r
        }
        Some(Ok(Some((kind, None)))) if kind == "registration_closed" && !review_only => {
            intent.redirect(false, "registration-closed")
        }
        Some(Err(_)) => intent.redirect(review_only, "unavailable"),
        None => intent.redirect(review_only, "expired"),
        _ => intent.redirect(review_only, "denied"),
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
        c.confirmations.clear(headers, &mut response);
        c.cancel_attempt(headers);
    }
    response
}

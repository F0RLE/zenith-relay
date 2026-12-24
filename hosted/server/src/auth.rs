//! The normal owner realm has no setup, customer or recovery authority.
mod analytics;
pub(crate) mod browser;
mod catalog;
pub(crate) use catalog::{TextPriceTerms, reference::RetailReferences};
mod checkout;
mod confirmation;
mod connections;
mod customer_access;
pub(crate) mod desktop_auth;
mod desktop_confirmation;
mod devices;
mod diagnostic_capture;
pub(crate) mod enrollment;
mod federation;
pub use federation::OwnerOidcSettings;
#[cfg(all(test, feature = "caddy-tests"))]
pub(crate) use federation::tests::linked_owner_fixture;
pub(crate) mod local_accounts;
#[cfg(feature = "local-account-workspace")]
pub use local_accounts::check_local_account_origin;
pub use local_accounts::{AccountCheckpoint, AccountPoint, AccountReplica, account_checkpoint};
mod notices;
mod operations;
mod owner_cookie;
mod passkeys;
mod payment_confirmation;
mod projection;
mod proxies;
mod purchase_limit;
mod referrals;
mod refunds;
mod session_device;
pub(crate) use session_device::SessionDevice;
mod session_keys;
pub use session_keys::{BrowserCutover, BrowserSessionKeys};
mod economics;
mod service;
mod signin;
mod source_copy;
mod source_generation;
mod source_intake;
mod source_probe;
mod source_serving;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::profile_owner_fixture;
mod totp;
mod usage;
mod workers;

use crate::{config::Config, db, http};
use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use browser::{ATTEMPT, SESSION, Token};
use owner_cookie::{CookieError, OwnerCookie};
use projection::{OwnerProjection, owner_projection, owner_projection_value};
use ring::{hmac, rand::SystemRandom};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use webauthn_rs::prelude::{Url, Webauthn, WebauthnBuilder};

type App = Arc<http::StateData>;

fn parse_revision(raw: &str) -> Option<i64> {
    http::parse_nonnegative_i64(raw).filter(|&value| value < i64::MAX)
}
const PROFILE_PAGE: &str = "/admin/profile";

pub(crate) fn webauthn(c: &Config) -> Result<Option<Webauthn>, &'static str> {
    let Some(rp) = &c.auth else { return Ok(None) };
    let url = Url::parse(&c.server.public_origin).map_err(|_| "invalid public origin")?;
    WebauthnBuilder::new(&rp.admin_rp_id, &url)
        .and_then(|w| w.rp_name(&c.branding.name).build())
        .map(Some)
        .map_err(|_| "invalid passkey origin or RP ID")
}

pub struct Admin {
    webauthn: Webauthn,
    key: hmac::Key,
    attempts: signin::Attempts,
    federation: federation::Federation,
    passkeys: confirmation::Attempts<passkeys::Step>,
    totp: Option<totp::Key>,
    totp_enrollments: confirmation::CodeAttempts<totp::Enrollment>,
    transitions: confirmation::CommandAttempts<service::Change>,
    worker_changes: confirmation::CommandAttempts<workers::Change>,
    worker_targets: String,
    payment_changes: confirmation::CommandAttempts<payment_confirmation::Command>,
    source_intake_enabled: bool,
    authorization_methods: Vec<zenith_relay_core::providers::connectors::AuthorizationMethod>,
    openrouter_sign_in: bool,
    huggingface_sign_in: bool,
    vertex_sign_in: bool,
    subscription_keys: Vec<zenith_relay_core::providers::keys::SubscriptionKey>,
    partner_sign_ins: Vec<zenith_relay_core::providers::partner::Application>,
    pub(crate) local_accounts: Option<Arc<local_accounts::Workspace>>,
    model_reference: Option<Arc<catalog::reference::Catalogs>>,
    source_catalog_refresh: bool,
    catalog_refresh_sources: Vec<uuid::Uuid>,
    desktop_changes: confirmation::CommandAttempts<desktop_confirmation::Command>,
    capture_starts: confirmation::CommandAttempts<diagnostic_capture::Command>,
    customer_changes: confirmation::CommandAttempts<customer_access::Change>,
}

impl Admin {
    pub fn configured(c: &Config) -> Result<Option<Self>, &'static str> {
        Self::configured_for_website(c, None)
    }

    pub fn configured_for_website(
        c: &Config,
        web: Option<&std::path::Path>,
    ) -> Result<Option<Self>, &'static str> {
        Self::configured_with_sessions(c, web, None)
    }

    pub fn configured_with_sessions(
        c: &Config,
        web: Option<&std::path::Path>,
        sessions: Option<&BrowserSessionKeys>,
    ) -> Result<Option<Self>, &'static str> {
        let Some(webauthn) = webauthn(c)? else {
            return Ok(None);
        };
        let federation = federation::Federation::configured(c, web)?;
        let totp = totp::Key::configured()?;
        let mut admin = Self::new(c, webauthn, federation, totp)?;
        if let Some(sessions) = sessions {
            admin.key = sessions.owner();
        }
        Ok(Some(admin))
    }

    fn new(
        c: &Config,
        webauthn: Webauthn,
        federation: federation::Federation,
        totp: Option<totp::Key>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            webauthn,
            key: hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
                .map_err(|_| "system randomness unavailable")?,
            attempts: signin::Attempts::default(),
            federation,
            passkeys: confirmation::Attempts::default(),
            totp,
            totp_enrollments: confirmation::Attempts::default(),
            transitions: confirmation::Attempts::default(),
            worker_changes: confirmation::Attempts::default(),
            worker_targets: c.network.outbound_policy.worker_targets(),
            payment_changes: confirmation::Attempts::default(),
            source_intake_enabled: c.server.web_api_intake,
            authorization_methods: c.network.authorization_methods(),
            openrouter_sign_in: c.network.openrouter_auth_ipv4.is_some(),
            huggingface_sign_in: c.network.huggingface_device.is_some(),
            vertex_sign_in: c.network.vertex_auth_ipv4.is_some(),
            subscription_keys: c.network.subscription_keys(),
            partner_sign_ins: c
                .network
                .partner_oauth
                .iter()
                .map(|entry| entry.registration())
                .filter(|app| crate::outbound::partner_target(app).is_some())
                .collect(),
            local_accounts: None,
            model_reference: None,
            source_catalog_refresh: c.server.source_catalog_refresh,
            catalog_refresh_sources: c.server.catalog_refresh_sources.clone(),
            desktop_changes: confirmation::Attempts::default(),
            capture_starts: confirmation::Attempts::default(),
            customer_changes: confirmation::Attempts::default(),
        })
    }

    pub fn enable_model_reference(&mut self, dir: &std::path::Path) {
        if self.model_reference.is_none() && dir.is_absolute() {
            let catalogs = Arc::new(catalog::reference::Catalogs::open(dir));
            catalogs.start();
            self.model_reference = Some(catalogs);
        }
    }
}

fn unavailable() -> Response {
    http::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "admin_unavailable",
        "Owner access unavailable.",
    )
}

fn denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "admin_unauthorized",
        "Owner authentication required.",
    )
}

fn forbidden() -> Response {
    http::error(
        StatusCode::FORBIDDEN,
        "admin_forbidden",
        "Request not authorized.",
    )
}

enum OwnerMutationError {
    SignedOut,
    Forbidden,
}

impl OwnerMutationError {
    fn response(self) -> Response {
        match self {
            Self::SignedOut => denied(),
            Self::Forbidden => forbidden(),
        }
    }
}

fn owner_mutation(s: &App, headers: &HeaderMap) -> Result<hmac::Tag, OwnerMutationError> {
    owner_mutation_context(s, headers).map(|(_, tag)| tag)
}

pub(crate) fn owner_profile_tag(
    s: &App,
    headers: &HeaderMap,
    mutation: bool,
) -> http::ResponseResult<hmac::Tag> {
    if mutation {
        return owner_mutation(s, headers).map_err(|e| e.response().into());
    }
    OwnerCookie::read(s, headers)
        .map(|cookie| cookie.session_tag())
        .map_err(|_| denied().into())
}

#[derive(sqlx::FromRow)]
pub(crate) struct ProfileSignIn {
    pub(crate) method: String,
    owner_id: uuid::Uuid,
    link_id: uuid::Uuid,
    #[sqlx(flatten)]
    epochs: signin::Epochs,
    factor_id: uuid::Uuid,
}

pub(crate) fn profile_second_factor(s: &App, login: ProfileSignIn) -> Option<Response> {
    let admin = s.auth.as_ref()?;
    let deadline = login.epochs.deadline_ms;
    Some(signin::require_second_factor(
        admin,
        login.owner_id,
        signin::Source::Identity(login.link_id),
        login.epochs,
        login.factor_id,
        deadline,
        None,
    ))
}

pub(crate) fn owner_can_use_profile_sign_in(s: &App) -> bool {
    s.auth.as_ref().is_some_and(|admin| admin.totp.is_some())
}

fn owner_mutation_context<'a>(
    s: &'a App,
    headers: &HeaderMap,
) -> Result<(&'a Admin, hmac::Tag), OwnerMutationError> {
    let cookie = OwnerCookie::read(s, headers).map_err(|_| OwnerMutationError::SignedOut)?;
    if !browser::same_origin(headers, &s.origin) || !cookie.csrf_matches(headers) {
        return Err(OwnerMutationError::Forbidden);
    }
    Ok((cookie.admin, cookie.session_tag()))
}

pub(crate) fn routes() -> Router<App> {
    use confirmation::Submission::{Direct, Options};

    Router::new()
        .merge(workers::routes())
        .merge(federation::routes())
        .route(
            "/api/hosted/v1/auth/admin/sign-in/options",
            post(signin::options),
        )
        .route(
            "/api/hosted/v1/auth/admin/sign-in/verify",
            post(signin::verify),
        )
        .route(
            "/api/hosted/v1/auth/admin/sign-in/first-owner",
            post(signin::first_owner),
        )
        .route(
            "/api/hosted/v1/auth/admin/second-factor/verify",
            post(signin::second_factor),
        )
        .route(
            "/api/hosted/v1/auth/admin/second-factor/cancel",
            post(signin::cancel),
        )
        .route("/api/hosted/v1/auth/admin/logout", post(logout))
        .route("/api/hosted/v1/auth/admin/activity", post(session_activity))
        .route("/api/hosted/v1/admin/overview", get(overview))
        .route("/api/hosted/v1/admin/passkeys", get(passkeys::list))
        .route(
            "/api/hosted/v1/admin/passkeys/ceremonies",
            post(passkeys::start),
        )
        .route(
            "/api/hosted/v1/admin/passkeys/ceremonies/{id}",
            post(passkeys::advance),
        )
        .route("/api/hosted/v1/admin/totp", get(totp::read))
        .route("/api/hosted/v1/admin/totp/options", post(totp::options))
        .route(
            "/api/hosted/v1/admin/totp/{id}",
            post(totp::apply).delete(totp::cancel),
        )
        .route(
            "/api/hosted/v1/admin/overview/usage",
            get(analytics::overview),
        )
        .route(
            "/api/hosted/v1/admin/overview/economics",
            get(economics::read).post(economics::record),
        )
        .route(
            "/api/hosted/v1/admin/overview/economics/impact/{item}",
            get(economics::impact),
        )
        .route("/api/hosted/v1/admin/usage/requests", get(usage::requests))
        .route("/api/hosted/v1/admin/usage/errors", get(usage::errors))
        .route("/api/hosted/v1/admin/usage/updates", get(usage::updates))
        .route("/api/hosted/v1/admin/usage/export", get(usage::export))
        .route(
            "/api/hosted/v1/admin/usage/requests/{id}",
            get(usage::detail),
        )
        .route(
            "/api/hosted/v1/admin/customers/{id}",
            get(customer_access::read)
                .post(|State(s), Path(id), req| customer_access::submit(s, id, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/customers/{id}/options",
            post(|State(s), Path(id), req| customer_access::submit(s, id, req, Options)),
        )
        .route(
            "/api/hosted/v1/admin/customers/confirmations/{id}/verify",
            post(confirmation::verify_mutation::<customer_access::Change>),
        )
        .route(
            "/api/hosted/v1/admin/payment-methods",
            get(checkout::read).post(|State(s), req| checkout::submit(s, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/payment-methods/options",
            post(|State(s), req| checkout::submit(s, req, Options)),
        )
        .route("/api/hosted/v1/admin/payments", get(refunds::list))
        .route("/api/hosted/v1/admin/referrals", get(referrals::read))
        .route(
            "/api/hosted/v1/admin/referrals/options",
            post(referrals::options),
        )
        .route(
            "/api/hosted/v1/admin/payments/refunds/{id}",
            post(|State(s), Path(id), req| refunds::submit(s, id, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/payments/refunds/{id}/options",
            post(|State(s), Path(id), req| refunds::submit(s, id, req, Options)),
        )
        .route(
            "/api/hosted/v1/admin/payments/confirmations/{id}/verify",
            post(confirmation::verify_mutation::<payment_confirmation::Command>),
        )
        .route("/api/hosted/v1/admin/notifications", get(notices::list))
        .route("/api/hosted/v1/admin/inbox", get(notices::inbox))
        .route("/api/hosted/v1/admin/inbox/read", post(notices::mark_inbox))
        .route(
            "/api/hosted/v1/admin/notifications/{id}",
            post(notices::change),
        )
        .route("/api/hosted/v1/admin/connections", get(connections::read))
        .route(
            "/api/hosted/v1/admin/proxies",
            get(proxies::read).post(proxies::change),
        )
        .route(
            "/api/hosted/v1/admin/proxies/import",
            post(proxies::approve),
        )
        .route(
            "/api/hosted/v1/admin/connections/intake",
            post(source_intake::approve),
        )
        .route(
            "/api/hosted/v1/admin/connections/intake/{id}",
            get(source_intake::receipt).delete(source_intake::cancel),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/configuration",
            get(source_intake::configuration).post(source_intake::approve_edit),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/generation",
            get(source_generation::read).post(source_generation::save),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/probe",
            get(source_probe::read).put(source_probe::save),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/catalog",
            get(source_intake::catalog),
        )
        .route(
            "/api/hosted/v1/admin/connections/{source}/catalog/refresh",
            post(source_intake::refresh_catalog),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/serving",
            post(source_serving::change),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/serving/receipt",
            post(source_serving::receipt),
        )
        .route(
            "/api/hosted/v1/admin/connections/{id}/purchase-limit",
            get(purchase_limit::read).post(purchase_limit::change),
        )
        .route(
            "/api/hosted/v1/admin/devices",
            get(devices::list).post(|State(s), req| devices::submit(s, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/devices/options",
            post(|State(s), req| devices::submit(s, req, Options)),
        )
        .route("/api/hosted/v1/device/connections", get(devices::inventory))
        .route(
            "/api/hosted/v1/device/access",
            get(devices::observations::access),
        )
        .route(
            "/api/hosted/v1/device/overview",
            get(devices::observations::overview),
        )
        .route(
            "/api/hosted/v1/device/overview/metrics",
            get(devices::observations::overview_metrics),
        )
        .route(
            "/api/hosted/v1/device/overview/series",
            get(devices::observations::overview_series),
        )
        .route(
            "/api/hosted/v1/device/usage",
            get(devices::observations::usage),
        )
        .route(
            "/api/hosted/v1/device/pool",
            get(devices::pool::connections).post(devices::pool::prepare),
        )
        .route(
            "/api/hosted/v1/admin/desktop/pool/{op}",
            get(devices::pool::review),
        )
        .route(
            "/api/hosted/v1/admin/desktop/pool/options",
            post(devices::pool::options),
        )
        .route(
            "/api/hosted/v1/admin/source-copy",
            post(source_copy::review),
        )
        .route(
            "/api/hosted/v1/admin/source-copy/batch",
            post(source_copy::review_batch),
        )
        .route(
            "/api/hosted/v1/admin/source-copy/options",
            post(source_copy::options),
        )
        .route(
            "/api/hosted/v1/admin/source-copy/cancel",
            post(source_copy::cancel),
        )
        .route("/api/hosted/v1/admin/desktop-auth", get(desktop_auth::list))
        .route(
            "/api/hosted/v1/admin/desktop-auth/challenge",
            post(desktop_auth::challenge),
        )
        .route(
            "/api/hosted/v1/admin/desktop-auth/options",
            post(desktop_auth::change),
        )
        .route(
            "/api/hosted/v1/admin/desktop-auth/enable/options",
            post(desktop_auth::enable),
        )
        .route(
            "/api/hosted/v1/admin/desktop/confirmations/{id}/verify",
            post(desktop_confirmation::verify),
        )
        .route("/api/hosted/v1/admin/pools/model-rules", get(catalog::read))
        .route(
            "/api/hosted/v1/admin/pools/activity",
            get(catalog::activity),
        )
        .route(
            "/api/hosted/v1/admin/pools/rotation",
            get(catalog::rotation::read).post(catalog::rotation::change),
        )
        .route(
            "/api/hosted/v1/admin/pools/members/{id}/models",
            get(catalog::member_models::read).post(catalog::member_models::change),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-display-order",
            get(catalog::display_order::read).put(catalog::display_order::change),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-access",
            post(catalog::change_pool_access),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-reference",
            get(catalog::reference::read),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-price-drafts/preview",
            post(catalog::price_drafts::preview),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-price-drafts",
            post(catalog::price_drafts::save),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-price-drafts/publish",
            post(catalog::price_drafts::publish),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-rules/{id}",
            post(catalog::change),
        )
        .route(
            "/api/hosted/v1/admin/models/{id}/tariff-templates",
            get(catalog::templates::read).put(catalog::templates::change),
        )
        .route(
            "/api/hosted/v1/admin/models/{id}/supply",
            get(catalog::supply::read).post(catalog::supply::change),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-publications",
            get(catalog::publications::read).post(catalog::publications::change),
        )
        .route(
            "/api/hosted/v1/admin/pools/model-publications/receipt",
            post(catalog::publications::receipt),
        )
        .route(
            "/api/hosted/v1/admin/operations/service",
            get(service::read),
        )
        .route(
            "/api/hosted/v1/admin/api-access",
            get(service::read_api_access).patch(service::change_api_access),
        )
        .route(
            "/api/hosted/v1/admin/operations/readiness",
            get(service::readiness::read),
        )
        .route(
            "/api/hosted/v1/admin/operations/status",
            get(operations::status),
        )
        .route(
            "/api/hosted/v1/admin/operations/events",
            get(operations::events),
        )
        .route(
            "/api/hosted/v1/admin/operations/diagnostic-sessions",
            get(diagnostic_capture::list)
                .post(|State(s), req| diagnostic_capture::submit(s, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/operations/diagnostic-sessions/options",
            post(|State(s), req| diagnostic_capture::submit(s, req, Options)),
        )
        .route(
            "/api/hosted/v1/admin/operations/diagnostic-sessions/{id}/verify",
            post(diagnostic_capture::verify),
        )
        .route(
            "/api/hosted/v1/admin/operations/diagnostic-sessions/{id}",
            get(diagnostic_capture::detail),
        )
        .route(
            "/api/hosted/v1/admin/operations/diagnostic-sessions/{id}/stop",
            post(diagnostic_capture::stop),
        )
        .route(
            "/api/hosted/v1/admin/operations/service/transitions",
            post(|State(s), req| service::submit(s, req, Direct)),
        )
        .route(
            "/api/hosted/v1/admin/operations/service/transitions/options",
            post(|State(s), req| service::submit(s, req, Options)),
        )
        .route(
            "/api/hosted/v1/admin/operations/service/transitions/{id}/verify",
            post(confirmation::verify_mutation::<service::Change>),
        )
}

pub(crate) fn public_methods() -> Router<App> {
    Router::new()
        .route(
            "/api/hosted/v1/auth/admin/methods",
            get(federation::methods),
        )
        .route(
            "/api/hosted/v1/auth/admin/profile-methods",
            get(crate::identity::owner_profile::public_methods),
        )
}

pub(crate) async fn owner_session_active(s: &http::StateData, headers: &HeaderMap) -> bool {
    let Ok(cookie) = OwnerCookie::read(s, headers) else {
        return false;
    };
    let tag = cookie.session_tag();
    let check = sqlx::query_scalar::<_, bool>("SELECT relay_hosted.owner_session_active($1,$2)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .fetch_one(&s.pool);
    matches!(
        tokio::time::timeout(Duration::from_secs(1), check).await,
        Ok(Ok(true))
    )
}

async fn access<'a>(
    s: &'a App,
    headers: &HeaderMap,
) -> Result<Option<(OwnerCookie<'a>, String)>, ()> {
    let cookie = match OwnerCookie::read(s, headers) {
        Ok(cookie) => cookie,
        Err(CookieError::Missing) => return Ok(None),
        Err(CookieError::Unconfigured) => return Err(()),
    };
    let mode = projection::read_mode(s, &cookie.session_tag())
        .await
        .map_err(|_| ())?;
    Ok(mode.map(|mode| (cookie, mode)))
}

async fn overview(State(s): State<App>, headers: HeaderMap) -> Response {
    let cookie = match OwnerCookie::read(&s, &headers) {
        Ok(cookie) => cookie,
        Err(CookieError::Missing) => return denied(),
        Err(CookieError::Unconfigured) => return unavailable(),
    };
    let mut data = match projection::required(
        projection::session_window(&s, &cookie.session_tag(), false).await,
    ) {
        Ok(data) => data,
        Err(e) => return e.into_response(),
    };
    data["csrf_token"] = cookie.csrf_token().into();
    let Ok(Some(access)) = desktop_auth::access(&s, &cookie.session_tag()).await else {
        return unavailable();
    };
    data["desktop_auth"] = access;
    data["connection_methods"] = if cookie.admin.source_intake_enabled {
        serde_json::json!(["api_key"])
    } else {
        serde_json::json!([])
    };
    if cookie.admin.source_catalog_refresh {
        data["source_catalog_refresh"] = true.into();
    }
    if cookie.admin.local_accounts.is_some() {
        if local_accounts::local_origin(&s.origin) {
            data["local_account_workspace"] = true.into();
        } else {
            data["server_account_supply"] = true.into();
        }
    }
    http::success(data)
}

async fn session_activity(State(s): State<App>, headers: HeaderMap) -> Response {
    let tag = match owner_mutation(&s, &headers) {
        Ok(tag) => tag,
        Err(e) => return e.response(),
    };
    match projection::required(projection::session_window(&s, &tag, true).await) {
        Ok(data) => http::success(serde_json::json!({"session_window": data["session_window"]})),
        Err(e) => e.into_response(),
    }
}

async fn logout(State(s): State<App>, headers: HeaderMap) -> Response {
    if !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    let cookie = match OwnerCookie::read(&s, &headers) {
        Ok(cookie) => cookie,
        Err(CookieError::Missing) => return denied(),
        Err(CookieError::Unconfigured) => return unavailable(),
    };
    if !cookie.csrf_matches(&headers) {
        return forbidden();
    }
    let admin = cookie.admin;
    admin.federation.cancel_attempt(&headers);
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let ended = sqlx::query_scalar::<_, bool>("SELECT relay_hosted.end_admin_session($1)")
        .bind(cookie.session_tag().as_ref())
        .fetch_one(&s.pool)
        .await;
    match ended {
        Ok(result) => {
            let mut r = if result {
                http::success(serde_json::json!({"signed_out": true}))
            } else {
                denied()
            };
            browser::set(&mut r, SESSION, None, 0);
            browser::set(&mut r, ATTEMPT, None, 0);
            admin.attempts.cancel(&headers);
            admin.federation.cancel(&headers, &mut r);
            r
        }
        Err(_) => unavailable(),
    }
}

pub(crate) fn pages(state: App, dist: &std::path::Path) -> Router<App> {
    let index = tower_http::services::ServeFile::new(dist.join("index.html"));
    Router::new()
        .route_service("/admin", index.clone())
        .route_service("/admin/login", index.clone())
        .route_service(PROFILE_PAGE, index.clone())
        .route_service("/admin/connections", index.clone())
        .route_service("/admin/pools", index.clone())
        .route_service("/admin/models", index.clone())
        .route_service("/admin/notifications", index.clone())
        .route_service("/admin/payment-methods", index.clone())
        .route_service("/admin/payments", index.clone())
        .route_service("/admin/referrals", index.clone())
        .route_service("/admin/usage", index.clone())
        .route_service("/admin/economics", index.clone())
        .route_service("/admin/usage/requests/{id}", index.clone())
        .route_service("/admin/customers/{id}", index.clone())
        .route(
            "/admin/operations",
            get(|| async { Redirect::to(PROFILE_PAGE) }),
        )
        .route_service(service::SETUP_PAGE, index.clone())
        .route_service(service::SERVICE_PAGE, index.clone())
        .route_service("/admin/overview", index)
        .route_layer(middleware::from_fn_with_state(state, page_gate))
}

async fn page_gate(State(s): State<App>, req: Request, next: Next) -> Response {
    let page = req.uri().path();
    let query = req.uri().query().unwrap_or_default();
    // A cross-site redirect does not send Strict cookies. Finish once the
    // Relay page has loaded and can send a same-origin POST with those cookies.
    if page == "/admin/login"
        && (matches!(
            query,
            "identity=finish"
                | "identity=link"
                | "identity=failed"
                | "identity=profile-code"
                | "reauth=passkey"
        ) || query
            .strip_prefix("reauth=passkey&")
            .and_then(usage::after_reauth)
            .is_some())
    {
        return next.run(req).await;
    }
    if page == PROFILE_PAGE
        && (matches!(
            query,
            "login_link=denied" | "login_link=busy" | "login_link=unavailable"
        ) || query
            .strip_prefix("login_link=finish&link_confirmation=")
            .is_some_and(|id| uuid::Uuid::try_parse(id).is_ok()))
    {
        return next.run(req).await;
    }
    let target = match access(&s, req.headers()).await {
        Ok(Some(_)) if page == "/admin/login" => {
            if let Some(target) = usage::after_sign_in(query) {
                return Redirect::to(&target).into_response();
            }
            "/admin/overview"
        }
        Ok(Some(_))
            if matches!(
                page,
                "/admin/pools"
                    | "/admin/connections"
                    | "/admin/models"
                    | "/admin/notifications"
                    | "/admin/payment-methods"
                    | "/admin/payments"
                    | "/admin/referrals"
                    | PROFILE_PAGE
                    | "/admin/usage"
                    | "/admin/economics"
                    | "/admin/operations"
                    | service::SETUP_PAGE
                    | service::SERVICE_PAGE
            ) || page.starts_with("/admin/usage/requests/")
                || page.starts_with("/admin/customers/") =>
        {
            page
        }
        Ok(Some(_)) => "/admin/overview",
        Ok(None) => {
            if let Some(target) = req
                .uri()
                .path_and_query()
                .map(|p| p.as_str())
                .filter(|target| usage::page_target(target))
            {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("return", target)
                    .finish();
                return Redirect::to(&format!("/admin/login?{query}")).into_response();
            }
            "/admin/login"
        }
        Err(()) => return unavailable(),
    };
    if page == target {
        next.run(req).await
    } else {
        Redirect::to(target).into_response()
    }
}

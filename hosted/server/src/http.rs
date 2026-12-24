use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use sqlx::PgPool;
use std::{path::Path, sync::Arc};
use tower_http::services::{ServeDir, ServeFile};
use uuid::Uuid;

use crate::config::{BrandLogo, LOGO_PATH};

mod decimal;
mod landing_activity;
mod pagination;
mod public_models;
mod public_status;
mod query;
mod read_budget;
pub(crate) mod usage_export;
mod usage_updates;
pub(crate) use decimal::parse_nonnegative_i64;
pub(crate) use pagination::cursor_page;
pub(crate) use public_models::add_customer_comparisons;
pub(crate) use query::parse_bounded_query;
pub(crate) use read_budget::{ReadBudget, ReadError};
pub(crate) use usage_updates::{UsageScope, UsageUpdates};

pub(crate) type ResponseResult<T = Response> = Result<T, Rejection>;

/// A malformed path must not reflect the submitted identifier in a text error.
pub(crate) struct PathId<T = Uuid>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned + Send> FromRequestParts<S> for PathId<T> {
    type Rejection = Rejection;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(id)| Self(id))
            .map_err(|rejection| {
                error(
                    rejection.status(),
                    "invalid_path_id",
                    "Invalid path identifier.",
                )
                .into()
            })
    }
}

/// Keep Axum's content type, syntax, data and size status codes without
/// reflecting a submitted value or a decoder's internal field names.
pub(crate) struct JsonInput<T>(pub T);

impl<T, S> FromRequest<S> for JsonInput<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Rejection;

    async fn from_request(req: Request, state: &S) -> Result<Self, Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|rejection| {
                error(
                    rejection.status(),
                    "invalid_request_body",
                    "Invalid JSON request body.",
                )
                .into()
            })
    }
}

pub(crate) struct Rejection(Box<Response>);

impl Rejection {
    pub(crate) fn status(&self) -> StatusCode {
        self.0.status()
    }

    pub(crate) fn into_response(self) -> Response {
        *self.0
    }
}

impl From<Response> for Rejection {
    fn from(response: Response) -> Self {
        Self(Box::new(response))
    }
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        Rejection::into_response(self)
    }
}

impl std::fmt::Debug for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Rejection").field(&self.status()).finish()
    }
}

#[cfg(test)]
#[tokio::test]
async fn rejection_preserves_status_headers_and_body() {
    let original = (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, "2")],
        "busy",
    )
        .into_response();
    let error = Rejection::from(original);
    assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
    let restored = Err::<Response, _>(error).into_response();
    assert_eq!(restored.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(restored.headers()[header::RETRY_AFTER], "2");
    assert_eq!(
        axum::body::to_bytes(restored.into_body(), 16)
            .await
            .unwrap(),
        "busy"
    );
}

pub struct StateData {
    pub pool: PgPool,
    pub origin: String,
    pub display_name: String,
    pub logo: Option<BrandLogo>,
    pub landing_activity: bool,
    pub policies: crate::config::PolicyLinks,
    pub public_pricing: crate::config::PublicPricing,
    pub capture: Option<crate::config::CaptureLimits>,
    pub auth: Option<crate::auth::Admin>,
    pub customer: Option<crate::identity::Customer>,
}

#[derive(Serialize)]
struct Meta {
    api_version: &'static str,
    request_id: Uuid,
}

#[derive(Default, Serialize)]
struct PublicConfig<'a> {
    display_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    logo_url: Option<&'a str>,
    login_methods: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_cabinet: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email_login_method: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email_preview: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    referrals_enabled: Option<bool>,
    registration_open: bool,
    studio_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    landing_activity: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_links: Option<&'a crate::config::PolicyLinks>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    policy_documents: Vec<&'a str>,
}

#[derive(Serialize)]
struct Envelope<T> {
    data: T,
    meta: Meta,
}

#[derive(Serialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize)]
struct ErrorDetail {
    code: &'static str,
    message: &'static str,
    request_id: Uuid,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

pub(crate) fn error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    error_details(status, code, message, None)
}

pub(crate) fn error_details(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    details: Option<serde_json::Value>,
) -> Response {
    // A 503 can also mean a write committed but its result could not be read.
    error_response(status, code, message, details, false)
}

fn error_response(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    details: Option<serde_json::Value>,
    retryable: bool,
) -> Response {
    (
        status,
        Json(ErrorBody {
            error: ErrorDetail {
                code,
                message,
                request_id: Uuid::new_v4(),
                retryable,
                details,
            },
        }),
    )
        .into_response()
}

pub(crate) fn success<T: Serialize>(data: T) -> Response {
    Json(Envelope {
        data,
        meta: Meta {
            api_version: "1",
            request_id: Uuid::new_v4(),
        },
    })
    .into_response()
}

async fn public_config(State(state): State<Arc<StateData>>) -> Response {
    if crate::db::closed_setup(&state.pool, &state.origin)
        .await
        .is_err()
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Service unavailable.",
        );
    }
    let registration_open = match &state.customer {
        Some(customer) if !customer.local_cabinet() => {
            customer.registration_open(&state).await.unwrap_or(false)
        }
        _ => false,
    };
    success(PublicConfig {
        display_name: &state.display_name,
        logo_url: state.logo.as_ref().map(|logo| logo.url.as_str()),
        login_methods: state
            .customer
            .iter()
            .flat_map(|c| c.login_methods())
            .collect(),
        local_cabinet: state
            .customer
            .as_ref()
            .is_some_and(|c| c.local_cabinet())
            .then_some(true),
        email_login_method: state.customer.as_ref().and_then(|c| c.email_login_method()),
        email_preview: state
            .customer
            .as_ref()
            .is_some_and(crate::identity::Customer::email_preview)
            .then_some(true),
        referrals_enabled: state
            .customer
            .as_ref()
            .is_some_and(crate::identity::Customer::referrals_enabled)
            .then_some(true),
        registration_open,
        studio_enabled: false,
        landing_activity: state.landing_activity.then_some(true),
        model_status: state.public_pricing.publishes_status().then_some(true),
        policy_links: (!state.policies.links_empty()).then_some(&state.policies),
        policy_documents: state
            .policies
            .documents
            .keys()
            .map(String::as_str)
            .collect(),
    })
}

async fn public_policy(
    State(state): State<Arc<StateData>>,
    axum::extract::Path(kind): axum::extract::Path<String>,
) -> Response {
    match state.policies.documents.get(&kind) {
        Some(text) => success(serde_json::json!({ "text": text })),
        None => not_found_response(),
    }
}

fn logo_route<S: Clone + Send + Sync + 'static>(
    app: Router<S>,
    logo: Option<&BrandLogo>,
) -> Router<S> {
    let png = logo.map(|logo| logo.png.clone());
    app.route(
        LOGO_PATH,
        get(move || async move {
            match png {
                Some(bytes) => ([(header::CONTENT_TYPE, "image/png")], bytes).into_response(),
                None => not_found().await,
            }
        }),
    )
}

pub(crate) fn setup_branding<S: Clone + Send + Sync + 'static>(
    app: Router<S>,
    name: String,
    logo: Option<&BrandLogo>,
) -> Router<S> {
    let logo_url = logo.map(|logo| logo.url.clone());
    logo_route(app, logo).route(
        "/api/hosted/v1/public/config",
        get(move || async move {
            success(PublicConfig {
                display_name: &name,
                logo_url: logo_url.as_deref(),
                ..PublicConfig::default()
            })
        }),
    )
}

pub(crate) async fn not_found() -> Response {
    not_found_response()
}

pub(crate) fn not_found_response() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "Not found.")
}

pub(crate) async fn wrong_method() -> Response {
    error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method not allowed.",
    )
}

pub(crate) fn retry_soon(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn public_read_failure(reason: ReadError) -> Response {
    let response = error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Public data is temporarily unavailable. Try reading it again later.",
        None,
        true,
    );
    match reason {
        ReadError::Busy => retry_soon(response),
        ReadError::TimedOut => response,
    }
}

#[cfg(test)]
#[tokio::test]
async fn only_confirmed_safe_reads_advise_retry_on_unavailability() {
    let unconfirmed = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "copy_result_unconfirmed",
        "Source copy result unavailable.",
    );
    for (response, retryable, wait) in [
        (unconfirmed, false, None),
        (public_read_failure(ReadError::Busy), true, Some("1")),
        (public_read_failure(ReadError::TimedOut), true, None),
    ] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .map(|h| h.to_str().unwrap()),
            wait
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["retryable"], retryable);
        assert!(Uuid::parse_str(body["error"]["request_id"].as_str().unwrap()).is_ok());
    }
}

async fn public_read(
    State(budget): State<Arc<ReadBudget>>,
    request: Request,
    next: Next,
) -> Response {
    match budget.run(next.run(request)).await {
        Ok(response) => response,
        Err(reason) => public_read_failure(reason),
    }
}

pub(crate) async fn response_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'"));
    resp
}

pub(crate) fn website<S: Clone + Send + Sync + 'static>(
    mut app: Router<S>,
    dist: &Path,
    pages: &[&str],
) -> Result<Router<S>, &'static str> {
    let index = dist.join("index.html");
    if !index.is_file() || !dist.join("assets").is_dir() {
        return Err("expected the built Hosted web directory");
    }
    let index = ServeFile::new(index);
    // No catch-all SPA fallback: unknown API/inference routes never return HTML.
    for &path in pages {
        app = app.route_service(path, index.clone());
    }
    app = app
        .nest_service(
            "/assets",
            ServeDir::new(dist.join("assets")).append_index_html_on_directories(false),
        )
        .nest_service(
            "/fonts",
            ServeDir::new(dist.join("fonts")).append_index_html_on_directories(false),
        );
    Ok(app)
}

pub fn router(state: StateData, web_dist: Option<&Path>) -> Result<Router, &'static str> {
    let usage_updates = UsageUpdates::new(&state);
    let state = Arc::new(state);
    let mut public = crate::auth::public_methods()
        .route("/api/hosted/v1/public/config", get(public_config))
        .route("/api/hosted/v1/public/policies/{kind}", get(public_policy))
        .route("/api/hosted/v1/public/models", get(public_models::read))
        .route("/api/hosted/v1/public/status", get(public_status::read));
    if state.landing_activity {
        public = public.merge(landing_activity::routes());
    }
    // The landing page can request several public resources together.
    let public = public.route_layer(middleware::from_fn_with_state(
        Arc::new(ReadBudget::new(
            &state.pool,
            state.pool.options().get_max_connections() as usize * 2,
        )),
        public_read,
    ));
    let mut app = crate::auth::routes()
        .merge(crate::identity::routes())
        .merge(crate::access::routes())
        .merge(crate::history::routes())
        .merge(crate::notifications::routes())
        .merge(crate::payments::routes())
        .merge(public)
        .merge(crate::probes::routes(
            &state.origin,
            crate::probes::Stores::Control(state.pool.clone()),
        ));
    if state
        .auth
        .as_ref()
        .is_some_and(|admin| admin.local_accounts.is_some())
    {
        app = app.merge(crate::auth::local_accounts::routes(&state.origin));
    }
    app = app.route_layer(middleware::from_fn_with_state(
        state.clone(),
        crate::auth::desktop_auth::protect,
    ));
    app = logo_route(app, state.logo.as_ref());
    if let Some(dist) = web_dist {
        app = website(
            app,
            dist,
            &[
                "/",
                "/docs",
                "/legal",
                "/status",
                "/app",
                "/app/{*page}",
                "/login",
                "/login/email",
            ],
        )?;
        app = app.merge(crate::auth::pages(state.clone(), dist));
    }
    Ok(app
        .fallback(not_found)
        .method_not_allowed_fallback(wrong_method)
        .with_state(state)
        .layer(axum::Extension(usage_updates))
        .layer(middleware::from_fn(response_headers)))
}

#[cfg(test)]
mod branding_tests {
    use super::*;
    use axum::body::Bytes;

    #[tokio::test]
    async fn setup_exposes_branding_without_customer_capabilities_or_database_access() {
        let png = Bytes::from_static(b"synthetic image bytes");
        let logo = BrandLogo {
            png: png.clone(),
            url: format!("{LOGO_PATH}?v={}", "a0".repeat(32)),
        };
        let app = setup_branding(Router::new(), "Independent API".into(), Some(&logo))
            .layer(middleware::from_fn(response_headers));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let config = client
            .get(format!("{origin}/api/hosted/v1/public/config"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(
            config["data"],
            serde_json::json!({
                "display_name": "Independent API",
                "logo_url": logo.url,
                "login_methods": [],
                "registration_open": false,
                "studio_enabled": false,
            })
        );
        let response = client
            .get(format!("{origin}{}", logo.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(response.bytes().await.unwrap(), png);
        server.abort();
    }
}

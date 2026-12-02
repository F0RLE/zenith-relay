use axum::{
    Json, Router,
    extract::{Request, State},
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
mod query;
mod read_budget;
pub(crate) use decimal::parse_nonnegative_i64;
pub(crate) use pagination::{cursor_page, truncate_page};
pub(crate) use query::parse_bounded_query;
pub(crate) use read_budget::{ReadBudget, ReadError};

pub(crate) type ResponseResult<T = Response> = Result<T, Rejection>;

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

// The landing page can request several public resources together.
const QUEUED_PUBLIC_READS: usize = 8;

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
    email_login_method: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    referrals_enabled: Option<bool>,
    registration_open: bool,
    studio_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    landing_activity: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_links: Option<&'a crate::config::PolicyLinks>,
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
    (
        status,
        Json(ErrorBody {
            error: ErrorDetail {
                code,
                message,
                request_id: Uuid::new_v4(),
                retryable: status == StatusCode::SERVICE_UNAVAILABLE,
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
    success(PublicConfig {
        display_name: &state.display_name,
        logo_url: state.logo.as_ref().map(|logo| logo.url.as_str()),
        login_methods: state
            .customer
            .iter()
            .flat_map(|c| c.login_methods())
            .collect(),
        email_login_method: state.customer.as_ref().and_then(|c| c.email_login_method()),
        referrals_enabled: state
            .customer
            .as_ref()
            .is_some_and(crate::identity::Customer::referrals_enabled)
            .then_some(true),
        registration_open: false,
        studio_enabled: false,
        landing_activity: state.landing_activity.then_some(true),
        policy_links: (!state.policies.is_empty()).then_some(&state.policies),
    })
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

async fn public_read(
    State(budget): State<Arc<ReadBudget>>,
    request: Request,
    next: Next,
) -> Response {
    let unavailable = || {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Service unavailable.",
        )
    };
    match budget.run(next.run(request)).await {
        Ok(response) => response,
        Err(ReadError::Busy) => retry_soon(unavailable()),
        Err(ReadError::TimedOut) => unavailable(),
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
    let state = Arc::new(state);
    let mut public = crate::auth::public_methods()
        .route("/api/hosted/v1/public/config", get(public_config))
        .route("/api/hosted/v1/public/models", get(public_models::read));
    if state.landing_activity {
        public = public.merge(landing_activity::routes());
    }
    let public = public.route_layer(middleware::from_fn_with_state(
        Arc::new(ReadBudget::new(&state.pool, QUEUED_PUBLIC_READS)),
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
    app = logo_route(app, state.logo.as_ref());
    if let Some(dist) = web_dist {
        app = website(
            app,
            dist,
            &["/", "/docs", "/legal", "/app", "/app/{*page}", "/login"],
        )?;
        app = app.merge(crate::auth::pages(state.clone(), dist));
    }
    Ok(app
        .fallback(not_found)
        .method_not_allowed_fallback(wrong_method)
        .with_state(state)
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

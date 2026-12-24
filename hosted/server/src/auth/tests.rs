use super::*;
use crate::test_cluster::Cluster;
use axum::extract::{Path, RawQuery};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

mod owner_service;
mod price_drafts;
mod workers;

pub(crate) async fn profile_owner_fixture(
    boot: &PgPool,
    origin: &str,
    owner: Uuid,
) -> (Admin, String, String, totp_rs::Totp) {
    let config = Config::parse(include_str!("../../config.example.toml")).unwrap();
    let key = totp::Key::fixture();
    let seed = &[35; crate::authenticator::SEED_BYTES];
    let factor = Uuid::new_v4();
    let sealed = key.seal(origin, owner, factor, seed).unwrap();
    let admin = Admin::new(
        &config,
        webauthn(&config).unwrap().unwrap(),
        federation::Federation::default(),
        Some(key),
    )
    .unwrap();
    let token = browser::random().unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.owner_totp_factors
         (owner_id,id,sealed_seed,last_step,window_started_at,window_attempts)
         VALUES($1,$2,$3,0,clock_timestamp(),0)",
    )
    .bind(owner)
    .bind(factor)
    .bind(sealed)
    .execute(boot)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.admin_sessions
         (verifier,user_id,credential_id,installation_epoch,user_epoch,created_at,last_seen_at,
          expires_at,verified_totp_factor,verified_totp_at)
         SELECT $1,a.user_id,a.credential_id,a.installation_epoch,a.user_epoch,now(),now(),
             now()+interval '1 hour',$2,now()
         FROM relay_hosted.active_owner_credentials a WHERE a.user_id=$3",
    )
    .bind(admin.session_tag(&token).as_ref())
    .bind(factor)
    .bind(owner)
    .execute(boot)
    .await
    .unwrap();
    let csrf = hex::encode(admin.csrf_tag(&token).as_ref());
    let cookie = format!("{SESSION}={}", hex::encode(token.as_ref()));
    (
        admin,
        cookie,
        csrf,
        crate::authenticator::verifier(seed).unwrap(),
    )
}

async fn closed_owner_fixture() -> (App, String, String) {
    let cfg = Config::parse(include_str!("../../config.example.toml")).unwrap();
    let admin = Admin::new(
        &cfg,
        webauthn(&cfg).unwrap().unwrap(),
        federation::Federation::default(),
        None,
    )
    .unwrap();
    let token = browser::random().unwrap();
    let cookie = format!("{SESSION}={}", hex::encode(token.as_ref()));
    let csrf = hex::encode(admin.csrf_tag(&token).as_ref());
    let origin = cfg.server.public_origin;
    let pool = PgPool::connect_lazy("postgresql://fixture@127.0.0.1/fixture").unwrap();
    pool.close().await;
    let app = Arc::new(http::StateData {
        pool,
        origin,
        display_name: cfg.branding.name,
        logo: None,
        landing_activity: false,
        policies: Default::default(),
        public_pricing: Default::default(),
        capture: None,
        auth: Some(admin),
        customer: None,
    });
    (app, cookie, csrf)
}

fn owner_change_request(app: &App, session: &str, proof: &str, body: &str) -> Request {
    axum::http::Request::builder()
        .header(header::COOKIE, session)
        .header(header::ORIGIN, &app.origin)
        .header("x-relay-csrf", proof)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body.to_owned()))
        .unwrap()
}

#[tokio::test]
async fn owner_route_decoders_never_echo_malformed_path_ids() {
    use tower::ServiceExt;

    let (app, _, _) = closed_owner_fixture().await;
    let router = routes().merge(crate::identity::routes()).with_state(app);
    for (methods, path) in [
        ("GET", "overview/economics/impact/{id}"),
        ("DELETE", "profile/sessions/owner/{id}"),
        ("GET DELETE", "connections/intake/{id}"),
        ("GET POST", "connections/{id}/configuration"),
        ("GET POST", "connections/{id}/generation"),
        ("GET PUT", "connections/{id}/probe"),
        ("GET", "connections/{id}/catalog"),
        ("POST", "connections/{id}/catalog/refresh"),
        ("POST", "connections/{id}/serving"),
        ("POST", "connections/{id}/serving/receipt"),
        ("GET", "connections/{id}/purchase-limit"),
        ("GET", "desktop/pool/{id}"),
        ("GET POST", "pools/members/{id}/models"),
        ("GET PUT", "models/{id}/tariff-templates"),
        ("GET POST", "models/{id}/supply"),
    ] {
        for method in methods.split_whitespace() {
            let uri = format!("/api/hosted/v1/admin/{path}").replace("{id}", "private-canary");
            let request = axum::http::Request::builder()
                .method(method)
                .uri(&uri)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), 400, "{method} {path}");
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let reply: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(reply["error"]["code"], "invalid_path_id");
            assert_eq!(reply["error"]["retryable"], false);
            assert!(!reply.to_string().contains("private-canary"));
        }
    }
}

#[tokio::test]
async fn model_reference_checks_the_active_owner_session() {
    let (app, cookie, _) = closed_owner_fixture().await;
    for (headers, status) in [
        (HeaderMap::new(), StatusCode::UNAUTHORIZED),
        (
            HeaderMap::from_iter([(header::COOKIE, cookie.parse().unwrap())]),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let result = catalog::reference::read(
            State(app.clone()),
            headers,
            RawQuery(Some("model=gpt-fixture&scope=api".into())),
        )
        .await;
        assert_eq!(result.err().unwrap().into_response().status(), status);
    }
}

#[tokio::test]
async fn owner_profile_routes_require_the_owner_cookie_and_mutation_origin() {
    let (app, cookie, csrf) = closed_owner_fixture().await;
    let routes = crate::identity::routes().with_state(app.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let customer = cookie.replace(SESSION, "__Host-relay_customer");
    for (method, path, session, origin, token, expected) in [
        (
            reqwest::Method::GET,
            "",
            customer.as_str(),
            app.origin.as_str(),
            &csrf[..],
            401,
        ),
        (
            reqwest::Method::GET,
            "/sessions",
            customer.as_str(),
            app.origin.as_str(),
            &csrf[..],
            401,
        ),
        (
            reqwest::Method::POST,
            "/cabinet",
            &cookie[..],
            "https://other.invalid",
            &csrf[..],
            403,
        ),
        (
            reqwest::Method::PATCH,
            "",
            &cookie[..],
            app.origin.as_str(),
            "",
            403,
        ),
        (
            reqwest::Method::DELETE,
            "/login-methods/email",
            &cookie[..],
            app.origin.as_str(),
            "",
            403,
        ),
        (
            reqwest::Method::DELETE,
            "/sessions/owner/509820ce-d6d8-4f4e-8ae5-8645640e0135",
            &cookie[..],
            app.origin.as_str(),
            "",
            403,
        ),
    ] {
        let response = client
            .request(
                method,
                format!("http://{addr}/api/hosted/v1/admin/profile{path}"),
            )
            .header(header::COOKIE, session)
            .header(header::ORIGIN, origin)
            .header("x-relay-csrf", token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected);
    }
    task.abort();
}

#[tokio::test]
async fn owner_logout_checks_origin_then_cookie_then_proof() {
    let (app, cookie, csrf) = closed_owner_fixture().await;
    for (origin, session, proof, status) in [
        ("https://other.invalid", "", "", StatusCode::FORBIDDEN),
        (app.origin.as_str(), "", "", StatusCode::UNAUTHORIZED),
        (&app.origin, &cookie, "", StatusCode::FORBIDDEN),
        (&app.origin, &cookie, &csrf, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let headers = HeaderMap::from_iter([
            (header::ORIGIN, origin.parse().unwrap()),
            (header::COOKIE, session.parse().unwrap()),
            (
                header::HeaderName::from_static("x-relay-csrf"),
                proof.parse().unwrap(),
            ),
        ]);
        assert_eq!(logout(State(app.clone()), headers).await.status(), status);
    }
}

#[tokio::test]
async fn owner_confirmation_checks_session_and_csrf_before_ceremony() {
    let (app, cookie, csrf) = closed_owner_fixture().await;
    let origin = app.origin.as_str();
    for (session, request_origin, proof, status, code) in [
        (
            "",
            origin,
            csrf.as_str(),
            StatusCode::UNAUTHORIZED,
            "admin_unauthorized",
        ),
        (
            &cookie,
            "https://other.invalid",
            &csrf,
            StatusCode::FORBIDDEN,
            "admin_forbidden",
        ),
        (
            &cookie,
            origin,
            "",
            StatusCode::FORBIDDEN,
            "admin_forbidden",
        ),
        (
            &cookie,
            origin,
            &csrf,
            StatusCode::CONFLICT,
            "owner_confirmation_expired",
        ),
    ] {
        let req = || {
            axum::http::Request::builder()
                .header(header::COOKIE, session)
                .header(header::ORIGIN, request_origin)
                .header("x-relay-csrf", proof)
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let state = || State(app.clone());
        let id = || Path("invalid".into());
        for (action, result) in [
            (
                "desktop",
                desktop_confirmation::verify(state(), id(), req()).await,
            ),
            (
                "payment",
                confirmation::verify_mutation::<payment_confirmation::Command>(
                    state(),
                    id(),
                    req(),
                )
                .await,
            ),
            (
                "service",
                confirmation::verify_mutation::<service::Change>(state(), id(), req()).await,
            ),
            (
                "customer",
                confirmation::verify_mutation::<customer_access::Change>(state(), id(), req())
                    .await,
            ),
            (
                "capture",
                diagnostic_capture::verify(state(), id(), req()).await,
            ),
        ] {
            let response = result.into_response();
            assert_eq!(response.status(), status, "{action}: {code}");
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"]["code"].as_str(), Some(code), "{action}");
        }
    }
}

#[tokio::test]
async fn owner_mutation_checks_proof_then_input_then_installation() {
    use confirmation::Submission::{Direct, Options};

    let (mut app, cookie, csrf) = closed_owner_fixture().await;
    Arc::get_mut(&mut app).unwrap().origin = "https://relay.example.test".into();
    let id = uuid::Uuid::new_v4();
    let code = zenith_relay_hosted_device::CopyReview {
        plan: zenith_relay_hosted_device::CopyPlan {
            origin: app.origin.clone(),
            installation_id: id,
            device_id: Uuid::new_v4(),
            operation_id: Uuid::new_v4(),
            source_id: Uuid::new_v4(),
            label: "Fixture".into(),
            endpoint: "https://source.example.test/v1".into(),
            proxy: None,
        },
        verifier: "a".repeat(64),
        commitment: "b".repeat(64),
    }
    .code();
    let checkout_check = serde_json::json!({
        "operation_id": id, "expected_revision": "1", "command": {"action": "check"},
    })
    .to_string();
    let duplicate_copy = serde_json::json!({"codes": [&code, &code]}).to_string();
    let invalid_notice = serde_json::json!({
        "operation_id": id, "expected_revision": 0, "command": {"action": "discard"},
    })
    .to_string();
    for (command, valid, invalid, invalid_code) in [
        (
            "checkout",
            checkout_check.clone(),
            "{}",
            "invalid_checkout_configuration",
        ),
        (
            "checkout_options",
            serde_json::json!({
                "operation_id": id, "expected_revision": "1", "command": {"action": "publish"},
            })
            .to_string(),
            &checkout_check,
            "invalid_checkout_configuration",
        ),
        (
            "refund",
            serde_json::json!({
                "operation_id": id, "expected_state": "requested", "action": "approve",
            })
            .to_string(),
            "{}",
            "invalid_refund",
        ),
        (
            "customer_access",
            serde_json::json!({
                "operation_id": id, "expected_revision": "1", "action": "suspend",
                "reason_code": "security_review",
            })
            .to_string(),
            "{}",
            "invalid_customer_access",
        ),
        (
            "source_removal",
            serde_json::json!({
                "operation_id": id, "expected_revision": "1", "action": "remove",
            })
            .to_string(),
            "{}",
            "invalid_source_serving",
        ),
        (
            "copy_preview",
            serde_json::json!({"code": &code}).to_string(),
            "{}",
            "invalid_copy_review",
        ),
        (
            "copy_batch",
            serde_json::json!({"codes": [&code]}).to_string(),
            &duplicate_copy,
            "invalid_copy_review",
        ),
        (
            "service",
            serde_json::json!({
                "operation_id": id, "expected_revision": "1", "target": "maintenance",
                "reason_code": "pause_customer_access", "candidate_ids": [],
            })
            .to_string(),
            "{}",
            "invalid_scope",
        ),
        (
            "capture_start",
            serde_json::json!({
                "operation_id": id, "request_id": id, "reason": "request_timing", "seconds": 60,
            })
            .to_string(),
            "{}",
            "invalid_capture",
        ),
        ("capture_stop", String::new(), "{}", "invalid_capture"),
        (
            "notice",
            serde_json::json!({
                "operation_id": id, "expected_revision": 1, "command": {"action": "publish"},
            })
            .to_string(),
            &invalid_notice,
            "invalid_notice",
        ),
        (
            "model_order",
            serde_json::json!({
                "expected_revision": "a".repeat(64), "model_display_order": ["fixture-model"],
            })
            .to_string(),
            "{}",
            "invalid_model_order",
        ),
        (
            "model_rule",
            serde_json::json!({
                "operation_id": id, "expected_revision": "1", "action": "save",
                "rates": {"input": "1", "cached": "0", "output": "2"},
            })
            .to_string(),
            "{}",
            "invalid_model_rule",
        ),
        (
            "tariff_template",
            serde_json::json!({
                "layer": "model", "target": "fixture-model", "expected_revision": "0",
                "rates": {"input": "1"},
            })
            .to_string(),
            "{}",
            "invalid_model_rule",
        ),
    ] {
        for (session, proof, body, status, code) in [
            (
                "",
                csrf.as_str(),
                invalid,
                StatusCode::UNAUTHORIZED,
                "admin_unauthorized",
            ),
            (
                &cookie,
                "",
                invalid,
                StatusCode::FORBIDDEN,
                "admin_forbidden",
            ),
            (
                &cookie,
                &csrf,
                invalid,
                StatusCode::BAD_REQUEST,
                invalid_code,
            ),
            (
                &cookie,
                &csrf,
                &valid,
                StatusCode::SERVICE_UNAVAILABLE,
                "admin_unavailable",
            ),
        ] {
            let req = owner_change_request(&app, session, proof, body);
            let state = State(app.clone());
            let path = || axum::extract::Path(id.to_string());
            let response = match command {
                "checkout" => checkout::submit(state.0, req, Direct).await,
                "checkout_options" => checkout::submit(state.0, req, Options).await,
                "refund" => refunds::submit(state.0, id.to_string(), req, Options).await,
                "customer_access" => {
                    customer_access::submit(state.0, id.to_string(), req, Options).await
                }
                "source_removal" => Ok(source_serving::change(state, http::PathId(id), req).await),
                "copy_preview" => source_copy::review(state, req).await,
                "copy_batch" => source_copy::review_batch(state, req).await,
                "service" => service::submit(state.0, req, Options).await,
                "capture_start" => diagnostic_capture::submit(state.0, req, Options).await,
                "capture_stop" => diagnostic_capture::stop(state, path(), req).await,
                "notice" => notices::change(state, path(), req).await,
                "model_order" => catalog::display_order::change(state, RawQuery(None), req).await,
                "model_rule" => catalog::change(state, path(), req).await,
                "tariff_template" => catalog::templates::change(state, http::PathId(id), req).await,
                _ => unreachable!(),
            }
            .into_response();
            assert_eq!(response.status(), status, "{command}: {code}");
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"].as_str(), Some(code), "{command}");
        }
    }
}

#[tokio::test]
async fn web_source_approvals_check_proof_then_feature_then_input_then_installation() {
    let (mut app, cookie, csrf) = closed_owner_fixture().await;
    let id = uuid::Uuid::new_v4();
    let intake = serde_json::json!({
        "operation_id": id, "label": "Fixture", "endpoint": "https://provider.example.test/v1",
        "declared_models": ["fixture-model"], "proxied": false,
        "verifier_digest": "a".repeat(64), "payload_mac": "b".repeat(64),
    })
    .to_string();
    for (enabled, session, proof, valid, status) in [
        (false, "", csrf.as_str(), false, StatusCode::UNAUTHORIZED),
        (false, &cookie, "", false, StatusCode::FORBIDDEN),
        (false, &cookie, &csrf, false, StatusCode::NOT_FOUND),
        (true, &cookie, &csrf, false, StatusCode::BAD_REQUEST),
        (true, &cookie, &csrf, true, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let admin = Arc::get_mut(&mut app).unwrap().auth.as_mut().unwrap();
        admin.source_intake_enabled = enabled;
        let req = owner_change_request(&app, session, proof, if valid { &intake } else { "{}" });
        let response = source_intake::approve(State(app.clone()), req).await;
        assert_eq!(response.status(), status);
    }
}

struct OwnerFixture {
    _cluster: Cluster,
    state: App,
    boot: PgPool,
    server: tokio::task::JoinHandle<()>,
    origin: String,
    tag: hmac::Tag,
    cookie: String,
    csrf: String,
    client: reqwest::Client,
}

impl OwnerFixture {
    fn post(&self, path: &str, body: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/api/hosted/v1/admin/{path}", self.origin))
            .header(header::ORIGIN, &self.state.origin)
            .json(body)
    }

    async fn send(&self, path: &str, body: &Value, status: StatusCode) -> Value {
        let response = self
            .post(path, body)
            .header(header::COOKIE, &self.cookie)
            .header("x-relay-csrf", &self.csrf)
            .send()
            .await
            .unwrap();
        let actual = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(actual, status, "{path}: {body}");
        body
    }
}

impl Drop for OwnerFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn seed_owner_session(boot: &PgPool, tag: &hmac::Tag) {
    sqlx::query(
        "INSERT INTO relay_hosted.admin_sessions
            (verifier,user_id,credential_id,installation_epoch,user_epoch,created_at,last_seen_at,expires_at)
         SELECT $1,user_id,credential_id,installation_epoch,user_epoch,
            now()-interval '2 minutes',now()-interval '1 minute',now()+interval '1 hour'
         FROM relay_hosted.active_owner_credentials",
    )
    .bind(tag.as_ref())
    .execute(boot)
    .await
    .unwrap();
}

async fn owner_fixture(public_pricing: crate::config::PublicPricing) -> OwnerFixture {
    owner_fixture_with_catalogs(public_pricing, None).await
}

async fn owner_fixture_with_catalogs(
    public_pricing: crate::config::PublicPricing,
    catalogs: Option<catalog::reference::Catalogs>,
) -> OwnerFixture {
    owner_at_origin(public_pricing, catalogs, None).await
}

async fn owner_at_origin(
    public_pricing: crate::config::PublicPricing,
    catalogs: Option<catalog::reference::Catalogs>,
    public_origin: Option<&str>,
) -> OwnerFixture {
    let cluster = Cluster::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut cfg = Config::parse(
        &include_str!("../../config.example.toml").replace("1443", &port.to_string()),
    )
    .unwrap();
    let origin = cfg.server.public_origin.clone();
    if let Some(external) = public_origin {
        cfg.server.public_origin = external.to_owned();
    }
    let (boot, mut state, token) = owner_state(&cluster, cfg, public_pricing, catalogs).await;
    let mut app = routes();
    if public_origin.is_some() {
        state.auth.as_mut().unwrap().local_accounts = Some(
            local_accounts::Workspace::authorization_fixture(cluster.temp.path()),
        );
        app = app.merge(local_accounts::routes(&state.origin));
    }
    let admin = state.auth.as_ref().unwrap();
    let tag = admin.session_tag(&token);
    let csrf = hex::encode(admin.csrf_tag(&token).as_ref());
    let state = Arc::new(state);
    let app = app
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            desktop_auth::protect,
        ))
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    OwnerFixture {
        _cluster: cluster,
        state,
        boot,
        server,
        origin,
        tag,
        cookie: format!("{SESSION}={}", hex::encode(token.as_ref())),
        csrf,
        client,
    }
}

pub(super) async fn owner_state(
    cluster: &Cluster,
    cfg: Config,
    public_pricing: crate::config::PublicPricing,
    catalogs: Option<catalog::reference::Catalogs>,
) -> (PgPool, http::StateData, Token) {
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&boot, &cfg.server.public_origin).await.unwrap();
    cluster.create_logins(&boot, &["fixture_runtime"]).await;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
         GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime;
         WITH owner AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id)
         INSERT INTO relay_hosted.admin_assignments(user_id,role) SELECT id,'owner' FROM owner;
         UPDATE relay_hosted.installations SET setup_state='claimed',
            owner_user_id=(SELECT user_id FROM relay_hosted.admin_assignments);
         INSERT INTO relay_hosted.admin_credentials(credential_id,user_id,passkey)
            SELECT '\\x01'::bytea,user_id,'{}' FROM relay_hosted.admin_assignments;",
    )
    .execute(&boot)
    .await
    .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime"),
    ))
    .execute(&boot)
    .await
    .unwrap();
    let mut admin = Admin::new(
        &cfg,
        webauthn(&cfg).unwrap().unwrap(),
        federation::Federation::default(),
        None,
    )
    .unwrap();
    admin.source_catalog_refresh = true;
    admin.model_reference = catalogs.map(Arc::new);
    let token = browser::random().unwrap();
    seed_owner_session(&boot, &admin.session_tag(&token)).await;
    let pool = db::connect(&cfg, &cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    let state = http::StateData {
        pool,
        origin: cfg.server.public_origin,
        display_name: cfg.branding.name,
        logo: None,
        landing_activity: false,
        policies: Default::default(),
        public_pricing,
        capture: None,
        auth: Some(admin),
        customer: None,
    };
    (boot, state, token)
}

fn intake_config(network: &str) -> Config {
    let base = include_str!("../../config.example.toml")
        .replace("http://localhost:1443", "https://relay.example.test")
        .replace(
            "admin_rp_id = \"localhost\"",
            "admin_rp_id = \"relay.example.test\"",
        )
        .replace("# web_api_intake = true", "web_api_intake = true");
    Config::parse(&format!("{base}\n{network}")).unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_approvals_bind_the_enabled_plan_without_granting_vault_access() {
    let cluster = Cluster::new();
    let config = intake_config("[network.auth]\nkimi_code = false");
    let (boot, state, token) = owner_state(&cluster, config, Default::default(), None).await;
    let app = Arc::new(state);
    let cookie = format!("{SESSION}={}", hex::encode(token.as_ref()));
    let csrf = hex::encode(app.auth.as_ref().unwrap().csrf_tag(&token).as_ref());
    let op = Uuid::new_v4();
    let request = |connector: &str, endpoint: &str| {
        let body = serde_json::json!({
            "authorization":"subscription_key","connector":connector,
            "operation_id":op,"label":"Fixture","endpoint":endpoint,
            "declared_models":["model"],"proxied":false,
            "verifier_digest":"a".repeat(64),"payload_mac":"b".repeat(64)
        });
        let req = owner_change_request(&app, &cookie, &csrf, &body.to_string());
        source_intake::approve(State(app.clone()), req)
    };
    let denied = request("kimi_code", "https://api.kimi.ai/coding/v1").await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    for _ in 0..2 {
        let saved = request("minimax_plan", "https://api.minimax.io/v1").await;
        assert_eq!(saved.status(), StatusCode::OK);
    }
    let changed = request("minimax_plan", "https://api.minimax.io/v1/chat/completions").await;
    assert_eq!(changed.status(), StatusCode::CONFLICT);
    let plan: String = sqlx::query_scalar(
        "SELECT plan_connector FROM relay_hosted.web_source_intakes WHERE operation_id=$1 AND committed_at IS NULL",
    )
    .bind(op)
    .fetch_one(&boot)
    .await
    .unwrap();
    assert_eq!(plan, "minimax_plan");
    // A metered key on the same endpoint uses a different authorization.
    let metered = Uuid::new_v4();
    let request = |body: Value| owner_change_request(&app, &cookie, &csrf, &body.to_string());
    let create = request(serde_json::json!({
        "connector":"minimax","operation_id":metered,"label":"Metered",
        "endpoint":"https://api.minimax.io/v1","declared_models":["model"],"proxied":false,
        "verifier_digest":"c".repeat(64),"payload_mac":"d".repeat(64)
    }));
    let response = source_intake::approve(State(app.clone()), create).await;
    assert_eq!(response.status(), StatusCode::OK);
    let pending: Uuid = sqlx::query_scalar(
        "SELECT source_id FROM relay_hosted.web_source_intakes
         WHERE operation_id=$1 AND plan_connector IS NULL AND committed_at IS NULL",
    )
    .bind(metered)
    .fetch_one(&boot)
    .await
    .unwrap();
    let edit = request(serde_json::json!({
        "connector":"minimax","operation_id":Uuid::new_v4(),"label":"Renamed",
        "endpoint":"https://api.minimax.io/v1","route":"keep","expected_revision":"0",
        "verifier_digest":"e".repeat(64),"payload_mac":"f".repeat(64)
    }));
    let path = http::PathId(pending);
    let response = source_intake::approve_edit(State(app.clone()), path, edit).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let vault_access: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('relay_hosted.web_subscription_target(text,uuid,uuid,bytea)','EXECUTE')",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(!vault_access);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn key_catalog_is_available_without_account_supply_on_the_first_api_page_only() {
    let cluster = Cluster::new();
    let cfg = intake_config(
        r#"
        [[network.partner_oauth]]
        application = { provider = "kimi_ai", client_id = "fixture-app", extra_usage_disabled = true }
        pins = { "auth.kimi.ai" = "1.1.1.1" }
        [[network.partner_oauth]]
        application = { provider = "devin", access = "sign_in" }
        pins = { "api.devin.ai" = "1.0.0.1" }
        "#,
    );
    let (boot, state, token) = owner_state(&cluster, cfg, Default::default(), None).await;
    let mut app = Arc::new(state);
    assert!(app.auth.as_ref().unwrap().local_accounts.is_none());
    let cookie = format!("{SESSION}={}", hex::encode(token.as_ref()));
    let headers = HeaderMap::from_iter([(header::COOKIE, cookie.parse().unwrap())]);
    let after = format!("view=api&after={}", Uuid::new_v4());
    let strict = connections::read(State(app.clone()), headers.clone(), RawQuery(None))
        .await
        .unwrap();
    let body = axum::body::to_bytes(strict.into_body(), 32_768)
        .await
        .unwrap();
    let page = &serde_json::from_slice::<Value>(&body).unwrap()["data"];
    assert_eq!(page["partner_authorizations"].as_array().unwrap().len(), 2);
    let methods = page["authorization_methods"].as_array().unwrap();
    assert_eq!(methods.len(), 12);
    for entry in methods {
        if entry["connector"] == "vertex" {
            assert!(entry.get("setup_readiness").is_none());
            continue;
        }
        let expected = match entry["method"]["id"].as_str().unwrap() {
            "moonshot.kimi_ai_device" => "ready",
            "cognition.devin_pkce" => "verification_only",
            _ => "issuer_settings_required",
        };
        assert_eq!(entry["readiness"], expected);
        assert!(entry.get("setup_readiness").is_none());
    }
    sqlx::query("UPDATE relay_hosted.desktop_auth_policy SET strict=false")
        .execute(&boot)
        .await
        .unwrap();
    for (query, enabled, listed, plans) in [
        ("", true, true, false),
        ("", true, true, true),
        ("view=api", true, true, true),
        (&after, true, false, true),
        ("view=proxies", true, false, true),
        ("view=trash", true, false, true),
        ("view=api", false, false, true),
    ] {
        let admin = Arc::get_mut(&mut app).unwrap().auth.as_mut().unwrap();
        admin.source_intake_enabled = enabled;
        admin.subscription_keys = if plans {
            zenith_relay_core::providers::keys::SubscriptionKey::ALL.to_vec()
        } else {
            Vec::new()
        };
        let response = connections::read(
            State(app.clone()),
            headers.clone(),
            RawQuery(Some(query.to_owned())),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 32_768)
            .await
            .unwrap();
        let page = &serde_json::from_slice::<Value>(&body).unwrap()["data"];
        assert!(page["items"].as_array().unwrap().is_empty());
        assert_eq!(page.get("key_connectors").is_some(), listed, "{query}");
        assert_eq!(
            page.get("authorization_methods").is_some(),
            listed,
            "{query}"
        );
        assert_eq!(
            page.get("partner_authorizations").is_some(),
            listed,
            "{query}"
        );
        assert_eq!(
            page.get("subscription_authorizations").is_some(),
            listed && plans,
            "{query}"
        );
        if listed && plans {
            assert_eq!(
                page["subscription_authorizations"]
                    .as_array()
                    .unwrap()
                    .len(),
                9
            );
        }
        if listed {
            assert_metered_catalog(page["key_connectors"].as_array().unwrap());
            let setup = page["authorization_methods"].as_array().unwrap();
            assert_eq!(setup.len(), 12);
            assert!(setup.iter().all(|m| m.get("setup_readiness").is_none()));
            let status = |id: &str| {
                setup.iter().find(|m| m["method"]["id"] == id).unwrap()["readiness"]
                    .as_str()
                    .unwrap()
            };
            assert_eq!(status("moonshot.kimi_ai_device"), "ready");
            assert_eq!(status("cognition.devin_pkce"), "verification_only");
            assert_eq!(status("github.copilot_device"), "issuer_settings_required");
            let partners = page["partner_authorizations"].as_array().unwrap();
            assert_eq!(partners.len(), 2);
            let kimi = &partners[0];
            assert_eq!(kimi["connector"]["partner"], "kimi_ai");
            assert_eq!(kimi["grant_policy"]["route_scope"], "one_approved_endpoint");
            assert_eq!(kimi["grant_policy"]["quota_reader"], "subscription_usage");
            assert_eq!(kimi["routes"].as_array().unwrap().len(), 3);
            assert_eq!(kimi["endpoint"], kimi["routes"][0]["endpoint"]);
            assert_eq!(kimi["routes"][0]["wire_api"], "chat_completions");
            assert!(kimi.get("upstream").is_none());
            let verify = &partners[1];
            assert_eq!(verify["endpoint"], "urn:relay:verify:cognition.devin_pkce");
            assert!(verify.get("routes").is_none() && verify.get("grant_policy").is_none());
            let public = page.to_string();
            for private in ["1.1.1.1", "1.0.0.1", "fixture-app", "127.0.0.1"] {
                assert!(!public.contains(private));
            }
        }
    }
}

#[test]
fn key_catalog_matches_the_metered_routes() {
    let keys = serde_json::json!(crate::outbound::key_connectors());
    assert_metered_catalog(keys.as_array().unwrap());
}

fn assert_metered_catalog(keys: &[Value]) {
    let mut names = std::collections::BTreeSet::new();
    for entry in keys {
        let endpoint = entry["endpoint"].as_str().unwrap();
        assert!(crate::outbound::valid_text_endpoint(endpoint));
        assert_eq!(
            entry["wireApi"],
            serde_json::json!(crate::outbound::text_wire(endpoint))
        );
        names.insert(entry["connector"].as_str().unwrap());
    }
    assert_eq!(
        names,
        [
            "openai",
            "anthropic",
            "gemini",
            "xai",
            "meta",
            "moonshot",
            "minimax",
            "openrouter",
            "huggingface"
        ]
        .into()
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn source_removal_requires_an_active_owner_session_not_recent_proof() {
    let f = owner_fixture(Default::default()).await;
    let source = Uuid::new_v4();
    sqlx::query(
        "WITH frames AS (
            SELECT i.id,convert_to('ZHV1'||repeat(v.marker,32),'UTF8') AS ciphertext
            FROM relay_hosted.installations i CROSS JOIN (VALUES ('a'),('b')) AS v(marker)
         ), recovery AS (
            INSERT INTO relay_hosted.vault_recovery_frames(installation_id,manifest_digest,ciphertext)
            SELECT id,sha256(ciphertext),ciphertext FROM frames
            RETURNING installation_id,manifest_digest,ciphertext
         ), binding AS (
            INSERT INTO relay_hosted.vault_bindings(installation_id,key_version,marker_digest)
            SELECT installation_id,1,manifest_digest FROM recovery
            WHERE ciphertext=convert_to('ZHV1'||repeat('a',32),'UTF8')
            RETURNING installation_id
         )
         INSERT INTO relay_hosted.connection_secret_slots
            (installation_id,connection_id,purpose,revision,generation,manifest_digest)
         SELECT installation_id,$1,'provider',1,gen_random_uuid(),manifest_digest
         FROM recovery JOIN binding USING (installation_id)
         WHERE ciphertext=convert_to('ZHV1'||repeat('b',32),'UTF8')",
    )
    .bind(source)
    .execute(&f.boot)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.admin_sessions SET created_at=now()-interval '6 minutes'")
        .execute(&f.boot)
        .await
        .unwrap();
    let path = format!("connections/{source}/serving");
    let operation = Uuid::new_v4();
    let remove = serde_json::json!({
        "operation_id": operation, "expected_revision": "1", "action": "remove"
    });
    f.send(
        &path,
        &serde_json::json!({"operation_id": Uuid::new_v4(), "expected_revision": "0", "action": "trash"}),
        StatusCode::OK,
    )
    .await;

    assert_eq!(
        f.post(&path, &remove).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.post(&path, &remove)
            .header(header::COOKIE, &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let receipt_path = format!("{path}/receipt");
    f.send(&receipt_path, &remove, StatusCode::CONFLICT).await;
    let receipt = f.send(&path, &remove, StatusCode::OK).await;
    assert_eq!(
        receipt["data"],
        serde_json::json!({"applied": true, "operation_id": operation})
    );
    assert_eq!(
        f.send(&receipt_path, &remove, StatusCode::OK).await["data"],
        receipt["data"]
    );

    sqlx::query("UPDATE relay_hosted.admin_sessions SET expires_at=now()-interval '1 second'")
        .execute(&f.boot)
        .await
        .unwrap();
    f.send(&path, &remove, StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn strict_desktop_proof_is_required_for_direct_owner_http_and_is_single_use() {
    use zenith_relay_hosted_device::authorization::{Challenge, InstallationKey};
    let f = owner_at_origin(Default::default(), None, Some("https://localhost:1443")).await;
    let key = InstallationKey::load(&InstallationKey::generate_record().unwrap()).unwrap();
    let grant = Uuid::new_v4();
    let installation: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
        .fetch_one(&f.boot)
        .await
        .unwrap();
    let change = |action: &'static str| {
        let mut body =
            serde_json::json!({"operation_id":Uuid::new_v4(),"action":action,"grant":grant});
        if action == "register" {
            body["public_key"] = key.public().into();
        }
        let owner = &f;
        async move {
            let options = owner
                .send("desktop-auth/options", &body, StatusCode::OK)
                .await;
            let id = options["data"]["confirmation_id"].as_str().unwrap();
            let path = format!("desktop/confirmations/{id}/verify");
            owner
                .send(&path, &serde_json::json!({}), StatusCode::OK)
                .await;
        }
    };
    let body = serde_json::json!({"operation_id":Uuid::new_v4(),"verifier_digest":"a".repeat(64),"payload_mac":"b".repeat(64)});
    let post = |body: &Value| {
        f.post("proxies/import", body)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .header("x-relay-client", "desktop")
    };
    assert_eq!(
        post(&body).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    change("register").await;
    assert_eq!(
        post(&body).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let approve = async |path: &str, command: &Value| {
        let bytes = serde_json::to_vec(command).unwrap();
        let hash = hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes));
        let issued = f
            .send(
                "desktop-auth/challenge",
                &serde_json::json!({
                    "installation":installation,"grant":grant,"method":"POST",
                    "path":path,"body_sha256":hash
                }),
                StatusCode::OK,
            )
            .await;
        let challenge: Challenge = serde_json::from_value(issued["data"].clone()).unwrap();
        let sig = key
            .approve(&challenge, &f.state.origin, local_accounts::now_ms())
            .unwrap();
        (challenge.id.to_string(), sig)
    };
    let invoke = |input: &Value, (id, signature): &(String, String)| {
        post(input)
            .header("x-relay-challenge", id)
            .header("x-relay-signature", signature)
            .send()
    };
    let stale = approve("admin/proxies/import", &body).await;
    assert_eq!(
        invoke(&serde_json::json!({}), &stale)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        invoke(&body, &stale).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let ticket = approve("admin/proxies/import", &body).await;
    assert_eq!(
        invoke(&body, &ticket).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        invoke(&body, &ticket).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let before_activation = approve("admin/proxies/import", &body).await;
    // Exercise the real account router without navigating to a provider. A
    // fake Embedded header cannot open an attempt or read a single secret.
    let start = serde_json::json!({"connector_id":"openai.excel_bps"});
    for path in [
        "local-accounts/sign-in",
        "local-accounts/00000000-0000-4000-8000-000000000001/notes",
        "connections/intake",
    ] {
        let response = f
            .post(path, &start)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .header("x-relay-client", "desktop")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "trusted_desktop_required"
        );
    }
    // Simulate an installation upgraded with an existing owner, using the
    // same SQL policy and HTTP owner-confirmation path as the real transition.
    sqlx::query("UPDATE relay_hosted.desktop_auth_policy SET strict=false")
        .execute(&f.boot)
        .await
        .unwrap();
    let enable = async |expected: StatusCode| {
        let body = serde_json::json!({
            "action": "enable", "grant": grant, "operation_id": Uuid::new_v4()
        });
        let (id, signature) = approve("admin/desktop-auth/enable/options", &body).await;
        let reply = f
            .post("desktop-auth/enable/options", &body)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .header("x-relay-challenge", id)
            .header("x-relay-signature", signature)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), expected);
        reply.json::<Value>().await.unwrap()
    };
    let denied = enable(StatusCode::CONFLICT).await;
    assert_eq!(denied["error"]["code"], "desktop_sign_in_required");
    let signed = async |path: &str, input: &Value| {
        let (id, signature) = approve(&format!("admin/{path}"), input).await;
        f.post(path, input)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .header("x-relay-challenge", id)
            .header("x-relay-signature", signature)
            .send()
            .await
            .unwrap()
    };
    let invalid = serde_json::json!({"connector_id":"google.fixture","method":"codex"});
    let rejected = signed("local-accounts/sign-in", &invalid).await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let trial = signed("local-accounts/sign-in", &start).await;
    assert_eq!(trial.status(), StatusCode::OK);
    let trial = trial.json::<Value>().await.unwrap();
    let trial_id = trial["data"]["id"].as_str().unwrap();
    let authorization = url::Url::parse(trial["data"]["url"].as_str().unwrap()).unwrap();
    let fields = authorization
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    let mut redirect = url::Url::parse(&fields["redirect_uri"]).unwrap();
    redirect
        .query_pairs_mut()
        .append_pair("state", &fields["state"])
        .append_pair("code", "fixture-code");
    let callback = serde_json::json!({"url": redirect.as_str()});
    let path = format!("local-accounts/sign-in/{trial_id}/callback");
    // An unsigned return cannot finish a trusted attempt even in compatibility mode.
    f.send(&path, &callback, StatusCode::FORBIDDEN).await;
    assert_eq!(
        signed(&path, &callback).await.status(),
        StatusCode::NO_CONTENT
    );
    let saved = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let result = f
                .client
                .get(format!(
                    "{}/api/hosted/v1/admin/local-accounts/sign-in/{trial_id}",
                    f.origin
                ))
                .header(header::COOKIE, &f.cookie)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let status = result["data"]["status"].as_str().unwrap();
            assert!(matches!(status, "callback_received" | "completed"));
            let policy = desktop_auth::access(&f.state, &f.tag)
                .await
                .unwrap()
                .unwrap();
            if status == "completed" && policy["grants"][0]["verified_sign_in"] == true {
                break result["data"]["account_id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(Uuid::parse_str(&saved).is_ok());
    assert_eq!(
        signed(&path, &callback).await.status(),
        StatusCode::BAD_REQUEST
    );
    let legacy = f
        .send("local-accounts/sign-in", &start, StatusCode::OK)
        .await;
    let legacy_id = legacy["data"]["id"].as_str().unwrap();
    let options = enable(StatusCode::OK).await;
    let id = options["data"]["confirmation_id"].as_str().unwrap();
    assert!(
        desktop_auth::Binding(None)
            .lock(&f.state, &f.tag)
            .await
            .is_ok()
    );
    f.send(
        &format!("desktop/confirmations/{id}/verify"),
        &serde_json::json!({}),
        StatusCode::OK,
    )
    .await;
    assert!(
        desktop_auth::Binding(None)
            .lock(&f.state, &f.tag)
            .await
            .is_err()
    );
    f.send(
        &format!("local-accounts/sign-in/{legacy_id}/callback"),
        &serde_json::json!({"url":"https://example.test/fixture"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let listing = f
        .client
        .get(format!("{}/api/hosted/v1/admin/desktop-auth", f.origin))
        .header(header::COOKIE, &f.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(listing.status(), StatusCode::OK);
    let policy = &listing.json::<Value>().await.unwrap()["data"];
    assert_eq!(policy["strict"], true);
    assert_eq!(policy["grants"][0]["id"], grant.to_string());
    assert_eq!(policy["grants"][0]["verified_sign_in"], true);
    assert_eq!(
        invoke(&body, &before_activation).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let pending = approve("admin/proxies/import", &body).await;
    let (attempt, signature) = approve("admin/local-accounts/sign-in", &start).await;
    let response = f
        .post("local-accounts/sign-in", &start)
        .header(header::COOKIE, &f.cookie)
        .header("x-relay-csrf", &f.csrf)
        .header("x-relay-challenge", &attempt)
        .header("x-relay-signature", signature)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let issued = &response.json::<Value>().await.unwrap()["data"];
    assert_eq!(issued["id"], attempt);
    assert_eq!(issued["manual_callback"], false);
    assert_eq!(issued["native_callback"], true);
    let callback_path = format!("local-accounts/sign-in/{attempt}/callback");
    let callback = serde_json::json!({"url":"https://example.test/fixture"});
    let (id, signature) = approve(&format!("admin/{callback_path}"), &callback).await;
    change("revoke").await;
    assert_eq!(
        invoke(&body, &pending).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let response = f
        .post(&callback_path, &callback)
        .header(header::COOKIE, &f.cookie)
        .header("x-relay-csrf", &f.csrf)
        .header("x-relay-challenge", id)
        .header("x-relay-signature", signature)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let status = format!(
        "{}/api/hosted/v1/admin/local-accounts/sign-in/{attempt}",
        f.origin
    );
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            let result = f
                .client
                .get(&status)
                .header(header::COOKIE, &f.cookie)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert!(result["data"]["account_id"].is_null());
            if result["data"]["status"] == "canceled" {
                break;
            }
            assert_eq!(result["data"]["status"], "pending");
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_invite_confirmation_applies_the_stored_command_once() {
    let f = owner_fixture(Default::default()).await;
    let operation = Uuid::new_v4();
    let invite = serde_json::json!({
        "operation_id": operation, "device_id": operation, "expected_revision": "0",
        "action": "invite", "label": "Fixture device"
    });
    let unconfirmed = f.send("devices", &invite, StatusCode::FORBIDDEN).await;
    assert_eq!(unconfirmed["error"]["code"], "owner_confirmation_required");
    let options = f.send("devices/options", &invite, StatusCode::OK).await;
    assert_eq!(options["data"]["method"], "recent_verification");
    let id = options["data"]["confirmation_id"].as_str().unwrap();
    let path = format!("desktop/confirmations/{id}/verify");
    let proof = serde_json::json!({});
    for family in [
        "payments/confirmations",
        "customers/confirmations",
        "operations/service/transitions",
        "operations/diagnostic-sessions",
        "identity-links",
    ] {
        let other_action = f
            .send(
                &format!("{family}/{id}/verify"),
                &proof,
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(other_action["error"]["code"], "owner_confirmation_expired");
    }

    let other = browser::random().unwrap();
    let admin = f.state.auth.as_ref().unwrap();
    seed_owner_session(&f.boot, &admin.session_tag(&other)).await;
    let other_csrf = admin.csrf_tag(&other);
    let foreign = f
        .post(&path, &proof)
        .header(header::COOKIE, format!("{SESSION}={}", hex::encode(*other)))
        .header("x-relay-csrf", hex::encode(other_csrf.as_ref()))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::CONFLICT);
    let rejected = foreign.json::<Value>().await.unwrap();
    assert_eq!(rejected["error"]["code"], "owner_confirmation_expired");

    f.send(&path, &invite, StatusCode::BAD_REQUEST).await;
    let receipt = f.send(&path, &proof, StatusCode::OK).await;
    assert_eq!(
        receipt["data"],
        serde_json::json!({"applied": true, "operation_id": operation})
    );
    f.send(&path, &proof, StatusCode::CONFLICT).await;
    for endpoint in ["devices", "devices/options"] {
        let retried = f.send(endpoint, &invite, StatusCode::OK).await;
        assert_eq!(retried["data"], receipt["data"]);
    }
    let record: (String, String, bool, bool) = sqlx::query_as(
        "SELECT d.label,a.method,a.consumed_at IS NOT NULL,a.session_tag IS NULL
         FROM relay_hosted.management_devices d
         JOIN relay_hosted.device_changes c ON c.device_id=d.id
         JOIN relay_hosted.owner_action_approvals a ON a.id=c.approval_id
         WHERE c.operation=$1 AND a.operation_id=$1 AND a.purpose='desktop_device'",
    )
    .bind(operation)
    .fetch_one(&f.boot)
    .await
    .unwrap();
    assert_eq!(
        record,
        ("Fixture device".into(), "recent_sign_in".into(), true, true)
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_projections_preserve_session_schema_and_restore_checks() {
    let f = owner_fixture(Default::default()).await;
    let OwnerFixture {
        boot,
        state,
        origin,
        tag,
        cookie,
        csrf,
        client,
        ..
    } = &f;
    let get = |path: &str, cookie: Option<&str>| {
        let request = client.get(format!("{origin}/api/hosted/v1/admin/{path}"));
        match cookie {
            Some(cookie) => request.header(header::COOKIE, cookie),
            None => request,
        }
    };
    let invalid = format!("{SESSION}={}", hex::encode([0_u8; 32]));
    let id = uuid::Uuid::new_v4();
    let source_limit = format!("connections/{id}/purchase-limit");
    let source_model = format!("pools/members/{id}/models");
    let source_generation = format!("connections/{id}/generation");
    let web_check = format!("connections/{id}/checks");
    let missing = StatusCode::NOT_FOUND;
    let ok = StatusCode::OK;
    let paths = [
        ("overview", ok),
        ("devices", ok),
        ("passkeys", ok),
        ("totp", ok),
        ("identity-links", ok),
        ("notifications", ok),
        ("inbox", ok),
        ("overview/economics?month=2025-02", ok),
        (&format!("overview/economics/impact/{id}"), missing),
        ("payment-methods", ok),
        ("pools/model-rules", ok),
        ("pools/model-reference?model=fixture&scope=api", ok),
        (
            &format!("pools/model-reference?model=fixture&scope=api&source_id={id}"),
            ok,
        ),
        ("pools/activity", ok),
        ("pools/model-publications", ok),
        ("pools/model-display-order", ok),
        ("pools/rotation", missing),
        ("overview/usage?hours=168&model=fixture-model", ok),
        ("connections?view=trash", ok),
        (&format!("connections/{id}/catalog"), missing),
        ("payments", ok),
        ("referrals", ok),
        ("operations/service", ok),
        ("operations/readiness", ok),
        ("operations/status", ok),
        ("operations/events", ok),
        ("operations/diagnostic-sessions", ok),
        ("usage/requests?hours=168", ok),
        ("usage/errors?hours=168", ok),
        (&format!("connections/intake/{id}"), ok),
        (&source_limit, missing),
        (&source_model, missing),
        (&source_generation, missing),
        (&format!("customers/{id}"), missing),
        (&format!("operations/diagnostic-sessions/{id}"), missing),
        (&format!("usage/requests/{id}"), missing),
        (&format!("desktop/pool/{id}"), missing),
        (&format!("models/{id}/tariff-templates"), missing),
        (&format!("models/{id}/supply"), missing),
    ];
    let last_seen = || {
        sqlx::query_scalar::<_, String>(
            "SELECT last_seen_at::text FROM relay_hosted.admin_sessions WHERE verifier=$1",
        )
        .bind(tag.as_ref())
        .fetch_one(boot)
    };
    let headers = |cookie: &str| HeaderMap::from_iter([(header::COOKIE, cookie.parse().unwrap())]);
    let before_reads = last_seen().await.unwrap();
    assert!(owner_session_active(state, &headers(cookie)).await);
    assert!(!owner_session_active(state, &headers(&invalid)).await);
    assert_eq!(last_seen().await.unwrap(), before_reads);
    assert_eq!(
        get(&web_check, Some(cookie)).send().await.unwrap().status(),
        missing
    );
    assert_eq!(
        client
            .post(format!("{origin}/api/hosted/v1/admin/{web_check}"))
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, cookie)
            .header("x-relay-csrf", csrf)
            .send()
            .await
            .unwrap()
            .status(),
        missing
    );

    for (path, expected) in paths {
        let response = get(path, Some(cookie)).send().await.unwrap();
        assert_eq!(response.status(), expected, "{path}");
        if expected == ok {
            let data = &response.json::<Value>().await.unwrap()["data"];
            assert!(data.is_object(), "{path}");
            match path {
                "overview" => {
                    assert_eq!(data["service_mode"], "setup");
                    assert_eq!(data["csrf_token"], csrf.as_str());
                    assert_eq!(data["source_catalog_refresh"], true);
                }
                "totp" => assert_eq!(
                    *data,
                    serde_json::json!({"enabled": false, "available": false})
                ),
                "identity-links" => assert_eq!(data["methods"], serde_json::json!([])),
                "referrals" => assert_eq!(data["payouts"], serde_json::json!([])),
                "inbox" => assert_eq!(data["items"], serde_json::json!([])),
                "overview/economics?month=2025-02" => {
                    assert_eq!(data["accounted_margin"], "0");
                    assert_eq!(data["expenses"], serde_json::json!([]));
                }
                "payment-methods" => {
                    assert_eq!(data["editable"], true);
                    assert_eq!(data["revision"], "1");
                    assert_eq!(data["published_open_limit"], 3);
                    assert_eq!(data["draft"]["methods"], serde_json::json!([]));
                    assert!(data["eligible_count"].is_null());
                }
                "operations/service" | "operations/readiness" => {
                    assert_eq!(data["mode"], "setup");
                    assert_eq!(data["revision"], "1");
                    assert_eq!(data["identity_configured"], false);
                    if path == "operations/readiness" {
                        assert_eq!(data["checks"][2]["reason_code"], "identity_missing");
                    }
                }
                "payments" => {
                    assert_eq!(data["items"], serde_json::json!([]));
                    assert!(data["next_before"].is_null());
                }
                "operations/diagnostic-sessions" => assert!(data.get("config").is_some()),
                "usage/requests?hours=168" => assert_eq!(data["errors"], false),
                "usage/errors?hours=168" => assert_eq!(data["errors"], true),
                _ => {}
            }
        }
        let response = get(path, Some(&invalid)).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    sqlx::query(
        "INSERT INTO relay_hosted.owner_totp_factors
         (owner_id,id,sealed_seed,last_step,window_started_at,window_attempts)
         SELECT user_id,gen_random_uuid(),'\\x5a485631'::bytea || decode(repeat('00',48),'hex'),0,now(),0
         FROM relay_hosted.admin_assignments",
    )
    .execute(boot)
    .await
    .unwrap();
    let factor = get("totp", Some(cookie)).send().await.unwrap();
    assert_eq!(factor.status(), ok);
    assert_eq!(
        factor.json::<Value>().await.unwrap()["data"],
        serde_json::json!({"enabled": true, "available": false})
    );

    assert_eq!(last_seen().await.unwrap(), before_reads);

    let post = |path: &str, body: &str| {
        client
            .post(format!("{origin}/api/hosted/v1/admin/{path}"))
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_owned())
    };
    for (path, invalid_code) in [
        ("pools/rotation", "invalid_pool_rotation"),
        (source_model.as_str(), "invalid_member_models"),
        (source_limit.as_str(), "invalid_purchase_limit"),
    ] {
        let request = post(path, "{");
        assert_eq!(
            request.try_clone().unwrap().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
        let request = request.header(header::COOKIE, cookie);
        assert_eq!(
            request.try_clone().unwrap().send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
        let response = request.header("x-relay-csrf", csrf).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            invalid_code
        );
    }
    let change = serde_json::json!({
        "operation_id": uuid::Uuid::new_v4(),
        "scope_id": uuid::Uuid::new_v4(),
        "expected_revision": "0".repeat(64),
        "mode": "automatic",
        "member_order": [],
    });
    let response = post("pools/rotation", &change.to_string())
        .header(header::COOKIE, cookie)
        .header("x-relay-csrf", csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "pool_rotation_changed"
    );

    for edit in [
        "UPDATE relay_hosted.service_control SET mode='maintenance', restore_operation=gen_random_uuid()",
        "UPDATE relay_hosted.service_control SET mode='setup', restore_operation=NULL;
         UPDATE relay_hosted._sqlx_migrations SET checksum='\\x00'::bytea WHERE version=1;",
    ] {
        sqlx::raw_sql(edit).execute(boot).await.unwrap();
        for (path, _) in paths {
            let response = get(path, Some(cookie)).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
        let renew = client
            .post(format!("{origin}/api/hosted/v1/auth/admin/activity"))
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, cookie)
            .header("x-relay-csrf", csrf)
            .send()
            .await
            .unwrap();
        assert_eq!(renew.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(last_seen().await.unwrap(), before_reads);
    }
    for (path, code) in [
        ("overview/usage?hours=12", "invalid_filter"),
        ("connections?view=unknown", "invalid_cursor"),
        ("payments?unused=1", "invalid_refund"),
        ("operations/events?before=0", "invalid_filter"),
        ("operations/diagnostic-sessions?unused=1", "invalid_capture"),
        ("usage/requests?unused=1", "invalid_filter"),
        ("usage/errors?issues=true", "invalid_filter"),
        ("usage/export?before=bad", "invalid_filter"),
        ("overview/economics?month=2025-13", "invalid_economics"),
        (&format!("{source_model}?unused=1"), "invalid_member_models"),
        ("pools/activity?unused=1", "invalid_filter"),
        ("pools/rotation?unused=1", "invalid_pool_rotation"),
        ("pools/model-display-order?unused=1", "invalid_model_order"),
        (
            "pools/model-publications?unused=1",
            "invalid_model_publication",
        ),
    ] {
        let response = get(path, Some(cookie)).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            code
        );
        assert_eq!(
            get(path, None).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_activity_renews_only_the_idle_window() {
    let f = owner_fixture(Default::default()).await;
    let url = format!("{}/api/hosted/v1/auth/admin/activity", f.origin);
    let post = || f.client.post(&url);
    let authenticated = || {
        post()
            .header(header::ORIGIN, &f.origin)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
    };
    let snapshot = || {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT last_seen_at::text,expires_at::text,
                relay_hosted.owner_recent_proof_until(s,NULL,now())::text
             FROM relay_hosted.admin_sessions s WHERE verifier=$1",
        )
        .bind(f.tag.as_ref())
        .fetch_one(&f.boot)
    };
    let set_age = |idle_seconds: i32, remaining_seconds: i32| {
        sqlx::query(
            "UPDATE relay_hosted.admin_sessions SET created_at=now()-interval '7 hours',
                last_seen_at=now()-$2::integer*interval '1 second',
                expires_at=now()+$3::integer*interval '1 second'
             WHERE verifier=$1",
        )
        .bind(f.tag.as_ref())
        .bind(idle_seconds)
        .bind(remaining_seconds)
        .execute(&f.boot)
    };
    set_age(19 * 60, 3600).await.unwrap();
    let before = snapshot().await.unwrap();

    for (request, status) in [
        (post(), StatusCode::UNAUTHORIZED),
        (
            post()
                .header(header::COOKIE, &f.cookie)
                .header(header::ORIGIN, &f.origin),
            StatusCode::FORBIDDEN,
        ),
        (
            post()
                .header(header::COOKIE, &f.cookie)
                .header("x-relay-csrf", &f.csrf)
                .header(header::ORIGIN, "https://other.invalid"),
            StatusCode::FORBIDDEN,
        ),
        (f.client.get(&url), StatusCode::METHOD_NOT_ALLOWED),
    ] {
        assert_eq!(request.send().await.unwrap().status(), status);
    }
    assert_eq!(snapshot().await.unwrap(), before);

    let response = authenticated().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let body = response.json::<Value>().await.unwrap();
    let window = &body["data"]["session_window"];
    assert!((1_140_000..=1_200_000).contains(&window["idle_remaining_ms"].as_u64().unwrap()));
    assert!((3_540_000..=3_600_000).contains(&window["absolute_remaining_ms"].as_u64().unwrap()));
    let after = snapshot().await.unwrap();
    assert_ne!(after.0, before.0);
    assert_eq!((&after.1, &after.2), (&before.1, &before.2));
    assert_eq!(
        authenticated().send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(snapshot().await.unwrap(), after);

    for (idle_seconds, remaining_seconds) in [(20 * 60, 3600), (19 * 60, -1)] {
        set_age(idle_seconds, remaining_seconds).await.unwrap();
        let expired = snapshot().await.unwrap();
        assert_eq!(
            authenticated().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(snapshot().await.unwrap(), expired);
    }
}

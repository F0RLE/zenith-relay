use super::*;
use crate::test_cluster::Cluster;
use axum::extract::{Path, RawQuery};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

mod price_drafts;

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
                "source",
                confirmation::verify_mutation::<source_serving::Change>(state(), id(), req()).await,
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
    let source_pause = serde_json::json!({
        "operation_id": id, "expected_revision": "1", "action": "pause",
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
            &source_pause,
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
                "source_removal" => {
                    Ok(source_serving::options(state, axum::extract::Path(id), req).await)
                }
                "copy_preview" => source_copy::review(state, req).await,
                "copy_batch" => source_copy::review_batch(state, req).await,
                "service" => service::submit(state.0, req, Options).await,
                "capture_start" => diagnostic_capture::submit(state.0, req, Options).await,
                "capture_stop" => diagnostic_capture::stop(state, path(), req).await,
                "notice" => notices::change(state, path(), req).await,
                "model_order" => catalog::display_order::change(state, RawQuery(None), req).await,
                "model_rule" => catalog::change(state, path(), req).await,
                "tariff_template" => catalog::templates::change(state, Path(id), req).await,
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
    let model_check = serde_json::json!({
        "operation_id": id, "expected_revision": "1",
        "inputs": {"model": "fixture-model", "max_input_bytes": 4096, "max_output_tokens": 32,
                   "tokens_per_byte": 1, "overhead_tokens": 0},
    })
    .to_string();
    for (is_intake, body) in [(true, intake.as_str()), (false, model_check.as_str())] {
        for (enabled, session, proof, valid, status) in [
            (false, "", csrf.as_str(), false, StatusCode::UNAUTHORIZED),
            (false, &cookie, "", false, StatusCode::FORBIDDEN),
            (false, &cookie, &csrf, false, StatusCode::NOT_FOUND),
            (true, &cookie, &csrf, false, StatusCode::BAD_REQUEST),
            (true, &cookie, &csrf, true, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let admin = Arc::get_mut(&mut app).unwrap().auth.as_mut().unwrap();
            admin.source_intake_enabled = if is_intake { enabled } else { !enabled };
            admin.web_model_checks = !admin.source_intake_enabled;
            let req = owner_change_request(&app, session, proof, if valid { body } else { "{}" });
            let state = State(app.clone());
            let response = if is_intake {
                source_intake::approve(state, req).await
            } else {
                source_model_check::approve(state, axum::extract::Path(id), req).await
            };
            assert_eq!(response.status(), status, "source intake: {is_intake}");
        }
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
            .header(header::ORIGIN, &self.origin)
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
    let cluster = Cluster::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let cfg = Config::parse(
        &include_str!("../../config.example.toml").replace("1443", &port.to_string()),
    )
    .unwrap();
    let origin = cfg.server.public_origin.clone();
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&boot, &origin).await.unwrap();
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
    admin.web_model_checks = true;
    let token = browser::random().unwrap();
    let tag = admin.session_tag(&token);
    let csrf = hex::encode(admin.csrf_tag(&token).as_ref());
    seed_owner_session(&boot, &tag).await;
    let pool = db::connect(&cfg, &cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    let state = Arc::new(http::StateData {
        pool,
        origin: origin.clone(),
        display_name: cfg.branding.name,
        logo: None,
        landing_activity: false,
        policies: Default::default(),
        public_pricing,
        capture: None,
        auth: Some(admin),
        customer: None,
    });
    let app = routes().with_state(state.clone());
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
        "supply/confirmations",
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
    let get = |path, cookie: Option<&str>| {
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
        ("payment-methods", ok),
        ("pools/model-rules", ok),
        ("pools/activity", ok),
        ("pools/model-publications", ok),
        ("pools/model-display-order", ok),
        ("pools/rotation", missing),
        ("overview/usage?hours=168&model=fixture-model", ok),
        ("connections?view=trash", ok),
        ("payments", ok),
        ("referrals", ok),
        ("operations/service", ok),
        ("operations/readiness", ok),
        ("operations/status", ok),
        ("operations/events", ok),
        ("operations/diagnostic-sessions", ok),
        ("usage/requests?hours=168", ok),
        ("usage/errors?hours=168", ok),
        (&web_check, ok),
        (&format!("connections/intake/{id}"), ok),
        (&source_limit, missing),
        (&source_model, missing),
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
                }
                "totp" => assert_eq!(
                    *data,
                    serde_json::json!({"enabled": false, "available": false})
                ),
                "identity-links" => assert_eq!(data["methods"], serde_json::json!([])),
                "referrals" => assert_eq!(data["payouts"], serde_json::json!([])),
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
        (&format!("{source_model}?unused=1"), "invalid_member_models"),
        (&format!("{web_check}?unused=1"), "invalid_model_check"),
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

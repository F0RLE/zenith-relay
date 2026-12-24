use super::*;
use axum::http::StatusCode;
use device_intake::{intake, saved_route, send_once};
use serde_json::{Value, json};
use zenith_relay_core::WireApi;

fn enabled(plan: SubscriptionKey) -> Network {
    let mut network: Network = serde_json::from_value(json!({
        "auth":{(plan.name()):true}, "subscription_extra_usage_disabled":[plan],
    }))
    .unwrap();
    network.configure_auth().unwrap();
    network
}

pub(super) fn frame(plan: SubscriptionKey, token: &str) -> Vec<u8> {
    [
        WebUpload::SUBSCRIPTION,
        plan.name().as_bytes(),
        b"\n",
        token.as_bytes(),
    ]
    .concat()
}

pub(super) async fn permit(
    db: &PgPool,
    endpoint: &str,
    plan: SubscriptionKey,
    body: &[u8],
    edit: Option<Uuid>,
) -> Uuid {
    let op = Uuid::new_v4();
    let verifier = [49; 32];
    let digest = digest::digest(&digest::SHA256, &verifier);
    let mac = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &verifier), body);
    let result: String = sqlx::query_scalar(
        "SELECT relay_hosted.approve_subscription_key(
            $1,$2,$3,'fixture',$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(ORIGIN)
    .bind(SESSION.as_slice())
    .bind(op)
    .bind(endpoint)
    .bind(if edit.is_some() {
        vec![]
    } else {
        vec!["model"]
    })
    .bind(digest.as_ref())
    .bind(mac.as_ref())
    .bind(plan.name())
    .bind(edit)
    .bind(edit.map(|_| 0_i64))
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(result, "approved");
    op
}

async fn check_owner_view(
    db: &PgPool,
    id: Uuid,
    plan: SubscriptionKey,
    endpoint: &str,
    token: &str,
) {
    let config: Value =
        sqlx::query_scalar("SELECT relay_hosted.owner_source_configuration($1,$2,$3)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(config["authorization"], "subscription_key");
    assert_eq!(config["connector"], plan.name());
    assert!(!config.to_string().contains(token));
    let generation: Value = sqlx::query_scalar(
        "SELECT relay_hosted.source_generation_view(installation_id,id)
         FROM relay_hosted.included_expense_accounts WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap();
    let wire = crate::outbound::text_wire(endpoint);
    assert_eq!(generation["items"][0]["wires"], json!([wire.as_str()]));
}

async fn check_transport(
    reader: &Vault,
    id: Uuid,
    endpoint: &str,
    plan: SubscriptionKey,
    token: &str,
) {
    let (mut source, mut transport) = saved_route(reader, id, endpoint, true, "model").await;
    assert_eq!(transport.plan, Some(plan));
    let wire = source.wire_api;
    let mut steps = native::metered(endpoint, wire);
    let (path, counter) = match plan {
        SubscriptionKey::KimiCode => (
            "GET /coding/v1/usages",
            json!({"usage":{"limit":100,"remaining":35}}),
        ),
        SubscriptionKey::MinimaxPlan => {
            steps[0].4 = br#"{"data":[{"id":"model"},{"id":"MiniMax-M4-Highspeed"}]}"#.to_vec();
            (
                "GET /backend/account/token_plan/remains_percent",
                json!({"base_resp":{"status_code":0},"model_remains":[{
                    "model_name":"general","current_interval_status":1,"current_interval_used_percent":25,
                    "current_interval_total_percent":100,"end_time":unix_time_ms()+60000,
                    "current_weekly_status":1,"current_weekly_used_percent":65,
                    "current_weekly_total_percent":100,"weekly_end_time":unix_time_ms()+120000
                }]}),
            )
        }
    };
    let host = steps[0].0.clone();
    let response = counter.to_string().into_bytes();
    steps.insert(1, (host, path.into(), 200, "application/json", response));
    let (http, peer) = oauth_peer::serve_bytes(steps, "").await;
    transport.client = http;
    source.models = transport.catalog(&source).await.unwrap().models;
    assert_eq!(source.models, ["model"]);
    let stats = transport.balance(&source).await.unwrap();
    assert!(stats.balance_micro_usd.is_none());
    if plan == SubscriptionKey::MinimaxPlan {
        assert_eq!(stats.quota_windows[0].remaining, 3500);
        assert_eq!(stats.quota_windows[1].model.as_deref(), Some("model"));
        assert_eq!(stats.quota_windows[1].remaining, 7500);
    } else {
        assert_eq!(stats.quota_windows[0].remaining, 35);
    }
    send_once(source, &transport, "model").await;
    for (index, call) in peer.await.unwrap().into_iter().enumerate() {
        let header = if wire == WireApi::Messages && index != 1 {
            format!("x-api-key: {token}")
        } else {
            format!("authorization: Bearer {token}")
        };
        let authenticated = call
            .headers
            .lines()
            .any(|h| h.eq_ignore_ascii_case(&header));
        assert!(authenticated, "{endpoint} {index}");
        assert!(!call.headers.contains("x-msh-device-id"));
        assert!(!String::from_utf8_lossy(&call.body).contains(token));
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn plan_routes_survive_restart_without_becoming_device_or_metered_credentials() {
    let (cluster, db, base) = fixture().await;
    for plan in SubscriptionKey::ALL {
        let mut excluded: Network = serde_json::from_value(json!({
            "auth":{(plan.name()):false}
        }))
        .unwrap();
        excluded.configure_auth().unwrap();
        let disabled = base.clone().with_source_authorization(&excluded).unwrap();
        assert!(!excluded.subscription_keys().contains(&plan));
        let off = crate::transfers::router(ORIGIN, disabled).await.unwrap();
        let network = enabled(plan);
        let vault = base.clone().with_source_authorization(&network).unwrap();
        let worker = crate::transfers::router(ORIGIN, vault.clone())
            .await
            .unwrap();
        let token = match plan {
            SubscriptionKey::KimiCode => "sk-kimi-fixture-private",
            SubscriptionKey::MinimaxPlan => "sk-cp-fixture-private",
        };
        assert!(!crate::outbound::valid_metered_key(token.as_bytes()));
        let body = frame(plan, token);
        let routes = crate::outbound::subscription_routes(&[plan]);
        for route in &routes {
            let endpoint = route.endpoint.as_str();
            let op = permit(&db, endpoint, plan, &body, None).await;
            intake(&off, op, &body, "", StatusCode::CONFLICT).await;
            intake(&worker, op, &body, "changed", StatusCode::CONFLICT).await;
            let saved = intake(&worker, op, &body, "", StatusCode::OK).await;
            let id: Uuid = serde_json::from_value(saved["source_id"].clone()).unwrap();
            intake(&worker, op, &body, "", StatusCode::CONFLICT).await;
            let other = permit(&db, endpoint, plan, &body, None).await;
            let extra = intake(&worker, other, &body, "", StatusCode::OK).await;
            let extra: Uuid = serde_json::from_value(extra["source_id"].clone()).unwrap();
            assert_ne!(id, extra);
            vault.revoke(extra, Purpose::Provider, 1).await.unwrap();
            check_owner_view(&db, id, plan, endpoint, token).await;
            let reader = Vault::open(
                &vault.pool,
                ORIGIN,
                &cluster.temp.path().join("vault"),
                &cluster.temp.path().join("key"),
            )
            .await
            .unwrap();
            let stored = reader.read_source(id, endpoint, 1, None).await.unwrap();
            let raw = &stored.provider;
            let disabled = reader.source_bearer(id, endpoint, 1, raw, false).await;
            assert!(disabled.is_err());
            let reader = reader.with_source_authorization(&network).unwrap();
            assert!(reader.plan_enabled(plan, endpoint));
            assert!(!reader.source_grant_enabled(endpoint));
            let proxied = reader.source_bearer(id, endpoint, 1, raw, true).await;
            assert!(proxied.is_err());
            let swapped = reader.source_bearer(Uuid::new_v4(), endpoint, 1, raw, false);
            assert!(swapped.await.is_err());
            for alternate in routes.iter().filter(|r| r.endpoint != endpoint) {
                let url = &alternate.endpoint;
                assert!(reader.read_source(id, url, 1, None).await.is_err());
                assert!(reader.source_bearer(id, url, 1, raw, false).await.is_err());
            }
            check_transport(&reader, id, endpoint, plan, token).await;
            let replacement = frame(plan, &format!("{token}-next"));
            let edit = permit(&db, endpoint, plan, &replacement, Some(id)).await;
            let saved = intake(&worker, edit, &replacement, "", StatusCode::OK).await;
            assert_eq!(saved["source_id"], json!(id));
            assert!(reader.read_source(id, endpoint, 1, None).await.is_err());
            let updated = reader.read_source(id, endpoint, 2, None).await.unwrap();
            let next = reader.source_bearer(id, endpoint, 2, &updated.provider, false);
            let (key, kind) = next.await.unwrap();
            assert_eq!(kind, Some(plan));
            assert!(key.ends_with("-next"));
            reader.revoke(id, Purpose::Provider, 2).await.unwrap();
            assert!(reader.read_source(id, endpoint, 2, None).await.is_err());
        }
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn explicit_approval_and_matching_key_are_both_required_on_a_shared_api_host() {
    let (_cluster, db, vault) = fixture().await;
    let plan = SubscriptionKey::MinimaxPlan;
    let vault = vault.with_source_authorization(&enabled(plan)).unwrap();
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let endpoint = "https://api.minimax.io/v1";
    let body = frame(plan, "sk-cp-fixture-private");
    let (op, _) = authorize(&db, endpoint, &body, None).await;
    intake(&worker, op, &body, "", StatusCode::CONFLICT).await;
    for invalid in [
        frame(plan, "sk-cp-"),
        frame(plan, "fixture-paid"),
        frame(plan, "sk-kimi-fixture-private"),
        frame(SubscriptionKey::KimiCode, "sk-kimi-fixture-private"),
        frame(plan, "sk-cp-fixture-private\nproxy"),
        b"fixture-paid\n".to_vec(),
    ] {
        let op = permit(&db, endpoint, plan, &invalid, None).await;
        let upload = WebUpload::new(Zeroizing::new([49; 32]), invalid.into());
        assert!(vault.commit_web_source(ORIGIN, op, &upload).await.is_err());
        let rejected = vault.commit_subscription_key(ORIGIN, op, &upload).await;
        assert!(rejected.is_err());
    }
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.source_grant_capacity")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(saved, 0);
}

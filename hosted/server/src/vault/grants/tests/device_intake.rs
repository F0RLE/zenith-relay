//! Exercise the transfer API with the real device pollers and encrypted vault.
//! The issuer and inference connections terminate at private TLS peers.
use super::*;
use crate::{inference::SourceBinding, outbound::OutboundPolicy};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Notify;
use tower::ServiceExt;

fn device_id(req: &oauth_peer::Request) -> &str {
    req.headers
        .lines()
        .find_map(|line| line.strip_prefix("x-msh-device-id: "))
        .unwrap()
}

/// Only substitute the upstream connection after checking the approval and
/// opening the saved slot. Both browser and device grants use this send path.
pub(super) async fn use_saved_grant(
    vault: &Vault,
    id: Uuid,
    endpoint: &str,
    token: &str,
    device: Option<&str>,
) {
    let provider = Provider::for_endpoint(endpoint);
    let issued_key = endpoint == zenith_relay_core::providers::openrouter::API_ROOT;
    let model = if endpoint == VERTEX {
        "gemini-model"
    } else {
        "model"
    };
    let (source, mut transport) = saved_route(vault, id, endpoint, !issued_key, model).await;
    let wire = source.wire_api;
    let mut steps = match provider {
        Some(provider) => native::script(provider, wire),
        None => native::direct(endpoint, wire, model),
    };
    if provider == Some(Provider::Copilot) {
        for step in &mut steps {
            step.0 = endpoint
                .strip_prefix("https://")
                .unwrap()
                .split('/')
                .next()
                .unwrap()
                .into();
        }
    }
    let (http, peer) = oauth_peer::serve_bytes(steps, "").await;
    if provider == Some(Provider::GrokBuild) {
        assert!(transport.catalog_client.is_some());
        transport.catalog_client = Some(http.clone());
    }
    transport.client = http;
    let catalog = transport.catalog(&source).await.unwrap();
    assert_eq!(catalog.models, [model]);
    if provider == Some(Provider::Copilot) {
        assert_eq!(catalog.capabilities.len(), 1);
        let row = &catalog.capabilities[0];
        assert_eq!(row.model_id, model);
        assert_eq!(row.upstream_wire_api, wire);
        assert_eq!(row.status, zenith_relay_core::CapabilityStatus::Declared);
        assert_eq!(catalog.protocol_bindings[0].model_ids, [model]);
    }
    if provider == Some(Provider::Antigravity) {
        assert_eq!(catalog.capabilities.len(), 1);
        let observation = &catalog.capabilities[0];
        assert_eq!(observation.model_id, "model");
        assert_eq!(observation.token_limits.input, Some(32768));
        assert_eq!(observation.token_limits.output, Some(2048));
        assert_eq!(
            observation.status,
            zenith_relay_core::CapabilityStatus::Unknown
        );
    }
    if device.is_some() {
        assert_eq!(catalog.capabilities.len(), 1);
        let observation = &catalog.capabilities[0];
        assert_eq!(
            observation.status,
            zenith_relay_core::CapabilityStatus::Unknown
        );
        assert_eq!(observation.upstream_wire_api, wire);
        assert_eq!(observation.token_limits.context, Some(65536));
        assert_eq!(observation.reasoning_efforts, ["low", "high"]);
        let balance = transport.balance(&source).await.unwrap();
        let window = &balance.quota_windows[0];
        if provider == Some(Provider::KimiAi) {
            assert_eq!(
                window.unit,
                zenith_relay_core::quota::ProviderQuotaUnit::BasisPoints
            );
            assert_eq!(window.remaining, 5300);
        } else {
            assert_eq!(window.remaining, 53);
        }
        assert!(balance.balance_micro_usd.is_none());
    } else if matches!(
        provider,
        Some(Provider::Antigravity | Provider::GoogleUltra)
    ) {
        let balance = transport.balance(&source).await.unwrap();
        assert_eq!(balance.quota_windows.len(), 1);
        let window = &balance.quota_windows[0];
        assert_eq!(window.remaining, 4600);
        assert_eq!(
            window.model.as_deref(),
            (provider == Some(Provider::Antigravity)).then_some("model")
        );
        assert!(balance.balance_micro_usd.is_none());
    } else if provider == Some(Provider::Devin) {
        let stats = transport.balance(&source).await.unwrap();
        assert_eq!(stats.quota_windows.len(), 2);
        assert_eq!(stats.quota_windows[0].remaining, 4600);
        assert_eq!(stats.quota_windows[1].remaining, 0);
        assert!(!stats.quota_windows[1].attribution.confirmed_exhaustion);
        assert!(stats.balance_micro_usd.is_none());
        assert_eq!(json!(stats)["subscriptionPlan"], json!({"tier":"pro"}));
        assert!(!json!(stats).to_string().contains("fixture-private"));
    } else if issued_key {
        let balance = transport.balance(&source).await.unwrap();
        assert_eq!(balance.balance_micro_usd, Some(3_000_000));
        assert!(balance.quota_windows.is_empty());
    } else if provider.is_none() {
        assert!(transport.balance(&source).await.is_none());
    }
    send_once(source, &transport, model).await;
    for call in peer.await.unwrap() {
        if let Some(device) = device {
            assert_eq!(device_id(&call), device);
        } else if provider == Some(Provider::Claude) {
            assert!(!call.headers.to_ascii_lowercase().contains("x-api-key:"));
            assert!(call.headers.contains("anthropic-version:"));
            if call.headers.starts_with("POST ") {
                assert!(call.headers.contains("oauth-"));
            }
        }
        if provider == Some(Provider::Devin) {
            assert!(
                call.headers
                    .lines()
                    .any(|h| h == format!("authorization: Basic {token}-{token}"))
            );
            assert_eq!(
                call.body
                    .windows(token.len())
                    .filter(|s| *s == token.as_bytes())
                    .count(),
                1
            );
        } else {
            assert!(
                call.headers
                    .lines()
                    .any(|h| h == format!("authorization: Bearer {token}"))
            );
            assert!(!String::from_utf8_lossy(&call.body).contains("fixture-private"));
        }
        assert!(!call.headers.contains("relay-grant-v1:"));
        assert!(!call.headers.contains("fixture-private-refresh"));
        assert!(!call.headers.contains("gho_fixture") && !call.headers.contains("dca:fixture"));
        assert!(!String::from_utf8_lossy(&call.body).contains("gho_fixture"));
        assert!(!String::from_utf8_lossy(&call.body).contains("dca:fixture"));
        assert!(!String::from_utf8_lossy(&call.body).contains("relay-grant-v1:"));
        assert!(!call.headers.contains("PRIVATE KEY"));
        assert!(!String::from_utf8_lossy(&call.body).contains("PRIVATE KEY"));
        if provider == Some(Provider::Antigravity) {
            let body: Value = serde_json::from_slice(&call.body).unwrap();
            assert_eq!(body["project"], "fixture-project");
        }
    }
}

pub(super) fn saved_binding(
    id: Uuid,
    endpoint: &str,
    grant: bool,
) -> (SourceBinding, OutboundPolicy) {
    let mut entry = json!({"source":id,"endpoint":endpoint,"ipv4":"1.1.1.1"});
    if grant && Provider::for_endpoint(endpoint) == Some(Provider::GrokBuild) {
        entry["grok_catalog_ipv4"] = json!("1.0.0.1");
    }
    let policy = serde_json::from_value::<OutboundPolicy>(json!({
        "text_sources":[entry]
    }))
    .unwrap()
    .for_origin(ORIGIN)
    .unwrap();
    let binding: SourceBinding = serde_json::from_value(json!({
        "source":id,"endpoint":endpoint,"source_grant":grant,"provider_revision":1,
        "uses_proxy":false,"proxy_revision":0,"direct_ipv4":"1.1.1.1"
    }))
    .unwrap();
    (binding, policy)
}

pub(super) async fn saved_route(
    vault: &Vault,
    id: Uuid,
    endpoint: &str,
    grant: bool,
    model: &str,
) -> (
    zenith_relay_core::ProviderSource,
    crate::outbound::Transport,
) {
    let (binding, policy) = saved_binding(id, endpoint, grant);
    let route = binding.verified(&policy).unwrap();
    let loaded = route.load(vault, Some(model)).await.unwrap();
    assert_eq!(loaded.0.id, id.to_string());
    loaded
}

pub(super) async fn send_once(
    source: zenith_relay_core::ProviderSource,
    transport: &crate::outbound::Transport,
    model: &str,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use zenith_relay_core::gateway::hosted::{
        ClaimError, HostedAttempt, HostedBodyBinding, HostedDispatchAuthority, HostedTerminalKind,
        hosted_probe_body, hosted_text_path,
    };

    struct SingleClaim(AtomicBool);
    impl HostedDispatchAuthority for SingleClaim {
        fn claim<'a>(
            &'a self,
            _: &'a HostedAttempt,
        ) -> futures_util::future::BoxFuture<'a, std::result::Result<(), ClaimError>> {
            Box::pin(async {
                if self.0.swap(true, Ordering::SeqCst) {
                    return Err(ClaimError::Denied);
                }
                Ok(())
            })
        }
    }

    let wire = source.wire_api;
    let body = hosted_probe_body(wire, model, "test", 8, false).to_string();
    let body = body.as_bytes();
    let path = hosted_text_path(wire, model, false).unwrap();
    let attempt = HostedAttempt {
        workspace_id: "workspace".into(),
        key_id: "key".into(),
        request_id: "request".into(),
        attempt_id: "attempt".into(),
        source_id: source.id.clone(),
        model_id: model.into(),
        wire_api: source.wire_api,
        provider_revision: Some(1),
        authority_revision: 1,
        tariff_revision: 1,
        bound_micro_usd: 100,
        body_binding: HostedBodyBinding::from_bytes(body),
        max_input_bytes: 256,
        max_output_tokens: 8,
        gemini_cache: None,
    };
    let request = || Request::post(&path).body(body).unwrap();
    let runtime = transport.runtime_for(source, wire).unwrap();
    let claim = SingleClaim(AtomicBool::new(false));
    let reply = runtime.execute(&attempt, request(), &claim).await.unwrap();
    assert_eq!(reply.kind, HostedTerminalKind::Completed);
    assert_eq!(reply.usage.billable(), [Some(8), Some(2), Some(1)]);
    assert!(!reply.body.to_string().contains("fixture-private"));
    assert!(matches!(
        runtime.execute(&attempt, request(), &claim).await,
        Err(zenith_relay_core::gateway::hosted::HostedExecutionError::Claim(ClaimError::Denied))
    ));
}

pub(super) async fn intake(
    router: &Router,
    op: Uuid,
    marker: &[u8],
    suffix: &str,
    status: StatusCode,
) -> Value {
    let mut request = Request::post(format!("/api/hosted/v1/transfer/intake/{op}"))
        .header("origin", ORIGIN)
        .header("authorization", format!("Bearer {}", hex::encode([49; 32])))
        .header("content-type", "application/octet-stream");
    if marker.starts_with(WebUpload::VERTEX) {
        request = request.header("x-relay-authorization", "vertex");
    }
    let request = request
        .body(Body::from([marker, suffix.as_bytes()].concat()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    for secret in [
        "fixture-private",
        "issuer-secret",
        "private-refresh",
        "gho_fixture",
        "dca:fixture",
        "\"child\"",
        "PRIVATE KEY",
        "code_verifier",
        "sk-or-",
        "hf_oauth_",
    ] {
        assert!(!text.contains(secret));
    }
    if status != StatusCode::OK {
        return Value::Null;
    }
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    envelope["data"].clone()
}

pub(super) async fn poll_device(worker: &Router, op: Uuid, marker: &[u8], id: Uuid) -> Value {
    let begin = intake(worker, op, marker, "", StatusCode::OK).await;
    let attempt = begin["authorization"]["attemptId"].as_str().unwrap();
    assert_eq!(begin["authorization"]["flow"], "device");
    assert_eq!(begin["authorization"]["userCode"], "ABCD");
    let pending = intake(worker, op, marker, attempt, StatusCode::OK).await;
    assert_eq!(pending["state"], "pending");
    tokio::time::sleep(Duration::from_secs(
        pending["poll_after_seconds"].as_u64().unwrap(),
    ))
    .await;
    let saved = intake(worker, op, marker, attempt, StatusCode::OK).await;
    assert_eq!(saved["state"], "saved");
    assert_eq!(saved["source_id"], json!(id));
    intake(worker, op, marker, attempt, StatusCode::UNAUTHORIZED).await;
    saved
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn deferred_muse_inspection_is_read_only_before_and_after_first_mint() {
    let (cluster, db, disabled) = fixture().await;
    let p = Provider::MuseCode;
    let endpoint = p
        .hosted_endpoint_for(zenith_relay_core::WireApi::Responses)
        .unwrap();
    let marker = b"Zenith Relay Partner meta.muse_code_device v1\n";
    let (op, upload) = authorize(&db, &endpoint, marker, None).await;
    let (mut steps, _) = partner_device::transcript(p, true, unix_time_ms());
    let mint = steps.pop().unwrap();
    let (http, peer) = oauth_peer::peer(steps).await;
    let vault = partner_with_mode(disabled.clone(), p, http, "muse_deferred");
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let worker = crate::transfers::router(ORIGIN, vault).await.unwrap();
    let receipt = poll_device(&worker, op, marker, id).await;
    assert_eq!(receipt["grant_info"]["renewalState"], "pending_key");
    assert_eq!(peer.await.unwrap().len(), 2);
    drop(worker);

    let reopen = async || {
        Vault::open(
            &disabled.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap()
    };
    let mut renew = mint.clone();
    renew.3["api_key"] = json!("second-child");
    let (http, peer) = oauth_peer::peer(vec![mint]).await;
    let reader = partner_issuer(reopen().await, p, http);
    let (read, upload) = authorize(&db, &endpoint, WebUpload::GRANT_STATUS, Some(id)).await;
    let status = reader.grant_status(ORIGIN, read, &upload).await.unwrap();
    assert_eq!(status.0, id);
    assert_eq!(json!(status.1), receipt["grant_info"]);
    use_saved_grant(&reader, id, &endpoint, "child", None).await;
    assert_eq!(peer.await.unwrap().len(), 1);
    let (http, peer) = oauth_peer::peer(vec![]).await;
    let reader = partner_issuer(reopen().await, p, http);
    let worker = crate::transfers::router(ORIGIN, reader.clone())
        .await
        .unwrap();
    for _ in 0..2 {
        let info = intake(&worker, read, WebUpload::GRANT_STATUS, "", StatusCode::OK).await;
        assert_eq!(info["state"], "inspected");
        assert_eq!(info["source_id"], json!(id));
        assert_eq!(info["grant_info"]["renewalState"], "current");
        assert_eq!(info["grant_info"]["subscriptionActive"], true);
    }
    let (create, _) = authorize(&db, &endpoint, WebUpload::GRANT_STATUS, None).await;
    intake(
        &worker,
        create,
        WebUpload::GRANT_STATUS,
        "",
        StatusCode::UNAUTHORIZED,
    )
    .await;
    use_saved_grant(&reader, id, &endpoint, "child", None).await;
    assert!(peer.await.unwrap().is_empty());
    let (old, _) = saved_route(&reader, id, &endpoint, true, "model").await;
    let rejection = partner::MuseRejection::for_child(&old.api_key).unwrap();
    reader
        .reject_muse(id, &endpoint, 1, rejection)
        .await
        .unwrap();
    // An independent reader issues the next child. The first reader still
    // has an unexpired cached token; the shared revision must win.
    let (http, renew_peer) = oauth_peer::peer(vec![renew]).await;
    let next = partner_issuer(reopen().await, p, http);
    use_saved_grant(&next, id, &endpoint, "second-child", None).await;
    assert_eq!(renew_peer.await.unwrap().len(), 1);
    assert!(
        reader
            .reject_muse(id, &endpoint, 1, rejection)
            .await
            .is_err()
    );
    use_saved_grant(&reader, id, &endpoint, "second-child", None).await;
    drop(worker);
    drop(reader);

    // The old approval is not a write permit. A separate keep edit plus
    // explicit replacement consent must retire revision one atomically.
    let (replace, _) = authorize(&db, &endpoint, marker, Some(id)).await;
    let (mut steps, _) = partner_device::transcript(p, true, unix_time_ms());
    steps.last_mut().unwrap().3["api_key"] = json!("replacement");
    let (http, peer) = oauth_peer::peer(steps).await;
    let vault = partner_with_mode(reopen().await, p, http, "muse_replace");
    let worker = crate::transfers::router(ORIGIN, vault).await.unwrap();
    let saved = poll_device(&worker, replace, marker, id).await;
    assert_eq!(saved["grant_info"]["subscriptionActive"], true);
    assert_eq!(peer.await.unwrap().len(), 3);
    drop(worker);

    let (http, peer) = oauth_peer::peer(vec![]).await;
    let reader = partner_issuer(reopen().await, p, http);
    assert!(reader.read_source(id, &endpoint, 1, None).await.is_err());
    let raw = reader.read_source(id, &endpoint, 2, None).await.unwrap();
    let (key, _) = reader
        .source_bearer(id, &endpoint, 2, &raw.provider, false)
        .await
        .unwrap();
    assert!(key.ends_with(":replacement"));
    assert!(
        reader
            .reject_muse(id, &endpoint, 1, rejection)
            .await
            .is_err()
    );
    assert!(peer.await.unwrap().is_empty());

    // An immediately issued child has no prior renewal row to invalidate.
    let rejected = partner::MuseRejection::for_child(&key).unwrap();
    reader
        .reject_muse(id, &endpoint, 2, rejected)
        .await
        .unwrap();
    let (mut steps, _) = partner_device::transcript(p, true, unix_time_ms());
    let mut mint = steps.pop().unwrap();
    mint.3["api_key"] = json!("replacement-renewed");
    let (http, peer) = oauth_peer::peer(vec![mint]).await;
    let next = partner_issuer(reopen().await, p, http);
    let (fresh, _) = next
        .source_bearer(id, &endpoint, 2, &raw.provider, false)
        .await
        .unwrap();
    assert!(fresh.ends_with(":replacement-renewed"));
    assert_eq!(peer.await.unwrap().len(), 1);

    // Reopen after the rejection. A new expiry on the same bearer cannot
    // unblock the slot, even on a second worker with a cold cache.
    let child = partner::MuseRejection::for_child(&fresh).unwrap();
    next.reject_muse(id, &endpoint, 2, child).await.unwrap();
    let (mut steps, _) = partner_device::transcript(p, true, unix_time_ms());
    let mut repeated = steps.pop().unwrap();
    repeated.3["api_key"] = json!("replacement-renewed");
    repeated.3["expires_in"] = json!(7200);
    let (http, peer) = oauth_peer::peer(vec![repeated]).await;
    let worker = partner_issuer(reopen().await, p, http);
    for vault in [&worker, &next] {
        assert!(matches!(
            vault
                .source_bearer(id, &endpoint, 2, &raw.provider, false)
                .await,
            Err(crate::vault::Error::GrantRejected)
        ));
    }
    assert_eq!(peer.await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn copilot_approved_targets_have_one_wire_and_cannot_take_another_origin() {
    let (_cluster, db, disabled) = fixture().await;
    let p = Provider::Copilot;
    let marker = b"Zenith Relay Partner github.copilot_device v1\n";
    let (http, offline) = oauth_peer::peer(vec![]).await;
    let vault = partner_issuer(disabled, p, http);
    let mut count = 0;
    for route in p.routes() {
        for &wire in route.upstream {
            let endpoint = route.hosted_endpoint(wire).unwrap();
            assert!(
                crate::outbound::valid_text_endpoint(&endpoint),
                "{endpoint}"
            );
            let sql_wire: String = sqlx::query_scalar("SELECT relay_hosted.text_endpoint_wire($1)")
                .bind(&endpoint)
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(sql_wire, wire.as_str());
            let (op, upload) = authorize(&db, &endpoint, marker, None).await;
            let target = vault.grant_target(ORIGIN, op, &upload).await.unwrap();
            assert_eq!(target.endpoint, endpoint);
            let root = route.base_url;
            let tag = match root {
                "https://api.individual.githubcopilot.com" => "",
                "https://api.business.githubcopilot.com" => "@business",
                "https://api.enterprise.githubcopilot.com" => "@enterprise",
                "https://api.githubcopilot.com" => "@general",
                _ => unreachable!(),
            };
            let expires = unix_time_ms() + 600_000;
            let payload = |tag: &str| {
                json!({
                    "source":target.source,"provider":p,"audience":"hosted",
                    "application":digest::digest(&digest::SHA256,b"fixture").as_ref(),
                    "capacity":vec![count + 1u8; 32],"identified":true,"expires":expires,
                    "credential":format!("relay-grant-v1:github.copilot_device{tag}:child")
                })
                .to_string()
            };
            let wrong = if tag.is_empty() { "@general" } else { "" };
            assert!(
                vault
                    .commit_grant(ORIGIN, op, &upload, expires, &payload(wrong))
                    .await
                    .is_err()
            );
            vault
                .commit_grant(ORIGIN, op, &upload, expires, &payload(tag))
                .await
                .unwrap();
            use_saved_grant(&vault, target.source, &endpoint, "child", None).await;
            count += 1;
        }
    }
    assert_eq!(count, 12);
    assert!(offline.await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn copilot_rebind_requires_owner_approval_and_invalidates_the_previous_catalog() {
    let (cluster, db, disabled) = fixture().await;
    let provider = Provider::Copilot;
    let login = b"Zenith Relay Partner github.copilot_device v1\n";
    let rebind = WebUpload::COPILOT_REBIND;
    let current = "https://api.individual.githubcopilot.com/chat/completions";
    let proposed = "https://api.business.githubcopilot.com/chat/completions";
    let (op, upload) = authorize(&db, current, login, None).await;
    let transcript = |id: u64, business: bool| {
        let (mut steps, _) = partner_device::transcript(provider, true, unix_time_ms());
        steps[2].3["id"] = json!(id);
        if business {
            steps[3].3["endpoints"]["api"] = json!("https://api.business.githubcopilot.com");
            steps[3].3["token"] = json!("new-child");
        }
        steps
    };
    let (http, peer) = oauth_peer::peer(
        [
            transcript(42, false),
            transcript(43, true),
            transcript(42, true),
        ]
        .concat(),
    )
    .await;
    let vault = partner_issuer(disabled.clone(), provider, http);
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    poll_device(&worker, op, login, id).await;
    for (endpoint, marker) in [
        (proposed, login.as_slice()),
        (current, rebind),
        ("https://api.business.githubcopilot.com/v1/messages", rebind),
    ] {
        let (op, upload) = authorize(&db, endpoint, marker, Some(id)).await;
        assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
    }
    let (op, _) = authorize(&db, proposed, rebind, Some(id)).await;
    intake(&worker, op, login, "", StatusCode::UNAUTHORIZED).await;
    let start = intake(&worker, op, rebind, "", StatusCode::OK).await;
    let attempt = start["authorization"]["attemptId"].as_str().unwrap();
    let pending = intake(&worker, op, rebind, attempt, StatusCode::OK).await;
    tokio::time::sleep(Duration::from_secs(
        pending["poll_after_seconds"].as_u64().unwrap(),
    ))
    .await;
    intake(&worker, op, rebind, attempt, StatusCode::CONFLICT).await;
    let inventory = async || {
        sqlx::query_as::<_, (String, i64, Vec<String>)>(
            "SELECT endpoint,configuration_revision,models FROM relay_hosted.web_source_intakes
             WHERE source_id=$1 AND edit_target IS NULL AND committed_at IS NOT NULL",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap()
    };
    assert_eq!(inventory().await, (current.into(), 0, vec!["model".into()]));
    assert!(vault.read_source(id, current, 1, None).await.is_ok());
    let (op, upload) = authorize(&db, proposed, rebind, Some(id)).await;
    poll_device(&worker, op, rebind, id).await;
    assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
    assert_eq!(inventory().await, (proposed.into(), 1, Vec::new()));
    assert_eq!(peer.await.unwrap().len(), 12);
    drop(worker);
    drop(vault);
    let reopened = Vault::open(
        &disabled.pool,
        ORIGIN,
        &cluster.temp.path().join("vault"),
        &cluster.temp.path().join("key"),
    )
    .await
    .unwrap();
    let (http, offline) = oauth_peer::peer(vec![]).await;
    let reader = partner_issuer(reopened, provider, http);
    assert!(reader.read_source(id, current, 1, None).await.is_err());
    let raw = reader
        .read_source(id, proposed, 2, None)
        .await
        .unwrap()
        .provider;
    assert!(
        reader
            .source_bearer(id, current, 2, &raw, false)
            .await
            .is_err()
    );
    let (token, _) = reader
        .source_bearer(id, proposed, 2, &raw, false)
        .await
        .unwrap();
    assert!(token.ends_with("@business:new-child"));
    assert!(offline.await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn device_issuers_survive_restart_and_only_send_the_inference_credential() {
    let (cluster, db, disabled) = fixture().await;
    let exercise = async |provider: Provider, marker: &'static [u8]| {
        let endpoint = provider.hosted_endpoint().unwrap();
        let (op, upload) = authorize(&db, &endpoint, marker, None).await;
        let (mut steps, original) = partner_device::transcript(provider, true, unix_time_ms());
        // Make only the child due at first read. The parent and device
        // challenge have independent deadlines.
        let mut renew = vec![];
        match provider {
            Provider::Copilot => {
                renew.extend_from_slice(&steps[2..]);
                renew[1].3["token"] = json!("reissued");
                steps.last_mut().unwrap().3["expires_at"] = json!(unix_time_ms() / 1000 + 80);
            }
            Provider::MuseCode => {
                renew.push(steps.last().unwrap().clone());
                renew[0].3["api_key"] = json!("reissued");
                steps.last_mut().unwrap().3["expires_in"] = json!(80);
            }
            _ => {}
        }
        let (http, peer) = oauth_peer::peer(steps).await;
        let vault = partner_issuer(disabled.clone(), provider, http);
        let id = vault
            .grant_target(ORIGIN, op, &upload)
            .await
            .unwrap()
            .source;
        let worker = crate::transfers::router(ORIGIN, vault).await.unwrap();
        let saved = poll_device(&worker, op, marker, id).await;
        assert_eq!(saved["grant_info"]["renewable"], true);
        assert_eq!(
            saved["grant_info"]["canReauthorize"],
            provider == Provider::Copilot
        );
        assert_eq!(
            saved["grant_info"]["subscriptionActive"].as_bool(),
            (provider == Provider::MuseCode).then_some(true)
        );
        let calls = peer.await.unwrap();
        let device = (provider == Provider::KimiCom).then(|| device_id(&calls[0]));
        drop(worker);

        let expected = if renew.is_empty() {
            original
        } else {
            "reissued"
        };
        let (http, renewal) = oauth_peer::peer(renew).await;
        let reopened = Vault::open(
            &disabled.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap();
        let raw = reopened
            .read_source(id, &endpoint, 1, None)
            .await
            .unwrap()
            .provider;
        assert!(
            reopened
                .source_bearer(id, &endpoint, 1, &raw, false)
                .await
                .is_err()
        );
        let reader = partner_issuer(reopened, provider, http);
        let (access, plan) = reader
            .source_bearer(id, &endpoint, 1, &raw, false)
            .await
            .unwrap();
        assert!(plan.is_none());
        assert!(access.ends_with(&format!(":{expected}")));
        let exchanged = renewal.await.unwrap();
        assert_eq!(exchanged.is_empty(), expected == original);
        for call in exchanged {
            assert!(call.headers.contains(&format!("Bearer {original}")));
        }
        drop(reader);
        let fresh = Vault::open(
            &disabled.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap();
        let (http, offline) = oauth_peer::peer(vec![]).await;
        let reader = partner_issuer(fresh, provider, http);
        use_saved_grant(&reader, id, &endpoint, expected, device).await;
        assert!(offline.await.unwrap().is_empty());
        reader.revoke(id, Purpose::Provider, 1).await.unwrap();
        assert!(reader.read_source(id, &endpoint, 1, None).await.is_err());
    };
    tokio::join!(
        exercise(
            Provider::Copilot,
            b"Zenith Relay Partner github.copilot_device v1\n"
        ),
        exercise(
            Provider::GrokBuild,
            b"Zenith Relay Partner xai.grok_build_device v1\n"
        ),
        exercise(
            Provider::MuseCode,
            b"Zenith Relay Partner meta.muse_code_device v1\n"
        ),
        exercise(
            Provider::KimiCom,
            b"Zenith Relay Partner moonshot.kimi_com_device v1\n"
        ),
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn device_intake_survives_restart_and_rotates_only_once_across_readers() {
    const MARKER: &[u8] = b"Zenith Relay Partner moonshot.kimi_ai_device v1\n";
    const ENDPOINT: &str = "https://api.kimi.ai/coding/v1";
    const HOST: &str = "auth.kimi.ai";
    let (cluster, db, vault) = fixture().await;
    let (op, upload) = authorize(&db, ENDPOINT, MARKER, None).await;
    let network: Network = serde_json::from_value(json!({
        "partner_oauth":[{"application":{"provider":"kimi_ai","access":"hosted",
            "client_id":"fixture","extra_usage_disabled":true},
            "pins":{"auth.kimi.ai":"1.1.1.1","api.kimi.ai":"1.0.0.1"}}]
    }))
    .unwrap();
    let issuer = |vault: Vault, http| {
        let mut vault = vault.with_source_authorization(&network).unwrap();
        Arc::get_mut(&mut vault.grants)
            .unwrap()
            .partners
            .get_mut(&Provider::KimiAi)
            .unwrap()
            .1 = http;
        vault
    };
    let (http, peer) = oauth_peer::peer(vec![
        (HOST, "POST /api/oauth/device_authorization", 200, json!({
            "verification_uri_complete":"https://auth.kimi.ai/device?user_code=ABCD","user_code":"ABCD",
            "device_code":"fixture-private-challenge","interval":5,"expires_in":300
        })),
        (HOST, "POST /api/oauth/token", 200, json!({
            "access_token":"fixture-private-original","refresh_token":"fixture-private-refresh",
            "expires_in":80
        })),
        ("api.kimi.ai", "GET /coding/v1/me", 200, json!({"user_id":"fixture-private-user"})),
    ]).await;
    let vault = issuer(vault, http);
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let saved = poll_device(&worker, op, MARKER, id).await;
    assert_eq!(saved["grant_info"]["renewable"], true);
    assert_eq!(saved["grant_info"]["canReauthorize"], true);
    let calls = peer.await.unwrap();
    assert_eq!(calls[1].form()["device_code"], "fixture-private-challenge");
    assert_eq!(device_id(&calls[0]), device_id(&calls[1]));
    assert_eq!(device_id(&calls[0]), device_id(&calls[2]));
    assert!(calls[2].headers.contains("Bearer fixture-private-original"));
    drop(worker);

    let restart = async || {
        Vault::open(
            &vault.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap()
    };
    let (http, refresh) = oauth_peer::peer(vec![
        (
            HOST,
            "POST /api/oauth/token",
            200,
            json!({
                "access_token":"fixture-private-rotated","refresh_token":"fixture-private-new",
                "expires_in":3600
            }),
        ),
        (
            "api.kimi.ai",
            "GET /coding/v1/me",
            200,
            json!({"user_id":"fixture-private-user"}),
        ),
    ])
    .await;
    let a = issuer(restart().await, http.clone());
    let b = issuer(restart().await, http);
    let read = async |reader: &Vault| {
        let raw = reader
            .read_source(id, ENDPOINT, 1, None)
            .await
            .unwrap()
            .provider;
        let (access, plan) = reader
            .source_bearer(id, ENDPOINT, 1, &raw, false)
            .await
            .unwrap();
        assert!(plan.is_none());
        assert!(access.ends_with(":fixture-private-rotated"));
    };
    tokio::join!(read(&a), read(&b));
    let calls_on_restart = refresh.await.unwrap();
    assert_eq!(
        calls_on_restart[0].form()["refresh_token"],
        "fixture-private-refresh"
    );
    assert_eq!(device_id(&calls[0]), device_id(&calls_on_restart[0]));
    assert_eq!(device_id(&calls[0]), device_id(&calls_on_restart[1]));
    assert!(
        calls_on_restart[1]
            .headers
            .contains("Bearer fixture-private-rotated")
    );
    let (offline, no_calls) = oauth_peer::peer(vec![]).await;
    let c = issuer(restart().await, offline);
    read(&c).await;
    use_saved_grant(
        &c,
        id,
        ENDPOINT,
        "fixture-private-rotated",
        Some(device_id(&calls[0])),
    )
    .await;
    assert!(no_calls.await.unwrap().is_empty());
    c.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert!(a.read_source(id, ENDPOINT, 1, None).await.is_err());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn cancellation_during_identity_lookup_does_not_commit_a_device_grant() {
    const MARKER: &[u8] = WebUpload::HUGGINGFACE;
    let (_cluster, db, mut vault) = fixture().await;
    let (op, upload) = authorize(&db, HF_ENDPOINT, MARKER, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let steps = [
        (
            "POST /oauth/device",
            json!({
                "verification_uri":"https://huggingface.co/device","user_code":"ABCD",
                "device_code":"fixture-private-challenge","interval":1,"expires_in":300
            }),
        ),
        (
            "POST /oauth/token",
            json!({
                "access_token":"hf_oauth_fixture-private","token_type":"bearer",
                "scope":"openid inference-api","expires_in":3600
            }),
        ),
        (
            "GET /oauth/userinfo",
            json!({"sub":"fixture-private-subject"}),
        ),
    ]
    .into_iter()
    .map(|(action, payload)| {
        (
            "huggingface.co".into(),
            action.into(),
            200,
            "application/json",
            payload.to_string().into_bytes(),
        )
    })
    .collect();
    let gate = Arc::new((Notify::new(), Notify::new()));
    let pause = gate.clone();
    let (http, peer) = oauth_peer::serve_controlled(steps, "", move |index| {
        let pause = pause.clone();
        async move {
            if index == 2 {
                pause.0.notify_one();
                pause.1.notified().await;
            }
        }
    })
    .await;
    Arc::get_mut(&mut vault.grants)
        .unwrap()
        .device
        .as_mut()
        .unwrap()
        .1 = http;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let begin = intake(&worker, op, MARKER, "", StatusCode::OK).await;
    let attempt = begin["authorization"]["attemptId"].as_str().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let poll = intake(&worker, op, MARKER, attempt, StatusCode::UNAUTHORIZED);
    let cancel = async {
        tokio::time::timeout(Duration::from_secs(6), gate.0.notified())
            .await
            .unwrap();
        let suffix = format!("{attempt}\ncancel");
        let reply = intake(&worker, op, MARKER, &suffix, StatusCode::OK).await;
        assert_eq!(reply["state"], "cancelled");
        gate.1.notify_one();
    };
    tokio::join!(poll, cancel);
    assert_eq!(peer.await.unwrap().len(), 3);
    intake(&worker, op, MARKER, attempt, StatusCode::UNAUTHORIZED).await;
    assert!(vault.read_source(id, HF_ENDPOINT, 1, None).await.is_err());
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM relay_hosted.source_grant_capacity WHERE connection_id=$1)",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap()
    );
}

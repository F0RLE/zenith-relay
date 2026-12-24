//! Real gateway, scheduler and sealed slot. Only the HTTPS peer is synthetic.
use super::*;
use crate::local_pool::{runtime::runtime_from_store, store::gateway_keys::ManagedGatewayKey};
use std::{sync::Arc, time::Duration};

const PHASE: &str = "RELAY_TEST_MUSE_REJECTION_PHASE";
const HOST: &str = "api.meta.ai";
const CHAT: &str = "POST /v1/chat/completions";

async fn seed(state: &DesktopState) {
    let _guard = state.setup_guard().await;
    let provider = Provider::MuseCode;
    let app = Application::desktop(provider).unwrap();
    let id = format!("source_{}", Uuid::new_v4().simple());
    let mut row = new_source(
        &app,
        id,
        None,
        zenith_relay_core::unix_time_ms() + 3_600_000,
    )
    .unwrap();
    row.models = vec!["model-a".into()];
    row.last_test_status = Some("manual".into());
    row.protocol_config.endpoint_hint = Some(WireApi::ChatCompletions);
    row.protocol_bindings = row.effective_protocol_bindings().unwrap();
    row.normalize();
    let sealed = grant(&row, provider, 1, 1).encode().unwrap();
    save_source_key(state, &row, &sealed, SourceKeyChange::GrantCreate)
        .await
        .unwrap();
    row.enabled = true;
    row.in_pool = true;
    state.store().unwrap().upsert_source(row).unwrap();
}

fn assert_pending(state: &DesktopState, row: &ProviderSourceRecord) {
    assert!(source_connection::stored_key(row).unwrap().is_none());
    let info = source_connection::grant::authorization(&state.store().unwrap(), &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(json!(info)["renewalState"], "pending_key");
    let raw = secret_store::load(&row.secret_ref).unwrap().unwrap();
    assert!(!raw.contains("private-fixture-1"));
    assert!(!json!(info).to_string().contains("private-fixture"));
}

#[tokio::test]
async fn muse_rejection_persists_before_background_reissue_and_runtime_publication() {
    let Ok(phase) = std::env::var(PHASE) else {
        for stages in [&["online"][..], &["interrupt", "resume"][..]] {
            let dir = tempfile::Builder::new()
                .prefix("relay-test-grants-")
                .tempdir()
                .unwrap();
            for stage in stages {
                crate::tests::run_isolated_test(
                    concat!(
                        module_path!(),
                        "::muse_rejection_persists_before_background_reissue_and_runtime_publication"
                    ),
                    |cmd| {
                        cmd.current_dir(dir.path())
                            .env(PHASE, stage)
                            .env_remove("RELAY_AUTH")
                            .env(
                                "RELAY_PARTNER_OAUTH",
                                json!([registration(Provider::MuseCode)]).to_string(),
                            );
                    },
                )
                .await;
            }
        }
        return;
    };
    let state = super::super::super::tests::reopen_vault();
    let mut steps = Vec::new();
    if phase != "resume" {
        seed(&state).await;
        let status = if phase == "online" { 401 } else { 403 };
        steps.push((HOST, CHAT, status, json!({"error":{"message":"rejected"}})));
    }
    if phase != "interrupt" {
        steps.push((
            HOST,
            "POST /muse-code/key",
            200,
            json!({"api_key":"fresh-child","expires_in":1800,"base_url":"https://api.meta.ai/v1",
                   "is_subs_active":true,"require_payment":false}),
        ));
        steps.push((
            HOST,
            CHAT,
            200,
            json!({"id":"chatcmpl-test","model":"model-a","object":"chat.completion","created":1,
                "choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}],
                "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}),
        ));
    }
    let (tls, peer) = crate::tests::oauth_peer::peer(steps).await;
    assert!(crate::tests::PARTNER_TLS.set(tls).is_ok());
    let row = state.store().unwrap().sources()[0].clone();
    assert!(row.has_manual_catalog());
    if phase == "resume" {
        assert_pending(&state, &row);
    }
    let key = ManagedGatewayKey::Pool.ensure(&state).unwrap();
    let original = runtime_from_store(&state).await.unwrap();
    let addr = state.gateway.start(original.clone(), 0).await.unwrap();
    let mut settings = state.store().unwrap().gateway().clone();
    settings.port = addr.port();
    state.store().unwrap().replace_gateway(settings).unwrap();
    if phase != "interrupt" {
        state.set_background_session_active(true);
        state.start_refresh().unwrap();
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let send = |text: &'static str| {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .bearer_auth(&key.secret)
            .json(&json!({"model":"model-a","messages":[{"role":"user","content":text}]}))
            .send()
    };
    if phase != "resume" {
        let response = send("original-turn").await.unwrap();
        assert!(!response.status().is_success());
        response.bytes().await.unwrap();
    }
    if phase == "interrupt" {
        // Exit without ever starting the scheduler. The response itself is
        // the barrier; there must be nothing left to flush after this point.
        assert_pending(&state, &row);
    } else {
        tokio::time::timeout(Duration::from_secs(12), async {
            while Arc::ptr_eq(&original, &state.gateway.runtime().await.unwrap()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("scheduler must mint and republish without another client request");
        let response = send("fresh-turn").await.unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        response.bytes().await.unwrap();
    }
    let requests = peer.await.unwrap();
    if phase != "resume" {
        assert!(requests[0].headers.contains("Bearer private-fixture-1"));
        assert!(String::from_utf8_lossy(&requests[0].body).contains("original-turn"));
    }
    if phase != "interrupt" {
        let mint = &requests[requests.len() - 2];
        assert!(mint.headers.contains("Bearer dca:private-fixture"));
        let fresh = requests.last().unwrap();
        assert!(fresh.headers.contains("Bearer fresh-child"));
        assert!(!fresh.headers.contains("dca:"));
        let body = String::from_utf8_lossy(&fresh.body);
        assert!(body.contains("fresh-turn") && !body.contains("original-turn"));
    }
    state.gateway.stop().await;
    state.refresh.shutdown().await;
}

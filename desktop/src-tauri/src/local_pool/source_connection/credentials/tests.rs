use super::*;
use crate::files::test_temp_root;
use crate::local_pool::{
    models::synthetic_responses_source, runtime::runtime_from_store,
    store::gateway_keys::ManagedGatewayKey,
};
use axum::{
    Router,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use std::time::Duration;

const OLD_KEY: &str = "synthetic-old-source-key";
const NEW_KEY: &str = "synthetic-new-source-key";

fn test_source(base_url: &str) -> ProviderSourceRecord {
    let id = format!("source_test_{}", uuid::Uuid::new_v4().simple());
    ProviderSourceRecord {
        secret_ref: format!("source:{id}"),
        id,
        base_url: base_url.into(),
        ..synthetic_responses_source()
    }
}

async fn upstream(headers: HeaderMap) -> Response {
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        == Some(OLD_KEY);
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"old-key accepted\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-test\",",
            "\"model\":\"model-a\",\"status\":\"completed\",\"output\":[],",
            "\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
        ),
    )
        .into_response()
}

#[tokio::test]
async fn failed_source_publication_restores_previous_routes_and_credentials() {
    let root = test_temp_root("source-key-publication");
    let state = DesktopState::open(root.clone()).unwrap();
    let setup = state.setup_guard().await;
    let upstream_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move {
        axum::serve(
            upstream_listener,
            Router::new().route("/v1/responses", post(upstream)),
        )
        .await
        .unwrap();
    });
    let original = test_source(&base_url);
    secret_store::save(&original.secret_ref, OLD_KEY).unwrap();
    state
        .store()
        .unwrap()
        .upsert_source(original.clone())
        .unwrap();
    let runtime = runtime_from_store(&state).await.unwrap();
    let gateway_key = ManagedGatewayKey::Pool.ensure(&state).unwrap();
    let address = state.gateway.start(runtime, 0).await.unwrap();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = occupied.local_addr().unwrap().port();
        store.replace_gateway(gateway).unwrap();
    }

    let mut rotated = original.clone();
    rotated.models = vec!["replacement-model".into()];
    let mut created = test_source(&base_url);
    created.in_pool = false;
    let imported = test_source(&base_url);
    for (attempted, change) in [
        (&created, SourceKeyChange::Create),
        (&imported, SourceKeyChange::Import),
        (&rotated, SourceKeyChange::Rotate),
    ] {
        let error = save_source_key(&state, attempted, NEW_KEY, change)
            .await
            .unwrap_err();
        assert!(
            matches!(error, SourceKeyError::Gateway(error) if error.code == ErrorCode::GatewayUnavailable)
        );
        assert_eq!(state.gateway.address().await, Some(address));
        assert_eq!(
            state.store().unwrap().sources(),
            std::slice::from_ref(&original)
        );
        let expected_key = (change == SourceKeyChange::Rotate).then_some(OLD_KEY);
        assert_eq!(
            secret_store::load(&attempted.secret_ref)
                .unwrap()
                .as_deref(),
            expected_key
        );
    }

    let error = delete_source(&state, &original.id).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GatewayUnavailable);
    assert_eq!(state.gateway.address().await, Some(address));
    assert_eq!(
        state.store().unwrap().sources(),
        std::slice::from_ref(&original)
    );
    assert_eq!(
        secret_store::load(&original.secret_ref).unwrap().as_deref(),
        Some(OLD_KEY)
    );

    let response = reqwest::Client::new()
        .post(format!("http://{address}/v1/responses"))
        .timeout(Duration::from_secs(10))
        .bearer_auth(gateway_key.secret)
        .json(&serde_json::json!({"model": "model-a", "input": "synthetic", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("old-key accepted"));
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = address.port();
        store.replace_gateway(gateway).unwrap();
    }
    delete_source(&state, &original.id).await.unwrap();
    assert!(state.store().unwrap().sources().is_empty());
    assert_eq!(secret_store::load(&original.secret_ref).unwrap(), None);
    state.gateway.stop().await;
    for key in state.store().unwrap().keys() {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    upstream_task.abort();
    drop(setup);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_source_commit_restores_the_key_and_retires_existing_reads() {
    let root = test_temp_root("source-key-commit");
    let state = DesktopState::open(root.clone()).unwrap();
    let setup = state.setup_guard().await;
    let original = test_source("https://provider.example.test/v1");
    secret_store::save(&original.secret_ref, OLD_KEY).unwrap();
    let fence = {
        let mut store = state.store().unwrap();
        store.upsert_source(original.clone()).unwrap();
        store.source_refresh_fence(&original.id).unwrap()
    };
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_source_save BEFORE UPDATE ON app_state
         WHEN NEW.key = 'sources' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
        )
        .unwrap();
    let mut updated = original.clone();
    updated.models = vec!["replacement-model".into()];
    let error = save_source_key(&state, &updated, NEW_KEY, SourceKeyChange::Rotate)
        .await
        .unwrap_err();
    assert!(matches!(error, SourceKeyError::Store(error) if error.code == ErrorCode::Io));
    {
        let store = state.store().unwrap();
        assert_eq!(store.source(&original.id), Some(&original));
        assert!(store.ensure_source_refresh_current(&fence).is_err());
    }
    assert_eq!(
        secret_store::load(&original.secret_ref).unwrap().as_deref(),
        Some(OLD_KEY)
    );
    secret_store::delete(&original.secret_ref).unwrap();
    drop(connection);
    drop(setup);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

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

#[tokio::test]
async fn source_key_mutations_do_not_move_or_delete_another_records_slot() {
    let root = test_temp_root("source-key-owner");
    let state = DesktopState::open(root.clone()).unwrap();
    let setup = state.setup_guard().await;
    let mut first = test_source("https://fixture.invalid/v1");
    first.in_pool = false;
    let mut second = test_source(&first.base_url);
    second.in_pool = false;
    second.secret_ref.clone_from(&first.secret_ref);
    secret_store::save(&first.secret_ref, OLD_KEY).unwrap();
    state.store().unwrap().upsert_source(first.clone()).unwrap();
    assert!(
        save_source_key(&state, &second, NEW_KEY, SourceKeyChange::Create)
            .await
            .is_err()
    );
    state
        .store()
        .unwrap()
        .upsert_source(second.clone())
        .unwrap();
    assert!(delete_source(&state, &second.id).await.is_err());
    assert!(
        save_source_key(&state, &first, NEW_KEY, SourceKeyChange::Rotate)
            .await
            .is_err()
    );
    assert_eq!(
        secret_store::load(&first.secret_ref).unwrap().as_deref(),
        Some(OLD_KEY)
    );
    assert_eq!(state.store().unwrap().sources().len(), 2);
    let mut foreign = test_source(&first.base_url);
    foreign.secret_ref = format!("account:{}", foreign.id);
    assert!(
        save_source_key(&state, &foreign, NEW_KEY, SourceKeyChange::Create)
            .await
            .is_err()
    );
    assert!(secret_store::load(&foreign.secret_ref).unwrap().is_none());
    secret_store::delete(&first.secret_ref).unwrap();
    drop(setup);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn saved_key_binding_and_rotation_are_fenced_and_do_not_duplicate_membership() {
    use crate::local_pool::commands::connections::edit::bind_saved_key;
    use zenith_relay_core::providers::keys::{KeyAccess, KeyConnector};

    let root = test_temp_root("source-key-binding");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut legacy = test_source("https://api.kimi.ai/coding/v1");
    legacy.in_pool = false;
    legacy.normalize();
    let access = KeyAccess {
        connector: KeyConnector::KimiCode,
        grant_expires_at_ms: None,
        extra_usage_disabled: true,
        reserve_basis_points: 150,
    };
    let previous = "sk-kimi-synthetic-old";
    let replacement = "sk-kimi-synthetic-next";
    let fence = {
        let _setup = state.setup_guard().await;
        assert!(
            save_source_key(&state, &legacy, previous, SourceKeyChange::Create)
                .await
                .is_err()
        );
        secret_store::save(&legacy.secret_ref, previous).unwrap();
        let mut store = state.store().unwrap();
        store.upsert_source(legacy.clone()).unwrap();
        store.source_refresh_fence(&legacy.id).unwrap()
    };
    assert!(super::super::load_for_probe(&state, &legacy).is_ok());
    let invalid = KeyAccess {
        reserve_basis_points: 10_001,
        ..access
    };
    assert!(bind_saved_key(&state, &legacy.id, invalid).await.is_err());
    state
        .store()
        .unwrap()
        .ensure_source_refresh_current(&fence)
        .unwrap();
    bind_saved_key(&state, &legacy.id, access).await.unwrap();
    assert!(bind_saved_key(&state, &legacy.id, access).await.is_err());
    let setup = state.setup_guard().await;
    let (bound, fence) = {
        let store = state.store().unwrap();
        assert!(store.ensure_source_refresh_current(&fence).is_err());
        let bound = store.source(&legacy.id).unwrap().clone();
        assert!(!bound.in_pool);
        assert_eq!(bound.key_access, Some(access));
        assert_eq!(bound.secret_ref, legacy.secret_ref);
        assert!(!serde_json::to_string(&bound).unwrap().contains(previous));
        (bound, store.source_refresh_fence(&legacy.id).unwrap())
    };
    let mut sibling = bound.clone();
    sibling.base_url = "https://api.kimi.com/coding/v1".into();
    assert!(
        save_source_key(&state, &sibling, replacement, SourceKeyChange::Import)
            .await
            .is_err()
    );
    let mut duplicate = test_source(&bound.base_url);
    duplicate.key_access = Some(access);
    duplicate.in_pool = false;
    // Alternatives may be saved but cannot both join the pool.
    save_source_key(&state, &duplicate, replacement, SourceKeyChange::Create)
        .await
        .unwrap();
    {
        let store = state.store().unwrap();
        let both = [bound.id.clone(), duplicate.id.clone()].into();
        let error = grant::check_membership(&store, &both).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(store.sources().len(), 2);
        assert!(store.sources().iter().all(|source| !source.in_pool));
        grant::check_membership(&store, &[duplicate.id.clone()].into()).unwrap();
    }
    delete_source(&state, &duplicate.id).await.unwrap();
    assert!(secret_store::load(&duplicate.secret_ref).unwrap().is_none());
    assert!(secret_store::load(&legacy.secret_ref).unwrap().as_deref() == Some(previous));
    let quota = serde_json::from_value(serde_json::json!({
        "observedAtMs":100,
        "windows":[
            {"model":"a","unit":"credits","limit":100,"remaining":0,"resetAtMs":200},
            {"model":"b","unit":"credits","limit":100,"remaining":80,"resetAtMs":200}
        ]
    }))
    .unwrap();
    state
        .store()
        .unwrap()
        .save_plan_blocks(&fence, &quota)
        .unwrap();
    save_source_key(&state, &bound, replacement, SourceKeyChange::Rotate)
        .await
        .unwrap();
    assert!(
        state
            .store()
            .unwrap()
            .ensure_source_refresh_current(&fence)
            .is_err()
    );
    let current = state
        .store()
        .unwrap()
        .source_refresh_fence(&bound.id)
        .unwrap();
    {
        let mut store = state.store().unwrap();
        assert!(store.save_plan_blocks(&fence, &quota).is_err());
        assert!(store.saved_plan_blocks(&current, 110).is_none());
        store.save_plan_blocks(&current, &quota).unwrap();
    }
    assert!(secret_store::load(&legacy.secret_ref).unwrap().as_deref() == Some(replacement));
    drop(setup);
    drop(state);
    let reopened = DesktopState::open(root.clone()).unwrap();
    assert_eq!(reopened.store().unwrap().source(&legacy.id), Some(&bound));
    {
        let store = reopened.store().unwrap();
        let retained = store.saved_plan_blocks(&current, 120).unwrap();
        assert_eq!(retained.windows.len(), 1);
        assert_eq!(retained.windows[0].model.as_deref(), Some("a"));
        assert_eq!(retained.windows[0].retained_at_ms, Some(100));
        assert!(store.saved_plan_blocks(&current, 200).is_none());
    }
    secret_store::delete(&legacy.secret_ref).unwrap();
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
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

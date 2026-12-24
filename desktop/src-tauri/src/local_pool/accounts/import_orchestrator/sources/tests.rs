use super::super::{
    ConfirmAccountImportInput, DEFAULT_OPENAI_SOURCE_URL, confirm_local_account_import_inner,
    preview::{ImportPreviewSource, preview_account_import},
};
use super::*;
use crate::local_pool::{
    refresh::tests::{cleanup, state},
    store::secret_store,
};
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use zenith_relay_core::{
    ApiModelPriceOverride, CapabilityOrigin, SourceProtocolBinding, WireApi, accounts::parse_import,
};

const API_KEY: &str = "synthetic-source-import-key";

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{address}"), server)
}

async fn import_catalog(
    state: &DesktopState,
    base_url: &str,
    configured_models: &[String],
) -> ItemResult<ProviderSourceRecord> {
    let document = json!({"api_key": API_KEY, "base_url": base_url}).to_string();
    let item = parse_import(&document, None, &[]).unwrap().items.remove(0);
    let _mutation = state.setup_guard().await;
    import_source_item(
        &mut SourceImportBatch::new(state),
        item,
        false,
        true,
        configured_models,
    )
    .await
}

fn saved_source(base_url: String) -> ProviderSourceRecord {
    ProviderSourceRecord::new(
        format!("source_{}", Uuid::new_v4().simple()),
        "Synthetic provider".into(),
        base_url,
        WireApi::Responses,
    )
}

#[test]
fn source_targets_read_each_saved_key_once_and_keep_ambiguous_matches() {
    let url = "https://api.example.test/v1";
    let mut reads = Vec::new();
    let targets = SourceImportTargets::read(
        vec![
            ("one".into(), url.into(), "source:one".into()),
            ("two".into(), format!("{url}/"), "source:two".into()),
            ("other-key".into(), url.into(), "source:other-key".into()),
            (
                "missing-key".into(),
                url.into(),
                "source:missing-key".into(),
            ),
        ],
        |secret_ref| {
            reads.push(secret_ref.to_owned());
            Ok(match secret_ref {
                "source:missing-key" => None,
                "source:other-key" => Some("synthetic-other-key".into()),
                _ => Some(API_KEY.into()),
            })
        },
    )
    .unwrap();
    for _ in 0..4 {
        let ambiguous = SourceIdentity::new(url, API_KEY).unwrap();
        let unique = SourceIdentity::new(url, "synthetic-other-key").unwrap();
        let missing = SourceIdentity::new(url, "synthetic-unknown-key").unwrap();
        assert_eq!(
            targets.find(&ambiguous).unwrap_err().code,
            error_codes::RECOVERY_REQUIRED
        );
        assert_eq!(targets.find(&unique).unwrap(), Some("other-key"));
        assert_eq!(targets.find(&missing).unwrap(), None);
    }
    assert_eq!(
        reads,
        [
            "source:one",
            "source:two",
            "source:other-key",
            "source:missing-key"
        ]
    );
}

#[tokio::test]
async fn preview_and_confirm_share_source_identity_but_recheck_saved_keys() {
    let state = state();
    let existing = saved_source(DEFAULT_OPENAI_SOURCE_URL.into());
    secret_store::save(&existing.secret_ref, API_KEY).unwrap();
    state
        .store()
        .unwrap()
        .upsert_source(existing.clone())
        .unwrap();
    let document = json!([
        {"api_key": API_KEY},
        {"api_key": API_KEY, "base_url": format!("{DEFAULT_OPENAI_SOURCE_URL}/")},
        {"api_key": "synthetic-other-key", "base_url": DEFAULT_OPENAI_SOURCE_URL}
    ]);
    let preview = preview_account_import(
        &state,
        ImportPreviewSource::Text(document.to_string()),
        false,
    )
    .await
    .unwrap();
    let rows = &preview.preview.rows;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.selectable));
    assert!(rows[0].existing && rows[1].existing && !rows[2].existing);
    assert!(!rows[0].default_selected && !rows[1].default_selected && rows[2].default_selected);

    let mutation = state.setup_guard().await;
    source_connection::save_source_key(
        &state,
        &existing,
        "synthetic-rotated-key",
        SourceKeyChange::Rotate,
    )
    .await
    .unwrap();
    let confirmed = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: preview.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: rows.iter().map(|row| row.item_id.clone()).collect(),
            add_to_pool: false,
            discover_models: false,
            probe_quota: false,
            models: vec!["synthetic-configured-model".into()],
        },
        &state,
        None,
    )
    .await
    .unwrap();
    drop(mutation);

    let imported = confirmed
        .results
        .iter()
        .map(|result| {
            assert!(result.error.is_none());
            result.source.as_ref().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(imported.len(), 3);
    assert_eq!(imported[0].id, imported[1].id);
    assert_ne!(imported[0].id, imported[2].id);
    assert_ne!(imported[0].id, existing.id);
    assert_ne!(imported[2].id, existing.id);
    let sources = state.store().unwrap().sources().to_vec();
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0], existing);
    assert_eq!(
        secret_store::load(&existing.secret_ref).unwrap().as_deref(),
        Some("synthetic-rotated-key")
    );
    for source in sources {
        secret_store::delete(&source.secret_ref).unwrap();
    }
    cleanup(state).await;
}

#[tokio::test]
async fn reimport_keeps_binding_policy_and_marks_an_incomplete_catalog() {
    let state = state();
    let fail_all = Arc::new(AtomicBool::new(false));
    let fail = fail_all.clone();
    let (root_url, server) = serve(Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| {
            let failed = fail.load(Ordering::SeqCst) || headers.contains_key("x-api-key");
            async move {
                if failed {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({"error": "do-not-store"})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"data": [
                            {"id": "allowed", "supported_endpoint_types": ["responses"]},
                            {"id": "unlisted", "supported_endpoint_types": ["responses"]}
                        ]})),
                    )
                }
            }
        }),
    ))
    .await;
    let mut original = saved_source(format!("{root_url}/v1"));
    original.models = vec!["allowed".into(), "removed".into(), "old-messages".into()];
    original.protocol_bindings = vec![
        SourceProtocolBinding::legacy(WireApi::Responses, &original.models[..2]),
        SourceProtocolBinding::legacy(WireApi::Messages, &original.models[2..]),
    ];
    original.protocol_config = serde_json::from_value(json!({
        "groupOverrides": {"other": "messages"},
        "capabilities": [
            {"modelId": "old-messages", "upstreamWireApi": "messages", "status": "declared",
                "origin": "catalog", "checkedAtMs": 1},
            {"modelId": "allowed", "upstreamWireApi": "responses", "status": "unknown",
                "origin": "manual", "checkedAtMs": 1, "features": {"reasoning": "unsupported"}}
        ]
    }))
    .unwrap();
    original.detected_model_prices.insert(
        "old-messages".into(),
        ApiModelPriceOverride {
            input_micro_usd_per_million: 11,
            output_micro_usd_per_million: 22,
            ..Default::default()
        },
    );
    secret_store::save(&original.secret_ref, API_KEY).unwrap();
    state
        .store()
        .unwrap()
        .upsert_source(original.clone())
        .unwrap();

    let imported = import_catalog(&state, &original.base_url, &["not-observed".into()])
        .await
        .unwrap();

    assert_eq!(imported.id, original.id);
    assert_eq!(imported.models, ["allowed", "unlisted", "old-messages"]);
    assert_eq!(imported.protocol_bindings.len(), 2);
    assert_eq!(imported.protocol_bindings[0].model_ids, ["allowed"]);
    assert_eq!(imported.protocol_bindings[1], original.protocol_bindings[1]);
    assert_eq!(
        imported.protocol_config.group_overrides,
        original.protocol_config.group_overrides
    );
    assert!(
        imported
            .protocol_config
            .capabilities
            .iter()
            .any(|row| row.model_id == "allowed" && row.origin == CapabilityOrigin::Manual)
    );
    assert_eq!(
        imported.detected_model_prices,
        original.detected_model_prices
    );
    assert_eq!(imported.last_test_status.as_deref(), Some("error"));
    assert!(imported.last_test_at.is_some());
    assert_eq!(imported.last_error.as_deref(), Some("models_forbidden"));
    let issue = imported.effective_catalog_issue().unwrap();
    assert_eq!(issue.code, "models_forbidden");
    assert_eq!(issue.status, Some(403));
    assert_eq!(issue.protocol, Some(WireApi::Messages));
    assert!(issue.partial);
    let saved = serde_json::to_string(&imported).unwrap();
    assert!(!saved.contains("do-not-store") && !saved.contains(API_KEY));
    assert_eq!(
        state.store().unwrap().sources(),
        std::slice::from_ref(&imported)
    );

    fail_all.store(true, Ordering::SeqCst);
    let error = import_catalog(&state, &original.base_url, &[])
        .await
        .unwrap_err();
    assert_eq!(error.code, error_codes::SOURCE_MODEL_DISCOVERY_FAILED);
    assert_eq!(state.store().unwrap().sources(), &[imported]);

    secret_store::delete(&original.secret_ref).unwrap();
    server.abort();
    cleanup(state).await;
}

#[tokio::test]
async fn complete_import_catalog_can_resolve_the_source_root_to_v1() {
    let state = state();
    let (root_url, server) = serve(Router::new().route(
        "/v1/models",
        get(|| async { Json(json!({"data": [{"id": "discovered-model"}]})) }),
    ))
    .await;
    let mut original = saved_source(root_url.clone());
    original.models = vec!["old-model".into()];
    secret_store::save(&original.secret_ref, API_KEY).unwrap();
    state
        .store()
        .unwrap()
        .upsert_source(original.clone())
        .unwrap();
    let fence = state
        .store()
        .unwrap()
        .source_refresh_fence(&original.id)
        .unwrap();

    let imported = import_catalog(&state, &root_url, &[]).await.unwrap();

    assert_eq!(imported.id, original.id);
    assert_eq!(imported.base_url, format!("{root_url}/v1"));
    assert_eq!(imported.models, ["discovered-model"]);
    assert_eq!(imported.last_test_status.as_deref(), Some("ok"));
    assert!(imported.last_error.is_none());
    {
        let store = state.store().unwrap();
        assert_eq!(store.sources(), &[imported]);
        assert!(store.ensure_source_refresh_current(&fence).is_err());
    }
    secret_store::delete(&original.secret_ref).unwrap();
    server.abort();
    cleanup(state).await;
}

#[tokio::test]
async fn root_resolution_does_not_duplicate_an_existing_source() {
    let state = state();
    let (root_url, server) = serve(Router::new().route(
        "/v1/models",
        get(|| async { Json(json!({"data": [{"id": "discovered-model"}]})) }),
    ))
    .await;
    let mut existing = saved_source(format!("{root_url}/v1"));
    existing.models = vec!["saved-model".into()];
    existing.use_manual_catalog().unwrap();
    secret_store::save(&existing.secret_ref, API_KEY).unwrap();
    let fence = {
        let mut store = state.store().unwrap();
        store.upsert_source(existing.clone()).unwrap();
        store.source_refresh_fence(&existing.id).unwrap()
    };

    let error = import_catalog(&state, &root_url, &[]).await.unwrap_err();

    assert_eq!(error.code, error_codes::DUPLICATE_ITEM);
    {
        let store = state.store().unwrap();
        assert_eq!(store.sources(), std::slice::from_ref(&existing));
        store.ensure_source_refresh_current(&fence).unwrap();
    }
    secret_store::delete(&existing.secret_ref).unwrap();
    server.abort();
    cleanup(state).await;
}

#[tokio::test]
async fn source_import_rejects_its_own_gateway_without_network_reads() {
    let state = state();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_seen = requests.clone();
    let (root_url, server) = serve(Router::new().fallback(move || {
        requests_seen.fetch_add(1, Ordering::SeqCst);
        async { Json(json!({"data": []})) }
    }))
    .await;
    let port = url::Url::parse(&root_url).unwrap().port().unwrap();
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = port;
        store.replace_gateway(gateway).unwrap();
    }
    for address in [root_url.clone(), format!("{root_url}/v1/models")] {
        let error = import_catalog(&state, &address, &[]).await.unwrap_err();
        assert_eq!(error.code, error_codes::SOURCE_BASE_URL_INVALID);
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert!(state.store().unwrap().sources().is_empty());
    server.abort();
    cleanup(state).await;
}

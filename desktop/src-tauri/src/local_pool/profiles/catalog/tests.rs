use super::*;
use crate::local_pool::models::synthetic_responses_source;
use axum::{Json, Router, http::HeaderMap, routing::get};
use serde_json::{Value, json};
use std::{cell::RefCell, fs};
use zenith_relay_core::{
    CapabilityStatus, ModelTokenLimits, ProtocolFeature, SourceProtocolBinding,
};

const CATALOG_KEY: &str = "synthetic-gateway-key";

async fn serve_catalog(payload: Value) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| {
            assert_eq!(
                headers.get("authorization").unwrap(),
                format!("Bearer {CATALOG_KEY}").as_str()
            );
            let payload = payload.clone();
            async move { Json(payload) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/v1"), server)
}

#[tokio::test]
async fn local_gateway_catalog_bypasses_system_proxy() {
    if crate::tests::run_isolated_proxy_test(concat!(
        module_path!(),
        "::local_gateway_catalog_bypasses_system_proxy"
    ))
    .await
    {
        return;
    }
    let (base_url, server) = serve_catalog(json!({"models":[{"slug":"synthetic-model"}]})).await;
    let result = fetch_pool_catalog(&base_url, CATALOG_KEY, CodexCatalogPurpose::Attach).await;
    server.abort();
    let _ = server.await;
    assert_eq!(result.unwrap().models[0]["slug"], "synthetic-model");
}

#[tokio::test]
async fn local_gateway_catalog_distinguishes_empty_from_malformed_in_both_modes() {
    for (payload, expected_code) in [
        (json!({"models": []}), ErrorCode::PoolModelsUnavailable),
        (json!({"data": []}), ErrorCode::GatewayUnavailable),
        (json!({"models": null}), ErrorCode::GatewayUnavailable),
        (
            json!({
                "models": [{"slug":"synthetic"}],
                "relay_context_limits": {"synthetic":{"input":"invalid"}}
            }),
            ErrorCode::InvalidState,
        ),
    ] {
        let (base_url, server) = serve_catalog(payload).await;
        let attach = fetch_pool_catalog(&base_url, CATALOG_KEY, CodexCatalogPurpose::Attach).await;
        let refresh =
            fetch_pool_catalog(&base_url, CATALOG_KEY, CodexCatalogPurpose::Refresh).await;
        server.abort();
        let _ = server.await;

        let error = attach.unwrap_err();
        assert_eq!(error.code, expected_code);
        if expected_code == ErrorCode::PoolModelsUnavailable {
            assert!(refresh.unwrap().models.is_empty());
            let diagnostic = error.diagnostic.unwrap();
            assert_eq!(diagnostic.reason.as_deref(), Some("empty_model_catalog"));
            assert_eq!(diagnostic.route.as_deref(), Some("/v1/models"));
            assert!(diagnostic.status.is_none());
        } else {
            assert_eq!(refresh.unwrap_err().code, expected_code);
        }
    }
}

#[test]
fn catalog_refresh_targets_direct_source_unless_a_system_gateway_key_owns_it() {
    let source = synthetic_responses_source();
    let id = source.id.as_str();
    let sources = std::slice::from_ref(&source);
    assert!(matches!(
        catalog_refresh_target(id, &[], sources, &ModelMetadataCatalog::empty()),
        Some(CodexCatalogRefreshTarget::DirectSource(input)) if input.models == source.models
    ));
    let system_key = LocalGatewayKeyRecord {
        id: id.into(),
        label: "Local gateway".into(),
        enabled: true,
        system: true,
        secret_ref: "key:source".into(),
        created_at: "2026-08-01T00:00:00Z".into(),
        last_used_at: None,
    };
    assert!(matches!(
        catalog_refresh_target(id, &[system_key], sources, &ModelMetadataCatalog::empty()),
        Some(CodexCatalogRefreshTarget::LocalGateway)
    ));
}

#[test]
fn direct_catalog_requires_an_enabled_native_responses_binding() {
    let mut source = synthetic_responses_source();
    let catalog = ModelMetadataCatalog::empty();
    let check = |source: &ProviderSourceRecord, code| {
        assert_eq!(
            DirectCodexCatalog::from_source(source, &catalog)
                .err()
                .unwrap()
                .code,
            code
        );
        let target =
            catalog_refresh_target(&source.id, &[], std::slice::from_ref(source), &catalog);
        assert!(target.is_none());
    };
    source.enabled = false;
    check(&source, ErrorCode::Conflict);
    source.enabled = true;
    source.wire_api = WireApi::Messages;
    let native = SourceProtocolBinding::legacy(WireApi::Messages, &source.models);
    let mut bridged = native.clone();
    bridged.wire_api = WireApi::Responses;
    bridged.adapter = SourceAdapter::ResponsesToMessages;
    for binding in [native, bridged] {
        source.protocol_bindings = vec![binding];
        check(&source, ErrorCode::InvalidState);
    }
}

#[test]
fn direct_catalog_shares_exact_responses_limits_and_empty_policy() {
    let root = crate::files::test_temp_root("codex-direct-catalog");
    let state = DesktopState::open(root.clone()).unwrap();
    let profile = root.join("profile");
    let mut source = synthetic_responses_source();
    source.wire_api = WireApi::Messages;
    source.models = vec!["messages-only".into(), "model-a".into()];
    source.protocol_bindings = vec![
        SourceProtocolBinding::legacy(WireApi::Messages, &source.models),
        SourceProtocolBinding::legacy(WireApi::Responses, &source.models[1..]),
    ];
    source.protocol_config.capabilities = [(WireApi::Messages, 1000), (WireApi::Responses, 8000)]
        .map(|(protocol, context)| {
            serde_json::from_value(json!({
                "modelId": "model-a", "upstreamWireApi": protocol, "status": "declared",
                "origin": "catalog", "checkedAtMs": 1, "tokenLimits": {"context": context}
            }))
            .unwrap()
        })
        .to_vec();
    let prepare = |source: &ProviderSourceRecord, purpose| {
        DirectCodexCatalog::from_source(source, &state.model_metadata_catalog())?
            .prepare(&state, &profile, purpose)
    };
    for purpose in [CodexCatalogPurpose::Attach, CodexCatalogPurpose::Refresh] {
        let catalog = prepare(&source, purpose).unwrap();
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0]["slug"], "model-a");
        assert_eq!(
            catalog.token_limits["model-a"],
            ModelTokenLimits {
                context: Some(8000),
                ..Default::default()
            }
        );
    }

    source.protocol_config.capabilities[1]
        .features
        .insert(ProtocolFeature::Streaming, CapabilityStatus::Unsupported);
    assert_eq!(
        prepare(&source, CodexCatalogPurpose::Attach)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(
        prepare(&source, CodexCatalogPurpose::Refresh)
            .unwrap()
            .models
            .is_empty()
    );
    assert!(!profile.exists());
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_zenith_source_secret_is_recovered_once() {
    let saved = RefCell::new(None);
    let api_key = load_direct_source_api_key(
        "https://api.zenithmarket.dev/v1/",
        "source:zenith",
        |_| Ok(None),
        || Some("znt_legacy_key".into()),
        |secret_ref, value| {
            saved.replace(Some((secret_ref.to_string(), value.to_string())));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(api_key, "znt_legacy_key");
    assert_eq!(
        saved.into_inner(),
        Some(("source:zenith".into(), "znt_legacy_key".into()))
    );
}

#[test]
fn custom_source_does_not_reuse_the_legacy_zenith_key() {
    let error = load_direct_source_api_key(
        "https://api.example.com/v1",
        "source:custom",
        |_| Ok(None),
        || Some("znt_legacy_key".into()),
        |_, _| panic!("custom source secret must not be synthesized"),
    )
    .unwrap_err();

    assert_eq!(error.code, ErrorCode::NotFound);
}

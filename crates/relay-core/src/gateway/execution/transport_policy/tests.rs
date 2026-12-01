use super::*;
use crate::runtime::{GatewayRuntimeOptions, RuntimeLocalKey, RuntimeSource};
use crate::{GatewayRuntime, LocalGatewayKey, ProviderSource};
use serde_json::json;
use std::sync::Arc;

fn source_route() -> ExecutorRoute {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(ProviderSource {
            id: "source".into(),
            name: "Synthetic source".into(),
            base_url: "https://provider.invalid/v1".into(),
            wire_api: WireApi::Responses,
            api_key: "synthetic-provider-key".into(),
            proxy_url: None,
            models: vec!["synthetic-model".into()],
        })],
        vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
            id: "local".into(),
            secret: "synthetic-local-key".into(),
        })],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime.authenticate_secret("synthetic-local-key").unwrap();
    runtime
        .executor_route(
            "source",
            "synthetic-model",
            &key.scope_snapshot(),
            &[WireApi::Responses],
            false,
        )
        .unwrap()
}

#[test]
fn explicit_lite_validates_the_catalog_without_imposing_serial_calls_on_other_routes() {
    let marker = HeaderValue::from_static("true");
    let parallel = json!({"parallel_tool_calls": true});
    let malformed = json!({"parallel_tool_calls": "true"});
    let mut route = source_route();
    assert_eq!(
        responses_lite_header(&route, &parallel, Some(&marker)),
        Ok(Some(marker.clone()))
    );

    route.account_id = Some("synthetic-account".into());
    assert_eq!(responses_lite_header(&route, &parallel, None), Ok(None));
    assert_eq!(
        responses_lite_header(&route, &parallel, Some(&marker)),
        Err("selected Responses Lite transport does not support parallel_tool_calls: true")
    );
    assert_eq!(
        responses_lite_header(&route, &json!({}), Some(&marker)),
        Ok(Some(marker.clone()))
    );

    route.account_transport = AccountTransport::ExcelBasisPoints;
    assert_eq!(
        responses_lite_header(&route, &parallel, Some(&marker)),
        Ok(None)
    );
    assert_eq!(
        responses_lite_header(&route, &malformed, Some(&marker)),
        Err("responses Lite requires parallel_tool_calls to be a boolean")
    );

    route.account_transport = AccountTransport::Siwc;
    assert_eq!(
        responses_lite_header(&route, &malformed, Some(&marker)),
        Ok(None)
    );
    route.account_transport = AccountTransport::NativeResponses;
    route.client_wire_api = WireApi::Messages;
    assert_eq!(
        responses_lite_header(&route, &malformed, Some(&marker)),
        Ok(None)
    );
}

#[test]
fn siwc_preparation_preserves_explicit_cache_keys_and_limits_derived_keys_to_a_client_context() {
    let request = json!({"input": "synthetic input", "max_output_tokens": 24});
    let mut derived = request.clone();
    assert_eq!(
        prepare_siwc_body(&mut derived, "local", "model", Some("client")).unwrap(),
        Some(true)
    );
    assert!(derived.get("max_output_tokens").is_none());
    assert!(
        derived["prompt_cache_key"]
            .as_str()
            .unwrap()
            .starts_with("relay_")
    );
    let mut repeated = request.clone();
    prepare_siwc_body(&mut repeated, "local", "model", Some("client")).unwrap();
    assert_eq!(derived["prompt_cache_key"], repeated["prompt_cache_key"]);

    let mut no_context = request;
    prepare_siwc_body(&mut no_context, "local", "model", None).unwrap();
    assert!(no_context.get("prompt_cache_key").is_none());
    let mut explicit = json!({"input": "synthetic input", "prompt_cache_key": "caller-key"});
    assert_eq!(
        prepare_siwc_body(&mut explicit, "local", "model", Some("client")).unwrap(),
        None
    );
    assert_eq!(explicit["prompt_cache_key"], "caller-key");
}

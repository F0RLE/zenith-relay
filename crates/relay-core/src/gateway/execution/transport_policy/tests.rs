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
    let mut route = source_route();
    route.attempt.client_context_id = Some("client".into());
    assert_eq!(
        prepare_siwc_body(&mut derived, &mut route, "local", "model", None).unwrap(),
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
    prepare_siwc_body(&mut repeated, &mut route, "local", "model", None).unwrap();
    assert_eq!(derived["prompt_cache_key"], repeated["prompt_cache_key"]);

    let mut explicit = json!({"input": "synthetic input", "prompt_cache_key": "caller-key"});
    assert_eq!(
        prepare_siwc_body(&mut explicit, &mut route, "local", "model", None).unwrap(),
        None
    );
    assert_eq!(explicit["prompt_cache_key"], "caller-key");

    route.attempt.client_context_id = None;
    let mut no_context = request;
    prepare_siwc_body(&mut no_context, &mut route, "local", "model", None).unwrap();
    assert!(no_context.get("prompt_cache_key").is_none());
}

#[test]
fn siwc_compaction_preserves_documented_updates_and_rejects_unproven_tool_overrides() {
    let mut body = json!({
        "input":[
            {"role":"user","content":"Synthetic task"},
            {"type":"configuration_update","reasoning":{"effort":"high"},"text":{"format":{"type":"text"}}},
            {"type":"compaction_trigger"}
        ],
        "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]
    });
    let prepared = prepare_siwc_compaction(&body).unwrap();
    assert!(prepared.summarize());
    assert_eq!(prepared.request(&body)["input"][1], body["input"][1]);
    body["input"][1]["tool_choice"] = json!("required");
    let error = prepare_siwc_compaction(&body).unwrap_err();
    assert_eq!(error.parameter(), Some("input.configuration_update"));
    body["input"].as_array_mut().unwrap().pop();
    assert!(!prepare_siwc_compaction(&body).unwrap().summarize());
}

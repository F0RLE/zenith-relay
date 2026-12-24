use super::*;

fn prepare(
    body: &Value,
    feature: &str,
    stream: bool,
    previous: Option<crate::AdapterContinuationState>,
) -> crate::PreparedAdapterRequest {
    let endpoint = serde_json::from_value(json!({
        "modelId":"test", "upstreamWireApi":"messages", "status":"declared",
        "origin":"manual", "checkedAtMs":1, "features":{"tool_references":feature}
    }))
    .unwrap();
    let capabilities = crate::model_metadata::ModelCapabilities {
        reasoning: Some(false),
        ..Default::default()
    }
    .for_route(Some(&endpoint));
    SourceAdapter::between(WireApi::Responses, WireApi::Messages)
        .unwrap()
        .prepare_request_with_capabilities(
            AdapterRequestContext {
                client_wire_api: WireApi::Responses,
                request: body,
                model: "test",
                stream,
                reasoning_mode: MessagesReasoningMode::Disabled,
                cache_write_ttl: CacheWriteTtl::FiveMinutes,
                previous,
                response_scope: "fixture",
                response_id_seed: "lookup",
            },
            &capabilities,
        )
        .unwrap()
}

#[test]
fn only_confirmed_messages_routes_reference_loaded_current_tools() {
    for stream in [false, true] {
        let original = catalog();
        let first = prepare_search(WireApi::Messages, &original, stream, None, "search");
        let name = callable(first.upstream_body(), WireApi::Messages);
        let first = complete_call(
            first,
            WireApi::Messages,
            stream,
            "call_search",
            &name,
            &json!({"goal":"lookup"}),
            true,
        );
        let mut body = json!({
            "tools":original["tools"],"previous_response_id":first.response_id,
            "input":[{"type":"tool_search_output","execution":"client","status":"completed",
                "call_id":"call_search","tools":[original["tools"][1]]}]
        });
        for feature in ["unknown", "declared", "unsupported"] {
            let prepared = prepare(&body, feature, stream, Some(first.continuation.clone()));
            let wire = prepared.upstream_body().to_string();
            assert!(wire.contains("loaded_tools"));
            assert!(!wire.contains("tool_reference"));
        }
        let next = prepare(&body, "confirmed", stream, Some(first.continuation.clone()));
        let wire = next.upstream_body();
        let deferred = wire["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["defer_loading"] == true)
            .unwrap_or_else(|| panic!("missing deferred tool: {wire}"));
        let alias = deferred["name"].as_str().unwrap().to_owned();
        assert!(deferred.get("cache_control").is_none());
        let result = &wire["messages"].as_array().unwrap().last().unwrap()["content"][0];
        assert_eq!(result["tool_use_id"], "call_search");
        assert_eq!(
            result["content"],
            json!([{"type":"tool_reference","tool_name":alias}])
        );
        assert_eq!(
            wire.to_string()
                .matches("synthetic-original-schema")
                .count(),
            1
        );
        assert!(!wire.to_string().contains("synthetic-never-loaded"));
        let crate::PreparedAdapterRequest::Translated { request } = &next else {
            panic!("expected a conversion");
        };
        let receipt = serde_json::to_value(request.diagnostics()).unwrap();
        assert_eq!(
            receipt,
            json!({
                "from":"responses", "to":"messages", "restoredNativeTurns":1,
                "callableFunctions":2, "deferredMessageTools":1
            })
        );
        let completed = complete_call(
            next,
            WireApi::Messages,
            stream,
            "call_lookup",
            &alias,
            &json!({"id":7}),
            false,
        );
        assert_eq!(completed.response_body["output"][0]["namespace"], "records");
        body["tools"] = json!([original["tools"][0]]);
        let revoked = prepare(&body, "confirmed", stream, Some(first.continuation));
        let wire = revoked.upstream_body().to_string();
        assert!(!wire.contains("tool_reference"));
        assert!(!wire.contains("synthetic-original-schema"));
    }
}

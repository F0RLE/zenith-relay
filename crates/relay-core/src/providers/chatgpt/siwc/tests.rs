use super::*;

#[test]
fn siwc_null_output_limit_means_no_client_cap() {
    let request = json!({"input":"Synthetic input","max_output_tokens":null});
    assert!(validate_siwc_client_request(&request).is_ok());
    let mut prepared = request.clone();
    assert!(!prepare_siwc_request(&mut prepared).unwrap().limit_omitted);
    assert!(prepared.get("max_output_tokens").is_none());
    let mut absent = json!({"input":"Synthetic input"});
    prepare_siwc_request(&mut absent).unwrap();
    assert_eq!(prepared, absent);
    assert_eq!(request["max_output_tokens"], Value::Null);
}

#[test]
fn output_limit_omission_is_automatic_validated_and_scoped() {
    for limit in [json!(1), json!(1024)] {
        let request = json!({"input":"Synthetic input","max_output_tokens":limit,
                "reasoning":{"effort":"high"},"prompt_cache_options":{"ttl":"30m"}});
        assert!(validate_siwc_client_request(&request).is_ok());
        let mut compatible = request.clone();
        let prepared = prepare_siwc_request(&mut compatible).unwrap();
        assert!(prepared.limit_omitted);
        assert!(compatible.get("max_output_tokens").is_none());
        assert_eq!(compatible["reasoning"], request["reasoning"]);
        assert_eq!(
            compatible["prompt_cache_options"],
            request["prompt_cache_options"]
        );
    }
    for limit in [json!(0), json!(-1), json!(1.5), json!("1024"), json!({})] {
        let mut request = json!({"input":[],"max_output_tokens":limit});
        let original = request.clone();
        let error = prepare_siwc_request(&mut request).unwrap_err();
        assert_eq!(error.parameter(), Some("max_output_tokens"));
        assert_eq!(error.code(), crate::error_codes::ADAPTER_INVALID_REQUEST);
        assert_eq!(request, original);
    }
    for (field, value) in [
        ("temperature", json!(0.5)),
        ("max_tool_calls", json!(2)),
        ("tools", json!([{"type":"tool_search"}])),
        ("previous_response_id", json!("synthetic-foreign-response")),
    ] {
        let mut request = json!({"input":[],"max_output_tokens":1024});
        request[field] = value;
        let original = request.clone();
        assert!(prepare_siwc_request(&mut request).is_err());
        assert_eq!(request, original);
    }
}

#[test]
fn websocket_generate_is_mapped_without_creating_an_unrequested_generation() {
    for generate in [false, true] {
        let mut request = json!({"model":"gpt-6.1-sol","input":[],"generate":generate,
                "prompt_cache_options":{"mode":"explicit","ttl":"30m"}});
        prepare_siwc_request(&mut request).unwrap();
        assert!(request.get("generate").is_none());
        assert_eq!(request["prompt_cache_options"]["mode"], "explicit");
        assert_eq!(request["prompt_cache_options"]["ttl"], "30m");
        assert_eq!(
            request.pointer("/prompt_cache_options/prewarm"),
            (!generate).then_some(&Value::Bool(true))
        );
    }
    for invalid in [Value::Null, json!("false"), json!(0)] {
        let mut request = json!({"input":[],"generate":invalid});
        let original = request.clone();
        assert!(prepare_siwc_request(&mut request).is_err());
        assert_eq!(request, original);
    }
    let mut request = json!({"input":[],"generate":false,"prompt_cache_options":[]});
    let original = request.clone();
    assert!(prepare_siwc_request(&mut request).is_err());
    assert_eq!(request, original);
}
#[test]
fn sends_bearer_without_codex_workspace_or_session_headers() {
    let mut headers = reqwest::header::HeaderMap::new();
    for name in [
        "authorization",
        "content-type",
        "chatgpt-account-id",
        "x-codex-turn-state",
        "cookie",
        "openai-beta",
        "originator",
    ] {
        headers.insert(name, "synthetic".parse().unwrap());
    }
    sanitize_siwc_headers(&mut headers);
    assert_eq!(headers.len(), 2);
    assert!(headers.contains_key("authorization"));
}
#[test]
fn preserves_call_result_history_and_bare_tool_identity() {
    let mut request = json!({"model":"synthetic", "input":[{"type":"function_call","name":"lookup","call_id":"call_1","arguments":"{}"},{"type":"function_call_output","call_id":"call_1","output":"ok"}], "tools":[{"type":"function","name":"lookup","parameters":{"type":"object","additionalProperties":false}}], "stream":false});
    let history = request["input"].clone();
    let tool = request["tools"][0].clone();
    let prepared = prepare_siwc_request(&mut request).unwrap();
    assert_eq!(
        prepared.tool_turn,
        SiwcToolTurn::Ordinary { prepended: true }
    );
    assert_eq!(
        request["input"][0],
        json!({"type":"additional_tools","role":"developer","tools":[tool]})
    );
    assert_eq!(request["input"][1], history[0]);
    assert_eq!(request["input"][2], history[1]);
    assert_eq!(request["stream"], true);
    assert_eq!(request["store"], false);
}
#[test]
fn preserves_custom_and_namespaced_tools_without_duplicate_insertion() {
    let tool = json!({"type":"custom","name":"edit","format":{"type":"text"}});
    let namespace = json!({"type":"namespace","name":"files","tools":[{
        "type":"function","name":"read","parameters":{"type":"object"}
    }]});
    let history = json!([
        {"type":"custom_tool_call","name":"edit","call_id":"call_edit","input":"Synthetic patch"},
        {"type":"custom_tool_call_output","call_id":"call_edit","output":"Synthetic result"}
    ]);
    let choice = json!({"type":"custom","name":"edit"});
    let mut request = json!({"input":history,"tools":[tool,namespace],"tool_choice":choice});
    prepare_siwc_request(&mut request).unwrap();
    assert_eq!(
        request["input"],
        json!([
            {"type":"additional_tools","role":"developer","tools":[tool]},
            history[0],history[1]
        ])
    );
    assert_eq!(request["tools"], json!([namespace]));
    assert_eq!(request["tool_choice"], choice);
    let prepared = request.clone();
    let replay = prepare_siwc_request(&mut request).unwrap();
    assert_eq!(replay.tool_turn, SiwcToolTurn::Other);
    assert_eq!(request, prepared);
}
#[test]
fn appends_only_new_tools_after_existing_loading_history() {
    let lookup = json!({"type":"function","name":"lookup","parameters":{"type":"object"}});
    let edit = json!({"type":"custom","name":"edit","format":{"type":"text"}});
    let history = json!([
        {"role":"developer","content":"Synthetic stable context"},
        {"type":"additional_tools","role":"developer","tools":[lookup]},
        {"type":"function_call","name":"lookup","call_id":"call_1","arguments":"{}"},
        {"type":"function_call_output","call_id":"call_1","output":"Synthetic result"},
        {"role":"user","content":"Synthetic next turn"}
    ]);
    let mut request = json!({"input":history,"tools":[lookup,edit],
            "tool_choice":{"type":"custom","name":"edit"},
            "prompt_cache_options":{"mode":"implicit","ttl":"30m"}});
    prepare_siwc_request(&mut request).unwrap();
    let input = request["input"].as_array().unwrap();
    assert_eq!(&input[..5], history.as_array().unwrap());
    assert_eq!(
        input[5],
        json!({"type":"additional_tools","role":"developer","tools":[edit]})
    );
    assert_eq!(request["tools"], json!([]));
    assert_eq!(
        request["tool_choice"],
        json!({"type":"custom","name":"edit"})
    );
    assert_eq!(
        request["prompt_cache_options"],
        json!({"mode":"implicit","ttl":"30m"})
    );
    let prepared = request.clone();
    prepare_siwc_request(&mut request).unwrap();
    assert_eq!(request, prepared);
}
#[test]
fn repeated_current_catalog_does_not_rewrite_or_duplicate_history() {
    let first = json!({"type":"function","name":"first","parameters":{"type":"object"}});
    let second = json!({"type":"custom","name":"second","format":{"type":"text"}});
    let history = json!([
        {"type":"additional_tools","role":"developer","tools":[first]},
        {"role":"user","content":"Synthetic first turn"},
        {"type":"additional_tools","role":"developer","tools":[second]},
        {"role":"user","content":"Synthetic next turn"}
    ]);
    let mut request = json!({"input":history,"tools":[second,first]});
    prepare_siwc_request(&mut request).unwrap();
    assert_eq!(request["input"], history);
}
#[test]
fn current_tool_overrides_latest_history_without_changing_earlier_definitions() {
    let old = json!({"type":"function","name":"lookup","description":"Synthetic old schema","parameters":{"type":"object"}});
    let updated = json!({"type":"function","name":"lookup","description":"Synthetic updated schema","parameters":{"type":"object","required":["value"],"properties":{"value":{"type":"string"}}}});
    for current in [&old, &updated] {
        let history = json!([
            {"type":"additional_tools","role":"developer","tools":[old]},
            {"role":"user","content":"Synthetic first turn"},
            {"type":"additional_tools","role":"developer","tools":[updated]},
            {"role":"user","content":"Synthetic next turn"}
        ]);
        let mut request = json!({"input":history,"tools":[current]});
        prepare_siwc_request(&mut request).unwrap();
        let input = request["input"].as_array().unwrap();
        assert_eq!(&input[..4], history.as_array().unwrap());
        if current == &updated {
            assert_eq!(input.len(), 4);
        } else {
            assert_eq!(
                input[4],
                json!({"type":"additional_tools","role":"developer","tools":[current]})
            );
        }
    }
}
#[test]
fn preserves_legacy_calls_missing_a_tool_loading_item() {
    let lookup = json!({"type":"function","name":"lookup","parameters":{"type":"object"}});
    let edit = json!({"type":"custom","name":"edit","format":{"type":"text"}});
    let history = json!([
        {"type":"additional_tools","role":"developer","tools":[lookup]},
        {"type":"custom_tool_call","name":"edit","call_id":"call_edit","input":"Synthetic edit"},
        {"type":"custom_tool_call_output","call_id":"call_edit","output":"Synthetic result"}
    ]);
    let mut request = json!({"input":history,"tools":[lookup,edit]});
    prepare_siwc_request(&mut request).unwrap();
    assert_eq!(
        request["input"][0],
        json!({"type":"additional_tools","role":"developer","tools":[edit]})
    );
    assert_eq!(
        &request["input"].as_array().unwrap()[1..],
        history.as_array().unwrap()
    );
}
#[test]
fn current_schema_property_order_is_not_lost_during_deduplication() {
    let old = json!({"type":"function","name":"lookup","parameters":{
        "type":"object","properties":{"first":{"type":"string"},"second":{"type":"string"}}
    }});
    let current = json!({"type":"function","name":"lookup","parameters":{
        "type":"object","properties":{"second":{"type":"string"},"first":{"type":"string"}}
    }});
    let mut request = json!({"input":[{"type":"additional_tools","role":"developer","tools":[old]}],"tools":[current]});
    prepare_siwc_request(&mut request).unwrap();
    assert_eq!(request["input"].as_array().unwrap().len(), 2);
    let properties = request["input"][1]["tools"][0]["parameters"]["properties"]
        .as_object()
        .unwrap();
    assert_eq!(
        properties.keys().map(String::as_str).collect::<Vec<_>>(),
        ["second", "first"]
    );
}
#[test]
fn admission_validation_is_read_only_and_matches_preparation() {
    for request in [
        json!({"input":"Synthetic input"}),
        json!({"input":[],"generate":false}),
        json!({"input":[],"tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]}),
        json!({"input":null}),
        json!({"input":[],"max_output_tokens":1024}),
        json!({"input":[{"role":"system","content":"Synthetic instructions"}]}),
        json!({"input":[{"role":"user","content":[{"type":"input_audio"}]}]}),
        json!({"input":[],"tools":[{"type":"tool_search"}]}),
    ] {
        let original = request.clone();
        let validation = validate_siwc_client_request(&request);
        assert_eq!(request, original);
        let mut prepared = request;
        let preparation = prepare_siwc_request(&mut prepared);
        assert_eq!(validation.is_ok(), preparation.is_ok());
        if let Err(error) = validation {
            let prepared_error = preparation.unwrap_err();
            assert_eq!(error.code(), prepared_error.code());
            assert_eq!(error.parameter(), prepared_error.parameter());
            assert_eq!(prepared, original);
        }
    }
}

#[test]
fn only_translated_persistent_requests_allow_one_hosted_clock() {
    let body = json!({"model":"gpt-future","input":[],
            "reasoning":{"experimental":{"persistent":{"deadline":"24h"}}},
            "tools":[{"type":"clock"}]});
    assert!(validate_siwc_client_request(&body).is_err());
    assert!(prepare_siwc_request(&mut body.clone()).is_ok());
    for (path, value) in [
        ("/tools", json!([{"type":"clock"},{"type":"clock"}])),
        ("/tools", json!([{"type":"clock","name":"other"}])),
        ("/model", json!("")),
        ("/reasoning/experimental/persistent/deadline", json!("1h")),
        (
            "/input",
            json!([{"type":"additional_tools","tools":[{"type":"clock"}]}]),
        ),
    ] {
        let mut invalid = body.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(prepare_siwc_request(&mut invalid).is_err());
    }
    let mut fixed = body;
    fixed["reasoning"]["effort"] = json!("max");
    assert!(prepare_siwc_request(&mut fixed).is_err());
}

#[test]
fn rejects_semantic_loss_and_hosted_tools() {
    for field in [
        "temperature",
        "metadata",
        "max_output_tokens",
        "previous_response_id",
        "conversation",
        "store",
    ] {
        let mut request = json!({"input":[]});
        request[field] = json!(true);
        let original = request.clone();
        assert!(prepare_siwc_request(&mut request).is_err(), "{field}");
        assert_eq!(request, original);
    }
    for kind in [
        "tool_search",
        "mcp",
        "computer",
        "code_interpreter",
        "image_generation",
        "file_search",
        "programmatic_tool_calling",
    ] {
        assert!(prepare_siwc_request(&mut json!({"input":[], "tools":[{"type":kind}]})).is_err());
    }
}

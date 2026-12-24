use super::*;

#[test]
fn large_text_preserves_canonical_bytes_and_input_accounting() {
    let uri = "/v1/responses".parse().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[7; 32]);
    let prefix = "x".repeat(64 * 1024);
    for suffix in [
        "",
        "разные языки ✓ 🦀",
        "\t\r\u{0}\u{1f}",
        "\n",
        r#"\u0022"#,
        r#"","store":true,"input":"other"#,
    ] {
        let input = format!("{prefix}{suffix}");
        let encoded = serde_json::to_string(&input).unwrap();
        let raw = format!(r#"{{"input":{encoded},"model":"fixture","max_output_tokens":16}}"#);
        let expected = format!(
            r#"{{"model":"fixture","input":{encoded},"max_output_tokens":16,"stream":false,"store":false}}"#
        );
        let admitted = HostedTextRequest::parse_for_key(&uri, raw.as_bytes(), &key).unwrap();
        let checked = HostedTextRequest::parse(&uri, admitted.body()).unwrap();
        assert_eq!(admitted.input_bytes, input.len());
        assert_eq!(checked.input_bytes, input.len());
        assert_eq!(admitted.body(), expected.as_bytes());
        assert_eq!(checked.body(), admitted.body());
    }
}

#[test]
fn native_images_and_json_output_require_the_same_profile_for_count_and_generation() {
    use crate::ProtocolFeature::{FunctionTools, Images, StructuredOutput};
    let uri = "/v1/messages".parse().unwrap();
    let count_uri = "/v1/messages/count_tokens".parse().unwrap();
    let count = |value: &Value| {
        HostedTokenCount::parse(
            WireApi::Messages,
            &count_uri,
            value.to_string().into(),
            None,
        )
    };
    let generate = |value: &Value, stream: bool| {
        let mut turn = value.clone();
        turn["max_tokens"] = json!(1024);
        turn["stream"] = json!(stream);
        HostedTextRequest::parse(&uri, turn.to_string().as_bytes())
    };
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let image =
        json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}});
    let body = json!({
        "model":"fixture",
        "messages":[
            {"role":"user","content":[image]},
            {"role":"assistant","content":[{"type":"tool_use","name":"lookup","input":{},"id":"t"}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":[image]}]}
        ],
        "output_config":{"format":{"type":"json_schema","schema":{"type":"object","properties":{
            "b":{"type":"string"},"a":{"type":"integer"}},"additionalProperties":false}}}
    });
    let wanted = BTreeSet::from([Images, FunctionTools, StructuredOutput]);
    let padding = 2 * (65536 - data.len());
    let tokens = count(&body).unwrap();
    assert_eq!(tokens.input_bytes(), body.to_string().len() + padding);
    assert_eq!(tokens.message_features(), Some(&wanted));
    let beta_uri = "/v1/messages/count_tokens?beta=true".parse().unwrap();
    let with_beta = |value: &Value, beta: &str| {
        HostedTokenCount::parse(
            WireApi::Messages,
            &beta_uri,
            value.to_string().into(),
            Some(beta),
        )
    };
    let count_flag = "token-counting-2024-11-01";
    let schema = "structured-outputs-2025-12-15";
    let effort = "effort-2025-11-24";
    assert!(with_beta(&body, count_flag).is_ok());
    assert!(with_beta(&body, &format!("{schema}, {count_flag}")).is_ok());
    for invalid in [
        schema.to_owned(),
        format!("{count_flag}, {count_flag}"),
        format!("{count_flag}, {effort}"),
        format!("{count_flag}, oauth-2025-04-20"),
        format!("{count_flag},"),
    ] {
        assert!(with_beta(&body, &invalid).is_err());
    }
    let mut both = body.clone();
    both["output_config"]["effort"] = json!("high");
    assert!(with_beta(&both, &format!("{effort},{count_flag},{schema}")).is_ok());
    for stream in [false, true] {
        let parsed = generate(&body, stream).unwrap();
        assert_eq!(parsed.http_features(), &wanted);
        assert_eq!(parsed.input_bytes, parsed.body().len() + padding);
        assert!(parsed.accepts_messages_beta(Some("structured-outputs-2025-12-15")));
        assert!(!parsed.accepts_messages_beta(Some("fast-mode-2026-02-01")));
        let forwarded: Value = serde_json::from_slice(parsed.body()).unwrap();
        assert_eq!(forwarded["messages"], body["messages"]);
        assert_eq!(
            forwarded["output_config"].to_string(),
            body["output_config"].to_string()
        );
        let rechecked = HostedTextRequest::parse(&uri, parsed.body()).unwrap();
        assert_eq!(rechecked.body(), parsed.body());
        assert_eq!(rechecked.input_bytes, parsed.input_bytes);
    }
    for (pointer, invalid) in [
        ("/messages/0/role", json!("assistant")),
        (
            "/messages/0/content/0/source",
            json!({"type":"url","url":"https://example.test/image"}),
        ),
        ("/messages/0/content/0/source/data", json!("not_valid")),
        (
            "/messages/0/content/0/source/media_type",
            json!("image/webp"),
        ),
        (
            "/messages/2/content/0/content",
            json!(vec![image.clone(); 4]),
        ),
        ("/output_config", json!({})),
        ("/output_config/format", Value::Null),
        ("/output_config/format/type", json!("json_object")),
        ("/output_config/format/schema/type", json!("string")),
        (
            "/output_config/format",
            json!({"type":"json_schema","schema":{"type":"object"},"other":true}),
        ),
    ] {
        let mut bad = body.clone();
        *bad.pointer_mut(pointer).unwrap() = invalid;
        assert!(count(&bad).is_err(), "{pointer}");
        assert!(generate(&bad, false).is_none(), "{pointer}");
    }
    let mut prewarm = body;
    prewarm["max_tokens"] = json!(0);
    prewarm["cache_control"] = json!({"type":"ephemeral"});
    assert!(HostedTextRequest::parse(&uri, prewarm.to_string().as_bytes()).is_none());
    let strict = json!({"model":"fixture","messages":[{"role":"user","content":"OK"}],
        "tools":[{"name":"check","strict":true,"input_schema":{"type":"object"}}]});
    assert_eq!(
        count(&strict).unwrap().message_features(),
        Some(&[StructuredOutput, FunctionTools].into())
    );
}

#[test]
fn messages_affinity_is_an_ephemeral_scoped_hint_not_part_of_the_supplier_body() {
    let uri = "/v1/messages".parse().unwrap();
    let first = hmac::Key::new(hmac::HMAC_SHA256, &[1; 32]);
    let other = hmac::Key::new(hmac::HMAC_SHA256, &[2; 32]);
    let empty = HeaderMap::new();
    let mut headers = HeaderMap::new();
    headers.insert("x-claude-code-session-id", "parent".parse().unwrap());
    let parse = |v: &Value, key, headers| {
        HostedTextRequest::parse_http(&uri, v.to_string().as_bytes(), key, headers).unwrap()
    };
    let mut body =
        json!({"model":"fixture","max_tokens":32,"messages":[{"role":"user","content":"OK"}]});
    let initial = parse(&body, &first, &headers);
    let hint = initial.cache_routing_key().unwrap();
    assert!(parse(&body, &first, &empty).cache_routing_key().is_none());
    let mut unrelated = HeaderMap::new();
    unrelated.insert("x-codex-installation-id", "desktop".parse().unwrap());
    assert!(
        parse(&body, &first, &unrelated)
            .cache_routing_key()
            .is_none()
    );
    assert_ne!(
        parse(&body, &other, &headers).cache_routing_key(),
        Some(hint)
    );
    body["metadata"] = json!({"user_id":r#"{"session_id":"parent"}"#});
    let metadata = parse(&body, &first, &empty);
    assert_eq!(metadata.cache_routing_key(), Some(hint));
    assert_eq!(metadata.body(), initial.body());
    assert!(
        HostedTextRequest::parse(&uri, metadata.body())
            .unwrap()
            .cache_routing_key()
            .is_none()
    );
    body["metadata"]["user_id"] = json!(r#"{"session_id":"child","parent_session_id":"parent"}"#);
    body["messages"][0]["content"] = json!("Compacted.");
    body["stream"] = json!(true);
    let child = parse(&body, &first, &empty);
    assert_eq!(child.cache_routing_key(), Some(hint));
    assert!(!String::from_utf8_lossy(child.body()).contains("parent"));
    body["model"] = json!("different");
    assert_ne!(parse(&body, &first, &empty).cache_routing_key(), Some(hint));
    body["thread"] = json!({"type":"create"});
    assert!(parse(&body, &first, &empty).cache_routing_key().is_none());
    body.as_object_mut().unwrap().shift_remove("thread");
    body["stream"] = json!(false);
    body["max_tokens"] = json!(0);
    body["cache_control"] = json!({"type":"ephemeral"});
    assert!(parse(&body, &first, &empty).cache_routing_key().is_none());
    let mut anonymous = json!({"model":"fixture","max_tokens":32,"messages":[
        {"role":"user","content":"Synthetic opening long enough to retain this route."}]});
    let prefix = parse(&anonymous, &first, &empty)
        .cache_routing_key()
        .unwrap();
    anonymous["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"assistant","content":"OK"}));
    assert_eq!(
        parse(&anonymous, &first, &empty).cache_routing_key(),
        Some(prefix)
    );
    assert_ne!(
        parse(&anonymous, &other, &empty).cache_routing_key(),
        Some(prefix)
    );
    for bad in [
        json!({"other":true}),
        json!({"user_id":"a".repeat(8193)}),
        Value::Null,
    ] {
        anonymous["metadata"] = bad;
        assert!(HostedTextRequest::parse(&uri, anonymous.to_string().as_bytes()).is_none());
    }
}

#[test]
fn messages_native_tools_share_count_and_generation_validation() {
    use crate::ProtocolFeature::{FunctionTools, ParallelToolCalls, Reasoning, ToolChoice};
    let uri = "/v1/messages".parse().unwrap();
    let count_uri = "/v1/messages/count_tokens".parse().unwrap();
    let count = |value: &Value| {
        hosted_token_count_model(WireApi::Messages, &count_uri, value.to_string().as_bytes())
    };
    let generate = |value: &Value| {
        let mut turn = value.clone();
        turn["max_tokens"] = json!(2048);
        HostedTextRequest::parse(&uri, turn.to_string().as_bytes())
    };
    let body = json!({
        "model":"fixture",
        "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{
            "z":{"type":"integer"},"a":{"type":"string"}}},
            "cache_control":{"type":"ephemeral","ttl":"1h"}}],
        "tool_choice":{"type":"auto","disable_parallel_tool_use":false},
        "thinking":{"type":"enabled","budget_tokens":1024,"display":"omitted"},
        "cache_control":{"type":"ephemeral","ttl":"5m"},
        "messages":[
            {"role":"user","content":"start"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"","signature":"signed"},
                {"type":"redacted_thinking","data":"opaque"},
                {"type":"tool_use","name":"lookup","id":"call_1","input":{"z":1}},
                {"type":"tool_use","name":"lookup","id":"call_2","input":{"z":2}}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"call_2","content":"two"},
                {"type":"tool_result","tool_use_id":"call_1","is_error":true,
                    "content":[{"type":"text","text":"error"}]}
            ]}
        ]
    });
    assert_eq!(count(&body).unwrap(), "fixture");
    let parsed = generate(&body).unwrap();
    assert_eq!(
        parsed.http_features(),
        &[FunctionTools, ToolChoice, ParallelToolCalls, Reasoning].into()
    );
    let mut serial = body.clone();
    serial["tool_choice"]["disable_parallel_tool_use"] = json!(true);
    assert_eq!(
        generate(&serial).unwrap().http_features(),
        &[FunctionTools, ToolChoice, Reasoning].into()
    );
    assert!(parsed.accepts_messages_beta(Some("extended-cache-ttl-2025-04-11")));
    for flag in [
        "oauth-2025-04-20",
        "unknown",
        "effort-2025-11-24",
        "extended-cache-ttl-2025-04-11,fast-mode-2026-02-01",
        MESSAGES_THREAD_BETA,
    ] {
        assert!(!parsed.accepts_messages_beta(Some(flag)));
    }
    assert_eq!(parsed.cache_policy, 3);
    assert_eq!(parsed.input_bytes, parsed.body().len());
    let rechecked = HostedTextRequest::parse(&uri, parsed.body()).unwrap();
    assert_eq!(rechecked.body(), parsed.body());
    let forwarded: Value = serde_json::from_slice(parsed.body()).unwrap();
    assert_eq!(forwarded["tools"].to_string(), body["tools"].to_string());
    assert_eq!(forwarded["messages"], body["messages"]);
    for (pointer, invalid) in [
        ("/messages/1/content/0/signature", json!("")),
        ("/messages/1/content/1/data", Value::Null),
        ("/messages/1/content/3/id", json!("call_1")),
        ("/messages/2/content/1/tool_use_id", json!("call_2")),
        ("/messages/2/content/0/tool_use_id", json!("unknown")),
        ("/messages/2/role", json!("assistant")),
        ("/tools/0/cache_control/ttl", json!("30m")),
        ("/tools/0/input_schema/type", json!("string")),
        (
            "/tools/0",
            json!({"type":"web_search_20250305","name":"web_search"}),
        ),
        ("/tool_choice/disable_parallel_tool_use", Value::Null),
        ("/thinking/display", Value::Null),
        ("/tool_choice", json!({"type":"tool","name":"unknown"})),
        ("/tool_choice", json!({"type":"tool","name":"lookup"})),
        ("/tool_choice", json!({"type":"any"})),
        (
            "/tool_choice",
            json!({"type":"none","disable_parallel_tool_use":false}),
        ),
        ("/thinking/budget_tokens", json!(23)),
    ] {
        let mut bad = body.clone();
        *bad.pointer_mut(pointer).unwrap() = invalid;
        assert!(generate(&bad).is_none(), "{pointer}");
        assert!(count(&bad).is_err(), "{pointer}");
    }
    let mut too_large = body;
    too_large["thinking"]["budget_tokens"] = json!(2048);
    assert!(generate(&too_large).is_none());
}

#[test]
fn namespaced_messages_keep_ids_in_json_and_require_a_registered_router() {
    use crate::{ProviderSource, gateway::hosted::HostedTextRuntime, providers::keys};
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let model = "org/fixture:fast";
    for stream in [false, true] {
        let body = hosted_probe_body(WireApi::Messages, model, "Test", 64, stream);
        let uri = "/v1/messages".parse().unwrap();
        let request = HostedTextRequest::parse(&uri, body.to_string().as_bytes()).unwrap();
        assert_eq!(request.model, model);
        assert_eq!(request.stream, stream);
    }
    for (endpoint, expected) in [
        (keys::HF_MESSAGES, true),
        (keys::OPENROUTER_MESSAGES, true),
        (
            "https://router.huggingface.co.example.test/v1/messages",
            false,
        ),
        ("https://api.anthropic.com/v1/messages", false),
    ] {
        let source = ProviderSource {
            id: "fixture".into(),
            name: "Fixture".into(),
            base_url: endpoint.into(),
            api_key: "fixture-key".into(),
            proxy_url: None,
            wire_api: WireApi::Messages,
            models: vec![model.into()],
        };
        assert_eq!(
            HostedTextRuntime::new(source, client.clone()).is_ok(),
            expected
        );
    }
}

#[test]
fn hosted_probes_follow_the_supported_native_paths_and_output_limits() {
    let model = "fixture-model";
    for wire in WireApi::ALL_NATIVE {
        for stream in [false, true] {
            let body = hosted_probe_body(wire, model, "Reply with OK.", 64, stream);
            let uri = hosted_text_path(wire, model, stream)
                .unwrap()
                .parse()
                .unwrap();
            let request = HostedTextRequest::parse(&uri, body.to_string().as_bytes()).unwrap();
            assert_eq!((request.wire, request.model.as_str()), (wire, model));
            assert_eq!((request.max_output_tokens, request.stream), (64, stream));
        }
    }
}

#[test]
fn hosted_chat_reserves_metered_sse_without_changing_the_client_preference() {
    let wire = WireApi::ChatCompletions;
    let uri = "/v1/chat/completions".parse().unwrap();
    let mut body = hosted_probe_body(wire, "publisher/text-v1", "Fixture", 64, true);
    body["stream_options"] = json!({"include_usage":false,"include_obfuscation":false});
    let prepare = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
    let prepared = prepare(&body).unwrap();
    assert!(!prepared.chat_include_usage());
    let limit = prepared.input_bytes;
    let upstream = prepared.into_supplier_body(None, limit).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&upstream).unwrap()["stream_options"],
        json!({"include_usage":true,"include_obfuscation":false})
    );
    body["max_tokens"] = json!(16);
    assert!(prepare(&body).is_none(), "ambiguous output cap");
    body.as_object_mut()
        .unwrap()
        .shift_remove("max_completion_tokens");
    assert!(prepare(&body).is_some(), "legacy output cap");
    body["n"] = json!(2);
    assert!(prepare(&body).is_none());
}

#[test]
fn converted_messages_require_portable_controls_and_a_complete_call_transcript() {
    let uri = "/v1/messages".parse().unwrap();
    let parse = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    let mut body = hosted_probe_body(WireApi::Messages, "fixture", "Check", 64, true);
    assert!(parse(&body).unwrap().supports_http_conversion());
    body["tools"] = json!([{"name":"echo","input_schema":{"type":"object"}}]);
    body["tool_choice"] = json!({"type":"tool","name":"echo"});
    let parsed = parse(&body).unwrap();
    assert!(parsed.supports_http_conversion() && !parsed.tool_history);
    body["messages"] = json!([
        {"role":"user","content":"Check"},
        {"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"echo","input":{}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"done"}]}
    ]);
    let parsed = parse(&body).unwrap();
    assert!(parsed.supports_http_conversion() && parsed.tool_history);
    for (field, value) in [
        ("stop_sequences", json!(["stop"])),
        ("cache_control", json!({"type":"ephemeral"})),
        ("output_config", json!({"effort":"high"})),
        (
            "tool_choice",
            json!({"type":"auto","disable_parallel_tool_use":true}),
        ),
    ] {
        let mut native_only = body.clone();
        native_only[field] = value;
        assert!(!parse(&native_only).unwrap().supports_http_conversion());
    }
    body["tools"][0]["strict"] = json!(true);
    assert!(!parse(&body).unwrap().supports_http_conversion());
    body["messages"][2]["content"][0]["tool_use_id"] = json!("other");
    assert!(parse(&body).is_none());
}

#[test]
fn hosted_chat_binds_ordered_functions_and_complete_tool_history_only() {
    use crate::ProtocolFeature::{FunctionTools, ToolChoice};
    let uri = "/v1/chat/completions".parse().unwrap();
    let prepare = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    let mut body = hosted_probe_body(WireApi::ChatCompletions, "fixture", "Check", 64, true);
    body["tools"] = json!([{"type":"function","function":{"name":"lookup","parameters":{
        "type":"object","properties":{"z":{"type":"string"},"a":{"type":"integer"}}
    }}}]);
    let text = prepare(&body).unwrap();
    assert_eq!(text.http_features(), &BTreeSet::from([FunctionTools]));
    assert!(text.supports_http_conversion() && !text.tool_history);
    assert_eq!(text.body(), body.to_string().as_bytes());
    body["tool_choice"] = json!({"type":"function","function":{"name":"lookup"}});
    let call =
        json!({"type":"function","id":"call_1","function":{"name":"lookup","arguments":"{}"}});
    body["messages"] = json!([
        {"role":"user","content":"Check"},
        {"role":"assistant","content":null,"tool_calls":[call]},
        {"role":"tool","tool_call_id":"call_1","content":"ready"}
    ]);
    let text = prepare(&body).unwrap();
    assert!(text.supports_http_conversion() && text.tool_history);
    assert_eq!(
        text.http_features(),
        &BTreeSet::from([FunctionTools, ToolChoice])
    );
    for case in [
        "orphan",
        "missing",
        "duplicate",
        "reused",
        "args",
        "duplicate_key",
        "undeclared",
        "no_tools",
        "strict",
        "parallel",
        "name",
        "reasoning",
        "obfuscation",
    ] {
        let mut invalid = body.clone();
        match case {
            "orphan" => invalid["messages"][2]["tool_call_id"] = "other".into(),
            "missing" => {
                invalid["messages"].as_array_mut().unwrap().pop();
            }
            "duplicate" => invalid["messages"]
                .as_array_mut()
                .unwrap()
                .push(body["messages"][2].clone()),
            "reused" => invalid["messages"][1]["tool_calls"] = json!([call, call]),
            "args" => {
                invalid["messages"][1]["tool_calls"][0]["function"]["arguments"] = "[]".into()
            }
            "duplicate_key" => {
                invalid["messages"][1]["tool_calls"][0]["function"]["arguments"] =
                    r#"{"a":1,"a":2}"#.into()
            }
            "undeclared" => invalid["tool_choice"]["function"]["name"] = "other".into(),
            "no_tools" => {
                invalid.as_object_mut().unwrap().shift_remove("tools");
            }
            "strict" => invalid["tools"][0]["function"]["strict"] = true.into(),
            "parallel" => invalid["parallel_tool_calls"] = true.into(),
            "name" => invalid["messages"][0]["name"] = "other".into(),
            "reasoning" => invalid["reasoning_effort"] = "low".into(),
            "obfuscation" => invalid["stream_options"]["include_obfuscation"] = true.into(),
            _ => unreachable!(),
        }
        assert!(prepare(&invalid).is_none(), "{case}");
    }
}

#[test]
fn hosted_interactions_keeps_full_text_history_without_storage() {
    let model = "fixture-model";
    let mut body = hosted_probe_body(WireApi::GeminiInteractions, model, "Fixture", 64, false);
    body["input"] = json!([
        {"type":"user_input","content":[{"type":"text","text":"One"}]},
        {"type":"model_output","content":[{"type":"text","text":"Two"}]},
        {"type":"user_input","content":[{"type":"text","text":"Three"}]},
    ]);
    for path in ["/v1/interactions", "/v1beta/interactions"] {
        let uri = path.parse().unwrap();
        let prepare = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
        for explicit in [false, true] {
            let mut request = body.clone();
            request.as_object_mut().unwrap().remove("store");
            if explicit {
                request["store"] = json!(false);
            }
            let prepared = prepare(&request).unwrap();
            let upstream: Value = serde_json::from_slice(prepared.body()).unwrap();
            assert_eq!(upstream["input"], body["input"]);
            assert_eq!(upstream["store"], false);
        }
    }
}

#[test]
fn hosted_interactions_rejects_unscoped_server_state_and_empty_tools() {
    let body = hosted_probe_body(
        WireApi::GeminiInteractions,
        "fixture-model",
        "One",
        64,
        false,
    );
    for path in ["/v1/interactions", "/v1beta/interactions"] {
        let uri = path.parse().unwrap();
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[7; 32]);
        let prepare = |body: &Value| {
            HostedTextRequest::parse_for_key(&uri, body.to_string().as_bytes(), &key).ok()
        };
        assert!(prepare(&body).is_some());
        for (field, value) in [
            ("previous_interaction_id", json!("id-other")),
            ("continuation_token", json!("not-this-route")),
            ("store", json!(true)),
            ("background", json!(true)),
            ("tools", json!([])),
        ] {
            let mut request = body.clone();
            request[field] = value;
            assert!(prepare(&request).is_none(), "{field}");
        }
    }
}

#[test]
fn stored_interactions_bind_dialog_model_key_checkpoint_and_complete_call_group() {
    use super::super::HostedGeminiToken;
    let uri = "/v1/interactions".parse().unwrap();
    let parse = |body: &Value, dialog: &str, key: u8| {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", dialog.parse().unwrap());
        HostedTextRequest::parse_http(
            &uri,
            body.to_string().as_bytes(),
            &hmac::Key::new(hmac::HMAC_SHA256, &[key; 32]),
            &headers,
        )
        .ok()
    };
    let body = json!({"model":"fixture","store":true,"input":"first",
        "generation_config":{"max_output_tokens":64}});
    let first = parse(&body, "thread", 1).unwrap();
    assert!(!first.supports_http_conversion());
    let scope = first.gemini_continuation().unwrap();
    assert!(scope.resume_key().is_none());
    let token = |reply: Value| scope.bind(HostedGeminiToken::interaction(&reply).unwrap());
    let calls = token(json!({"id":"id","status":"requires_action","steps":[
        {"type":"function_call","id":"a","name":"echo"},
        {"type":"function_call","id":"b","name":"echo"}]}));
    let mut next = body.clone();
    next["previous_interaction_id"] = json!("id");
    next["input"] = json!([
        {"type":"function_result","call_id":"a","name":"echo","result":"A"},
        {"type":"function_result","call_id":"b","name":"echo","result":"B"}]);
    let resume = |body: &Value, dialog, key| {
        parse(body, dialog, key).and_then(|t| t.gemini_continuation()?.resume_key())
    };
    assert_eq!(resume(&next, "thread", 1), Some(calls));
    assert_ne!(resume(&next, "other", 1), Some(calls));
    assert_ne!(resume(&next, "thread", 2), Some(calls));
    next["input"].as_array_mut().unwrap().reverse();
    assert_ne!(resume(&next, "thread", 1), Some(calls));
    next["input"] = json!("next");
    let completed = token(json!({"id":"id","status":"completed"}));
    assert_eq!(resume(&next, "thread", 1), Some(completed));
    next["model"] = json!("other");
    assert_ne!(resume(&next, "thread", 1), Some(completed));
    next["model"] = json!("fixture");
    next["continuation_token"] = json!("checkpoint");
    assert!(parse(&next, "thread", 1).is_none());
    next.as_object_mut().unwrap().remove("input");
    let checkpoint = token(json!({"id":"id","status":"requires_continuation",
        "continuation_token":"checkpoint"}));
    assert_eq!(resume(&next, "thread", 1), Some(checkpoint));
    next["continuation_token"] = json!("wrong");
    assert_ne!(resume(&next, "thread", 1), Some(checkpoint));
    next["store"] = json!(false);
    assert!(parse(&next, "thread", 1).is_none());
}

#[test]
fn hosted_interactions_converts_only_complete_unsigned_tool_history() {
    let uri = "/v1beta/interactions".parse().unwrap();
    let parse = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
    let mut body = json!({"model":"fixture","input":"hello",
        "tools":[{"type":"function","name":"echo","parameters":{"type":"object"}}],
        "generation_config":{"max_output_tokens":64,
            "tool_choice":{"allowed_tools":{"mode":"any","tools":["echo"]}}}});
    let first = parse(&body).unwrap();
    assert!(first.supports_http_conversion() && !first.tool_history);
    assert_eq!(first.http_features().len(), 2);
    body["input"] = json!([
        {"type":"user_input","content":[{"type":"text","text":"hello"}]},
        {"type":"function_call","name":"echo","id":"call_one","arguments":{}},
        {"type":"function_result","name":"echo","call_id":"call_one","result":"done"}
    ]);
    let next = parse(&body).unwrap();
    assert!(next.supports_http_conversion() && next.tool_history);
    let normalized: Value = serde_json::from_slice(next.body()).unwrap();
    assert_eq!(normalized["store"], false);
    assert_eq!(parse(&normalized).unwrap().body(), next.body());
    for (path, invalid) in [
        ("/input/2/name", json!("wrong")),
        ("/input/2/call_id", json!("wrong")),
        ("/input/1/arguments", json!("{}")),
        ("/input/2/type", json!("thought")),
        (
            "/generation_config/tool_choice/allowed_tools/tools",
            json!(["wrong"]),
        ),
    ] {
        let mut tampered = body.clone();
        *tampered.pointer_mut(path).unwrap() = invalid;
        assert!(parse(&tampered).is_none(), "{path}");
    }
    for field in ["signature", "thought"] {
        let mut tampered = body.clone();
        tampered["input"][1][field] = json!("foreign");
        assert!(parse(&tampered).is_none());
    }
    let mut thinking = body.clone();
    thinking["generation_config"]["thinking_level"] = json!("high");
    assert!(parse(&thinking).is_none());
    body["input"].as_array_mut().unwrap().pop();
    assert!(parse(&body).is_none());
}

#[test]
fn claude_can_replay_native_text_with_empty_metadata() {
    let uri = "/v1/messages".parse().unwrap();
    let parse = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
    let mut body = json!({
        "model":"fixture","max_tokens":64,"cache_control":null,
        "thread":{"type":"create"},
        "messages":[
            {"role":"user","content":"Start"},
            {"role":"assistant","content":[{"type":"text","text":"OK","cache_control":null,"citations":null}]},
            {"role":"user","content":"Continue"}
        ]
    });
    for citations in [Value::Null, json!([])] {
        body["messages"][1]["content"][0]["citations"] = citations;
        let prepared = parse(&body).unwrap();
        let wire: Value = serde_json::from_slice(prepared.body()).unwrap();
        assert_eq!(wire["messages"], body["messages"]);
        assert_eq!(prepared.cache_policy, 0);
    }
    body["messages"][1]["content"][0]["citations"] =
        json!([{"type":"char_location","cited_text":"fixture"}]);
    assert!(parse(&body).is_none());
}

#[test]
fn native_stop_sequences_validate_without_rewriting() {
    let stops = json!(["<END>", "  Стоп\n", "a", "b", "c"]);
    for (path, pointer, mut body) in [
        (
            "/v1/messages",
            "/stop_sequences",
            json!({"model":"fixture","messages":[{"role":"user","content":"Start"}],
                    "max_tokens":64,"stream":true,"stop_sequences":stops}),
        ),
        (
            "/v1beta/models/fixture:streamGenerateContent?alt=sse",
            "/generationConfig/stopSequences",
            json!({"contents":[{"parts":[{"text":"Start"}]}],
                    "generationConfig":{"maxOutputTokens":64,"stopSequences":stops}}),
        ),
    ] {
        let uri = path.parse().unwrap();
        let parse = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
        let prepared = parse(&body).unwrap();
        let wire: Value = serde_json::from_slice(prepared.body()).unwrap();
        assert_eq!(wire.pointer(pointer), Some(&stops));
        assert_eq!(prepared.max_output_tokens, 64);
        let gemini = prepared.wire == WireApi::Gemini;
        assert_eq!(prepared.gemini_can_stop_empty, gemini);
        for invalid in [Value::Null, json!("END"), json!([""]), json!(["END", 1])] {
            *body.pointer_mut(pointer).unwrap() = invalid;
            assert!(parse(&body).is_none());
        }
        *body.pointer_mut(pointer).unwrap() = json!(["a", "b", "c", "d", "e", "f"]);
        assert_eq!(parse(&body).is_some(), !gemini);
        *body.pointer_mut(pointer).unwrap() = json!([]);
        assert!(!parse(&body).unwrap().gemini_can_stop_empty);
    }
}

#[test]
fn long_multiturn_history_fits_all_three_http_protocols() {
    let text = "Тестовая история. ".repeat(3000);
    for (path, value) in [
        (
            "/v1/responses",
            json!({"model":"fixture","input":[{"role":"user","content":text},
                {"role":"assistant","content":"Записано."},{"role":"user","content":"Что дальше?"}],
                "max_output_tokens":1024}),
        ),
        (
            "/v1/messages",
            json!({"model":"fixture","messages":[{"role":"user","content":text},
                {"role":"assistant","content":"Записано."},{"role":"user","content":"Что дальше?"}],
                "max_tokens":1024}),
        ),
        (
            "/v1beta/models/fixture:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":text}]},
                {"role":"model","parts":[{"text":"Записано."}]},{"role":"user","parts":[{"text":"Что дальше?"}]}],
                "generationConfig":{"maxOutputTokens":1024}}),
        ),
    ] {
        let bytes = serde_json::to_vec(&value).unwrap();
        assert!(bytes.len() > 64 * 1024);
        let text = HostedTextRequest::parse(&path.parse().unwrap(), &bytes).unwrap();
        assert!(text.input_bytes > 64 * 1024);
        assert_eq!(text.max_output_tokens, 1024);
    }
}

#[test]
fn raw_and_normalized_limits_are_inclusive() {
    let uri = "/v1/responses".parse().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let request = |suffix: &str| {
        let prefix = r#"{"model":"fixture","input":""#;
        format!(
            "{prefix}{}{suffix}",
            "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
        )
    };
    let mut at_cap = request(r#"","max_output_tokens":1024,"stream":false,"store":false}"#);
    let parse = |raw: &str| HostedTextRequest::parse_for_key(&uri, raw.as_bytes(), &key);
    assert_eq!(parse(&at_cap).unwrap().body().len(), HOSTED_TEXT_BODY_BYTES);
    at_cap.push(' ');
    assert_eq!(parse(&at_cap).err(), Some(HostedRequestError::TooLarge));
    let grows_with_defaults = request(r#"","max_output_tokens":1024}"#);
    assert_eq!(
        parse(&grows_with_defaults).err(),
        Some(HostedRequestError::TooLarge)
    );
}

#[test]
fn websocket_reports_normalized_overflow_in_both_modes() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let prefix = r#"{"type":"response.create","model":"fixture","input":""#;
    let suffix = r#"","max_output_tokens":1024,"stream_id":"a","prompt_cache_key":"a"}"#;
    let raw = format!(
        "{prefix}{}{suffix}",
        "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
    );
    // Defaults and cache-key namespacing can expand an in-limit event.
    for parse in [HostedSocketTurn::parse, HostedSocketTurn::parse_native] {
        let error = parse(raw.as_bytes(), &key).err().unwrap();
        assert_eq!((error.status, error.code), (413, "relay_request_too_large"));
        assert_eq!(error.stream_id.as_deref(), Some("a"));
    }
}

#[test]
fn native_tool_schema_obeys_json_value_budget_even_under_the_byte_limit() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let zeros = "0,".repeat(MAX_JSON_VALUES);
    let raw = format!(
        r#"{{"type":"response.create","model":"fixture","input":"Hi",
            "max_output_tokens":8,"tools":[{{"type":"function","name":"fixture",
            "parameters":{{"enum":[{zeros}0]}}}}]}}"#
    );
    assert!(raw.len() < HOSTED_TEXT_BODY_BYTES);
    assert!(HostedSocketTurn::parse_native(raw.as_bytes(), &key).is_err());
}

#[test]
fn hosted_socket_transport_fields_never_reach_the_supplier() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let parse = |raw: &[u8]| HostedSocketTurn::parse(raw, &key);
    let raw = br#"{"type":"response.create","stream_id":"a.b","relay_idempotency_key":"once",
            "model":"fixture","max_output_tokens":8,"input":"continue","previous_response_id":null,
            "generate":true,"tools":[]}"#;
    let turn = parse(raw).ok().unwrap();
    assert_eq!(turn.stream_id.as_deref(), Some("a.b"));
    assert_eq!(turn.operation.as_deref(), Some("once"));
    assert!(turn.previous_response_id.is_none());
    let http = br#"{"model":"fixture","input":"continue","max_output_tokens":8,"stream":true,"store":false}"#;
    assert_eq!(turn.text.body(), http);
    let parent = parse(
        br#"{"type":"response.create","model":"fixture",
            "max_output_tokens":8,"input":"continue","previous_response_id":"resp_fixture"}"#,
    )
    .ok()
    .unwrap();
    assert_eq!(parent.previous_response_id.as_deref(), Some("resp_fixture"));
    assert_eq!(parent.text.body(), http);
    assert_eq!(
        parse(br#"{"type":"response.create","stream_id":"a","stream_id":"b"}"#)
            .err()
            .unwrap()
            .stream_id,
        None
    );
    for (extra, param) in [
        (r#""generate":false"#, Some("generate")),
        (
            r#""previous_response_id":123"#,
            Some("previous_response_id"),
        ),
        (
            r#""relay_idempotency_key":"with space""#,
            Some("relay_idempotency_key"),
        ),
        (r#""stream":true"#, None),
        (r#""store":true"#, None),
    ] {
        let raw = format!(
            r#"{{"type":"response.create","model":"fixture","input":"hi",
                "max_output_tokens":8,"stream_id":"lane",{extra}}}"#
        );
        let rejected = parse(raw.as_bytes()).err().unwrap();
        assert_eq!(rejected.stream_id.as_deref(), Some("lane"));
        assert_eq!(rejected.param, param);
    }
}

#[test]
fn hosted_native_socket_warmup_rejects_a_generation_budget() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    for field in [
        r#""generate":false"#,
        r#""prompt_cache_options":{"prewarm":true}"#,
        r#""prompt_cache_options":{"prewarm":true},"generate":false"#,
    ] {
        let fields =
            format!(r#""type":"response.create","model":"fixture","input":"prefix",{field}"#);
        let warmup = format!("{{{fields}}}");
        let with_budget = format!(r#"{{{fields},"max_output_tokens":8}}"#);
        assert!(HostedSocketTurn::parse_native(with_budget.as_bytes(), &key).is_err());
        assert_eq!(
            HostedSocketTurn::parse_native(warmup.as_bytes(), &key)
                .ok()
                .unwrap()
                .text
                .max_output_tokens,
            0
        );
    }
    let contradictory = br#"{"type":"response.create","model":"fixture","input":"prefix",
            "prompt_cache_options":{"prewarm":true},"generate":true}"#;
    assert!(HostedSocketTurn::parse_native(contradictory, &key).is_err());
}

#[test]
fn hosted_native_socket_accepts_null_cache_fields_as_omitted() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let parse = |raw: &[u8]| HostedSocketTurn::parse_native(raw, &key).ok().unwrap();
    let omitted = parse(
        br#"{"type":"response.create","model":"fixture",
            "input":"Hi","max_output_tokens":8}"#,
    );
    let explicit = parse(
        br#"{"type":"response.create","model":"fixture",
            "input":"Hi","max_output_tokens":8,"generate":true,
            "prompt_cache_options":null,"prompt_cache_key":null}"#,
    );
    assert_eq!(explicit.text.body(), omitted.text.body());
    assert_eq!(explicit.text.cache_policy, 0);
    assert_eq!(explicit.text.max_output_tokens, 8);
}

#[test]
fn hosted_native_socket_can_generate_from_a_parent_without_new_items() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let mut body = json!({"type":"response.create","model":"fixture","max_output_tokens":8});
    for input in [false, true] {
        if input {
            body["input"] = json!([]);
        }
        body["previous_response_id"] = Value::Null;
        let payload = serde_json::to_vec(&body).unwrap();
        assert!(HostedSocketTurn::parse_native(&payload, &key).is_err());
        body["previous_response_id"] = json!("resp_fixture");
        let payload = serde_json::to_vec(&body).unwrap();
        let turn = HostedSocketTurn::parse_native(&payload, &key).ok().unwrap();
        assert_eq!(turn.previous_response_id.as_deref(), Some("resp_fixture"));
        assert_eq!(turn.text.max_output_tokens, 8);
    }
}

#[test]
fn hosted_native_socket_replays_direct_call_ids_and_ordered_text_results() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let parse =
        |body: &Value| HostedSocketTurn::parse_native(&serde_json::to_vec(body).unwrap(), &key);
    let body = json!({
        "type":"response.create","model":"fixture","max_output_tokens":16,
        "input":[
            {"role":"user","content":"Look up."},
            {"type":"function_call","id":"fc_fixture","call_id":"call_fixture","name":"lookup",
                "arguments":"{}","status":"completed","caller":{"type":"direct"},"async":false},
            {"type":"function_call_output","id":null,"call_id":"call_fixture","status":"completed",
                "caller":null,"name":"lookup","output":[
                    {"type":"input_text","text":"First.","prompt_cache_breakpoint":null},
                    {"type":"input_text","text":"Second.",
                        "prompt_cache_breakpoint":{"mode":"explicit","ttl":"12h"}}]}
        ]
    });
    let turn = parse(&body).ok().unwrap();
    let sent: Value = serde_json::from_slice(turn.text.body()).unwrap();
    assert_eq!(sent["input"], body["input"]);
    assert_eq!(turn.text.websocket_terms(&key).unwrap().0, 2);
    assert_eq!(turn.text.cache_policy, 3);
    for (field, invalid) in [
        ("output", json!([])),
        (
            "output",
            json!([{"type":"input_image","image_url":"https://example.invalid"}]),
        ),
        ("call_id", Value::Null),
        (
            "caller",
            json!({"type":"program","caller_id":"prog_fixture"}),
        ),
        ("status", json!("in_progress")),
    ] {
        let mut bad = body.clone();
        bad["input"][2][field] = invalid;
        assert!(parse(&bad).is_err(), "{field}");
    }
    for (field, invalid) in [
        (
            "caller",
            json!({"type":"program","caller_id":"prog_fixture"}),
        ),
        ("async", json!(true)),
    ] {
        let mut bad = body.clone();
        bad["input"][1][field] = invalid;
        assert!(parse(&bad).is_err(), "{field}");
    }
}

#[test]
fn hosted_cache_labels_are_key_scoped_identically_for_http_and_socket() {
    let first = hmac::Key::new(hmac::HMAC_SHA256, &[0x11; 32]);
    let other = hmac::Key::new(hmac::HMAC_SHA256, &[0x22; 32]);
    let uri = "/v1/responses".parse().unwrap();
    let mut value = json!({
        "model":"fixture","input":"Stable prefix.","max_output_tokens":8,
        "prompt_cache_key":"integration/alpha","stream":true
    });
    let http = |key, v: &Value| {
        HostedTextRequest::parse_for_key(&uri, &serde_json::to_vec(v).unwrap(), key)
    };
    let a = http(&first, &value).unwrap();
    let b = http(&other, &value).unwrap();
    assert_ne!(a.body(), b.body());
    let scoped: Value = serde_json::from_slice(a.body()).unwrap();
    assert!(crate::is_ascii_token(
        scoped["prompt_cache_key"].as_str().unwrap(),
        64
    ));
    assert_ne!(scoped["prompt_cache_key"], value["prompt_cache_key"]);
    assert_eq!(
        HostedTextRequest::parse(&uri, a.body()).unwrap().body(),
        a.body()
    );
    value.as_object_mut().unwrap().shift_remove("stream");
    value["type"] = json!("response.create");
    let turn = HostedSocketTurn::parse(&serde_json::to_vec(&value).unwrap(), &first)
        .ok()
        .unwrap();
    assert_eq!(turn.text.body(), a.body());
    value.as_object_mut().unwrap().shift_remove("type");
    for invalid in [
        json!(""),
        json!("\n"),
        json!("\u{0085}"),
        json!("é".repeat(33)),
        json!({}),
    ] {
        value["prompt_cache_key"] = invalid;
        assert_eq!(
            http(&first, &value).err(),
            Some(HostedRequestError::Invalid)
        );
    }
}

#[test]
fn hosted_responses_routing_key_is_scoped_and_only_for_generation() {
    let first = hmac::Key::new(hmac::HMAC_SHA256, &[0x11; 32]);
    let other = hmac::Key::new(hmac::HMAC_SHA256, &[0x22; 32]);
    let uri = Uri::from_static("/v1/responses");
    let mut body = json!({
        "model":"fixture","input":"Stable prefix.","max_output_tokens":8,
        "prompt_cache_key":"integration/alpha"
    });
    let routing_key = |key, body: &Value| {
        HostedTextRequest::parse_for_key(&uri, &serde_json::to_vec(body).unwrap(), key)
            .unwrap()
            .cache_routing_key()
    };
    let matched = routing_key(&first, &body);
    assert!(matched.is_some());
    assert_ne!(matched, routing_key(&other, &body));
    let mut stream = body.clone();
    stream["stream"] = json!(true);
    assert_eq!(matched, routing_key(&first, &stream));
    stream["model"] = json!("other-model");
    assert_ne!(matched, routing_key(&first, &stream));
    stream["model"] = body["model"].clone();
    stream["prompt_cache_key"] = json!("different-label");
    assert_ne!(matched, routing_key(&first, &stream));
    stream["prompt_cache_key"] = Value::Null;
    assert_eq!(routing_key(&first, &stream), None);

    body["prompt_cache_options"] = json!({"mode":"explicit"});
    assert_eq!(routing_key(&first, &body), None);
    body.as_object_mut()
        .unwrap()
        .shift_remove("max_output_tokens");
    body["prompt_cache_options"] = json!({"prewarm":true});
    assert_eq!(routing_key(&first, &body), None);
}

#[test]
fn hosted_responses_uses_published_model_ids_in_all_transports() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    let uri = Uri::from_static("/v1/responses");
    let count_uri = Uri::from_static("/v1/responses/input_tokens");
    for (model, valid) in [
        ("fixture/model:variant", true),
        ("", false),
        ("/fixture", false),
        ("fixture with spaces", false),
        ("fixture\n", false),
    ] {
        let mut body = json!({"model":model,"input":"Hi","max_output_tokens":8});
        let payload = serde_json::to_vec(&body).unwrap();
        assert_eq!(HostedTextRequest::parse(&uri, &payload).is_some(), valid);
        let count = serde_json::to_vec(&json!({"model":model,"input":"Hi"})).unwrap();
        assert_eq!(
            hosted_token_count_model(WireApi::Responses, &count_uri, &count).is_ok(),
            valid
        );
        body["type"] = json!("response.create");
        let payload = serde_json::to_vec(&body).unwrap();
        assert_eq!(HostedSocketTurn::parse(&payload, &key).is_ok(), valid);
        assert_eq!(
            HostedSocketTurn::parse_native(&payload, &key).is_ok(),
            valid
        );
    }
}

#[test]
fn hosted_responses_sizes_full_history_and_preserves_the_legacy_body() {
    let uri = "/v1/responses".parse().unwrap();
    let raw =
        br#"{"model":"fixture","input":"hi","max_output_tokens":16,"stream":false,"store":false}"#;
    let prior = HostedTextRequest::parse(&uri, raw).unwrap();
    assert_eq!(prior.body(), raw);
    assert_eq!(prior.input_bytes, 2);
    let reset =
        br#"{"model":"fixture","input":"hi","max_output_tokens":16,"previous_response_id":null}"#;
    assert_eq!(HostedTextRequest::parse(&uri, reset).unwrap().body(), raw);

    let history = json!({
        "model":"fixture","stream":true,"max_output_tokens":16,"instructions":"Be brief. ✓",
        "input":[
            {"role":"user","content":[{"type":"input_text","text":"Hi"}]},
            {"type":"message","role":"assistant","content":"Ready ✓","phase":"final_answer"},
            {"role":"user","content":"Continue."}
        ]
    });
    let request = HostedTextRequest::parse(&uri, &serde_json::to_vec(&history).unwrap()).unwrap();
    assert_eq!(request.input_bytes, request.body().len());
    assert!(request.stream);
    let body: Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(body["input"], history["input"]);
    assert_eq!(body["instructions"], history["instructions"]);
    assert_eq!(body["store"], false);

    let with_instruction = br#"{"model":"fixture","input":"hi","max_output_tokens":16,"instructions":"qualify all instructions"}"#;
    let request = HostedTextRequest::parse(&uri, with_instruction).unwrap();
    assert_eq!(request.input_bytes, request.body().len());
}

#[test]
fn hosted_responses_replays_native_refusal_parts_in_order() {
    let uri = "/v1/responses".parse().unwrap();
    let count = "/v1/responses/input_tokens".parse().unwrap();
    let input = json!([
        {"role":"user","content":"Hello."},
        {"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
            "phase":"final_answer","content":[
                {"type":"output_text","text":"I can explain.","annotations":[]},
                {"type":"refusal","refusal":"Не могу выполнить эту просьбу."}]},
        {"role":"user","content":"Continue."}
    ]);
    let assert_input = |request: HostedTextRequest| {
        let sent: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(sent["input"], input);
    };
    let mut body = json!({"model":"fixture","input":input});
    let raw = serde_json::to_vec(&body).unwrap();
    assert_eq!(
        hosted_token_count_model(WireApi::Responses, &count, &raw).as_deref(),
        Ok("fixture")
    );
    body["max_output_tokens"] = json!(16);
    for stream in [false, true] {
        body["stream"] = json!(stream);
        assert_input(HostedTextRequest::parse(&uri, &serde_json::to_vec(&body).unwrap()).unwrap());
    }
    body.as_object_mut().unwrap().shift_remove("stream");
    body["type"] = json!("response.create");
    let frame = serde_json::to_vec(&body).unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
    assert_input(HostedSocketTurn::parse(&frame, &key).ok().unwrap().text);
    let native = HostedSocketTurn::parse_native(&frame, &key).ok().unwrap();
    assert_input(native.text);
}

#[test]
fn hosted_responses_does_not_accept_provider_state_or_remote_media() {
    let uri = "/v1/responses".parse().unwrap();
    for extra in [
        json!({"previous_response_id":"resp_foreign"}),
        json!({"store":true}),
        json!({"input":[{"type":"item_reference","id":"msg_foreign"}]}),
        json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"https://example.test"}]}]}),
        json!({"input":[{"role":"user","content":[{"type":"output_text","text":"wrong role","annotations":[]}]}]}),
        json!({"input":[{"role":"user","content":"Hi","phase":null}]}),
        json!({"input":[]}),
    ] {
        let mut body = hosted_probe_body(WireApi::Responses, "fixture", "hi", 8, false);
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(
            HostedTextRequest::parse(&uri, &serde_json::to_vec(&body).unwrap()).is_none(),
            "{extra}"
        );
    }
    assert!(HostedTextRequest::parse(&uri,
            br#"{"model":"fixture","max_output_tokens":8,"input":[{"role":"user","content":"first","content":"second"}]}"#
        ).is_none());
}

#[test]
fn http_responses_bounds_inline_images_and_preserves_the_payload() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let uri = "/v1/responses".parse().unwrap();
    let image = json!({"type":"input_image","image_url":png,"detail":"high"});
    let mut body = json!({"model":"fixture","max_output_tokens":64,"input":[
        {"role":"user","content":[{"type":"input_text","text":"Describe."},image]}
    ]});
    let parse = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    for stream in [false, true] {
        body["stream"] = json!(stream);
        let parsed = parse(&body).unwrap();
        assert!(parsed.input_bytes >= 65536);
        assert!(
            parsed
                .http_features()
                .contains(&crate::ProtocolFeature::Images)
        );
        let forwarded: Value = serde_json::from_slice(parsed.body()).unwrap();
        assert_eq!(forwarded["input"], body["input"]);
        let reparsed = parse(&forwarded).unwrap();
        assert_eq!(reparsed.input_bytes, parsed.input_bytes);
        assert_eq!(reparsed.body(), parsed.body());
    }
    for url in [
        "file:///fixture",
        "data:image/png;base64,broken!",
        "data:image/png;base64,YQ==",
    ] {
        let mut invalid = body.clone();
        invalid["input"][0]["content"][1]["image_url"] = json!(url);
        assert!(parse(&invalid).is_none());
    }
    body["input"][0]["role"] = json!("assistant");
    assert!(parse(&body).is_none());
    body["input"][0]["role"] = json!("user");
    body["input"][0]["content"] = json!(vec![image; 5]);
    assert!(parse(&body).is_none());
}

#[test]
fn http_function_turns_bind_results_and_meter_the_complete_schema() {
    use crate::ProtocolFeature::{FunctionTools, Reasoning, ToolChoice};
    let uri = "/v1/responses".parse().unwrap();
    let parse = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    let mut body = json!({"model":"fixture","input":"Look up.","max_output_tokens":64,
        "tools":[{"type":"function","name":"lookup","parameters":{"type":"object",
            "properties":{"b":{"type":"boolean"},"a":{"type":"string"}}}}],
        "tool_choice":{"type":"function","name":"lookup"},"parallel_tool_calls":false,
        "reasoning":{"effort":"high"}});
    let first = parse(&body).unwrap();
    assert_eq!(first.input_bytes, first.body().len());
    assert_eq!(
        *first.http_features(),
        BTreeSet::from([FunctionTools, ToolChoice, Reasoning])
    );
    let call = json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{}"});
    let result = json!({"type":"function_call_output","call_id":"call_1","output":"OK"});
    body["input"] = json!([{"role":"user","content":"Look up."},call,result]);
    body["stream"] = json!(true);
    body["tool_choice"] = json!("auto");
    let next = parse(&body).unwrap();
    let forwarded: Value = serde_json::from_slice(next.body()).unwrap();
    assert_eq!(forwarded["input"], body["input"]);
    assert_eq!(forwarded["tools"].to_string(), body["tools"].to_string());
    assert_eq!(forwarded["parallel_tool_calls"], false);
    assert_eq!(forwarded["reasoning"]["effort"], "high");
    assert_eq!(parse(&forwarded).unwrap().body(), next.body());
    for bad in [
        json!([result]),
        json!([call]),
        json!([call, result, result]),
        json!([call, call, result]),
    ] {
        let mut invalid = body.clone();
        invalid["input"] = bad;
        assert!(parse(&invalid).is_none());
    }
    let mut frame = body.clone();
    frame.as_object_mut().unwrap().shift_remove("stream");
    frame["type"] = json!("response.create");
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x51; 32]);
    assert!(HostedSocketTurn::parse(frame.to_string().as_bytes(), &key).is_err());
    body["tools"][0]["type"] = json!("web_search");
    assert!(parse(&body).is_none());
}

#[test]
fn http_reasoning_replay_preserves_opaque_state_and_requires_the_matching_profile() {
    let uri = "/v1/responses".parse().unwrap();
    let parse = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    let mut body = json!({"model":"fixture","input":"Hi","max_output_tokens":32,
        "tools":[],"tool_choice":"auto","include":[]});
    let plain = parse(&body).unwrap();
    assert!(plain.http_features().is_empty());
    assert_eq!(plain.input_bytes, 2);
    body["include"] = json!(["reasoning.encrypted_content"]);
    let expected = BTreeSet::from([crate::ProtocolFeature::Reasoning]);
    assert_eq!(parse(&body).unwrap().http_features(), &expected);
    body["include"] = json!(["file_search_call.results"]);
    assert!(parse(&body).is_none());
    body.as_object_mut().unwrap().shift_remove("include");
    body["input"] = json!([{"role":"user","content":"Hi"},
        {"type":"reasoning","id":"rs_fixture","encrypted_content":"opaque","summary":[]}]);
    let replay = parse(&body).unwrap();
    assert_eq!(replay.http_features(), &expected);
    let forwarded: Value = serde_json::from_slice(replay.body()).unwrap();
    assert_eq!(forwarded["input"], body["input"]);
    body["input"][1]["encrypted_content"] = json!("");
    assert!(parse(&body).is_none());
}

#[test]
fn hosted_prewarm_is_json_only_and_requires_writable_cache() {
    let parse = |path: &str, body: &Value| {
        HostedTextRequest::parse(&path.parse().unwrap(), &serde_json::to_vec(body).unwrap())
    };
    let mut responses = json!({
        "model":"fixture","input":"Stable prefix.","prompt_cache_options":{"prewarm":true,"ttl":"12h"}
    });
    let request = parse("/v1/responses", &responses).unwrap();
    assert_eq!((request.max_output_tokens, request.cache_policy), (0, 2));
    let body: Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(
        body["prompt_cache_options"],
        responses["prompt_cache_options"]
    );
    assert!(body.get("max_output_tokens").is_none());

    for budget in [json!(8), Value::Null] {
        responses["max_output_tokens"] = budget;
        assert!(parse("/v1/responses", &responses).is_none());
    }
    responses
        .as_object_mut()
        .unwrap()
        .remove("max_output_tokens");
    responses["stream"] = json!(true);
    assert!(parse("/v1/responses", &responses).is_none());
    responses["stream"] = json!(false);
    responses["prompt_cache_options"]["mode"] = json!("explicit");
    assert!(parse("/v1/responses", &responses).is_none());
    responses["prompt_cache_options"] = json!({"prewarm":false});
    assert!(parse("/v1/responses", &responses).is_none());

    let mut messages = json!({
        "model":"fixture","messages":[{"role":"user","content":"Warm up."}],"max_tokens":0
    });
    assert!(parse("/v1/messages", &messages).is_none());
    messages["cache_control"] = json!({"type":"ephemeral"});
    let request = parse("/v1/messages", &messages).unwrap();
    assert_eq!((request.max_output_tokens, request.cache_policy), (0, 1));
    messages["stream"] = json!(true);
    assert!(parse("/v1/messages", &messages).is_none());
    assert!(parse("/v1beta/models/fixture:generateContent", &json!({
            "contents":[{"parts":[{"text":"Warm up."}]}],"generationConfig":{"maxOutputTokens":0}
        })).is_none());
}

#[test]
fn hosted_native_limits_include_history_and_system_text() {
    let messages = HostedTextRequest::parse(&"/v1/messages".parse().unwrap(),
            r#"{"model":"fixture","system":"✓","messages":[{"role":"user","content":"hey"},{"role":"assistant","content":[{"type":"text","text":"OK"}]}],"max_tokens":8}"#.as_bytes()).unwrap();
    assert_eq!(
        (messages.wire, messages.input_bytes, messages.stream),
        (WireApi::Messages, messages.body().len(), false)
    );
    let gemini = HostedTextRequest::parse(&"/v1beta/models/fixture:streamGenerateContent?alt=sse".parse().unwrap(),
            r#"{"generationConfig":{"maxOutputTokens":8},"systemInstruction":{"parts":[{"text":"✓"}]},"contents":[{"parts":[{"text":"hey"}]},{"role":"model","parts":[{"text":"OK"}]}]}"#.as_bytes()).unwrap();
    assert_eq!(
        (gemini.wire, gemini.input_bytes, gemini.stream),
        (WireApi::Gemini, gemini.body().len(), true)
    );
}

#[test]
fn unsupported_native_options_and_unsafe_gemini_actions_are_not_admitted() {
    for body in [
        r#"{"model":"m","messages":[{"role":"user","content":"hi"}],"max_tokens":1,"cache_control":{"type":"ephemeral","ttl":"12h"}}"#,
        r#"{"model":"m","messages":[{"role":"user","content":[{"type":"text","text":"a","text":"b"}]}],"max_tokens":1}"#,
        r#"{"model":"m","messages":[{"role":"user","content":[{"type":"image","source":{}}]}],"max_tokens":1}"#,
        r#"{"model":"m","messages":[{"role":"user","content":"hi"},{"role":"system","content":"plain text"}],"max_tokens":1}"#,
    ] {
        assert!(
            HostedTextRequest::parse(&"/v1/messages".parse().unwrap(), body.as_bytes()).is_none()
        );
    }
    let body =
        br#"{"contents":[{"parts":[{"text":"hey"}]}],"generationConfig":{"maxOutputTokens":8}}"#;
    for uri in [
        "/v1beta/models/m:generateContent?key=test",
        "/v1beta/models/m:streamGenerateContent",
        "/v1beta/models/m:streamGenerateContent?alt=sse&alt=sse",
        "/v1beta/models/m%2fn:generateContent",
        "/v1beta/models/m:countTokens",
    ] {
        assert!(
            HostedTextRequest::parse(&uri.parse().unwrap(), body).is_none(),
            "{uri}"
        );
    }
}

#[test]
fn gemini_functions_are_portable_only_with_bound_complete_history() {
    let uri = "/v1beta/models/fixture:generateContent".parse().unwrap();
    let parse = |v: &Value| HostedTextRequest::parse(&uri, v.to_string().as_bytes());
    let mut body = hosted_probe_body(WireApi::Gemini, "fixture", "Check", 64, false);
    assert!(parse(&body).unwrap().supports_http_conversion());
    body["tools"] = json!([{"functionDeclarations":[
        {"name":"echo","parametersJsonSchema":{"type":"object","properties":{}}}
    ]}]);
    body["toolConfig"] =
        json!({"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["echo"]}});
    let text = parse(&body).unwrap();
    assert!(text.supports_http_conversion() && !text.tool_history);
    body["contents"] = json!([
        {"role":"user","parts":[{"text":"Check"}]},
        {"role":"model","parts":[{"functionCall":{"id":"call_1","name":"echo","args":{}}}]},
        {"role":"user","parts":[{"functionResponse":{"id":"call_1","name":"echo","response":{"ok":true}}}]}
    ]);
    let text = parse(&body).unwrap();
    assert!(text.supports_http_conversion() && text.tool_history);
    let normalized = HostedTextRequest::parse(&uri, text.body()).unwrap();
    assert_eq!(text.body(), normalized.body());
    for (path, invalid) in [
        ("/contents/2/parts/0/functionResponse/id", json!("foreign")),
        ("/contents/2/parts/0/functionResponse/name", json!("other")),
        ("/contents/1/parts/0/functionCall/args", json!("{}")),
        ("/contents/1/role", json!("user")),
        (
            "/toolConfig/functionCallingConfig/allowedFunctionNames",
            json!(["other"]),
        ),
    ] {
        let mut bad = body.clone();
        *bad.pointer_mut(path).unwrap() = invalid;
        assert!(parse(&bad).is_none(), "{path}");
    }
    for field in ["cachedContent", "continuationToken"] {
        let mut bad = body.clone();
        bad[field] = json!("cachedContents/00000000-0000-0000-0000-000000000000");
        assert!(parse(&bad).is_none());
    }
    let mut incomplete = body.clone();
    incomplete["contents"].as_array_mut().unwrap().pop();
    assert!(parse(&incomplete).is_none());
    body["contents"][1]["parts"][0]["thoughtSignature"] = json!("foreign");
    assert!(parse(&body).is_none());
}

#[test]
fn hosted_gemini_qualifies_only_the_text_output_mode() {
    let uri = "/v1beta/models/fixture:generateContent".parse().unwrap();
    let parse = |config| {
        HostedTextRequest::parse(
            &uri,
            &serde_json::to_vec(&json!({
                "contents":[{"parts":[{"text":"hi"}]}],
                "generationConfig": config,
            }))
            .unwrap(),
        )
    };
    let default = parse(json!({"maxOutputTokens":16})).unwrap();
    let body: Value = serde_json::from_slice(default.body()).unwrap();
    assert_eq!(
        body["generationConfig"]["responseModalities"],
        json!(["TEXT"])
    );
    for modalities in [json!([]), json!(["TEXT"])] {
        let parsed = parse(json!({"maxOutputTokens":16,"responseModalities":modalities})).unwrap();
        assert_eq!(parsed.body(), default.body());
    }
    for modalities in [json!(["TEXT", "IMAGE"]), json!(["AUDIO"]), Value::Null] {
        assert!(parse(json!({"maxOutputTokens":16,"responseModalities":modalities})).is_none());
    }
}

#[test]
fn hosted_gemini_replays_signed_model_text_for_generation_and_counting_only() {
    let uri = "/v1beta/models/fixture:generateContent".parse().unwrap();
    let stream_uri = "/v1beta/models/fixture:streamGenerateContent?alt=sse"
        .parse()
        .unwrap();
    let count_uri = "/v1beta/models/fixture:countTokens".parse().unwrap();
    let contents = json!([
        {"role":"user","parts":[{"text":"Hi"}]},
        {"role":"model","parts":[{"text":"Thought","thought":true},
            {"text":"Hello","thoughtSignature":"c2lnMQ=="},
            {"text":"","thoughtSignature":"c2lnMg=="},
            {"thoughtSignature":"c2lnMw=="}]},
        {"role":"user","parts":[{"text":"Continue."}]}
    ]);
    let generate = |contents: &Value| {
        serde_json::to_vec(&json!({
            "contents":contents,"generationConfig":{"maxOutputTokens":16}
        }))
        .unwrap()
    };
    let count = |contents: &Value| {
        hosted_token_count_model(
            WireApi::Gemini,
            &count_uri,
            &serde_json::to_vec(&json!({"contents":contents})).unwrap(),
        )
    };
    for uri in [&uri, &stream_uri] {
        let request = HostedTextRequest::parse(uri, &generate(&contents)).unwrap();
        let sent: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(sent["contents"], contents);
    }
    assert_eq!(count(&contents), Ok("fixture".into()));
    assert!(
        hosted_gemini_cache_input(
            &serde_json::to_vec(&json!({"model":"models/fixture","contents":contents})).unwrap(),
            true,
        )
        .is_none()
    );
    let mut wrong_role = contents.clone();
    wrong_role[1]["role"] = json!("user");
    assert!(HostedTextRequest::parse(&uri, &generate(&wrong_role)).is_none());
    assert!(count(&wrong_role).is_err());
    for bad_part in [
        json!({"thought":true}),
        json!({"text":"","thoughtSignature":""}),
        json!({"text":"hi","thoughtSignature":null}),
        json!({"thoughtSignature":"c2lnMQ==","thought":"true"}),
        json!({"thoughtSignature":"c2lnMQ==","functionCall":{"name":"lookup"}}),
        json!({"thoughtSignature":"c2lnMQ==","inlineData":{"mimeType":"image/png"}}),
    ] {
        let mut bad = contents.clone();
        bad[1]["parts"][0] = bad_part;
        assert!(HostedTextRequest::parse(&uri, &generate(&bad)).is_none());
        assert!(count(&bad).is_err());
    }
}
